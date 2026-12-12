//! Node-API (`napi-rs`) native addon replacing BetterDiscord's Electron `main` and `preload` backend duties.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use napi::bindgen_prelude::*;
use napi_derive::napi;
use rd_core::{
    execute_net_fetch, AddonManager, DataDirMode, DiscordChannel, JsonStore, NetFetchRequest,
    RdPaths, SafeModeGuard, StoreFile,
};
use serde_json::{json, Value};

/// Trusted first-party Discord origins permitted to access the preload bridge
/// (exact security gate from upstream `src/electron/preload/index.ts`).
pub const TRUSTED_DISCORD_HOSTS: &[&str] = &[
    "discord.com",
    "discordapp.com",
    "canary.discord.com",
    "ptb.discord.com",
];

struct ElectronNativeContext {
    paths: RdPaths,
    store: Arc<JsonStore>,
    addons: Arc<AddonManager>,
    safe_mode_active: bool,
}

static CONTEXT: OnceLock<ElectronNativeContext> = OnceLock::new();

fn require_context() -> Result<&'static ElectronNativeContext> {
    CONTEXT.get().ok_or_else(|| {
        Error::from_reason(
            "RustyDiscord native Electron context not initialized; call initializeMainProcess() first",
        )
    })
}

fn parse_store_file(name: &str) -> Result<StoreFile> {
    match name {
        "settings" => Ok(StoreFile::Settings),
        "plugins" => Ok(StoreFile::Plugins),
        "themes" => Ok(StoreFile::Themes),
        "misc" => Ok(StoreFile::Misc),
        "addon-store" => Ok(StoreFile::AddonStore),
        other => Err(Error::from_reason(format!(
            "Unknown BetterDiscord store file `{other}`"
        ))),
    }
}

/// Initializes RustyDiscord's native Rust backend inside Discord's Electron main process.
#[napi]
pub fn initialize_main_process(
    base_dir: Option<String>,
    channel_slug: Option<String>,
) -> Result<Value> {
    if let Some(existing) = CONTEXT.get() {
        return Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "safeMode": existing.safe_mode_active,
            "paths": existing.paths,
            "ipcEvents": ipc_event_constants(),
        }));
    }

    let channel: DiscordChannel = channel_slug
        .as_deref()
        .unwrap_or("stable")
        .parse()
        .unwrap_or(DiscordChannel::Stable);

    let paths = match base_dir {
        Some(dir) if !dir.trim().is_empty() => RdPaths::from_base_dir(PathBuf::from(dir), channel),
        _ => RdPaths::resolve(DataDirMode::SharedBetterDiscord, channel)
            .map_err(|e| Error::from_reason(e.to_string()))?,
    };

    paths
        .ensure_directories()
        .map_err(|e| Error::from_reason(e.to_string()))?;

    let guard = SafeModeGuard::new(paths.engine_state_file.clone());
    let safe_mode_active = guard
        .begin_boot()
        .map_err(|e| Error::from_reason(e.to_string()))?;

    let store = Arc::new(JsonStore::new(paths.clone()));
    let addons = Arc::new(AddonManager::new(Arc::clone(&store)));

    if !safe_mode_active {
        addons
            .discover_all()
            .map_err(|e| Error::from_reason(e.to_string()))?;
    }

    let ctx = ElectronNativeContext {
        paths: paths.clone(),
        store,
        addons,
        safe_mode_active,
    };

    let _ = CONTEXT.set(ctx);

    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "safeMode": safe_mode_active,
        "paths": paths,
        "ipcEvents": ipc_event_constants(),
    }))
}

/// Marks the current Discord Electron boot as healthy, resetting the Safe Mode crash sentinel.
#[napi]
pub fn mark_renderer_healthy() -> Result<bool> {
    let ctx = require_context()?;
    SafeModeGuard::new(ctx.paths.engine_state_file.clone())
        .mark_boot_healthy()
        .map_err(|e| Error::from_reason(e.to_string()))?;
    Ok(true)
}

/// Validates whether a renderer `location` (`protocol`, `hostname`) is a first-party Discord HTTPS origin.
#[napi]
pub fn is_trusted_discord_origin(protocol: String, hostname: String) -> bool {
    if protocol != "https:" {
        return false;
    }
    let host = hostname.trim().to_ascii_lowercase();
    TRUSTED_DISCORD_HOSTS
        .iter()
        .any(|trusted| host == *trusted || host.ends_with(&format!(".{trusted}")))
}

/// Returns all discovered plugins (`.plugin.js` and `.plugin.wasm`) with metadata & enabled states.
#[napi]
pub fn list_plugins_json() -> Result<Value> {
    let ctx = require_context()?;
    serde_json::to_value(ctx.addons.list_plugins()).map_err(|e| Error::from_reason(e.to_string()))
}

/// Returns all discovered themes (`.theme.css`) with metadata, compiled CSS & enabled states.
#[napi]
pub fn list_themes_json() -> Result<Value> {
    let ctx = require_context()?;
    serde_json::to_value(ctx.addons.list_themes()).map_err(|e| Error::from_reason(e.to_string()))
}

#[napi]
pub fn set_plugin_enabled(id_or_name: String, enabled: bool) -> Result<Value> {
    let ctx = require_context()?;
    let updated = ctx
        .addons
        .set_plugin_enabled(&id_or_name, enabled)
        .map_err(|e| Error::from_reason(e.to_string()))?;
    serde_json::to_value(updated).map_err(|e| Error::from_reason(e.to_string()))
}

#[napi]
pub fn set_theme_enabled(id_or_name: String, enabled: bool) -> Result<Value> {
    let ctx = require_context()?;
    let updated = ctx
        .addons
        .set_theme_enabled(&id_or_name, enabled)
        .map_err(|e| Error::from_reason(e.to_string()))?;
    serde_json::to_value(updated).map_err(|e| Error::from_reason(e.to_string()))
}

#[napi]
pub fn get_merged_stylesheet(include_custom_css: bool) -> Result<String> {
    let ctx = require_context()?;
    Ok(ctx.addons.merged_electron_stylesheet(include_custom_css))
}

#[napi]
pub fn update_custom_css(css: String) -> Result<Value> {
    let ctx = require_context()?;
    let compiled = ctx
        .addons
        .update_custom_css(&css)
        .map_err(|e| Error::from_reason(e.to_string()))?;
    serde_json::to_value(compiled).map_err(|e| Error::from_reason(e.to_string()))
}

/// `BdApi.Data.load(pluginName, key)` backed by native atomic Rust `JsonStore`.
#[napi]
pub fn data_load(plugin_name: String, key: String) -> Result<Value> {
    let ctx = require_context()?;
    Ok(ctx
        .store
        .load_plugin_data(&plugin_name, &key)
        .unwrap_or(Value::Null))
}

/// `BdApi.Data.save(pluginName, key, value)` backed by native atomic Rust `JsonStore`.
#[napi]
pub fn data_save(plugin_name: String, key: String, value: Value) -> Result<bool> {
    let ctx = require_context()?;
    ctx.store
        .save_plugin_data(&plugin_name, key, value)
        .map_err(|e| Error::from_reason(e.to_string()))?;
    Ok(true)
}

/// `BdApi.Data.delete(pluginName, key)` backed by native atomic Rust `JsonStore`.
#[napi]
pub fn data_delete(plugin_name: String, key: String) -> Result<bool> {
    let ctx = require_context()?;
    ctx.store
        .delete_plugin_data(&plugin_name, &key)
        .map_err(|e| Error::from_reason(e.to_string()))?;
    Ok(true)
}

/// `BdApi.Data.recache(pluginName)` returning `{ changed, deleted }`.
#[napi]
pub fn data_recache(plugin_name: String) -> Result<Value> {
    let ctx = require_context()?;
    let diff = ctx.store.recache_plugin_data(&plugin_name);
    Ok(json!({
        "changed": diff.changed,
        "deleted": diff.deleted,
    }))
}

#[napi]
pub fn settings_get(file: String, key: Option<String>) -> Result<Value> {
    let ctx = require_context()?;
    let sf = parse_store_file(&file)?;
    match key {
        Some(k) => Ok(ctx.store.get(sf, &k).unwrap_or(Value::Null)),
        None => Ok(Value::Object(ctx.store.get_all(sf))),
    }
}

#[napi]
pub fn settings_set(file: String, key: String, value: Value) -> Result<bool> {
    let ctx = require_context()?;
    let sf = parse_store_file(&file)?;
    ctx.store
        .set(sf, key, value)
        .map_err(|e| Error::from_reason(e.to_string()))?;
    Ok(true)
}

/// `BdApi.Net.fetch` — CORS-bypassing HTTP request executed in native Rust.
#[napi]
pub fn net_fetch(request_json: Value) -> Result<Value> {
    let req: NetFetchRequest =
        serde_json::from_value(request_json).map_err(|e| Error::from_reason(e.to_string()))?;
    let resp = execute_net_fetch(&req, None).map_err(|e| Error::from_reason(e.to_string()))?;
    serde_json::to_value(resp).map_err(|e| Error::from_reason(e.to_string()))
}

/// Exact IPC channel constants matching upstream BetterDiscord `src/common/constants/ipcevents.ts`.
#[napi]
pub fn ipc_event_constants() -> Value {
    json!({
        "MINIMIZE": "bd-window-minimize",
        "MAXIMIZE": "bd-window-maximize",
        "RELAUNCH": "bd-relaunch-app",
        "GET_PATH": "bd-get-path",
        "RUN_SCRIPT": "bd-run-script",
        "NAVIGATE": "bd-did-navigate-in-page",
        "OPEN_DEVTOOLS": "bd-open-devtools",
        "CLOSE_DEVTOOLS": "bd-close-devtools",
        "TOGGLE_DEVTOOLS": "bd-toggle-devtools",
        "OPEN_WINDOW": "bd-open-window",
        "INSPECT_ELEMENT": "bd-inspect-element",
        "MINIMUM_SIZE": "bd-minimum-size",
        "WINDOW_SIZE": "bd-window-size",
        "DEVTOOLS_WARNING": "bd-remove-devtools-message",
        "OPEN_DIALOG": "bd-open-dialog",
        "REGISTER_PRELOAD": "bd-register-preload",
        "OPEN_PATH": "bd-open-path",
        "HANDLE_PROTOCOL": "bd-handle-protocol",
        "EDITOR_OPEN": "bd-editor-open",
        "EDITOR_SHOULD_SHOW_WARNING": "bd-editor-show-warning",
        "EDITOR_SETTINGS_GET": "bd-editor-settings-get",
        "EDITOR_SETTINGS_UPDATE": "bd-editor-settings-update",
        "SET_ALLOW_PRELOAD_OVERRIDE": "bd-set-allow-preload-override",
        "GET_ALLOW_PRELOAD_OVERRIDE": "bd-get-allow-preload-override",
        "RUN_RENDERER": "bd-run-renderer",
        "OPEN_DEVTOOLS_SOURCE": "bd-open-devtools-source",
        "SET_VIBRANCY": "bd-set-vibrancy",
        "SET_BACKGROUND_MATERIAL": "bd-set-background-material"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_trusted_first_party_discord_origins() {
        assert!(is_trusted_discord_origin(
            "https:".into(),
            "discord.com".into()
        ));
        assert!(is_trusted_discord_origin(
            "https:".into(),
            "canary.discord.com".into()
        ));
        assert!(is_trusted_discord_origin(
            "https:".into(),
            "ptb.discordapp.com".into()
        ));
        assert!(!is_trusted_discord_origin(
            "http:".into(),
            "discord.com".into()
        ));
        assert!(!is_trusted_discord_origin(
            "https:".into(),
            "evil-discord.com".into()
        ));
    }
}
