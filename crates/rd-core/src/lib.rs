//! Core RustyDiscord addon lifecycle manager, SettingsStore, `BdApi.Data` JsonStore, and watcher.

pub mod addon_manager;
pub mod net;
pub mod paths;
pub mod store;

#[cfg(not(target_arch = "wasm32"))]
pub use addon_manager::watcher::{AddonHotReloader, AddonWatchNotification};
pub use addon_manager::{AddonError, AddonKind, AddonManager, RegisteredAddon};
#[cfg(not(target_arch = "wasm32"))]
pub use net::execute_net_fetch;
pub use net::{is_url_permitted, NetError, NetFetchRequest, NetFetchResponse};
pub use paths::{DataDirMode, DiscordChannel, PathError, RdPaths};
pub use store::{
    write_json_atomic, EngineState, JsonStore, PluginRecacheDiff, SafeModeGuard, StoreError,
    StoreFile,
};

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn json_store_addon_manager_and_safe_mode_guard_work_end_to_end() {
        let dir = tempdir().expect("tempdir");
        let paths = RdPaths::from_base_dir(dir.path().to_path_buf(), DiscordChannel::Stable);
        paths.ensure_directories().expect("ensure dirs");

        // Verify SafeModeGuard crash detection
        let guard = SafeModeGuard::new(paths.engine_state_file.clone());
        assert!(!guard.begin_boot().expect("first boot normal"));
        // Simulate crash before mark_boot_healthy(): next boot must trigger Safe Mode!
        assert!(guard.begin_boot().expect("second boot enters safe mode"));
        guard
            .mark_boot_healthy()
            .expect("healthy boot resets counter");
        assert!(!guard.begin_boot().expect("third boot normal again"));
        guard.mark_boot_healthy().expect("healthy");

        // Write a duplicate-named theme and a JS plugin
        std::fs::write(
            paths.themes_dir.join("Neon (1).theme.css"),
            r#"/**
 * @name NeonPulse
 * @author Xenoi
 * @version 1.0.0
 * @description Vibrant neon theme
 */
:root { --brand-experiment: #ff007f; --background-primary: #0b0c10; }
"#,
        )
        .unwrap();

        std::fs::write(
            paths.plugins_dir.join("QuickNote.plugin.js"),
            r#"/**
 * @name QuickNote
 * @author Xenoi
 * @version 0.2.0
 * @description Headless note plugin
 */
module.exports = class QuickNote { start() {} stop() {} };
"#,
        )
        .unwrap();

        let store = Arc::new(JsonStore::new(paths.clone()));
        store
            .save_plugin_data("QuickNote", "note", json!("Hello Rust!"))
            .unwrap();
        assert_eq!(
            store.load_plugin_data("QuickNote", "note"),
            Some(json!("Hello Rust!"))
        );

        let manager = AddonManager::new(store);
        manager.discover_all().expect("discover addons");

        // Verify duplicate `Neon (1).theme.css` was normalized to `Neon.theme.css`
        assert!(paths.themes_dir.join("Neon.theme.css").exists());

        let plugins = manager.list_plugins();
        assert_eq!(plugins.len(), 1);
        assert!(plugins[0].is_phoenix_compatible());

        manager
            .set_theme_enabled("NeonPulse", true)
            .expect("enable theme");
        let palette = manager.merged_phoenix_palette(false);
        assert!(palette.brand_accent.is_some());
        assert!(palette.background_primary.is_some());
    }
}
