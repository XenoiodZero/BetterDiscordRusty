//! CSS theme parser, validator, `@import` resolver, and GPUI theme token transpiler.

pub mod gpui_palette;
pub mod parser;

pub use gpui_palette::{parse_css_color, GpuiHsla, GpuiThemePalette, RgbaColor};
#[cfg(not(target_arch = "wasm32"))]
pub use parser::compile_theme_with_imports;
pub use parser::{compile_css_stylesheet, resolve_css_var_references, CompiledTheme, ThemeError};

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn transpiles_bd_theme_variables_and_var_cascade_to_gpui_palette() {
        let css = r#"/**
 * @name MidnightRust
 * @author Xenoi
 * @version 2.1.0
 * @description Sleek dark theme for Discord Electron & Project Phoenix
 */
@import url("https://example.com/base.css");

:root {
    --accent-base: #5865f2;
    --brand-experiment: var(--accent-base);
    --background-primary: #111214;
    --background-secondary: rgb(24, 25, 28);
    --text-normal: rgba(242, 243, 245, 0.95);
    --status-positive: hsl(145, 65%, 39%);
    --font-primary: "gg sans";
    --radius-md: 10px;
}

.sidebar_c48ade > .container_ee69e0 {
    border-radius: 12px;
}
"#;

        let compiled = compile_css_stylesheet(css, Some(Path::new("MidnightRust.theme.css")), true)
            .expect("compile theme");

        assert_eq!(compiled.meta.as_ref().unwrap().name, "MidnightRust");
        assert_eq!(compiled.imports, vec!["https://example.com/base.css"]);
        assert_eq!(compiled.dom_selector_rule_count, 1);

        let brand = compiled
            .phoenix_palette
            .brand_accent
            .expect("brand_accent resolved through var()");
        assert_eq!(brand, RgbaColor::from_u8(0x58, 0x65, 0xf2, 0xff));

        let bg_primary = compiled
            .phoenix_palette
            .background_primary
            .expect("background_primary");
        assert_eq!(bg_primary, RgbaColor::from_u8(0x11, 0x12, 0x14, 0xff));

        assert_eq!(
            compiled.phoenix_palette.font_primary.as_deref(),
            Some("gg sans")
        );
        assert_eq!(compiled.phoenix_palette.corner_radius_px, Some(10.0));
        assert!(compiled.phoenix_palette.mapped_core_slot_count() >= 4);

        let hsla = brand.to_gpui_hsla();
        assert!((hsla.a - 1.0).abs() < 1e-5);
        assert!(hsla.s > 0.8);
    }
}
