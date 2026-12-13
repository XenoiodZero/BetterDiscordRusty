//! Cross-platform dynamic library proxy (`version.dll` on Windows, `DYLD_INSERT_LIBRARIES` on macOS,
//! `LD_PRELOAD` on Linux) bootstrapping RustyDiscord inside Discord's native **Project Phoenix (Rust + GPUI)** binary.

#[cfg(windows)]
pub mod win_version_proxy;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use rd_core::{AddonHotReloader, DataDirMode, DiscordChannel, JsonStore, RdPaths, SafeModeGuard};
use rd_phoenix_hook::PhoenixHookRuntime;
use serde::Deserialize;

struct ActivePhoenixSession {
    pub runtime: Arc<PhoenixHookRuntime>,
    pub _hot_reloader: Option<AddonHotReloader>,
    pub paths: RdPaths,
}

static PHOENIX_SESSION: OnceLock<ActivePhoenixSession> = OnceLock::new();

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalPhoenixManifest {
    channel: Option<String>,
    data_dir: Option<PathBuf>,
}

/// Returns whether the host process was launched with `--vanilla` or `RUSTYDISCORD_DISABLE=1`.
pub fn is_vanilla_bypass_requested() -> bool {
    if std::env::var("RUSTYDISCORD_DISABLE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        return true;
    }
    std::env::args().any(|arg| arg == "--vanilla")
}

/// Bootstraps RustyDiscord inside Project Phoenix using optional `rustydiscord-phoenix.manifest.json`
/// adjacent to the executable, engaging `SafeModeGuard` crash protection automatically.
pub fn initialize_phoenix_loader(explicit_exe_dir: Option<&Path>) -> Result<bool, String> {
    if is_vanilla_bypass_requested() {
        return Ok(false);
    }
    if PHOENIX_SESSION.get().is_some() {
        return Ok(true);
    }

    let exe_dir = explicit_exe_dir
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf))
        })
        .unwrap_or_else(|| PathBuf::from("."));

    let manifest = std::fs::read_to_string(exe_dir.join("rustydiscord-phoenix.manifest.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<LocalPhoenixManifest>(&raw).ok());

    let channel: DiscordChannel = manifest
        .as_ref()
        .and_then(|m| m.channel.as_deref())
        .unwrap_or("stable")
        .parse()
        .unwrap_or(DiscordChannel::Stable);

    let paths = match manifest.and_then(|m| m.data_dir) {
        Some(dir) => RdPaths::from_base_dir(dir, channel),
        None => RdPaths::resolve(DataDirMode::SharedBetterDiscord, channel)
            .map_err(|e| e.to_string())?,
    };

    paths.ensure_directories().map_err(|e| e.to_string())?;

    let guard = SafeModeGuard::new(paths.engine_state_file.clone());
    let safe_mode = guard.begin_boot().map_err(|e| e.to_string())?;

    let store = Arc::new(JsonStore::new(paths.clone()));
    let runtime =
        Arc::new(PhoenixHookRuntime::initialize(store, safe_mode).map_err(|e| e.to_string())?);

    let hot_reloader = if !safe_mode {
        AddonHotReloader::start(Arc::clone(runtime.addons())).ok()
    } else {
        None
    };

    // Mark initialization healthy once runtime & hooks finish attaching without panic
    let _ = guard.mark_boot_healthy();

    // Write a concrete runtime attachment audit record to `<DataDir>/phoenix-loader.log`
    let plugin_count = runtime.addons().list_plugins().len();
    let theme_count = runtime.addons().list_themes().len();
    let log_line = format!(
        "[PID {}] RustyDiscord Phoenix Loader attached (channel={}, safe_mode={}, plugins={}, themes={})\n",
        std::process::id(),
        channel.as_slug(),
        safe_mode,
        plugin_count,
        theme_count,
    );
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.base_dir.join("phoenix-loader.log"))
        .and_then(|mut f| std::io::Write::write_all(&mut f, log_line.as_bytes()));

    let _ = PHOENIX_SESSION.set(ActivePhoenixSession {
        runtime,
        _hot_reloader: hot_reloader,
        paths,
    });

    Ok(!safe_mode)
}

pub fn active_phoenix_runtime() -> Option<Arc<PhoenixHookRuntime>> {
    PHOENIX_SESSION.get().map(|s| Arc::clone(&s.runtime))
}

pub fn active_phoenix_paths() -> Option<RdPaths> {
    PHOENIX_SESSION.get().map(|s| s.paths.clone())
}

/// Windows `DllMain` entry point spawning non-Loader-Lock background initialization when loaded as `version.dll`.
///
/// # Safety
/// Invoked directly by the Windows PE loader under OS `DllMain` calling conventions.
#[cfg(all(windows, not(test)))]
#[no_mangle]
pub unsafe extern "system" fn DllMain(
    _hinst_dll: windows_sys::Win32::Foundation::HMODULE,
    fdw_reason: u32,
    _lpv_reserved: *mut std::ffi::c_void,
) -> i32 {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if fdw_reason == DLL_PROCESS_ATTACH {
        // Spawn initialization outside OS Loader Lock so TLS, threads, and filesystem I/O are 100% deadlock-free.
        std::thread::spawn(|| {
            let _ = std::panic::catch_unwind(|| {
                let _ = initialize_phoenix_loader(None);
            });
        });
    }
    1
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[test]
    fn initializes_phoenix_loader_from_manifest_and_clears_safe_mode_sentinel() {
        let tmp = tempdir().unwrap();
        let data_dir = tmp.path().join("bd_shared");
        let exe_dir = tmp.path().join("app-2.0.0");
        std::fs::create_dir_all(&exe_dir).unwrap();

        let manifest = serde_json::json!({
            "channel": "canary",
            "dataDir": data_dir,
        });
        std::fs::write(
            exe_dir.join("rustydiscord-phoenix.manifest.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let normal_boot = initialize_phoenix_loader(Some(&exe_dir)).expect("loader init");
        assert!(normal_boot);

        // Verify SafeModeGuard marked boot healthy
        let state = SafeModeGuard::new(data_dir.join("rustydiscord.json")).load_state();
        assert!(!state.boot_in_progress);
        assert_eq!(state.consecutive_failed_boots, 0);

        #[cfg(windows)]
        unsafe {
            // Verify Win32 `version.dll` proxy forwards cleanly to genuine `System32\version.dll`!
            let mut handle = 0u32;
            let notepad: Vec<u16> = "C:\\Windows\\System32\\kernel32.dll\0"
                .encode_utf16()
                .collect();
            let size = win_version_proxy::GetFileVersionInfoSizeW(notepad.as_ptr(), &mut handle);
            assert!(
                size > 0,
                "expected real System32\\version.dll forwarding to return >0 bytes"
            );
        }
    }
}
