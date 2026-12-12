use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PathError {
    #[error("Unable to resolve OS configuration directory (`%APPDATA%` / `XDG_CONFIG_HOME`)")]
    NoConfigDir,
    #[error("Filesystem error initializing RustyDiscord directories: {0}")]
    Io(#[from] std::io::Error),
}

/// Discord release channels supported by BetterDiscord and RustyDiscord.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "lowercase")]
pub enum DiscordChannel {
    #[default]
    Stable,
    Ptb,
    Canary,
    Development,
}

impl DiscordChannel {
    pub fn as_slug(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Ptb => "ptb",
            Self::Canary => "canary",
            Self::Development => "development",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Stable => "Discord",
            Self::Ptb => "Discord PTB",
            Self::Canary => "Discord Canary",
            Self::Development => "Discord Development",
        }
    }

    pub fn windows_dir_name(self) -> &'static str {
        match self {
            Self::Stable => "Discord",
            Self::Ptb => "DiscordPTB",
            Self::Canary => "DiscordCanary",
            Self::Development => "DiscordDevelopment",
        }
    }

    pub fn all() -> [Self; 4] {
        [Self::Stable, Self::Ptb, Self::Canary, Self::Development]
    }
}

impl std::str::FromStr for DiscordChannel {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "stable" | "discord" => Ok(Self::Stable),
            "ptb" | "discordptb" | "discord ptb" => Ok(Self::Ptb),
            "canary" | "discordcanary" | "discord canary" => Ok(Self::Canary),
            "dev" | "development" | "discorddevelopment" => Ok(Self::Development),
            other => Err(format!(
                "Unknown Discord channel `{other}` (expected stable, ptb, canary, or development)"
            )),
        }
    }
}

/// Controls whether RustyDiscord shares `%APPDATA%/BetterDiscord` directly (zero-copy default)
/// or uses an isolated `%APPDATA%/RustyDiscord` directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DataDirMode {
    #[default]
    SharedBetterDiscord,
    IsolatedRustyDiscord,
}

/// Canonical filesystem layout matching upstream BetterDiscord's `ConfigStore`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RdPaths {
    pub base_dir: PathBuf,
    pub data_dir: PathBuf,
    pub channel_dir: PathBuf,
    pub plugins_dir: PathBuf,
    pub themes_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub custom_css_file: PathBuf,
    pub engine_state_file: PathBuf,
    pub channel: DiscordChannel,
}

impl RdPaths {
    /// Resolves paths using environment overrides (`RUSTYDISCORD_DATA_PATH` / `BETTERDISCORD_DATA_PATH`)
    /// or standard OS Roaming AppData / XDG directories.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn resolve(mode: DataDirMode, channel: DiscordChannel) -> Result<Self, PathError> {
        if let Ok(custom) = std::env::var("RUSTYDISCORD_DATA_PATH")
            .or_else(|_| std::env::var("BETTERDISCORD_DATA_PATH"))
        {
            if !custom.trim().is_empty() {
                return Ok(Self::from_base_dir(PathBuf::from(custom), channel));
            }
        }

        let config_root = dirs::config_dir().ok_or(PathError::NoConfigDir)?;
        let folder_name = match mode {
            DataDirMode::SharedBetterDiscord => "BetterDiscord",
            DataDirMode::IsolatedRustyDiscord => "RustyDiscord",
        };
        Ok(Self::from_base_dir(config_root.join(folder_name), channel))
    }

    pub fn from_base_dir(base_dir: PathBuf, channel: DiscordChannel) -> Self {
        let data_dir = base_dir.join("data");
        let channel_dir = data_dir.join(channel.as_slug());
        let plugins_dir = base_dir.join("plugins");
        let themes_dir = base_dir.join("themes");
        let cache_dir = base_dir.join("cache").join("theme-imports");
        let custom_css_file = channel_dir.join("custom.css");
        let engine_state_file = base_dir.join("rustydiscord.json");

        Self {
            base_dir,
            data_dir,
            channel_dir,
            plugins_dir,
            themes_dir,
            cache_dir,
            custom_css_file,
            engine_state_file,
            channel,
        }
    }

    /// Ensures all required BetterDiscord/RustyDiscord folders and default `custom.css` exist on disk.
    pub fn ensure_directories(&self) -> Result<(), PathError> {
        for dir in [
            &self.base_dir,
            &self.data_dir,
            &self.channel_dir,
            &self.plugins_dir,
            &self.themes_dir,
            &self.cache_dir,
        ] {
            std::fs::create_dir_all(dir)?;
        }

        if !self.custom_css_file.exists() {
            std::fs::write(
                &self.custom_css_file,
                "/* Custom CSS managed by RustyDiscord */\n",
            )?;
        }

        Ok(())
    }

    /// Copies plugins, themes, and channel configs from an existing `BetterDiscord` folder into this layout.
    pub fn import_from_directory(&self, source_bd_dir: &Path) -> Result<usize, PathError> {
        self.ensure_directories()?;
        let mut copied = 0usize;

        for sub in ["plugins", "themes", "data"] {
            let src_sub = source_bd_dir.join(sub);
            let dst_sub = self.base_dir.join(sub);
            if src_sub.is_dir() {
                copied += copy_dir_recursive(&src_sub, &dst_sub)?;
            }
        }
        Ok(copied)
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<usize, std::io::Error> {
    std::fs::create_dir_all(dst)?;
    let mut count = 0usize;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            count += copy_dir_recursive(&entry.path(), &dst_path)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), dst_path)?;
            count += 1;
        }
    }
    Ok(count)
}
