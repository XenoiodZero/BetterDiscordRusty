use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Capabilities detected via static analysis of a `.plugin.js` file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCapability {
    BdData,
    BdLogger,
    BdNet,
    BdToastOrAlert,
    BdAddonControl,
    BdCommands,
    WebpackSearch,
    FunctionPatcher,
    ReactFiberOrHooks,
    DomManipulation,
    ContextMenuPatch,
    NodeFilesystem,
    NodeProcessOrChildProcess,
    ElectronOrDiscordNative,
}

impl PluginCapability {
    /// Returns `true` if this capability requires Discord's Electron/Chromium/V8 runtime
    /// and cannot run inside native Project Phoenix (Rust + GPUI).
    pub fn requires_electron(self) -> bool {
        matches!(
            self,
            Self::WebpackSearch
                | Self::FunctionPatcher
                | Self::ReactFiberOrHooks
                | Self::DomManipulation
                | Self::ContextMenuPatch
                | Self::NodeProcessOrChildProcess
                | Self::ElectronOrDiscordNative
        )
    }

    pub fn human_reason(self) -> &'static str {
        match self {
            Self::WebpackSearch => {
                "Queries internal Electron Webpack module bundles (`BdApi.Webpack`)"
            }
            Self::FunctionPatcher => {
                "Monkey-patches runtime JS objects/components (`BdApi.Patcher`)"
            }
            Self::ReactFiberOrHooks => {
                "Traverses or renders React/Fiber component trees (`React` / `ReactUtils`)"
            }
            Self::DomManipulation => {
                "Mutates browser HTML DOM or CSS stylesheets (`document` / `BdApi.DOM`)"
            }
            Self::ContextMenuPatch => {
                "Patches Discord React ContextMenu components (`BdApi.ContextMenu`)"
            }
            Self::NodeProcessOrChildProcess => {
                "Invokes Node.js `child_process` or privileged OS process APIs"
            }
            Self::ElectronOrDiscordNative => {
                "Calls `electron` or `DiscordNative` bindings directly"
            }
            Self::NodeFilesystem => "Uses Node.js `fs` module directly",
            Self::BdData => "Persists plugin configuration via `BdApi.Data`",
            Self::BdLogger => "Writes structured logs via `BdApi.Logger`",
            Self::BdNet => "Performs HTTP requests via `BdApi.Net`",
            Self::BdToastOrAlert => "Displays notifications/alerts via `BdApi.UI`",
            Self::BdAddonControl => {
                "Queries plugin/theme state via `BdApi.Plugins` / `BdApi.Themes`"
            }
            Self::BdCommands => "Registers client slash commands via `BdApi.Commands`",
        }
    }
}

/// Target runtime compatibility classification for an addon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tier", rename_all = "snake_case")]
pub enum RuntimeCompatibility {
    /// Runs on both Discord Electron and Project Phoenix (via Wasm or `rd-js-bridge` Boa runtime).
    Universal,
    /// Runs with 100% parity on Discord Electron; flagged as incompatible on Project Phoenix GPUI.
    ElectronOnly { reasons: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JsCapabilityReport {
    pub compatibility: RuntimeCompatibility,
    pub capabilities: BTreeSet<PluginCapability>,
}

/// Strips JS single-line (`//...`) and block (`/*...*/`) comments while keeping code & string tokens
/// intact so commented-out `BdApi.Webpack` mentions do not trigger false positives.
fn strip_js_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut i = 0;
    let len = bytes.len();

    while i < len {
        let b = bytes[i];
        // String literals ('...', "...", `...`)
        if b == b'\'' || b == b'"' || b == b'`' {
            let quote = b;
            out.push(quote as char);
            i += 1;
            while i < len {
                let c = bytes[i];
                out.push(c as char);
                if c == b'\\' && i + 1 < len {
                    i += 1;
                    out.push(bytes[i] as char);
                } else if c == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }

        // Line comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // Block comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            out.push(' ');
            continue;
        }

        out.push(b as char);
        i += 1;
    }

    out
}

/// Analyzes a `.plugin.js` source string in sub-millisecond time to determine its required capabilities
/// and whether it can execute inside native Project Phoenix (`rd-js-bridge`) or requires Electron.
pub fn analyze_js_plugin(source: &str) -> JsCapabilityReport {
    let code = strip_js_comments(source);
    let mut caps = BTreeSet::new();

    let checks: &[(&[&str], PluginCapability)] = &[
        (
            &[
                "Webpack",
                "webpackChunkdiscord_app",
                "findModuleByProps",
                "getByKeys",
                "getByStrings",
            ],
            PluginCapability::WebpackSearch,
        ),
        (
            &["Patcher", ".before(", ".instead("],
            PluginCapability::FunctionPatcher,
        ),
        (
            &[
                "ReactUtils",
                "ReactDOM",
                "React.createElement",
                "getInternalInstance",
                "getOwnerInstance",
                "__reactFiber$",
                "BdApi.Hooks",
            ],
            PluginCapability::ReactFiberOrHooks,
        ),
        (
            &[
                "document.querySelector",
                "document.getElementById",
                "document.createElement",
                "document.head",
                "document.body",
                "MutationObserver",
                "BdApi.DOM",
                ".injectStyle(",
                "addStyle(",
            ],
            PluginCapability::DomManipulation,
        ),
        (&["ContextMenu"], PluginCapability::ContextMenuPatch),
        (
            &[
                "require(\"child_process\")",
                "require('child_process')",
                "require(\"node:child_process\")",
            ],
            PluginCapability::NodeProcessOrChildProcess,
        ),
        (
            &[
                "require(\"electron\")",
                "require('electron')",
                "DiscordNative",
            ],
            PluginCapability::ElectronOrDiscordNative,
        ),
        (
            &["require(\"fs\")", "require('fs')", "require(\"node:fs\")"],
            PluginCapability::NodeFilesystem,
        ),
        (
            &[
                "BdApi.Data",
                ".Data.load",
                ".Data.save",
                "loadData(",
                "saveData(",
            ],
            PluginCapability::BdData,
        ),
        (&["BdApi.Logger", ".Logger."], PluginCapability::BdLogger),
        (&["BdApi.Net", ".Net.fetch"], PluginCapability::BdNet),
        (
            &["showToast", "BdApi.UI.alert", "showConfirmationModal"],
            PluginCapability::BdToastOrAlert,
        ),
        (
            &["BdApi.Plugins", "BdApi.Themes"],
            PluginCapability::BdAddonControl,
        ),
        (
            &["BdApi.Commands", ".Commands.register"],
            PluginCapability::BdCommands,
        ),
    ];

    for (patterns, capability) in checks {
        if patterns.iter().any(|pat| code.contains(pat)) {
            caps.insert(*capability);
        }
    }

    let reasons: Vec<String> = caps
        .iter()
        .copied()
        .filter(|c| c.requires_electron())
        .map(|c| c.human_reason().to_string())
        .collect();

    let compatibility = if reasons.is_empty() {
        RuntimeCompatibility::Universal
    } else {
        RuntimeCompatibility::ElectronOnly { reasons }
    };

    JsCapabilityReport {
        compatibility,
        capabilities: caps,
    }
}
