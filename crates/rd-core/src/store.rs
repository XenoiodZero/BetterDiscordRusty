use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use thiserror::Error;

use crate::paths::RdPaths;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("I/O error persisting JSON store `{path}`: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Top-level BetterDiscord channel store files (`data/<channel>/<file>.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StoreFile {
    Settings,
    Plugins,
    Themes,
    Misc,
    AddonStore,
}

impl StoreFile {
    pub fn filename(self) -> &'static str {
        match self {
            Self::Settings => "settings.json",
            Self::Plugins => "plugins.json",
            Self::Themes => "themes.json",
            Self::Misc => "misc.json",
            Self::AddonStore => "addon-store.json",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRecacheDiff {
    pub changed: Vec<String>,
    pub deleted: Vec<String>,
}

/// Thread-safe, atomic-write port of BetterDiscord's `src/betterdiscord/stores/json.ts`.
pub struct JsonStore {
    paths: RdPaths,
    channel_cache: RwLock<BTreeMap<StoreFile, Map<String, Value>>>,
    plugin_cache: RwLock<BTreeMap<String, Map<String, Value>>>,
}

impl JsonStore {
    pub fn new(paths: RdPaths) -> Self {
        Self {
            paths,
            channel_cache: RwLock::new(BTreeMap::new()),
            plugin_cache: RwLock::new(BTreeMap::new()),
        }
    }

    pub fn paths(&self) -> &RdPaths {
        &self.paths
    }

    fn channel_file_path(&self, file: StoreFile) -> PathBuf {
        self.paths.channel_dir.join(file.filename())
    }

    fn plugin_config_path(&self, plugin_name: &str) -> PathBuf {
        let sanitized: String = plugin_name
            .chars()
            .filter(|c| !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
            .collect();
        self.paths
            .plugins_dir
            .join(format!("{sanitized}.config.json"))
    }

    fn ensure_channel_loaded(&self, file: StoreFile) {
        if self.channel_cache.read().contains_key(&file) {
            return;
        }
        let path = self.channel_file_path(file);
        let parsed = read_json_object_or_empty(&path);
        self.channel_cache.write().entry(file).or_insert(parsed);
    }

    fn ensure_plugin_loaded(&self, plugin_name: &str) {
        if self.plugin_cache.read().contains_key(plugin_name) {
            return;
        }
        let path = self.plugin_config_path(plugin_name);
        let parsed = read_json_object_or_empty(&path);
        self.plugin_cache
            .write()
            .entry(plugin_name.to_string())
            .or_insert(parsed);
    }

    /// Reads an entire channel JSON file (`settings.json`, `plugins.json`, `themes.json`, etc.).
    pub fn get_all(&self, file: StoreFile) -> Map<String, Value> {
        self.ensure_channel_loaded(file);
        self.channel_cache
            .read()
            .get(&file)
            .cloned()
            .unwrap_or_default()
    }

    /// Reads a single key from a channel JSON file.
    pub fn get(&self, file: StoreFile, key: &str) -> Option<Value> {
        self.ensure_channel_loaded(file);
        self.channel_cache
            .read()
            .get(&file)
            .and_then(|m| m.get(key))
            .cloned()
    }

    /// Sets a key in a channel JSON file and persists atomically with 4-space pretty indentation.
    pub fn set(
        &self,
        file: StoreFile,
        key: impl Into<String>,
        value: Value,
    ) -> Result<(), StoreError> {
        self.ensure_channel_loaded(file);
        let snapshot = {
            let mut guard = self.channel_cache.write();
            let map = guard.entry(file).or_default();
            map.insert(key.into(), value);
            map.clone()
        };
        write_json_atomic(&self.channel_file_path(file), &Value::Object(snapshot))
    }

    /// Replaces an entire channel JSON map and persists atomically.
    pub fn set_all(&self, file: StoreFile, map: Map<String, Value>) -> Result<(), StoreError> {
        {
            let mut guard = self.channel_cache.write();
            guard.insert(file, map.clone());
        }
        write_json_atomic(&self.channel_file_path(file), &Value::Object(map))
    }

    /// Deletes a key from a channel JSON file.
    pub fn delete(&self, file: StoreFile, key: &str) -> Result<(), StoreError> {
        self.ensure_channel_loaded(file);
        let snapshot = {
            let mut guard = self.channel_cache.write();
            let map = guard.entry(file).or_default();
            map.remove(key);
            map.clone()
        };
        write_json_atomic(&self.channel_file_path(file), &Value::Object(snapshot))
    }

    /// `BdApi.Data.load(pluginName, key)`
    pub fn load_plugin_data(&self, plugin_name: &str, key: &str) -> Option<Value> {
        self.ensure_plugin_loaded(plugin_name);
        self.plugin_cache
            .read()
            .get(plugin_name)
            .and_then(|m| m.get(key))
            .cloned()
    }

    /// `BdApi.Data.save(pluginName, key, value)`
    pub fn save_plugin_data(
        &self,
        plugin_name: &str,
        key: impl Into<String>,
        value: Value,
    ) -> Result<(), StoreError> {
        self.ensure_plugin_loaded(plugin_name);
        let snapshot = {
            let mut guard = self.plugin_cache.write();
            let map = guard.entry(plugin_name.to_string()).or_default();
            map.insert(key.into(), value);
            map.clone()
        };
        write_json_atomic(
            &self.plugin_config_path(plugin_name),
            &Value::Object(snapshot),
        )
    }

    /// `BdApi.Data.delete(pluginName, key)`
    pub fn delete_plugin_data(&self, plugin_name: &str, key: &str) -> Result<(), StoreError> {
        self.ensure_plugin_loaded(plugin_name);
        let snapshot = {
            let mut guard = self.plugin_cache.write();
            let map = guard.entry(plugin_name.to_string()).or_default();
            map.remove(key);
            map.clone()
        };
        write_json_atomic(
            &self.plugin_config_path(plugin_name),
            &Value::Object(snapshot),
        )
    }

    /// `BdApi.Data.recache(pluginName)` — reloads `<PluginName>.config.json` from disk and computes changed/deleted keys.
    pub fn recache_plugin_data(&self, plugin_name: &str) -> PluginRecacheDiff {
        self.ensure_plugin_loaded(plugin_name);
        let before = self
            .plugin_cache
            .read()
            .get(plugin_name)
            .cloned()
            .unwrap_or_default();
        let after = read_json_object_or_empty(&self.plugin_config_path(plugin_name));

        let before_keys: BTreeSet<&String> = before.keys().collect();
        let after_keys: BTreeSet<&String> = after.keys().collect();

        let mut changed = Vec::new();
        let mut deleted = Vec::new();

        for k in &before_keys {
            if after_keys.contains(k) {
                if before.get(*k) != after.get(*k) {
                    changed.push((*k).clone());
                }
            } else {
                deleted.push((*k).clone());
            }
        }
        for k in &after_keys {
            if !before_keys.contains(k) {
                changed.push((*k).clone());
            }
        }

        self.plugin_cache
            .write()
            .insert(plugin_name.to_string(), after);

        PluginRecacheDiff { changed, deleted }
    }
}

/// Persistent engine & Safe Mode Crash Guard state saved in `rustydiscord.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineState {
    pub version: String,
    pub boot_in_progress: bool,
    pub consecutive_failed_boots: u32,
    pub force_safe_mode: bool,
    pub custom_css_enabled: bool,
    pub last_known_discord_runtime: Option<String>,
}

impl Default for EngineState {
    fn default() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").to_string(),
            boot_in_progress: false,
            consecutive_failed_boots: 0,
            force_safe_mode: false,
            custom_css_enabled: true,
            last_known_discord_runtime: None,
        }
    }
}

/// Crash Guard ensuring RustyDiscord automatically enters Safe Mode (disabling native detours and addons)
/// if a Discord update causes a startup crash or panic before the UI finishes initializing.
pub struct SafeModeGuard {
    state_file: PathBuf,
}

impl SafeModeGuard {
    pub fn new(state_file: PathBuf) -> Self {
        Self { state_file }
    }

    pub fn load_state(&self) -> EngineState {
        std::fs::read_to_string(&self.state_file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_state(&self, state: &EngineState) -> Result<(), StoreError> {
        let value = serde_json::to_value(state)?;
        write_json_atomic(&self.state_file, &value)
    }

    /// Called at the very start of dynamic library / injector entry.
    /// Returns `true` if Safe Mode should activate on this boot.
    pub fn begin_boot(&self) -> Result<bool, StoreError> {
        let mut state = self.load_state();
        if state.boot_in_progress {
            state.consecutive_failed_boots = state.consecutive_failed_boots.saturating_add(1);
        }
        let enter_safe_mode = state.force_safe_mode || state.consecutive_failed_boots >= 1;
        state.boot_in_progress = true;
        self.save_state(&state)?;
        Ok(enter_safe_mode)
    }

    /// Called once Discord's UI renders its first healthy frame or finishes initialization.
    pub fn mark_boot_healthy(&self) -> Result<(), StoreError> {
        let mut state = self.load_state();
        state.boot_in_progress = false;
        state.consecutive_failed_boots = 0;
        self.save_state(&state)
    }

    /// Explicitly clears any accumulated crash count and exits Safe Mode.
    pub fn reset_safe_mode(&self) -> Result<(), StoreError> {
        let mut state = self.load_state();
        state.boot_in_progress = false;
        state.consecutive_failed_boots = 0;
        state.force_safe_mode = false;
        self.save_state(&state)
    }
}

fn read_json_object_or_empty(path: &Path) -> Map<String, Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|val| match val {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default()
}

pub fn write_json_atomic(path: &Path, value: &Value) -> Result<(), StoreError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| StoreError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let mut buf = Vec::with_capacity(512);
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    value.serialize(&mut ser)?;

    let tmp_path = path.with_extension("json.tmp");
    std::fs::write(&tmp_path, &buf).map_err(|source| StoreError::Io {
        path: tmp_path.clone(),
        source,
    })?;

    std::fs::rename(&tmp_path, path).map_err(|source| StoreError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    Ok(())
}
