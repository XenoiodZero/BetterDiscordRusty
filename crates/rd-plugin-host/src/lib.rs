//! Sandboxed WebAssembly plugin host (`wasmi`) with capability-based permission enforcement,
//! deterministic CPU fuel metering, and per-plugin linear memory ceilings.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use parking_lot::Mutex;
use rd_core::JsonStore;
use rd_plugin_sdk::abi::{pack_ptr_len, unpack_ptr_len};
pub use rd_plugin_sdk::{DiscordEvent, PluginManifest, ToastKind};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use wasmi::{
    Caller, Config, Engine, Extern, Instance, Linker, Module, Store, StoreLimits,
    StoreLimitsBuilder,
};

#[derive(Debug, Error)]
pub enum WasmHostError {
    #[error("Failed to read `.wasm` plugin file: {0}")]
    Io(#[from] std::io::Error),
    #[error("WebAssembly compilation or trap error: {0}")]
    Wasm(#[from] wasmi::Error),
    #[error(
        "Plugin `{plugin}` exceeded CPU fuel budget ({budget} instructions) and was halted safely"
    )]
    OutOfFuel { plugin: String, budget: u64 },
    #[error("Invalid JSON manifest exported by `.wasm` plugin: {0}")]
    InvalidManifest(#[from] serde_json::Error),
    #[error("Plugin `{0}` is not currently loaded")]
    NotLoaded(String),
    #[error("Plugin `{plugin}` returned non-zero status code {code} during `{hook}`")]
    GuestHookFailed {
        plugin: String,
        hook: &'static str,
        code: i32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxPolicy {
    /// Maximum WebAssembly instructions allowed per lifecycle/event call (prevents UI freezes).
    pub max_fuel_per_call: u64,
    /// Maximum linear memory bytes a single `.wasm` plugin instance may allocate.
    pub max_memory_bytes: usize,
}

impl Default for SandboxPolicy {
    fn default() -> Self {
        Self {
            max_fuel_per_call: 5_000_000,
            max_memory_bytes: 16 * 1024 * 1024, // 16 MiB per plugin
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WasmToastEvent {
    pub plugin: String,
    pub message: String,
    pub kind: ToastKind,
}

struct GuestStoreState {
    plugin_name: String,
    permissions: Vec<String>,
    store: Arc<JsonStore>,
    toasts: Arc<Mutex<Vec<WasmToastEvent>>>,
    limits: StoreLimits,
}

impl GuestStoreState {
    fn has_permission(&self, perm: &str) -> bool {
        self.permissions.iter().any(|p| p == "*" || p == perm)
    }
}

struct LoadedWasmPlugin {
    manifest: PluginManifest,
    store: Store<GuestStoreState>,
    instance: Instance,
}

/// Multi-plugin WebAssembly sandbox host shared by Electron (`rd-electron-napi`) and Project Phoenix (`rd-phoenix-hook`).
pub struct WasmPluginHost {
    engine: Engine,
    json_store: Arc<JsonStore>,
    policy: SandboxPolicy,
    toasts: Arc<Mutex<Vec<WasmToastEvent>>>,
    plugins: BTreeMap<String, LoadedWasmPlugin>,
}

impl WasmPluginHost {
    pub fn new(json_store: Arc<JsonStore>, policy: SandboxPolicy) -> Self {
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);

        Self {
            engine,
            json_store,
            policy,
            toasts: Arc::new(Mutex::new(Vec::new())),
            plugins: BTreeMap::new(),
        }
    }

    pub fn drain_toasts(&self) -> Vec<WasmToastEvent> {
        std::mem::take(&mut *self.toasts.lock())
    }

    pub fn list_loaded_manifests(&self) -> Vec<PluginManifest> {
        self.plugins.values().map(|p| p.manifest.clone()).collect()
    }

    pub fn load_plugin_file(&mut self, path: &Path) -> Result<PluginManifest, WasmHostError> {
        let bytes = std::fs::read(path)?;
        let fallback_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("WasmPlugin")
            .trim_end_matches(".plugin");
        self.load_plugin_bytes(&bytes, fallback_name)
    }

    /// Instantiates a `.wasm` plugin, reads its manifest (`rd_manifest_json`), binds capability-checked
    /// host imports, and runs `rd_on_start()` under fuel & memory limits.
    pub fn load_plugin_bytes(
        &mut self,
        wasm_bytes: &[u8],
        fallback_name: &str,
    ) -> Result<PluginManifest, WasmHostError> {
        let module = Module::new(&self.engine, wasm_bytes)?;
        let limits = StoreLimitsBuilder::new()
            .memory_size(self.policy.max_memory_bytes)
            .build();

        let initial_state = GuestStoreState {
            plugin_name: fallback_name.to_string(),
            permissions: Vec::new(),
            store: Arc::clone(&self.json_store),
            toasts: Arc::clone(&self.toasts),
            limits,
        };

        let mut store = Store::new(&self.engine, initial_state);
        store.limiter(|s| &mut s.limits);
        store.set_fuel(self.policy.max_fuel_per_call)?;

        let linker = Self::build_linker(&self.engine)?;
        let instance = linker.instantiate(&mut store, &module)?.start(&mut store)?;

        // Query optional `rd_manifest_json() -> i64` export; otherwise synthesize fallback manifest
        let manifest = if let Ok(manifest_fn) =
            instance.get_typed_func::<(), u64>(&store, "rd_manifest_json")
        {
            let packed = manifest_fn
                .call(&mut store, ())
                .map_err(|e| self.classify_trap(fallback_name, e))?;
            let json_str = read_guest_string(&store, &instance, packed)?;
            serde_json::from_str::<PluginManifest>(&json_str)?
        } else {
            PluginManifest {
                name: fallback_name.to_string(),
                author: "Unknown".to_string(),
                version: "0.1.0".to_string(),
                description: String::new(),
                permissions: vec!["storage".to_string(), "ui:toast".to_string()],
                settings: Default::default(),
            }
        };

        // Update store state with the plugin's declared name & capability permissions
        store.data_mut().plugin_name = manifest.name.clone();
        store.data_mut().permissions = manifest.permissions.clone();

        // Reset fuel and invoke `rd_on_start() -> i32` if exported
        store.set_fuel(self.policy.max_fuel_per_call)?;
        if let Ok(start_fn) = instance.get_typed_func::<(), i32>(&store, "rd_on_start") {
            let rc = start_fn
                .call(&mut store, ())
                .map_err(|e| self.classify_trap(&manifest.name, e))?;
            if rc != 0 {
                return Err(WasmHostError::GuestHookFailed {
                    plugin: manifest.name,
                    hook: "rd_on_start",
                    code: rc,
                });
            }
        }

        let name_key = manifest.name.clone();
        let ret = manifest.clone();
        self.plugins.insert(
            name_key,
            LoadedWasmPlugin {
                manifest,
                store,
                instance,
            },
        );
        Ok(ret)
    }

    /// Dispatches a `DiscordEvent` to all loaded `.wasm` plugins under per-call CPU fuel metering.
    pub fn broadcast_event(
        &mut self,
        event: &DiscordEvent,
    ) -> Vec<(String, Result<Option<String>, WasmHostError>)> {
        let Ok(payload) = serde_json::to_vec(event) else {
            return Vec::new();
        };
        let budget = self.policy.max_fuel_per_call;
        let mut results = Vec::new();

        for (name, plugin) in &mut self.plugins {
            let outcome = dispatch_event_to_instance(name, plugin, &payload, budget);
            results.push((name.clone(), outcome));
        }
        results
    }

    /// Invokes `rd_on_stop()` and unloads a `.wasm` plugin cleanly.
    pub fn unload_plugin(&mut self, plugin_name: &str) -> Result<(), WasmHostError> {
        let mut loaded = self
            .plugins
            .remove(plugin_name)
            .ok_or_else(|| WasmHostError::NotLoaded(plugin_name.to_string()))?;

        let _ = loaded.store.set_fuel(self.policy.max_fuel_per_call);
        if let Ok(stop_fn) = loaded
            .instance
            .get_typed_func::<(), i32>(&loaded.store, "rd_on_stop")
        {
            let rc = stop_fn
                .call(&mut loaded.store, ())
                .map_err(|e| self.classify_trap(plugin_name, e))?;
            if rc != 0 {
                return Err(WasmHostError::GuestHookFailed {
                    plugin: plugin_name.to_string(),
                    hook: "rd_on_stop",
                    code: rc,
                });
            }
        }
        Ok(())
    }

    fn classify_trap(&self, plugin: &str, err: wasmi::Error) -> WasmHostError {
        if err.to_string().to_ascii_lowercase().contains("fuel") {
            WasmHostError::OutOfFuel {
                plugin: plugin.to_string(),
                budget: self.policy.max_fuel_per_call,
            }
        } else {
            WasmHostError::Wasm(err)
        }
    }

    fn build_linker(engine: &Engine) -> Result<Linker<GuestStoreState>, wasmi::Error> {
        let mut linker = Linker::<GuestStoreState>::new(engine);

        linker.func_wrap(
            "rustydiscord",
            "rd_host_log",
            |caller: Caller<'_, GuestStoreState>, level: i32, ptr: u32, len: u32| {
                let Some(msg) = read_caller_utf8(&caller, ptr, len) else {
                    return;
                };
                let plugin = &caller.data().plugin_name;
                match level {
                    4 => tracing::error!(wasm_plugin = %plugin, "{msg}"),
                    3 => tracing::warn!(wasm_plugin = %plugin, "{msg}"),
                    _ => tracing::info!(wasm_plugin = %plugin, "{msg}"),
                }
            },
        )?;

        linker.func_wrap(
            "rustydiscord",
            "rd_host_show_toast",
            |caller: Caller<'_, GuestStoreState>, ptr: u32, len: u32, kind: i32| {
                if !caller.data().has_permission("ui:toast") {
                    return;
                }
                let Some(message) = read_caller_utf8(&caller, ptr, len) else {
                    return;
                };
                let toast_kind = match kind {
                    1 => ToastKind::Success,
                    2 => ToastKind::Warning,
                    3 => ToastKind::Error,
                    _ => ToastKind::Info,
                };
                let plugin = caller.data().plugin_name.clone();
                caller.data().toasts.lock().push(WasmToastEvent {
                    plugin,
                    message,
                    kind: toast_kind,
                });
            },
        )?;

        linker.func_wrap(
            "rustydiscord",
            "rd_host_data_save",
            |caller: Caller<'_, GuestStoreState>,
             key_ptr: u32,
             key_len: u32,
             val_ptr: u32,
             val_len: u32|
             -> i32 {
                if !caller.data().has_permission("storage") {
                    return -1;
                }
                let (Some(key), Some(val_raw)) = (
                    read_caller_utf8(&caller, key_ptr, key_len),
                    read_caller_utf8(&caller, val_ptr, val_len),
                ) else {
                    return -2;
                };
                let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&val_raw) else {
                    return -3;
                };
                let plugin = caller.data().plugin_name.clone();
                match caller.data().store.save_plugin_data(&plugin, key, parsed) {
                    Ok(()) => 0,
                    Err(_) => -4,
                }
            },
        )?;

        linker.func_wrap(
            "rustydiscord",
            "rd_host_data_delete",
            |caller: Caller<'_, GuestStoreState>, key_ptr: u32, key_len: u32| -> i32 {
                if !caller.data().has_permission("storage") {
                    return -1;
                }
                let Some(key) = read_caller_utf8(&caller, key_ptr, key_len) else {
                    return -2;
                };
                let plugin = caller.data().plugin_name.clone();
                match caller.data().store.delete_plugin_data(&plugin, &key) {
                    Ok(()) => 0,
                    Err(_) => -4,
                }
            },
        )?;

        linker.func_wrap(
            "rustydiscord",
            "rd_host_data_load",
            |mut caller: Caller<'_, GuestStoreState>, key_ptr: u32, key_len: u32| -> u64 {
                if !caller.data().has_permission("storage") {
                    return 0;
                }
                let Some(key) = read_caller_utf8(&caller, key_ptr, key_len) else {
                    return 0;
                };
                let plugin = caller.data().plugin_name.clone();
                let Some(val) = caller.data().store.load_plugin_data(&plugin, &key) else {
                    return 0;
                };
                let Ok(bytes) = serde_json::to_vec(&val) else {
                    return 0;
                };

                let Some(Extern::Func(alloc_fn)) = caller.get_export("rd_alloc") else {
                    return 0;
                };
                let Ok(typed_alloc) = alloc_fn.typed::<u32, u32>(&caller) else {
                    return 0;
                };
                let Ok(guest_ptr) = typed_alloc.call(&mut caller, bytes.len() as u32) else {
                    return 0;
                };
                let Some(Extern::Memory(mem)) = caller.get_export("memory") else {
                    return 0;
                };
                if mem.write(&mut caller, guest_ptr as usize, &bytes).is_err() {
                    return 0;
                }
                pack_ptr_len(guest_ptr, bytes.len() as u32)
            },
        )?;

        Ok(linker)
    }
}

fn dispatch_event_to_instance(
    name: &str,
    plugin: &mut LoadedWasmPlugin,
    payload: &[u8],
    fuel_budget: u64,
) -> Result<Option<String>, WasmHostError> {
    plugin.store.set_fuel(fuel_budget)?;
    let Ok(event_fn) = plugin
        .instance
        .get_typed_func::<(u32, u32), u64>(&plugin.store, "rd_on_event")
    else {
        return Ok(None);
    };
    let Ok(alloc_fn) = plugin
        .instance
        .get_typed_func::<u32, u32>(&plugin.store, "rd_alloc")
    else {
        return Ok(None);
    };

    let guest_ptr = alloc_fn.call(&mut plugin.store, payload.len() as u32)?;
    if let Some(mem) = plugin.instance.get_memory(&plugin.store, "memory") {
        let _ = mem.write(&mut plugin.store, guest_ptr as usize, payload);
    }

    let packed_resp = event_fn
        .call(&mut plugin.store, (guest_ptr, payload.len() as u32))
        .map_err(|e| {
            if e.to_string().to_ascii_lowercase().contains("fuel") {
                WasmHostError::OutOfFuel {
                    plugin: name.to_string(),
                    budget: fuel_budget,
                }
            } else {
                WasmHostError::Wasm(e)
            }
        })?;

    if let Ok(dealloc_fn) = plugin
        .instance
        .get_typed_func::<(u32, u32), ()>(&plugin.store, "rd_dealloc")
    {
        let _ = dealloc_fn.call(&mut plugin.store, (guest_ptr, payload.len() as u32));
    }

    if packed_resp == 0 {
        return Ok(None);
    }
    Ok(Some(read_guest_string(
        &plugin.store,
        &plugin.instance,
        packed_resp,
    )?))
}

fn read_caller_utf8(caller: &Caller<'_, GuestStoreState>, ptr: u32, len: u32) -> Option<String> {
    let Some(Extern::Memory(mem)) = caller.get_export("memory") else {
        return None;
    };
    let start = ptr as usize;
    let end = start.checked_add(len as usize)?;
    let data = mem.data(caller);
    let slice = data.get(start..end)?;
    Some(String::from_utf8_lossy(slice).into_owned())
}

fn read_guest_string(
    store: &Store<GuestStoreState>,
    instance: &Instance,
    packed: u64,
) -> Result<String, WasmHostError> {
    let (ptr, len) = unpack_ptr_len(packed);
    let Some(mem) = instance.get_memory(store, "memory") else {
        return Ok(String::new());
    };
    let start = ptr as usize;
    let end = start.saturating_add(len as usize);
    let bytes = mem.data(store);
    let slice = bytes.get(start..end).unwrap_or(&[]);
    Ok(String::from_utf8_lossy(slice).into_owned())
}

#[cfg(test)]
mod tests {
    use rd_core::{DiscordChannel, RdPaths};
    use rd_plugin_sdk::prelude::*;
    use tempfile::tempdir;

    use super::*;

    #[rd_plugin(
        name = "MacroTestPlugin",
        author = "Xenoi",
        version = "1.2.0",
        description = "Verifies #[rd_plugin] proc-macro expansion",
        permissions = ["storage", "ui:toast"]
    )]
    #[derive(Default)]
    struct MacroTestPlugin;

    impl RustyPlugin for MacroTestPlugin {
        fn on_start(&mut self, _ctx: &PluginContext) -> PluginResult<()> {
            Ok(())
        }

        fn settings_schema(&self) -> SettingsSchema {
            SettingsSchema::new().add_switch("enabled_badge", "Show Badge", true)
        }
    }

    #[test]
    fn proc_macro_generates_manifest_and_settings_schema() {
        let manifest = MacroTestPlugin::plugin_manifest();
        assert_eq!(manifest.name, "MacroTestPlugin");
        assert_eq!(manifest.version, "1.2.0");
        assert_eq!(manifest.permissions, vec!["storage", "ui:toast"]);
        assert_eq!(manifest.settings.controls.len(), 1);
    }

    #[test]
    fn wasmi_sandbox_halts_infinite_loop_wasm_plugin_on_fuel_exhaustion() {
        let tmp = tempdir().unwrap();
        let paths = RdPaths::from_base_dir(tmp.path().to_path_buf(), DiscordChannel::Stable);
        paths.ensure_directories().unwrap();
        let store = Arc::new(JsonStore::new(paths));

        let mut host = WasmPluginHost::new(
            store,
            SandboxPolicy {
                max_fuel_per_call: 500,
                max_memory_bytes: 1024 * 1024,
            },
        );

        // Minimal hand-assembled valid WebAssembly binary exporting `rd_on_start() -> i32` with `loop { br 0 }`:
        // (module
        //   (type (func (result i32)))
        //   (func (export "rd_on_start") (result i32)
        //     (loop (br 0))
        //     (i32.const 0)))
        let infinite_loop_wasm: &[u8] = &[
            0x00, 0x61, 0x73, 0x6d, // \0asm magic
            0x01, 0x00, 0x00, 0x00, // version 1
            // Type section: 1 type `() -> i32`
            0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7f,
            // Function section: 1 func using type 0
            0x03, 0x02, 0x01, 0x00, // Export section: "rd_on_start" -> func 0
            0x07, 0x0f, 0x01, 0x0b, b'r', b'd', b'_', b'o', b'n', b'_', b's', b't', b'a', b'r',
            b't', 0x00, 0x00,
            // Code section: 1 body of 9 bytes -> locals(0), loop { br 0 } end, i32.const 0, end
            0x0a, 0x0b, 0x01, 0x09, 0x00, 0x03, 0x40, 0x0c, 0x00, 0x0b, 0x41, 0x00, 0x0b,
        ];

        let err = host
            .load_plugin_bytes(infinite_loop_wasm, "RunawayPlugin")
            .expect_err("infinite loop must trap out of fuel");
        assert!(
            matches!(err, WasmHostError::OutOfFuel { .. }),
            "expected OutOfFuel error, got: {err:?}"
        );
    }
}
