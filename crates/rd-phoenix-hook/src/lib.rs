//! Native hook engine for Discord's **Project Phoenix (Rust + GPUI)** desktop client.
//!
//! Coordinates SIMD signature scanning, live CSS-to-GPUI theme palette updates,
//! sandboxed `.wasm` plugin execution (`rd-plugin-host`), headless `.plugin.js` execution (`rd-js-bridge`),
//! and the resilient in-client overlay settings UI (`Ctrl+Shift+B`).

pub mod overlay_ui;
pub mod palette_hook;
pub mod scanner;

use std::sync::Arc;

use parking_lot::Mutex;
use rd_core::{AddonKind, AddonManager, JsonStore};
use rd_js_bridge::JsWorkerHandle;
use rd_plugin_host::{DiscordEvent, SandboxPolicy, WasmPluginHost};
use thiserror::Error;

pub use overlay_ui::{OverlayTab, OverlayToast, OverlayUiState};
pub use palette_hook::{PhoenixNativeGpuiPalette, PhoenixThemeBridge};
pub use scanner::{
    encode_x86_64_abs_jump, scan_object_sections, SectionScanHit, SignatureError, SignaturePattern,
};

#[derive(Debug, Error)]
pub enum PhoenixRuntimeError {
    #[error("Addon discovery error: {0}")]
    Addon(#[from] rd_core::AddonError),
    #[error("JS bridge initialization error: {0}")]
    JsBridge(#[from] rd_js_bridge::JsBridgeError),
}

/// Unified in-process coordinator attached to a running Discord Project Phoenix instance.
pub struct PhoenixHookRuntime {
    addons: Arc<AddonManager>,
    theme_bridge: PhoenixThemeBridge,
    wasm_host: Mutex<WasmPluginHost>,
    js_host: JsWorkerHandle,
    overlay: Mutex<OverlayUiState>,
}

impl PhoenixHookRuntime {
    /// Initializes the Project Phoenix hook runtime, loads enabled themes into GPUI palette structs,
    /// and starts enabled `.wasm` and universal `.plugin.js` addons.
    pub fn initialize(store: Arc<JsonStore>, safe_mode: bool) -> Result<Self, PhoenixRuntimeError> {
        let addons = Arc::new(AddonManager::new(Arc::clone(&store)));
        let overlay = OverlayUiState {
            safe_mode_banner: safe_mode,
            ..Default::default()
        };

        let wasm_host = WasmPluginHost::new(Arc::clone(&store), SandboxPolicy::default());
        let js_host = JsWorkerHandle::spawn(Arc::clone(&store))?;
        let theme_bridge = PhoenixThemeBridge::new(PhoenixNativeGpuiPalette::default());

        let runtime = Self {
            addons,
            theme_bridge,
            wasm_host: Mutex::new(wasm_host),
            js_host,
            overlay: Mutex::new(overlay),
        };

        if !safe_mode {
            runtime.reload_all()?;
        } else {
            runtime.overlay.lock().push_toast(
                "RustyDiscord",
                "Safe Mode active after previous interrupted startup. Addons paused.",
                "warning",
            );
        }

        Ok(runtime)
    }

    pub fn addons(&self) -> &Arc<AddonManager> {
        &self.addons
    }

    pub fn theme_bridge(&self) -> &PhoenixThemeBridge {
        &self.theme_bridge
    }

    pub fn overlay_snapshot(&self) -> OverlayUiState {
        self.overlay.lock().clone()
    }

    pub fn toggle_overlay_drawer(&self) -> bool {
        self.overlay.lock().toggle_drawer()
    }

    /// Reloads discovered themes and plugins, updating the live GPUI palette and draining startup toasts.
    pub fn reload_all(&self) -> Result<(), PhoenixRuntimeError> {
        self.addons.discover_all()?;
        let include_custom = self.overlay.lock().custom_css_enabled;
        let merged = self.addons.merged_phoenix_palette(include_custom);
        self.theme_bridge.update_from_theme(&merged);

        for plugin in self.addons.list_plugins().into_iter().filter(|p| p.enabled) {
            match plugin.kind {
                AddonKind::WasmPlugin => {
                    if let Err(err) = self.wasm_host.lock().load_plugin_file(&plugin.path) {
                        tracing::warn!("Failed to start Wasm plugin `{}`: {err}", plugin.meta.name);
                    }
                }
                AddonKind::JsPlugin if plugin.is_phoenix_compatible() => {
                    if let Ok(source) = std::fs::read_to_string(&plugin.path) {
                        if let Err(err) = self
                            .js_host
                            .load_and_start_plugin(&source, Some(&plugin.path))
                        {
                            tracing::warn!(
                                "Failed to start universal JS plugin `{}`: {err}",
                                plugin.meta.name
                            );
                        }
                    }
                }
                AddonKind::JsPlugin => {
                    tracing::info!(
                        "Skipping Electron-only JS plugin `{}` on native Project Phoenix",
                        plugin.meta.name
                    );
                }
                AddonKind::CssTheme => {}
            }
        }

        self.collect_guest_toasts();
        Ok(())
    }

    /// Broadcasts a `DiscordEvent` to active `.wasm` plugins and collects any emitted UI toasts.
    pub fn dispatch_event(&self, event: &DiscordEvent) {
        let _ = self.wasm_host.lock().broadcast_event(event);
        self.collect_guest_toasts();
    }

    fn collect_guest_toasts(&self) {
        let wasm_toasts = self.wasm_host.lock().drain_toasts();
        let js_toasts = self.js_host.drain_toasts();
        let mut ov = self.overlay.lock();
        for t in wasm_toasts {
            ov.push_toast(
                t.plugin,
                t.message,
                format!("{:?}", t.kind).to_ascii_lowercase(),
            );
        }
        for t in js_toasts {
            ov.push_toast(t.plugin, t.message, t.kind);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rd_core::{DiscordChannel, JsonStore, RdPaths};
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn simd_signature_scanner_matches_wildcards_accurately() {
        let sig = SignaturePattern::parse("48 89 5C 24 ? 57 48 83 EC ?").expect("parse sig");
        let buf = [
            0x90, 0x90, 0x48, 0x89, 0x5C, 0x24, 0x08, 0x57, 0x48, 0x83, 0xEC, 0x20, 0xC3,
        ];
        assert_eq!(sig.find_first(&buf), Some(2));
        assert_eq!(sig.find_all(&buf), vec![2]);

        let jmp = encode_x86_64_abs_jump(0x0000_7FF6_1234_5678);
        assert_eq!(&jmp[0..2], &[0xFF, 0x25]);
    }

    #[test]
    fn phoenix_hook_runtime_loads_themes_and_universal_js_plugins() {
        let tmp = tempdir().unwrap();
        let paths = RdPaths::from_base_dir(tmp.path().to_path_buf(), DiscordChannel::Canary);
        paths.ensure_directories().unwrap();

        std::fs::write(
            paths.themes_dir.join("PhoenixCrimson.theme.css"),
            r#"/**
 * @name PhoenixCrimson
 * @author Xenoi
 * @version 1.0.0
 * @description Crimson GPUI accent theme
 */
:root { --brand-experiment: #e63946; --radius-md: 14px; }
"#,
        )
        .unwrap();

        std::fs::write(
            paths.plugins_dir.join("HelloPhoenix.plugin.js"),
            r#"/**
 * @name HelloPhoenix
 * @author Xenoi
 * @version 1.0.0
 * @description Universal startup toast plugin
 */
module.exports = class HelloPhoenix {
    start() {
        BdApi.UI.showToast("Phoenix Ready!", { type: "success" });
    }
    stop() {}
};
"#,
        )
        .unwrap();

        let store = Arc::new(JsonStore::new(paths));
        store
            .set(
                rd_core::StoreFile::Themes,
                "PhoenixCrimson",
                serde_json::Value::Bool(true),
            )
            .unwrap();
        store
            .set(
                rd_core::StoreFile::Plugins,
                "HelloPhoenix",
                serde_json::Value::Bool(true),
            )
            .unwrap();

        let runtime = PhoenixHookRuntime::initialize(store, false).expect("init phoenix runtime");
        let (rev, gpui_palette) = runtime.theme_bridge().snapshot();
        assert!(rev >= 2);
        assert_eq!(gpui_palette.corner_radius_px, 14.0);

        let overlay = runtime.overlay_snapshot();
        assert_eq!(overlay.active_toasts.len(), 1);
        assert_eq!(overlay.active_toasts[0].message, "Phoenix Ready!");
    }
}
