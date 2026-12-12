//! BetterDiscord JSDoc metadata parser and static JS capability analyzer.

pub mod analyzer;
pub mod jsdoc;

pub use analyzer::{analyze_js_plugin, JsCapabilityReport, PluginCapability, RuntimeCompatibility};
pub use jsdoc::{parse_jsdoc_raw, AddonMeta, FieldValue, MetaError};

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn parses_standard_betterdiscord_jsdoc_header() {
        let src = r#"/**
 * @name ClearVision
 * @author ClearVision Team
 * @version 6.9.0
 * @description Customizable translucent theme for Discord.
 * @source https://github.com/ClearVision/ClearVision-v6
 * @website https://clearvision.github.io
 * @invite dHaSxn3
 */
:root { --main-color: #2780e6; }
"#;

        let meta = AddonMeta::parse_from_source(src, Some(Path::new("ClearVision.theme.css")))
            .expect("valid metadata");
        assert_eq!(meta.id, "ClearVision");
        assert_eq!(meta.name, "ClearVision");
        assert_eq!(meta.author, "ClearVision Team");
        assert_eq!(meta.version, "6.9.0");
        assert_eq!(meta.parsed_semver(), Some(semver::Version::new(6, 9, 0)));
        assert_eq!(
            meta.description,
            "Customizable translucent theme for Discord."
        );
        assert_eq!(meta.invite.as_deref(), Some("dHaSxn3"));
        assert_eq!(meta.format, "jsdoc");
    }

    #[test]
    fn handles_multiline_values_escaped_tags_and_duplicate_keys() {
        let src = r#"/**
 * @name MultiLinePlugin
 * @author Alice
 * @author Bob
 * @version 1.2.3
 * @description First line\nSecond line
 * \@notATag continuation
 */
module.exports = class {};"#;

        let raw = parse_jsdoc_raw(src).expect("raw parse");
        assert_eq!(
            raw.get("author"),
            Some(&FieldValue::Multiple(vec![
                "Alice".to_string(),
                "Bob".to_string()
            ]))
        );

        let meta = AddonMeta::parse_from_source(src, None).expect("meta parse");
        assert_eq!(meta.name, "MultiLinePlugin");
        assert_eq!(meta.author, "Alice");
        assert!(meta.description.contains("First line\nSecond line"));
        assert!(meta.description.contains("@notATag continuation"));
    }

    #[test]
    fn classifies_headless_vs_electron_only_js_plugins() {
        let headless_plugin = r#"/**
 * @name AutoBackupConfig
 * @author Xenoi
 * @version 1.0.0
 * @description Uses only BdApi.Data, Logger, and showToast.
 */
// BdApi.Webpack is only mentioned in this comment!
module.exports = class AutoBackupConfig {
    start() {
        const count = (BdApi.Data.load("AutoBackupConfig", "runs") || 0) + 1;
        BdApi.Data.save("AutoBackupConfig", "runs", count);
        BdApi.UI.showToast("Loaded!", { type: "success" });
    }
    stop() {}
};"#;

        let report = analyze_js_plugin(headless_plugin);
        assert_eq!(report.compatibility, RuntimeCompatibility::Universal);
        assert!(report.capabilities.contains(&PluginCapability::BdData));
        assert!(!report
            .capabilities
            .contains(&PluginCapability::WebpackSearch));

        let electron_plugin = r#"/**
 * @name ReactDomPatcher
 * @version 1.0.0
 */
module.exports = class ReactDomPatcher {
    start() {
        const mod = BdApi.Webpack.getByKeys("sendMessage");
        BdApi.Patcher.after("ReactDomPatcher", mod, "sendMessage", () => {});
        const el = document.querySelector(".chat");
    }
    stop() { BdApi.Patcher.unpatchAll("ReactDomPatcher"); }
};"#;

        let electron_report = analyze_js_plugin(electron_plugin);
        match electron_report.compatibility {
            RuntimeCompatibility::ElectronOnly { reasons } => {
                assert!(reasons.len() >= 3);
            }
            RuntimeCompatibility::Universal => panic!("expected ElectronOnly classification"),
        }
    }
}
