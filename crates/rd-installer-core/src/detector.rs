use std::path::{Path, PathBuf};

use memchr::memmem;
use object::{Object, ObjectSection};
use rd_core::DiscordChannel;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DetectError {
    #[error("Filesystem error scanning Discord installation: {0}")]
    Io(#[from] std::io::Error),
}

/// Binary runtime engine detected for a local Discord desktop installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "engine", rename_all = "snake_case")]
pub enum DetectedRuntime {
    /// Discord's native Rust + GPUI desktop client ("Project Phoenix").
    PhoenixNative {
        executable_path: PathBuf,
        architecture: String,
        detected_gpui_symbols: bool,
    },
    /// Discord's Electron desktop client (`resources/app.asar`).
    Electron {
        resources_dir: PathBuf,
        original_asar_path: PathBuf,
    },
}

impl DetectedRuntime {
    pub fn badge_label(&self) -> &'static str {
        match self {
            Self::PhoenixNative { .. } => "PHOENIX (RUST + GPUI)",
            Self::Electron { .. } => "ELECTRON (ASAR)",
        }
    }

    pub fn is_phoenix(&self) -> bool {
        matches!(self, Self::PhoenixNative { .. })
    }
}

/// Current modification status of a discovered Discord installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InjectionState {
    Clean,
    InjectedRustyDiscord,
    InjectedLegacyBetterDiscord,
}

impl InjectionState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Clean => "Not Injected",
            Self::InjectedRustyDiscord => "Injected (RustyDiscord)",
            Self::InjectedLegacyBetterDiscord => "Injected (Legacy BetterDiscord)",
        }
    }
}

/// Full metadata for a discovered Discord installation on the host system.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordInstall {
    pub channel: DiscordChannel,
    pub version: String,
    pub base_dir: PathBuf,
    pub app_dir: PathBuf,
    pub runtime: DetectedRuntime,
    pub state: InjectionState,
}

#[derive(Deserialize)]
struct MacInstallStateToml {
    next: String,
}

/// Discovers all installed Discord release channels (`Stable`, `PTB`, `Canary`, `Development`)
/// on the current OS and classifies each as either **Project Phoenix (Rust + GPUI)** or **Electron**.
pub fn discover_discord_installations() -> Vec<DiscordInstall> {
    let mut found = Vec::new();
    for channel in DiscordChannel::all() {
        for base in candidate_channel_roots(channel) {
            if let Ok(Some(install)) = inspect_discord_root(channel, &base) {
                if !found
                    .iter()
                    .any(|existing: &DiscordInstall| existing.app_dir == install.app_dir)
                {
                    found.push(install);
                }
            }
        }
    }
    found
}

/// Inspects a specific Discord installation root directory (used by OS auto-discovery and unit tests).
pub fn inspect_discord_root(
    channel: DiscordChannel,
    base_dir: &Path,
) -> Result<Option<DiscordInstall>, DetectError> {
    if !base_dir.exists() {
        return Ok(None);
    }

    // Check macOS new Rust updater `install-state/app.toml` if present
    let install_state_toml = base_dir.join("install-state").join("app.toml");
    if install_state_toml.is_file() {
        if let Ok(raw) = std::fs::read_to_string(&install_state_toml) {
            if let Ok(parsed) = toml::from_str::<MacInstallStateToml>(&raw) {
                let app_dir = base_dir
                    .join(format!("app-{}", parsed.next))
                    .join(format!("{}.app", channel.display_name()))
                    .join("Contents");
                if app_dir.is_dir() {
                    return classify_app_dir(channel, base_dir, &app_dir, parsed.next);
                }
            }
        }
    }

    // Check macOS `/Applications/Discord*.app/Contents`
    if base_dir.extension().and_then(|e| e.to_str()) == Some("app") {
        let contents = base_dir.join("Contents");
        if contents.is_dir() {
            return classify_app_dir(channel, base_dir, &contents, "system".to_string());
        }
    }

    // Check `app-<version>` directories managed by Discord's Windows/Linux updater
    let mut versioned_dirs: Vec<(Option<semver::Version>, String, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(base_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Some(ver_str) = name.strip_prefix("app-") {
            let parsed_ver = parse_loose_semver(ver_str);
            versioned_dirs.push((parsed_ver, ver_str.to_string(), path));
        }
    }

    if !versioned_dirs.is_empty() {
        versioned_dirs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let (_, ver_str, latest_app_dir) = versioned_dirs.pop().expect("non-empty");
        return classify_app_dir(channel, base_dir, &latest_app_dir, ver_str);
    }

    // Flat Linux installation (e.g. `/opt/discord` or `/usr/share/discord`)
    if base_dir.join("resources").is_dir() || find_discord_executable(channel, base_dir).is_some() {
        return classify_app_dir(channel, base_dir, base_dir, "system".to_string());
    }

    Ok(None)
}

fn classify_app_dir(
    channel: DiscordChannel,
    base_dir: &Path,
    app_dir: &Path,
    version: String,
) -> Result<Option<DiscordInstall>, DetectError> {
    let resources_dir = if app_dir.join("resources").is_dir() {
        app_dir.join("resources")
    } else if app_dir.join("Resources").is_dir() {
        app_dir.join("Resources")
    } else {
        app_dir.join("resources")
    };

    let app_asar = resources_dir.join("app.asar");
    let bd_renamed_asar = resources_dir.join("betterdiscord.app.asar");
    let phoenix_toggle_active = check_user_phoenix_setting(channel);

    // Electron runtime if `app.asar` or `betterdiscord.app.asar` exists AND Phoenix mode isn't overriding to a native binary
    if (app_asar.is_file() || bd_renamed_asar.is_file()) && !phoenix_toggle_active {
        let original_asar_path = if bd_renamed_asar.is_file() {
            bd_renamed_asar.clone()
        } else {
            app_asar
        };

        let index_js = resources_dir.join("app").join("index.js");
        let state = if bd_renamed_asar.is_file() && index_js.is_file() {
            let content = std::fs::read_to_string(&index_js).unwrap_or_default();
            if content.contains("__rustydiscord_inject_meta__") {
                InjectionState::InjectedRustyDiscord
            } else {
                InjectionState::InjectedLegacyBetterDiscord
            }
        } else {
            InjectionState::Clean
        };

        return Ok(Some(DiscordInstall {
            channel,
            version,
            base_dir: base_dir.to_path_buf(),
            app_dir: app_dir.to_path_buf(),
            runtime: DetectedRuntime::Electron {
                resources_dir,
                original_asar_path,
            },
            state,
        }));
    }

    // Native Rust + GPUI ("Project Phoenix") binary inspection
    if let Some(exe_path) = find_discord_executable(channel, app_dir) {
        let (architecture, detected_gpui_symbols) = fingerprint_native_binary(&exe_path);

        let phoenix_manifest = app_dir.join("rustydiscord-phoenix.manifest.json");
        let win_proxy_dll = app_dir.join("version.dll");
        let state = if phoenix_manifest.is_file() || win_proxy_dll.is_file() {
            InjectionState::InjectedRustyDiscord
        } else {
            InjectionState::Clean
        };

        return Ok(Some(DiscordInstall {
            channel,
            version,
            base_dir: base_dir.to_path_buf(),
            app_dir: app_dir.to_path_buf(),
            runtime: DetectedRuntime::PhoenixNative {
                executable_path: exe_path,
                architecture,
                detected_gpui_symbols,
            },
            state,
        }));
    }

    Ok(None)
}

/// Uses `object` + SIMD `memchr` to inspect a native PE/Mach-O/ELF binary for CPU architecture
/// and Project Phoenix Rust/GPUI markers (`gpui::`, `phoenix`, `rustc`).
pub fn fingerprint_native_binary(exe_path: &Path) -> (String, bool) {
    let Ok(bytes) = std::fs::read(exe_path) else {
        return ("unknown".to_string(), false);
    };

    let arch = match object::File::parse(&*bytes) {
        Ok(obj) => {
            let has_rust_or_gpui_section = obj.sections().any(|s| {
                s.name()
                    .map(|n| n.contains("gpui") || n.contains("rustc"))
                    .unwrap_or(false)
            });
            let arch_str = format!("{:?}", obj.architecture());
            if has_rust_or_gpui_section {
                return (arch_str, true);
            }
            arch_str
        }
        Err(_) => std::env::consts::ARCH.to_string(),
    };

    let has_gpui = memmem::find(&bytes, b"gpui").is_some()
        || memmem::find(&bytes, b"GPUI").is_some()
        || memmem::find(&bytes, b"ProjectPhoenix").is_some()
        || memmem::find(&bytes, b"phoenix_client").is_some();

    (arch, has_gpui)
}

fn find_discord_executable(channel: DiscordChannel, app_dir: &Path) -> Option<PathBuf> {
    let win_name = format!("{}.exe", channel.windows_dir_name());
    let linux_slug = channel.windows_dir_name().to_ascii_lowercase();
    let mac_binary = app_dir.join("MacOS").join(channel.display_name());

    [
        app_dir.join(&win_name),
        app_dir.join("Discord.exe"),
        mac_binary,
        app_dir.join(&linux_slug),
        app_dir.join("Discord"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

fn check_user_phoenix_setting(channel: DiscordChannel) -> bool {
    let Some(cfg_root) = dirs::config_dir() else {
        return false;
    };
    let settings_path = cfg_root
        .join(channel.windows_dir_name().to_ascii_lowercase())
        .join("settings.json");
    let alt_settings_path = cfg_root
        .join(channel.windows_dir_name())
        .join("settings.json");

    for path in [settings_path, alt_settings_path] {
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                if val.get("phoenix").and_then(|v| v.as_bool()) == Some(true)
                    || val.get("PHOENIX_ENABLED").and_then(|v| v.as_bool()) == Some(true)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn parse_loose_semver(raw: &str) -> Option<semver::Version> {
    if let Ok(v) = semver::Version::parse(raw) {
        return Some(v);
    }
    let nums: Vec<u64> = raw
        .split('.')
        .filter_map(|p| p.parse::<u64>().ok())
        .collect();
    match nums.as_slice() {
        [maj, min, pat, build, ..] => Some(semver::Version {
            major: *maj,
            minor: *min,
            patch: *pat * 10_000 + *build,
            pre: semver::Prerelease::EMPTY,
            build: semver::BuildMetadata::EMPTY,
        }),
        [maj, min, pat] => Some(semver::Version::new(*maj, *min, *pat)),
        _ => None,
    }
}

fn candidate_channel_roots(channel: DiscordChannel) -> Vec<PathBuf> {
    let mut roots = Vec::new();

    if let Some(local_appdata) = dirs::data_local_dir() {
        roots.push(local_appdata.join(channel.windows_dir_name()));
    }
    if let Some(cfg_dir) = dirs::config_dir() {
        roots.push(cfg_dir.join(channel.windows_dir_name().to_ascii_lowercase()));
    }

    #[cfg(target_os = "macos")]
    {
        roots.push(PathBuf::from(format!(
            "/Applications/{}.app",
            channel.display_name()
        )));
    }

    #[cfg(target_os = "linux")]
    {
        let slug = channel.windows_dir_name().to_ascii_lowercase();
        roots.push(PathBuf::from(format!("/opt/{slug}")));
        roots.push(PathBuf::from(format!("/usr/share/{slug}")));
        if let Some(home) = dirs::home_dir() {
            let flatpak_id = match channel {
                DiscordChannel::Stable => "com.discordapp.Discord",
                DiscordChannel::Ptb => "com.discordapp.DiscordPTB",
                DiscordChannel::Canary => "com.discordapp.DiscordCanary",
                DiscordChannel::Development => "com.discordapp.DiscordDevelopment",
            };
            roots.push(
                home.join(".var/app")
                    .join(flatpak_id)
                    .join("config")
                    .join(&slug),
            );
        }
    }

    roots
}
