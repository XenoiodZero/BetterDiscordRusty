//! WebAssembly (`wasm-bindgen`) renderer core for Discord Electron builds.
//!
//! Exposes `rd-meta` JSDoc parsing, JS capability analysis, `rd-theme-engine` CSS compilation,
//! and deterministic `BdApi.Patcher` bookkeeping directly inside Electron's renderer isolate.

use std::collections::BTreeMap;
use std::path::Path;

use parking_lot::Mutex;
use rd_meta::{analyze_js_plugin, AddonMeta};
use rd_theme_engine::compile_css_stylesheet;
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PatchPhase {
    Before,
    Instead,
    After,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchRecord {
    pub id: u64,
    pub caller: String,
    pub target_label: String,
    pub method_name: String,
    pub phase: PatchPhase,
}

/// Thread-safe Rust registry backing `BdApi.Patcher` metadata & `unpatchAll(caller)` lookup.
#[derive(Default)]
pub struct PatchBookkeeper {
    next_id: u64,
    records: BTreeMap<u64, PatchRecord>,
}

impl PatchBookkeeper {
    pub fn register(
        &mut self,
        caller: String,
        target_label: String,
        method_name: String,
        phase: PatchPhase,
    ) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.records.insert(
            id,
            PatchRecord {
                id,
                caller,
                target_label,
                method_name,
                phase,
            },
        );
        id
    }

    pub fn remove(&mut self, id: u64) -> bool {
        self.records.remove(&id).is_some()
    }

    pub fn list_by_caller(&self, caller: &str) -> Vec<PatchRecord> {
        self.records
            .values()
            .filter(|r| r.caller == caller)
            .cloned()
            .collect()
    }

    pub fn drain_caller(&mut self, caller: &str) -> Vec<u64> {
        let ids: Vec<u64> = self
            .records
            .iter()
            .filter(|(_, r)| r.caller == caller)
            .map(|(id, _)| *id)
            .collect();
        for id in &ids {
            self.records.remove(id);
        }
        ids
    }
}

static PATCH_BOOKKEEPER: Mutex<PatchBookkeeper> = Mutex::new(PatchBookkeeper {
    next_id: 0,
    records: BTreeMap::new(),
});

#[wasm_bindgen(js_name = parseAddonJsDoc)]
pub fn parse_addon_jsdoc_wasm(source: &str, filename: Option<String>) -> Result<JsValue, JsValue> {
    let path_buf = filename.as_deref().map(Path::new);
    let meta = AddonMeta::parse_from_source(source, path_buf)
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    serde_wasm_bindgen::to_value(&meta).map_err(|e| JsValue::from_str(&e.to_string()))
}

#[wasm_bindgen(js_name = analyzePluginSource)]
pub fn analyze_plugin_source_wasm(source: &str) -> Result<JsValue, JsValue> {
    let report = analyze_js_plugin(source);
    serde_wasm_bindgen::to_value(&report).map_err(|e| JsValue::from_str(&e.to_string()))
}

#[wasm_bindgen(js_name = compileThemeCss)]
pub fn compile_theme_css_wasm(
    css: &str,
    filename: Option<String>,
    require_meta: bool,
) -> Result<JsValue, JsValue> {
    let path_buf = filename.as_deref().map(Path::new);
    let compiled = compile_css_stylesheet(css, path_buf, require_meta)
        .map_err(|e| JsValue::from_str(&e.to_string()))?;
    serde_wasm_bindgen::to_value(&compiled).map_err(|e| JsValue::from_str(&e.to_string()))
}

#[wasm_bindgen(js_name = registerPatchRecord)]
pub fn register_patch_record_wasm(
    caller: String,
    target_label: String,
    method_name: String,
    phase: &str,
) -> u64 {
    let p = match phase {
        "before" => PatchPhase::Before,
        "instead" => PatchPhase::Instead,
        _ => PatchPhase::After,
    };
    PATCH_BOOKKEEPER
        .lock()
        .register(caller, target_label, method_name, p)
}

#[wasm_bindgen(js_name = unregisterPatchRecord)]
pub fn unregister_patch_record_wasm(id: u64) -> bool {
    PATCH_BOOKKEEPER.lock().remove(id)
}

#[wasm_bindgen(js_name = drainCallerPatches)]
pub fn drain_caller_patches_wasm(caller: &str) -> Vec<u64> {
    PATCH_BOOKKEEPER.lock().drain_caller(caller)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_bookkeeper_registers_lists_and_drains_by_caller() {
        let mut bk = PatchBookkeeper::default();
        let id1 = bk.register(
            "MyPlugin".into(),
            "MessageActions".into(),
            "sendMessage".into(),
            PatchPhase::Before,
        );
        let id2 = bk.register(
            "MyPlugin".into(),
            "ChannelItem".into(),
            "render".into(),
            PatchPhase::After,
        );
        let _id3 = bk.register(
            "OtherPlugin".into(),
            "UserStore".into(),
            "getCurrentUser".into(),
            PatchPhase::After,
        );

        assert_eq!(bk.list_by_caller("MyPlugin").len(), 2);
        let drained = bk.drain_caller("MyPlugin");
        assert_eq!(drained, vec![id1, id2]);
        assert!(bk.list_by_caller("MyPlugin").is_empty());
        assert_eq!(bk.list_by_caller("OtherPlugin").len(), 1);
    }
}
