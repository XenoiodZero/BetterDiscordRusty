//! Embedded pure-Rust ECMAScript runtime (`boa_engine`) providing headless `BdApi` compatibility
//! for universal `.plugin.js` addons inside Discord's native **Project Phoenix (Rust + GPUI)** client.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use boa_engine::{
    js_string, Context, JsArgs, JsNativeError, JsResult, JsValue, NativeFunction, Source,
};
use parking_lot::Mutex;
use rd_core::JsonStore;
use rd_meta::{analyze_js_plugin, AddonMeta, RuntimeCompatibility};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum JsBridgeError {
    #[error("Failed to parse `.plugin.js` metadata: {0}")]
    Meta(#[from] rd_meta::MetaError),
    #[error("Plugin `{plugin}` requires Electron/DOM/Webpack APIs unavailable in native Project Phoenix: {reasons:?}")]
    RequiresElectronRuntime {
        plugin: String,
        reasons: Vec<String>,
    },
    #[error("JavaScript execution error in `{plugin}`: {message}")]
    Execution { plugin: String, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToastNotification {
    pub plugin: String,
    pub message: String,
    pub kind: String,
}

/// Pure-Rust host running headless/universal `.plugin.js` files inside a Boa ECMAScript context.
pub struct HeadlessJsPluginHost {
    store: Arc<JsonStore>,
    toasts: Arc<Mutex<Vec<ToastNotification>>>,
    context: Context,
    loaded_plugins: BTreeMap<String, AddonMeta>,
}

impl HeadlessJsPluginHost {
    pub fn new(store: Arc<JsonStore>) -> Result<Self, JsBridgeError> {
        let toasts = Arc::new(Mutex::new(Vec::new()));
        let mut context = Context::default();

        Self::install_host_bindings(&mut context, Arc::clone(&store), Arc::clone(&toasts))?;

        Ok(Self {
            store,
            toasts,
            context,
            loaded_plugins: BTreeMap::new(),
        })
    }

    pub fn drain_toasts(&self) -> Vec<ToastNotification> {
        std::mem::take(&mut *self.toasts.lock())
    }

    pub fn loaded_plugins(&self) -> Vec<&AddonMeta> {
        self.loaded_plugins.values().collect()
    }

    fn install_host_bindings(
        context: &mut Context,
        store: Arc<JsonStore>,
        toasts: Arc<Mutex<Vec<ToastNotification>>>,
    ) -> Result<(), JsBridgeError> {
        let store_for_load = Arc::clone(&store);
        // SAFETY: `Arc<JsonStore>` holds pure Rust data and zero `boa_gc::Gc` pointers,
        // so it cannot form garbage-collected reference cycles inside Boa's heap.
        let host_data_load = unsafe {
            NativeFunction::from_closure(move |_this, args, ctx| -> JsResult<JsValue> {
                let plugin = args
                    .get_or_undefined(0)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                let key = args
                    .get_or_undefined(1)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                match store_for_load.load_plugin_data(&plugin, &key) {
                    Some(val) => {
                        let encoded = serde_json::to_string(&val).unwrap_or_else(|_| "null".into());
                        Ok(JsValue::from(js_string!(encoded)))
                    }
                    None => Ok(JsValue::undefined()),
                }
            })
        };

        let store_for_save = Arc::clone(&store);
        // SAFETY: `Arc<JsonStore>` contains no `boa_gc::Gc` pointers.
        let host_data_save = unsafe {
            NativeFunction::from_closure(move |_this, args, ctx| -> JsResult<JsValue> {
                let plugin = args
                    .get_or_undefined(0)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                let key = args
                    .get_or_undefined(1)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                let json_str = args
                    .get_or_undefined(2)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                let parsed: serde_json::Value =
                    serde_json::from_str(&json_str).unwrap_or(serde_json::Value::Null);
                store_for_save
                    .save_plugin_data(&plugin, key, parsed)
                    .map_err(|e| JsNativeError::error().with_message(e.to_string()))?;
                Ok(JsValue::from(true))
            })
        };

        let store_for_del = Arc::clone(&store);
        // SAFETY: `Arc<JsonStore>` contains no `boa_gc::Gc` pointers.
        let host_data_delete = unsafe {
            NativeFunction::from_closure(move |_this, args, ctx| -> JsResult<JsValue> {
                let plugin = args
                    .get_or_undefined(0)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                let key = args
                    .get_or_undefined(1)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                store_for_del
                    .delete_plugin_data(&plugin, &key)
                    .map_err(|e| JsNativeError::error().with_message(e.to_string()))?;
                Ok(JsValue::from(true))
            })
        };

        let toasts_sink = Arc::clone(&toasts);
        // SAFETY: `Arc<Mutex<Vec<ToastNotification>>>` contains no `boa_gc::Gc` pointers.
        let host_show_toast = unsafe {
            NativeFunction::from_closure(move |_this, args, ctx| -> JsResult<JsValue> {
                let plugin = args
                    .get_or_undefined(0)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                let message = args
                    .get_or_undefined(1)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                let kind = args
                    .get_or_undefined(2)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                toasts_sink.lock().push(ToastNotification {
                    plugin,
                    message,
                    kind,
                });
                Ok(JsValue::undefined())
            })
        };

        // SAFETY: Stateless closure captures no `boa_gc::Gc` handles.
        let host_log = unsafe {
            NativeFunction::from_closure(move |_this, args, ctx| -> JsResult<JsValue> {
                let level = args
                    .get_or_undefined(0)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                let tag = args
                    .get_or_undefined(1)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                let msg = args
                    .get_or_undefined(2)
                    .to_string(ctx)?
                    .to_std_string_escaped();
                match level.as_str() {
                    "error" => tracing::error!(plugin = %tag, "{msg}"),
                    "warn" => tracing::warn!(plugin = %tag, "{msg}"),
                    "debug" => tracing::debug!(plugin = %tag, "{msg}"),
                    _ => tracing::info!(plugin = %tag, "{msg}"),
                }
                Ok(JsValue::undefined())
            })
        };

        context
            .register_global_builtin_callable(js_string!("__rd_data_load"), 2, host_data_load)
            .map_err(|e| JsBridgeError::Execution {
                plugin: "<bootstrap>".into(),
                message: e.to_string(),
            })?;
        context
            .register_global_builtin_callable(js_string!("__rd_data_save"), 3, host_data_save)
            .map_err(|e| JsBridgeError::Execution {
                plugin: "<bootstrap>".into(),
                message: e.to_string(),
            })?;
        context
            .register_global_builtin_callable(js_string!("__rd_data_delete"), 2, host_data_delete)
            .map_err(|e| JsBridgeError::Execution {
                plugin: "<bootstrap>".into(),
                message: e.to_string(),
            })?;
        context
            .register_global_builtin_callable(js_string!("__rd_show_toast"), 3, host_show_toast)
            .map_err(|e| JsBridgeError::Execution {
                plugin: "<bootstrap>".into(),
                message: e.to_string(),
            })?;
        context
            .register_global_builtin_callable(js_string!("__rd_log"), 3, host_log)
            .map_err(|e| JsBridgeError::Execution {
                plugin: "<bootstrap>".into(),
                message: e.to_string(),
            })?;

        let prelude_js = r#"
globalThis.__rd_instances = Object.create(null);

globalThis.console = {
    log: (...a) => __rd_log("info", "JS", a.map(String).join(" ")),
    info: (...a) => __rd_log("info", "JS", a.map(String).join(" ")),
    warn: (...a) => __rd_log("warn", "JS", a.map(String).join(" ")),
    error: (...a) => __rd_log("error", "JS", a.map(String).join(" ")),
    debug: (...a) => __rd_log("debug", "JS", a.map(String).join(" "))
};

function BdApi(pluginName) {
    if (!pluginName || typeof pluginName !== "string") return BdApi;
    this.version = BdApi.version;
    this.Data = {
        load: (key) => BdApi.Data.load(pluginName, key),
        save: (key, val) => BdApi.Data.save(pluginName, key, val),
        delete: (key) => BdApi.Data.delete(pluginName, key)
    };
    this.UI = {
        showToast: (msg, opts) => __rd_show_toast(pluginName, String(msg), (opts && opts.type) || "info"),
        alert: (title, body) => __rd_show_toast(pluginName, `${title}: ${body}`, "info")
    };
    this.Logger = {
        log: (...a) => __rd_log("info", pluginName, a.map(String).join(" ")),
        info: (...a) => __rd_log("info", pluginName, a.map(String).join(" ")),
        warn: (...a) => __rd_log("warn", pluginName, a.map(String).join(" ")),
        error: (...a) => __rd_log("error", pluginName, a.map(String).join(" ")),
        err: (...a) => __rd_log("error", pluginName, a.map(String).join(" ")),
        debug: (...a) => __rd_log("debug", pluginName, a.map(String).join(" "))
    };
}

BdApi.version = "1.14.6-phoenix-rust.0.1.0";
BdApi.Data = {
    load: (plugin, key) => {
        const raw = __rd_data_load(String(plugin), String(key));
        return typeof raw === "string" ? JSON.parse(raw) : undefined;
    },
    save: (plugin, key, value) => {
        if (typeof value === "undefined") return;
        __rd_data_save(String(plugin), String(key), JSON.stringify(value));
    },
    delete: (plugin, key) => {
        __rd_data_delete(String(plugin), String(key));
    }
};
BdApi.UI = {
    showToast: (msg, opts) => __rd_show_toast("BdApi", String(msg), (opts && opts.type) || "info"),
    alert: (title, body) => __rd_show_toast("BdApi", `${title}: ${body}`, "info")
};
BdApi.Logger = {
    log: (mod, ...a) => __rd_log("info", String(mod), a.map(String).join(" ")),
    info: (mod, ...a) => __rd_log("info", String(mod), a.map(String).join(" ")),
    warn: (mod, ...a) => __rd_log("warn", String(mod), a.map(String).join(" ")),
    error: (mod, ...a) => __rd_log("error", String(mod), a.map(String).join(" ")),
    err: (mod, ...a) => __rd_log("error", String(mod), a.map(String).join(" ")),
    debug: (mod, ...a) => __rd_log("debug", String(mod), a.map(String).join(" "))
};
BdApi.loadData = (p, k) => BdApi.Data.load(p, k);
BdApi.saveData = (p, k, v) => BdApi.Data.save(p, k, v);
BdApi.deleteData = (p, k) => BdApi.Data.delete(p, k);
BdApi.showToast = (m, o) => BdApi.UI.showToast(m, o);

globalThis.BdApi = BdApi;
"#;

        context
            .eval(Source::from_bytes(prelude_js))
            .map_err(|e| JsBridgeError::Execution {
                plugin: "<bootstrap>".into(),
                message: e.to_string(),
            })?;

        Ok(())
    }

    /// Validates, instantiates, and starts a universal `.plugin.js` addon inside Project Phoenix.
    pub fn load_and_start_plugin(
        &mut self,
        source: &str,
        filename: Option<&Path>,
    ) -> Result<AddonMeta, JsBridgeError> {
        let meta = AddonMeta::parse_from_source(source, filename)?;
        let report = analyze_js_plugin(source);

        if let RuntimeCompatibility::ElectronOnly { reasons } = report.compatibility {
            return Err(JsBridgeError::RequiresElectronRuntime {
                plugin: meta.name,
                reasons,
            });
        }

        let name_json = serde_json::to_string(&meta.name).unwrap_or_else(|_| "\"Plugin\"".into());
        let meta_json = serde_json::to_string(&meta).unwrap_or_else(|_| "{}".into());

        let wrapper = format!(
            r#"(function() {{
    const module = {{ exports: {{}} }};
    const exports = module.exports;
    {source}
    const Exported = module.exports?.default ?? module.exports;
    const meta = {meta_json};
    const instance = typeof Exported === "function" ? new Exported(meta) : Exported;
    globalThis.__rd_instances[{name_json}] = instance;
    if (instance && typeof instance.load === "function") instance.load();
    if (instance && typeof instance.start === "function") instance.start();
}})();"#
        );

        self.context
            .eval(Source::from_bytes(&wrapper))
            .map_err(|e| JsBridgeError::Execution {
                plugin: meta.name.clone(),
                message: e.to_string(),
            })?;

        self.loaded_plugins.insert(meta.name.clone(), meta.clone());
        Ok(meta)
    }

    /// Calls `stop()` on a running headless JS plugin and removes its active instance.
    pub fn stop_plugin(&mut self, plugin_name: &str) -> Result<(), JsBridgeError> {
        let name_json = serde_json::to_string(plugin_name).unwrap_or_else(|_| "\"\"".into());
        let script = format!(
            r#"(function() {{
    const inst = globalThis.__rd_instances[{name_json}];
    if (inst && typeof inst.stop === "function") inst.stop();
    delete globalThis.__rd_instances[{name_json}];
}})();"#
        );

        self.context
            .eval(Source::from_bytes(&script))
            .map_err(|e| JsBridgeError::Execution {
                plugin: plugin_name.to_string(),
                message: e.to_string(),
            })?;

        self.loaded_plugins.remove(plugin_name);
        Ok(())
    }

    pub fn store(&self) -> &Arc<JsonStore> {
        &self.store
    }
}

enum JsWorkerCmd {
    LoadAndStart {
        source: String,
        filename: Option<std::path::PathBuf>,
        reply: std::sync::mpsc::Sender<Result<AddonMeta, JsBridgeError>>,
    },
    Stop {
        plugin_name: String,
        reply: std::sync::mpsc::Sender<Result<(), JsBridgeError>>,
    },
    DrainToasts {
        reply: std::sync::mpsc::Sender<Vec<ToastNotification>>,
    },
}

/// Thread-safe (`Send + Sync`) handle owning a dedicated OS worker thread for Boa's thread-local GC heap.
#[derive(Clone)]
pub struct JsWorkerHandle {
    tx: Arc<Mutex<std::sync::mpsc::Sender<JsWorkerCmd>>>,
}

impl JsWorkerHandle {
    pub fn spawn(store: Arc<JsonStore>) -> Result<Self, JsBridgeError> {
        let (tx, rx) = std::sync::mpsc::channel::<JsWorkerCmd>();
        let (init_tx, init_rx) = std::sync::mpsc::channel::<Result<(), JsBridgeError>>();

        std::thread::Builder::new()
            .name("rd-boa-js-worker".into())
            .spawn(move || match HeadlessJsPluginHost::new(store) {
                Ok(mut host) => {
                    let _ = init_tx.send(Ok(()));
                    while let Ok(cmd) = rx.recv() {
                        match cmd {
                            JsWorkerCmd::LoadAndStart {
                                source,
                                filename,
                                reply,
                            } => {
                                let _ = reply
                                    .send(host.load_and_start_plugin(&source, filename.as_deref()));
                            }
                            JsWorkerCmd::Stop { plugin_name, reply } => {
                                let _ = reply.send(host.stop_plugin(&plugin_name));
                            }
                            JsWorkerCmd::DrainToasts { reply } => {
                                let _ = reply.send(host.drain_toasts());
                            }
                        }
                    }
                }
                Err(err) => {
                    let _ = init_tx.send(Err(err));
                }
            })
            .map_err(|e| JsBridgeError::Execution {
                plugin: "<worker-spawn>".into(),
                message: e.to_string(),
            })?;

        init_rx.recv().map_err(|e| JsBridgeError::Execution {
            plugin: "<worker-init>".into(),
            message: e.to_string(),
        })??;

        Ok(Self {
            tx: Arc::new(Mutex::new(tx)),
        })
    }

    pub fn load_and_start_plugin(
        &self,
        source: &str,
        filename: Option<&Path>,
    ) -> Result<AddonMeta, JsBridgeError> {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        self.tx
            .lock()
            .send(JsWorkerCmd::LoadAndStart {
                source: source.to_string(),
                filename: filename.map(Path::to_path_buf),
                reply: reply_tx,
            })
            .map_err(|e| JsBridgeError::Execution {
                plugin: "<worker>".into(),
                message: e.to_string(),
            })?;
        reply_rx.recv().map_err(|e| JsBridgeError::Execution {
            plugin: "<worker>".into(),
            message: e.to_string(),
        })?
    }

    pub fn stop_plugin(&self, plugin_name: &str) -> Result<(), JsBridgeError> {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        self.tx
            .lock()
            .send(JsWorkerCmd::Stop {
                plugin_name: plugin_name.to_string(),
                reply: reply_tx,
            })
            .map_err(|e| JsBridgeError::Execution {
                plugin: plugin_name.to_string(),
                message: e.to_string(),
            })?;
        reply_rx.recv().map_err(|e| JsBridgeError::Execution {
            plugin: plugin_name.to_string(),
            message: e.to_string(),
        })?
    }

    pub fn drain_toasts(&self) -> Vec<ToastNotification> {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        if self
            .tx
            .lock()
            .send(JsWorkerCmd::DrainToasts { reply: reply_tx })
            .is_ok()
        {
            reply_rx.recv().unwrap_or_default()
        } else {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use rd_core::{DiscordChannel, RdPaths};
    use serde_json::json;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn executes_headless_bd_plugin_and_rejects_dom_webpack_plugin_cleanly() {
        let tmp = tempdir().unwrap();
        let paths = RdPaths::from_base_dir(tmp.path().to_path_buf(), DiscordChannel::Stable);
        paths.ensure_directories().unwrap();
        let store = Arc::new(JsonStore::new(paths));

        let mut host = HeadlessJsPluginHost::new(Arc::clone(&store)).expect("init boa host");

        let universal_js = r#"/**
 * @name SessionCounter
 * @author Xenoi
 * @version 1.0.0
 * @description Counts Discord Phoenix startups using BdApi.Data
 */
module.exports = class SessionCounter {
    constructor() {
        this.api = new BdApi("SessionCounter");
    }
    start() {
        const prev = this.api.Data.load("boots") || 0;
        this.api.Data.save("boots", prev + 1);
        this.api.UI.showToast("Boot #" + (prev + 1), { type: "success" });
    }
    stop() {
        this.api.Data.save("stoppedCleanly", true);
    }
};"#;

        let meta = host
            .load_and_start_plugin(universal_js, None)
            .expect("start universal js plugin");
        assert_eq!(meta.name, "SessionCounter");
        assert_eq!(
            store.load_plugin_data("SessionCounter", "boots"),
            Some(json!(1))
        );

        let toasts = host.drain_toasts();
        assert_eq!(toasts.len(), 1);
        assert_eq!(toasts[0].message, "Boot #1");
        assert_eq!(toasts[0].kind, "success");

        host.stop_plugin("SessionCounter").expect("stop plugin");
        assert_eq!(
            store.load_plugin_data("SessionCounter", "stoppedCleanly"),
            Some(json!(true))
        );

        // Verify Webpack/DOM plugin is cleanly rejected with diagnostics instead of crashing
        let webpack_js = r#"/**
 * @name LegacyDomPlugin
 * @version 1.0.0
 */
module.exports = class LegacyDomPlugin {
    start() {
        const m = BdApi.Webpack.getByKeys("sendMessage");
        document.querySelector(".app");
    }
};"#;

        let err = host.load_and_start_plugin(webpack_js, None).unwrap_err();
        assert!(matches!(err, JsBridgeError::RequiresElectronRuntime { .. }));
    }
}
