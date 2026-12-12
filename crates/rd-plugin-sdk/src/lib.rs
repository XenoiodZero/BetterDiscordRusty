//! Public Rust SDK for authoring sandboxed, cross-runtime RustyDiscord `.wasm` plugins.
//!
//! Plugins built with `rd-plugin-sdk` execute identically on both **Discord Project Phoenix (Rust + GPUI)**
//! and **Discord Electron** inside `rd-plugin-host`.

pub use rd_plugin_macros::rd_plugin;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use thiserror::Error;

pub type PluginResult<T> = Result<T, PluginSdkError>;

#[derive(Debug, Error)]
pub enum PluginSdkError {
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Host rejected capability or operation: {0}")]
    HostError(String),
    #[error("{0}")]
    Custom(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToastKind {
    Info = 0,
    Success = 1,
    Warning = 2,
    Error = 3,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SettingControl {
    Switch {
        id: String,
        label: String,
        default_value: bool,
    },
    Text {
        id: String,
        label: String,
        default_value: String,
    },
    Slider {
        id: String,
        label: String,
        min: f64,
        max: f64,
        default_value: f64,
    },
}

/// Declarative settings schema rendered natively in React on Electron and GPU UI on Project Phoenix.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SettingsSchema {
    pub controls: Vec<SettingControl>,
}

impl SettingsSchema {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_switch(
        mut self,
        id: impl Into<String>,
        label: impl Into<String>,
        default_value: bool,
    ) -> Self {
        self.controls.push(SettingControl::Switch {
            id: id.into(),
            label: label.into(),
            default_value,
        });
        self
    }

    pub fn add_text(
        mut self,
        id: impl Into<String>,
        label: impl Into<String>,
        default_value: impl Into<String>,
    ) -> Self {
        self.controls.push(SettingControl::Text {
            id: id.into(),
            label: label.into(),
            default_value: default_value.into(),
        });
        self
    }
}

/// Static plugin metadata and permission declarations exported via `rd_manifest_json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    pub permissions: Vec<String>,
    #[serde(default)]
    pub settings: SettingsSchema,
}

/// Cross-runtime Discord client events delivered to `.wasm` plugins.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DiscordEvent {
    ClientReady {
        runtime: String,
    },
    ChannelSelected {
        channel_id: String,
        guild_id: Option<String>,
    },
    MessageCreated {
        message_id: String,
        channel_id: String,
        author_id: String,
        content: String,
    },
    ThemeChanged {
        active_themes: Vec<String>,
    },
    Custom {
        name: String,
        payload: serde_json::Value,
    },
}

/// Trait implemented by every RustyDiscord `.wasm` plugin struct annotated with `#[rd_plugin]`.
pub trait RustyPlugin: Default {
    fn on_start(&mut self, ctx: &PluginContext) -> PluginResult<()>;

    fn on_stop(&mut self, _ctx: &PluginContext) -> PluginResult<()> {
        Ok(())
    }

    fn on_event(
        &mut self,
        _ctx: &PluginContext,
        _event: DiscordEvent,
    ) -> PluginResult<Option<String>> {
        Ok(None)
    }

    fn settings_schema(&self) -> SettingsSchema {
        SettingsSchema::default()
    }
}

/// Host capability handle passed to plugin lifecycle and event hooks.
pub struct PluginContext {
    plugin_name: &'static str,
}

impl PluginContext {
    pub const fn new(plugin_name: &'static str) -> Self {
        Self { plugin_name }
    }

    pub fn plugin_name(&self) -> &'static str {
        self.plugin_name
    }

    pub fn log_info(&self, message: &str) {
        abi::host_log(2, message);
    }

    pub fn log_warn(&self, message: &str) {
        abi::host_log(3, message);
    }

    pub fn log_error(&self, message: &str) {
        abi::host_log(4, message);
    }

    pub fn show_toast(&self, message: &str, kind: ToastKind) {
        abi::host_show_toast(message, kind as i32);
    }

    pub fn data_load<T: DeserializeOwned>(&self, key: &str) -> PluginResult<Option<T>> {
        match abi::host_data_load(key) {
            Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
            None => Ok(None),
        }
    }

    pub fn data_save<T: Serialize>(&self, key: &str, value: &T) -> PluginResult<()> {
        let encoded = serde_json::to_string(value)?;
        abi::host_data_save(key, &encoded)
    }

    pub fn data_delete(&self, key: &str) -> PluginResult<()> {
        abi::host_data_delete(key)
    }
}

pub mod abi {
    use super::PluginResult;
    #[cfg(target_arch = "wasm32")]
    use super::PluginSdkError;

    /// Packs `(ptr, len)` into a single 64-bit WebAssembly return register (`(ptr << 32) | len`).
    pub const fn pack_ptr_len(ptr: u32, len: u32) -> u64 {
        ((ptr as u64) << 32) | (len as u64)
    }

    /// Unpacks `(ptr, len)` from a 64-bit WebAssembly return value.
    pub const fn unpack_ptr_len(packed: u64) -> (u32, u32) {
        ((packed >> 32) as u32, (packed & 0xFFFF_FFFF) as u32)
    }

    pub fn guest_alloc(size: usize) -> *mut u8 {
        let mut buf = Vec::<u8>::with_capacity(size);
        let ptr = buf.as_mut_ptr();
        std::mem::forget(buf);
        ptr
    }

    /// # Safety
    /// `ptr` and `size` must match a buffer previously allocated with `guest_alloc(size)`.
    pub unsafe fn guest_dealloc(ptr: *mut u8, size: usize) {
        if !ptr.is_null() && size > 0 {
            // SAFETY: Reconstructs the `Vec<u8>` created by `guest_alloc` so it drops cleanly.
            unsafe {
                drop(Vec::from_raw_parts(ptr, 0, size));
            }
        }
    }

    pub fn leak_string_packed(s: String) -> u64 {
        let bytes = s.into_bytes().into_boxed_slice();
        let len = bytes.len() as u32;
        let ptr = Box::into_raw(bytes) as *mut u8 as u32;
        pack_ptr_len(ptr, len)
    }

    #[cfg(target_arch = "wasm32")]
    #[link(wasm_import_module = "rustydiscord")]
    extern "C" {
        fn rd_host_log(level: i32, ptr: u32, len: u32);
        fn rd_host_show_toast(ptr: u32, len: u32, kind: i32);
        fn rd_host_data_load(key_ptr: u32, key_len: u32) -> u64;
        fn rd_host_data_save(key_ptr: u32, key_len: u32, val_ptr: u32, val_len: u32) -> i32;
        fn rd_host_data_delete(key_ptr: u32, key_len: u32) -> i32;
    }

    pub fn host_log(level: i32, msg: &str) {
        #[cfg(target_arch = "wasm32")]
        unsafe {
            rd_host_log(level, msg.as_ptr() as u32, msg.len() as u32);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (level, msg);
        }
    }

    pub fn host_show_toast(msg: &str, kind: i32) {
        #[cfg(target_arch = "wasm32")]
        unsafe {
            rd_host_show_toast(msg.as_ptr() as u32, msg.len() as u32, kind);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (msg, kind);
        }
    }

    pub fn host_data_load(key: &str) -> Option<String> {
        #[cfg(target_arch = "wasm32")]
        unsafe {
            let packed = rd_host_data_load(key.as_ptr() as u32, key.len() as u32);
            if packed == 0 {
                return None;
            }
            let (ptr, len) = unpack_ptr_len(packed);
            let slice = std::slice::from_raw_parts(ptr as *const u8, len as usize);
            let owned = String::from_utf8_lossy(slice).into_owned();
            guest_dealloc(ptr as *mut u8, len as usize);
            Some(owned)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = key;
            None
        }
    }

    pub fn host_data_save(key: &str, val_json: &str) -> PluginResult<()> {
        #[cfg(target_arch = "wasm32")]
        unsafe {
            let rc = rd_host_data_save(
                key.as_ptr() as u32,
                key.len() as u32,
                val_json.as_ptr() as u32,
                val_json.len() as u32,
            );
            if rc == 0 {
                Ok(())
            } else {
                Err(PluginSdkError::HostError(
                    "rd_host_data_save rejected (missing `storage` permission or I/O error)".into(),
                ))
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = (key, val_json);
            Ok(())
        }
    }

    pub fn host_data_delete(key: &str) -> PluginResult<()> {
        #[cfg(target_arch = "wasm32")]
        unsafe {
            let rc = rd_host_data_delete(key.as_ptr() as u32, key.len() as u32);
            if rc == 0 {
                Ok(())
            } else {
                Err(PluginSdkError::HostError(
                    "rd_host_data_delete rejected".into(),
                ))
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = key;
            Ok(())
        }
    }
}

pub mod prelude {
    pub use crate::{
        rd_plugin, DiscordEvent, PluginContext, PluginManifest, PluginResult, PluginSdkError,
        RustyPlugin, SettingControl, SettingsSchema, ToastKind,
    };
}
