//! Cross-platform Discord channel discovery, Phoenix vs. Electron detector, injector, and updater watcher.

pub mod detector;
pub mod injector;
pub mod scaffolder;
pub mod watcher;

pub use detector::{
    discover_discord_installations, fingerprint_native_binary, inspect_discord_root,
    list_imported_libraries, DetectError, DetectedRuntime, DiscordInstall, InjectionState,
};
pub use injector::{
    install_into_discord, repair_discord_install, uninstall_from_discord, InjectError,
    InjectionOutcome, PayloadArtifacts, PhoenixInjectionManifest,
};
pub use scaffolder::{scaffold_rust_wasm_plugin, ScaffoldError};
pub use watcher::UpdaterPersistenceMonitor;

#[cfg(test)]
mod tests {
    use rd_core::{DataDirMode, DiscordChannel};
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn detects_and_injects_both_electron_and_project_phoenix_layouts() {
        let tmp = tempdir().unwrap();
        let bd_data = tmp.path().join("bd_data");
        std::env::set_var("RUSTYDISCORD_DATA_PATH", &bd_data);

        // 1. Mock Discord Electron installation (`app-1.0.9175/resources/app.asar`)
        let electron_root = tmp.path().join("DiscordElectron");
        let electron_res = electron_root.join("app-1.0.9175").join("resources");
        std::fs::create_dir_all(&electron_res).unwrap();
        std::fs::write(electron_res.join("app.asar"), b"mock-asar-payload").unwrap();

        let electron_install = inspect_discord_root(DiscordChannel::Stable, &electron_root)
            .unwrap()
            .expect("detected electron install");
        assert!(!electron_install.runtime.is_phoenix());
        assert_eq!(electron_install.state, InjectionState::Clean);

        let artifacts = PayloadArtifacts {
            data_mode: DataDirMode::SharedBetterDiscord,
            ..Default::default()
        };
        install_into_discord(&electron_install, &artifacts).expect("inject electron");

        let after_electron = inspect_discord_root(DiscordChannel::Stable, &electron_root)
            .unwrap()
            .unwrap();
        assert_eq!(after_electron.state, InjectionState::InjectedRustyDiscord);
        assert!(electron_res.join("betterdiscord.app.asar").is_file());
        assert!(electron_res.join("app").join("index.js").is_file());

        uninstall_from_discord(&after_electron).expect("uninstall electron");
        assert!(electron_res.join("app.asar").is_file());
        assert!(!electron_res.join("app").exists());

        // 2. Mock Discord Project Phoenix native Rust + GPUI installation (`app-2.0.100/DiscordCanary.exe`)
        let phoenix_root = tmp.path().join("DiscordCanary");
        let phoenix_app = phoenix_root.join("app-2.0.100");
        std::fs::create_dir_all(&phoenix_app).unwrap();
        std::fs::write(
            phoenix_app.join("DiscordCanary.exe"),
            b"MZ\x90\x00native-rust-gpui-ProjectPhoenix-binary",
        )
        .unwrap();

        let phoenix_install = inspect_discord_root(DiscordChannel::Canary, &phoenix_root)
            .unwrap()
            .expect("detected phoenix install");
        assert!(phoenix_install.runtime.is_phoenix());
        if let DetectedRuntime::PhoenixNative {
            detected_gpui_symbols,
            ..
        } = phoenix_install.runtime
        {
            assert!(detected_gpui_symbols);
        }

        install_into_discord(&phoenix_install, &artifacts).expect("inject phoenix");
        let after_phoenix = inspect_discord_root(DiscordChannel::Canary, &phoenix_root)
            .unwrap()
            .unwrap();
        assert_eq!(after_phoenix.state, InjectionState::InjectedRustyDiscord);

        uninstall_from_discord(&after_phoenix).expect("uninstall phoenix");
        let clean_phoenix = inspect_discord_root(DiscordChannel::Canary, &phoenix_root)
            .unwrap()
            .unwrap();
        assert_eq!(clean_phoenix.state, InjectionState::Clean);

        // 3. Test Rust/Wasm plugin project scaffolding
        let scaffold_dir =
            scaffold_rust_wasm_plugin(tmp.path(), "SuperPingCounter", "Xenoi").expect("scaffold");
        assert!(scaffold_dir.join("Cargo.toml").is_file());
        assert!(scaffold_dir.join("src").join("lib.rs").is_file());

        // 4. Test real-world coexistence of `app-1.0.9273` (Electron) + `phoenix-2.0.101321` (Phoenix)
        //    with `launcher_settings.toml` (`distribution = "phoenix"`) and `install-state/phoenix.toml`
        let dual_root = tmp.path().join("DiscordDual");
        let old_electron = dual_root.join("app-1.0.9273").join("resources");
        std::fs::create_dir_all(&old_electron).unwrap();
        std::fs::write(old_electron.join("betterdiscord.app.asar"), b"legacy-bd").unwrap();

        let phoenix_dir = dual_root.join("phoenix-2.0.101321");
        std::fs::create_dir_all(&phoenix_dir).unwrap();
        std::fs::write(phoenix_dir.join("Discord.exe"), b"MZ\x90\x00phoenix-gpui").unwrap();
        std::fs::write(
            phoenix_dir.join("discord-packaging.json"),
            r#"{"channel":"stable","platform":"win","runtime_executable":"Discord.exe","version":2}"#,
        )
        .unwrap();
        std::fs::create_dir_all(dual_root.join("install-state")).unwrap();
        std::fs::write(
            dual_root.join("launcher_settings.toml"),
            "distribution = \"phoenix\"\n",
        )
        .unwrap();
        std::fs::write(
            dual_root.join("install-state").join("phoenix.toml"),
            "next = \"2.0.101321\"\n",
        )
        .unwrap();
        std::fs::write(
            dual_root.join("install-state").join("app.toml"),
            "next = \"1.0.9273\"\n",
        )
        .unwrap();

        let dual_detected = inspect_discord_root(DiscordChannel::Stable, &dual_root)
            .unwrap()
            .expect("detected active phoenix distribution");
        assert!(dual_detected.runtime.is_phoenix());
        assert_eq!(dual_detected.version, "2.0.101321");
        assert_eq!(dual_detected.app_dir, phoenix_dir);
    }
}
