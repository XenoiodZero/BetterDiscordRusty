use std::path::{Path, PathBuf};

use chrono::Utc;
use rd_core::{DataDirMode, RdPaths, SafeModeGuard};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::detector::{DetectedRuntime, DiscordInstall};

#[derive(Debug, Error)]
pub enum InjectError {
    #[error("Filesystem error during injection: {0}")]
    Io(#[from] std::io::Error),
    #[error("Data path initialization failed: {0}")]
    Paths(#[from] rd_core::PathError),
    #[error("JSON serialization failed: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Expected Discord ASAR archive missing at `{0}`")]
    MissingAsar(PathBuf),
}

/// Optional paths to compiled RustyDiscord runtime artifacts to deploy during installation.
#[derive(Debug, Clone, Default)]
pub struct PayloadArtifacts {
    /// Directory or `.node` module for Electron (`rd-electron-napi` + `bd-compat-shim`).
    pub electron_payload_dir: Option<PathBuf>,
    /// Compiled dynamic library proxy (`rd_phoenix_loader.dll` / `.dylib` / `.so`) for Project Phoenix.
    pub phoenix_loader_library: Option<PathBuf>,
    /// Data directory mode (`SharedBetterDiscord` default vs `IsolatedRustyDiscord`).
    pub data_mode: DataDirMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PhoenixInjectionManifest {
    pub generator: String,
    pub version: String,
    pub injected_at_utc: String,
    pub channel: String,
    pub data_dir: PathBuf,
    pub proxy_library: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InjectionOutcome {
    pub channel: String,
    pub runtime_badge: String,
    pub target_dir: PathBuf,
    pub data_dir: PathBuf,
    pub summary: String,
}

/// Injects RustyDiscord into either a **Project Phoenix (Rust + GPUI)** or **Electron (`app.asar`)** Discord installation.
pub fn install_into_discord(
    install: &DiscordInstall,
    artifacts: &PayloadArtifacts,
) -> Result<InjectionOutcome, InjectError> {
    let rd_paths = RdPaths::resolve(artifacts.data_mode, install.channel)?;
    rd_paths.ensure_directories()?;

    // Clear any stale Safe Mode lock before fresh install
    let _ = SafeModeGuard::new(rd_paths.engine_state_file.clone()).reset_safe_mode();

    match &install.runtime {
        DetectedRuntime::Electron { resources_dir, .. } => {
            inject_electron_target(install, resources_dir, &rd_paths, artifacts)
        }
        DetectedRuntime::PhoenixNative {
            executable_path, ..
        } => inject_phoenix_target(install, executable_path, &rd_paths, artifacts),
    }
}

fn inject_electron_target(
    install: &DiscordInstall,
    resources_dir: &Path,
    rd_paths: &RdPaths,
    artifacts: &PayloadArtifacts,
) -> Result<InjectionOutcome, InjectError> {
    let vanilla_asar = resources_dir.join("app.asar");
    let renamed_asar = resources_dir.join("betterdiscord.app.asar");

    if !renamed_asar.exists() {
        if !vanilla_asar.exists() {
            return Err(InjectError::MissingAsar(vanilla_asar));
        }
        std::fs::rename(&vanilla_asar, &renamed_asar)?;
    }

    let app_shim_dir = resources_dir.join("app");
    std::fs::create_dir_all(&app_shim_dir)?;

    let payload_entry = artifacts
        .electron_payload_dir
        .clone()
        .unwrap_or_else(|| rd_paths.base_dir.join("runtime").join("electron-entry.js"));

    if let Some(parent) = payload_entry.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if !payload_entry.exists() {
        // Write self-contained bootstrap loader if custom bundle path wasn't pre-staged yet
        std::fs::write(
            &payload_entry,
            generate_default_electron_runtime_loader(rd_paths),
        )?;
    }

    let payload_escaped = serde_json::to_string(&payload_entry.to_string_lossy().as_ref())?;
    let bd_data_escaped = serde_json::to_string(&rd_paths.base_dir.to_string_lossy().as_ref())?;

    let index_js = format!(
        r#"// __rustydiscord_inject_meta__
process.env.BETTERDISCORD_DATA_PATH = process.env.BETTERDISCORD_DATA_PATH || {bd_data_escaped};
process.env.RUSTYDISCORD_DATA_PATH = {bd_data_escaped};
if (!process.argv.includes("--vanilla")) {{
    try {{
        require({payload_escaped});
    }} catch (err) {{
        console.error("[RustyDiscord] Failed to initialize Electron payload (continuing safely):", err);
    }}
}}
module.exports = require("../betterdiscord.app.asar");
"#
    );

    std::fs::write(app_shim_dir.join("index.js"), index_js)?;
    std::fs::write(
        app_shim_dir.join("package.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "name": "discord",
            "main": "./index.js"
        }))?,
    )?;

    Ok(InjectionOutcome {
        channel: install.channel.display_name().to_string(),
        runtime_badge: install.runtime.badge_label().to_string(),
        target_dir: app_shim_dir,
        data_dir: rd_paths.base_dir.clone(),
        summary: format!(
            "Injected RustyDiscord Electron bootstrap into {} (v{})",
            install.channel.display_name(),
            install.version
        ),
    })
}

fn inject_phoenix_target(
    install: &DiscordInstall,
    executable_path: &Path,
    rd_paths: &RdPaths,
    artifacts: &PayloadArtifacts,
) -> Result<InjectionOutcome, InjectError> {
    let exe_dir = executable_path.parent().unwrap_or(&install.app_dir);

    let proxy_dest = if cfg!(windows) {
        // Clean up older `version.dll` proxy if present (`rustc` sets `/DEPENDENTLOADFLAG:0x800` on Phoenix `Discord.exe`).
        let legacy_ver_dll = exe_dir.join("version.dll");
        if legacy_ver_dll.is_file() {
            let _ = std::fs::remove_file(&legacy_ver_dll);
        }

        let media_dll = exe_dir.join("discord_media_core.dll");
        let backup_media_dll = exe_dir.join("betterdiscord.discord_media_core.dll");
        if media_dll.is_file() || backup_media_dll.is_file() {
            if !backup_media_dll.exists() {
                std::fs::rename(&media_dll, &backup_media_dll)?;
            }
            media_dll
        } else {
            // Fallback for mock test layouts without `discord_media_core.dll`
            legacy_ver_dll
        }
    } else if cfg!(target_os = "macos") {
        exe_dir.join("librustydiscord_phoenix.dylib")
    } else {
        exe_dir.join("librustydiscord_phoenix.so")
    };

    if let Some(ref compiled_lib) = artifacts.phoenix_loader_library {
        if compiled_lib.is_file() {
            std::fs::copy(compiled_lib, &proxy_dest)?;
        }
    } else if let Some(staged) = find_locally_built_phoenix_loader() {
        std::fs::copy(staged, &proxy_dest)?;
    }

    // On Unix/macOS where DLL search-order proxying does not apply, emit a preload launcher script
    #[cfg(not(windows))]
    {
        let launcher_path = exe_dir.join("launch-rustydiscord.sh");
        let preload_var = if cfg!(target_os = "macos") {
            "DYLD_INSERT_LIBRARIES"
        } else {
            "LD_PRELOAD"
        };
        let script = format!(
            "#!/usr/bin/env sh\nexport RUSTYDISCORD_DATA_PATH=\"{}\"\nexport {}=\"{}\"\nexec \"{}\" \"$@\"\n",
            rd_paths.base_dir.display(),
            preload_var,
            proxy_dest.display(),
            executable_path.display()
        );
        std::fs::write(&launcher_path, script)?;
    }

    let manifest = PhoenixInjectionManifest {
        generator: "RustyDiscord".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        injected_at_utc: Utc::now().to_rfc3339(),
        channel: install.channel.as_slug().to_string(),
        data_dir: rd_paths.base_dir.clone(),
        proxy_library: proxy_dest.clone(),
    };

    std::fs::write(
        install.app_dir.join("rustydiscord-phoenix.manifest.json"),
        serde_json::to_string_pretty(&manifest)?,
    )?;

    Ok(InjectionOutcome {
        channel: install.channel.display_name().to_string(),
        runtime_badge: install.runtime.badge_label().to_string(),
        target_dir: install.app_dir.clone(),
        data_dir: rd_paths.base_dir.clone(),
        summary: format!(
            "Configured RustyDiscord Native Project Phoenix hook for {} (v{})",
            install.channel.display_name(),
            install.version
        ),
    })
}

/// Cleanly removes RustyDiscord (or legacy BetterDiscord ASAR rename) and restores vanilla Discord execution.
pub fn uninstall_from_discord(install: &DiscordInstall) -> Result<String, InjectError> {
    match &install.runtime {
        DetectedRuntime::Electron { resources_dir, .. } => {
            let app_shim_dir = resources_dir.join("app");
            if app_shim_dir.is_dir() {
                std::fs::remove_dir_all(&app_shim_dir)?;
            }
            let renamed_asar = resources_dir.join("betterdiscord.app.asar");
            let vanilla_asar = resources_dir.join("app.asar");
            if renamed_asar.exists() && !vanilla_asar.exists() {
                std::fs::rename(&renamed_asar, &vanilla_asar)?;
            }
            Ok(format!(
                "Restored vanilla Electron app.asar for {}",
                install.channel.display_name()
            ))
        }
        DetectedRuntime::PhoenixNative {
            executable_path, ..
        } => {
            let exe_dir = executable_path.parent().unwrap_or(&install.app_dir);
            let backup_media_dll = exe_dir.join("betterdiscord.discord_media_core.dll");
            let media_dll = exe_dir.join("discord_media_core.dll");
            if backup_media_dll.is_file() {
                if media_dll.is_file() {
                    std::fs::remove_file(&media_dll)?;
                }
                std::fs::rename(&backup_media_dll, &media_dll)?;
            }

            for candidate in [
                exe_dir.join("version.dll"),
                exe_dir.join("librustydiscord_phoenix.dylib"),
                exe_dir.join("librustydiscord_phoenix.so"),
                exe_dir.join("launch-rustydiscord.sh"),
                install.app_dir.join("rustydiscord-phoenix.manifest.json"),
            ] {
                if candidate.is_file() {
                    let _ = std::fs::remove_file(candidate);
                }
            }
            Ok(format!(
                "Removed RustyDiscord native Phoenix loader from {}",
                install.channel.display_name()
            ))
        }
    }
}

/// Repairs an installation: clears Safe Mode locks, removes stale shims, and re-applies fresh hooks.
pub fn repair_discord_install(
    install: &DiscordInstall,
    artifacts: &PayloadArtifacts,
) -> Result<InjectionOutcome, InjectError> {
    let _ = uninstall_from_discord(install);
    install_into_discord(install, artifacts)
}

fn find_locally_built_phoenix_loader() -> Option<PathBuf> {
    let lib_name = if cfg!(windows) {
        "rd_phoenix_loader.dll"
    } else if cfg!(target_os = "macos") {
        "librd_phoenix_loader.dylib"
    } else {
        "librd_phoenix_loader.so"
    };

    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let candidate = dir.join(lib_name);
    candidate.is_file().then_some(candidate)
}

fn generate_default_electron_runtime_loader(rd_paths: &RdPaths) -> String {
    let base = rd_paths.base_dir.to_string_lossy().replace('\\', "/");
    format!(
        r#"// RustyDiscord Electron Main-Process Bootstrap
const path = require("path");
const electron = require("electron");
const {{ app }} = electron;

const asarPath = path.join(app.getAppPath(), "..", "betterdiscord.app.asar");
try {{
    const nativeAddonPath = path.join("{base}", "runtime", "rd_electron_napi.node");
    if (require("fs").existsSync(nativeAddonPath)) {{
        const rdNative = require(nativeAddonPath);
        if (typeof rdNative.initializeMainProcess === "function") {{
            rdNative.initializeMainProcess("{base}");
        }}
    }}
}} catch (e) {{
    console.error("[RustyDiscord] Native N-API addon load warning:", e);
}}

if (!app.isReady()) {{
    app.setAppPath(asarPath);
    try {{
        const pkg = require(path.join(asarPath, "package.json"));
        const name = pkg.productName || pkg.name;
        if (name) app.setName(String(name).trim());
        if (require.main) {{
            require.main.filename = path.resolve(asarPath, pkg.main);
        }}
    }} catch (_) {{}}
}}
"#
    )
}
