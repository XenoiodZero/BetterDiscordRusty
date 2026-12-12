use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use parking_lot::RwLock;
use rd_meta::{analyze_js_plugin, AddonMeta, JsCapabilityReport, RuntimeCompatibility};
use rd_theme_engine::{compile_css_stylesheet, CompiledTheme, GpuiThemePalette};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::store::{JsonStore, StoreError, StoreFile};

#[derive(Debug, Error)]
pub enum AddonError {
    #[error("Filesystem error managing addon: {0}")]
    Io(#[from] std::io::Error),
    #[error("Store persistence error: {0}")]
    Store(#[from] StoreError),
    #[error("Addon `{0}` was not found")]
    NotFound(String),
    #[error("Invalid addon file `{path}`: {reason}")]
    InvalidAddon { path: PathBuf, reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AddonKind {
    JsPlugin,
    WasmPlugin,
    CssTheme,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredAddon {
    pub id: String,
    pub filename: String,
    pub path: PathBuf,
    pub kind: AddonKind,
    pub meta: AddonMeta,
    pub enabled: bool,
    pub modified_unix_ms: u128,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub js_capabilities: Option<JsCapabilityReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compiled_theme: Option<CompiledTheme>,
}

impl RegisteredAddon {
    pub fn is_phoenix_compatible(&self) -> bool {
        match self.kind {
            AddonKind::WasmPlugin | AddonKind::CssTheme => true,
            AddonKind::JsPlugin => self
                .js_capabilities
                .as_ref()
                .map(|r| r.compatibility == RuntimeCompatibility::Universal)
                .unwrap_or(false),
        }
    }
}

/// Central thread-safe manager replacing BetterDiscord's `AddonManager`, `PluginManager`, and `ThemeManager`.
pub struct AddonManager {
    store: Arc<JsonStore>,
    plugins: RwLock<BTreeMap<String, RegisteredAddon>>,
    themes: RwLock<BTreeMap<String, RegisteredAddon>>,
    custom_css: RwLock<Option<CompiledTheme>>,
}

impl AddonManager {
    pub fn new(store: Arc<JsonStore>) -> Self {
        Self {
            store,
            plugins: RwLock::new(BTreeMap::new()),
            themes: RwLock::new(BTreeMap::new()),
            custom_css: RwLock::new(None),
        }
    }

    pub fn store(&self) -> &Arc<JsonStore> {
        &self.store
    }

    /// Scans `plugins/`, `themes/`, and `custom.css`, normalizes browser duplicate filenames
    /// (`MyAddon (1).plugin.js`), and restores persisted enabled states from `plugins.json` & `themes.json`.
    pub fn discover_all(&self) -> Result<(), AddonError> {
        let paths = self.store.paths();
        let plugin_states = self.store.get_all(StoreFile::Plugins);
        let theme_states = self.store.get_all(StoreFile::Themes);

        let mut next_plugins = BTreeMap::new();
        if paths.plugins_dir.is_dir() {
            normalize_duplicate_downloads(&paths.plugins_dir, r"\s*\(\d+\)\.plugin\.(js|wasm)$");
            for entry in std::fs::read_dir(&paths.plugins_dir)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if fname.ends_with(".plugin.js") || fname.ends_with(".plugin.wasm") {
                    match self.load_plugin_from_path(&path, &plugin_states) {
                        Ok(addon) => {
                            next_plugins.insert(addon.id.clone(), addon);
                        }
                        Err(err) => {
                            tracing::warn!("Skipping malformed plugin `{fname}`: {err}");
                        }
                    }
                }
            }
        }

        let mut next_themes = BTreeMap::new();
        if paths.themes_dir.is_dir() {
            normalize_duplicate_downloads(&paths.themes_dir, r"\s*\(\d+\)\.theme\.css$");
            for entry in std::fs::read_dir(&paths.themes_dir)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if fname.ends_with(".theme.css") {
                    match self.load_theme_from_path(&path, &theme_states) {
                        Ok(addon) => {
                            next_themes.insert(addon.id.clone(), addon);
                        }
                        Err(err) => {
                            tracing::warn!("Skipping malformed theme `{fname}`: {err}");
                        }
                    }
                }
            }
        }

        if paths.custom_css_file.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&paths.custom_css_file) {
                if let Ok(compiled) = compile_css_stylesheet(&raw, None, false) {
                    *self.custom_css.write() = Some(compiled);
                }
            }
        }

        *self.plugins.write() = next_plugins;
        *self.themes.write() = next_themes;
        Ok(())
    }

    fn load_plugin_from_path(
        &self,
        path: &Path,
        saved_states: &serde_json::Map<String, Value>,
    ) -> Result<RegisteredAddon, AddonError> {
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let modified_unix_ms = file_mtime_ms(path);

        if fname.ends_with(".plugin.wasm") {
            let stem = fname.trim_end_matches(".plugin.wasm").to_string();
            let meta = AddonMeta {
                id: stem.clone(),
                name: stem.clone(),
                author: "Wasm Plugin".to_string(),
                version: "0.1.0".to_string(),
                description: "Sandboxed RustyDiscord WebAssembly plugin".to_string(),
                author_id: None,
                author_link: None,
                website: None,
                source: None,
                invite: None,
                donate: None,
                patreon: None,
                update_url: None,
                format: "wasm".to_string(),
                extra: BTreeMap::new(),
            };
            let enabled = lookup_enabled_state(saved_states, &meta);
            return Ok(RegisteredAddon {
                id: meta.id.clone(),
                filename: fname,
                path: path.to_path_buf(),
                kind: AddonKind::WasmPlugin,
                meta,
                enabled,
                modified_unix_ms,
                js_capabilities: None,
                compiled_theme: None,
            });
        }

        let source = std::fs::read_to_string(path)?;
        let meta = AddonMeta::parse_from_source(&source, Some(path)).map_err(|e| {
            AddonError::InvalidAddon {
                path: path.to_path_buf(),
                reason: e.to_string(),
            }
        })?;
        let capabilities = analyze_js_plugin(&source);
        let enabled = lookup_enabled_state(saved_states, &meta);

        Ok(RegisteredAddon {
            id: meta.id.clone(),
            filename: fname,
            path: path.to_path_buf(),
            kind: AddonKind::JsPlugin,
            meta,
            enabled,
            modified_unix_ms,
            js_capabilities: Some(capabilities),
            compiled_theme: None,
        })
    }

    fn load_theme_from_path(
        &self,
        path: &Path,
        saved_states: &serde_json::Map<String, Value>,
    ) -> Result<RegisteredAddon, AddonError> {
        let fname = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let modified_unix_ms = file_mtime_ms(path);
        let css = std::fs::read_to_string(path)?;
        let compiled = compile_css_stylesheet(&css, Some(path), true).map_err(|e| {
            AddonError::InvalidAddon {
                path: path.to_path_buf(),
                reason: e.to_string(),
            }
        })?;
        let meta = compiled.meta.clone().expect("require_meta=true");
        let enabled = lookup_enabled_state(saved_states, &meta);

        Ok(RegisteredAddon {
            id: meta.id.clone(),
            filename: fname,
            path: path.to_path_buf(),
            kind: AddonKind::CssTheme,
            meta,
            enabled,
            modified_unix_ms,
            js_capabilities: None,
            compiled_theme: Some(compiled),
        })
    }

    pub fn list_plugins(&self) -> Vec<RegisteredAddon> {
        self.plugins.read().values().cloned().collect()
    }

    pub fn list_themes(&self) -> Vec<RegisteredAddon> {
        self.themes.read().values().cloned().collect()
    }

    pub fn get_plugin(&self, id_or_name: &str) -> Option<RegisteredAddon> {
        let guard = self.plugins.read();
        guard
            .get(id_or_name)
            .or_else(|| guard.values().find(|a| a.meta.name == id_or_name))
            .cloned()
    }

    pub fn get_theme(&self, id_or_name: &str) -> Option<RegisteredAddon> {
        let guard = self.themes.read();
        guard
            .get(id_or_name)
            .or_else(|| guard.values().find(|a| a.meta.name == id_or_name))
            .cloned()
    }

    pub fn set_plugin_enabled(
        &self,
        id_or_name: &str,
        enabled: bool,
    ) -> Result<RegisteredAddon, AddonError> {
        let updated = {
            let mut guard = self.plugins.write();
            let key = guard
                .contains_key(id_or_name)
                .then(|| id_or_name.to_string())
                .or_else(|| {
                    guard
                        .values()
                        .find(|a| a.meta.name == id_or_name)
                        .map(|a| a.id.clone())
                })
                .ok_or_else(|| AddonError::NotFound(id_or_name.to_string()))?;

            let addon = guard.get_mut(&key).expect("key verified");
            addon.enabled = enabled;
            addon.clone()
        };

        self.store.set(
            StoreFile::Plugins,
            updated.meta.name.clone(),
            Value::Bool(enabled),
        )?;
        Ok(updated)
    }

    pub fn set_theme_enabled(
        &self,
        id_or_name: &str,
        enabled: bool,
    ) -> Result<RegisteredAddon, AddonError> {
        let updated = {
            let mut guard = self.themes.write();
            let key = guard
                .contains_key(id_or_name)
                .then(|| id_or_name.to_string())
                .or_else(|| {
                    guard
                        .values()
                        .find(|a| a.meta.name == id_or_name)
                        .map(|a| a.id.clone())
                })
                .ok_or_else(|| AddonError::NotFound(id_or_name.to_string()))?;

            let addon = guard.get_mut(&key).expect("key verified");
            addon.enabled = enabled;
            addon.clone()
        };

        self.store.set(
            StoreFile::Themes,
            updated.meta.name.clone(),
            Value::Bool(enabled),
        )?;
        Ok(updated)
    }

    /// Updates `custom.css` on disk and hot-recompiles its GPUI tokens & Electron stylesheet.
    pub fn update_custom_css(&self, css: &str) -> Result<CompiledTheme, AddonError> {
        let path = &self.store.paths().custom_css_file;
        std::fs::write(path, css)?;
        let compiled =
            compile_css_stylesheet(css, None, false).map_err(|e| AddonError::InvalidAddon {
                path: path.clone(),
                reason: e.to_string(),
            })?;
        *self.custom_css.write() = Some(compiled.clone());
        Ok(compiled)
    }

    /// Computes the merged GPUI theme palette across all enabled `.theme.css` addons + `custom.css`
    /// in deterministic load order for native Project Phoenix injection.
    pub fn merged_phoenix_palette(&self, include_custom_css: bool) -> GpuiThemePalette {
        let mut combined_vars = BTreeMap::new();
        for theme in self.themes.read().values().filter(|t| t.enabled) {
            if let Some(ref compiled) = theme.compiled_theme {
                for (k, v) in &compiled.resolved_variables {
                    combined_vars.insert(k.clone(), v.clone());
                }
            }
        }
        if include_custom_css {
            if let Some(ref custom) = *self.custom_css.read() {
                for (k, v) in &custom.resolved_variables {
                    combined_vars.insert(k.clone(), v.clone());
                }
            }
        }
        GpuiThemePalette::from_resolved_variables(&combined_vars)
    }

    /// Concatenates all enabled `.theme.css` stylesheets + `custom.css` for Electron `<bd-themes>`.
    pub fn merged_electron_stylesheet(&self, include_custom_css: bool) -> String {
        let mut out = String::new();
        for theme in self.themes.read().values().filter(|t| t.enabled) {
            if let Some(ref compiled) = theme.compiled_theme {
                out.push_str(&format!("/* === Theme: {} === */\n", theme.meta.name));
                out.push_str(&compiled.bundled_electron_css);
                out.push('\n');
            }
        }
        if include_custom_css {
            if let Some(ref custom) = *self.custom_css.read() {
                out.push_str("/* === Custom CSS === */\n");
                out.push_str(&custom.bundled_electron_css);
                out.push('\n');
            }
        }
        out
    }
}

fn lookup_enabled_state(saved_states: &serde_json::Map<String, Value>, meta: &AddonMeta) -> bool {
    saved_states
        .get(&meta.name)
        .or_else(|| saved_states.get(&meta.id))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn file_mtime_ms(path: &Path) -> u128 {
    std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Port of upstream BetterDiscord's `AddonManager` duplicate download auto-renamer:
/// renames `AddonName (1).plugin.js` -> `AddonName.plugin.js` if the canonical file doesn't exist yet.
fn normalize_duplicate_downloads(dir: &Path, pattern: &str) {
    let Ok(re) = Regex::new(pattern) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(m) = re.find(fname) else {
            continue;
        };
        let ext_start = m.as_str().find('.').unwrap_or(0);
        let canonical_ext = &m.as_str()[ext_start..];
        let canonical_name = format!("{}{}", &fname[..m.start()], canonical_ext);
        let canonical_path = dir.join(&canonical_name);
        if !canonical_path.exists() {
            let _ = std::fs::rename(&path, &canonical_path);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub mod watcher {
    use std::path::PathBuf;
    use std::sync::mpsc::{channel, Receiver};
    use std::sync::Arc;

    use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};

    use parking_lot::Mutex;

    use super::{AddonError, AddonManager};

    #[derive(Debug, Clone)]
    pub enum AddonWatchNotification {
        Changed(Vec<PathBuf>),
    }

    pub struct AddonHotReloader {
        _watcher: Mutex<RecommendedWatcher>,
        pub events: Mutex<Receiver<AddonWatchNotification>>,
    }

    impl AddonHotReloader {
        /// Starts a cross-platform `notify` watcher over `plugins/`, `themes/`, and `data/<channel>/custom.css`.
        pub fn start(manager: Arc<AddonManager>) -> Result<Self, AddonError> {
            let (tx, rx) = channel();
            let mgr_clone = Arc::clone(&manager);

            let mut watcher = RecommendedWatcher::new(
                move |res: Result<Event, notify::Error>| {
                    if let Ok(event) = res {
                        if event.kind.is_modify()
                            || event.kind.is_create()
                            || event.kind.is_remove()
                        {
                            let _ = mgr_clone.discover_all();
                            let _ = tx.send(AddonWatchNotification::Changed(event.paths));
                        }
                    }
                },
                Config::default(),
            )
            .map_err(|e| std::io::Error::other(e.to_string()))?;

            let paths = manager.store().paths();
            if paths.plugins_dir.is_dir() {
                let _ = watcher.watch(&paths.plugins_dir, RecursiveMode::NonRecursive);
            }
            if paths.themes_dir.is_dir() {
                let _ = watcher.watch(&paths.themes_dir, RecursiveMode::NonRecursive);
            }
            if paths.channel_dir.is_dir() {
                let _ = watcher.watch(&paths.channel_dir, RecursiveMode::NonRecursive);
            }

            Ok(Self {
                _watcher: Mutex::new(watcher),
                events: Mutex::new(rx),
            })
        }
    }
}
