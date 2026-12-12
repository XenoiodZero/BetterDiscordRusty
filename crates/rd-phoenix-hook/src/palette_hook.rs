use std::sync::Arc;

use parking_lot::RwLock;
use rd_theme_engine::{GpuiHsla, GpuiThemePalette, RgbaColor};
use serde::{Deserialize, Serialize};

/// C-ABI contiguous memory representation of Project Phoenix's GPUI theme palette (`Hsla` floats in `0.0..=1.0`).
/// Can be copied directly into hooked GPUI `ThemeColors` buffers on theme reload with zero allocation.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PhoenixNativeGpuiPalette {
    pub background_primary: GpuiHsla,
    pub background_secondary: GpuiHsla,
    pub background_secondary_alt: GpuiHsla,
    pub background_tertiary: GpuiHsla,
    pub surface_floating: GpuiHsla,
    pub brand_accent: GpuiHsla,
    pub brand_hover: GpuiHsla,
    pub text_normal: GpuiHsla,
    pub text_muted: GpuiHsla,
    pub text_link: GpuiHsla,
    pub header_primary: GpuiHsla,
    pub header_secondary: GpuiHsla,
    pub interactive_normal: GpuiHsla,
    pub interactive_hover: GpuiHsla,
    pub interactive_active: GpuiHsla,
    pub scrollbar_thumb: GpuiHsla,
    pub status_positive: GpuiHsla,
    pub status_warning: GpuiHsla,
    pub status_danger: GpuiHsla,
    pub corner_radius_px: f32,
}

impl Default for PhoenixNativeGpuiPalette {
    /// Default Discord Dark GPUI fallback tokens matching Discord's Phoenix dark palette.
    fn default() -> Self {
        let hex = |r: u8, g: u8, b: u8| RgbaColor::from_u8(r, g, b, 255).to_gpui_hsla();
        Self {
            background_primary: hex(0x31, 0x33, 0x38),
            background_secondary: hex(0x2b, 0x2d, 0x31),
            background_secondary_alt: hex(0x23, 0x24, 0x28),
            background_tertiary: hex(0x1e, 0x1f, 0x22),
            surface_floating: hex(0x11, 0x12, 0x14),
            brand_accent: hex(0x58, 0x65, 0xf2),
            brand_hover: hex(0x47, 0x52, 0xc4),
            text_normal: hex(0xdb, 0xde, 0xe1),
            text_muted: hex(0x94, 0x9b, 0xa4),
            text_link: hex(0x00, 0xa8, 0xfc),
            header_primary: hex(0xf2, 0xf3, 0xf5),
            header_secondary: hex(0xb5, 0xba, 0xc1),
            interactive_normal: hex(0xb5, 0xba, 0xc1),
            interactive_hover: hex(0xdb, 0xde, 0xe1),
            interactive_active: hex(0xff, 0xff, 0xff),
            scrollbar_thumb: hex(0x1a, 0x1b, 0x1e),
            status_positive: hex(0x23, 0xa5, 0x5a),
            status_warning: hex(0xf0, 0xb2, 0x32),
            status_danger: hex(0xf2, 0x3f, 0x43),
            corner_radius_px: 8.0,
        }
    }
}

impl PhoenixNativeGpuiPalette {
    /// Overlays any CSS variables resolved from `.theme.css` / `custom.css` onto Discord's base GPUI palette.
    pub fn from_theme_palette(theme: &GpuiThemePalette) -> Self {
        let base = Self::default();
        let map_or = |opt: Option<RgbaColor>, fallback: GpuiHsla| -> GpuiHsla {
            opt.map(RgbaColor::to_gpui_hsla).unwrap_or(fallback)
        };

        Self {
            background_primary: map_or(theme.background_primary, base.background_primary),
            background_secondary: map_or(theme.background_secondary, base.background_secondary),
            background_secondary_alt: map_or(
                theme.background_secondary_alt,
                base.background_secondary_alt,
            ),
            background_tertiary: map_or(theme.background_tertiary, base.background_tertiary),
            surface_floating: map_or(theme.background_floating, base.surface_floating),
            brand_accent: map_or(theme.brand_accent, base.brand_accent),
            brand_hover: map_or(theme.brand_hover, base.brand_hover),
            text_normal: map_or(theme.text_normal, base.text_normal),
            text_muted: map_or(theme.text_muted, base.text_muted),
            text_link: map_or(theme.text_link, base.text_link),
            header_primary: map_or(theme.header_primary, base.header_primary),
            header_secondary: map_or(theme.header_secondary, base.header_secondary),
            interactive_normal: map_or(theme.interactive_normal, base.interactive_normal),
            interactive_hover: map_or(theme.interactive_hover, base.interactive_hover),
            interactive_active: map_or(theme.interactive_active, base.interactive_active),
            scrollbar_thumb: map_or(theme.scrollbar_thumb, base.scrollbar_thumb),
            status_positive: map_or(theme.status_positive, base.status_positive),
            status_warning: map_or(theme.status_warning, base.status_warning),
            status_danger: map_or(theme.status_danger, base.status_danger),
            corner_radius_px: theme.corner_radius_px.unwrap_or(base.corner_radius_px),
        }
    }
}

/// Thread-safe holder for the live GPUI palette injected into Project Phoenix's render loop.
#[derive(Clone, Default)]
pub struct PhoenixThemeBridge {
    active_palette: Arc<RwLock<PhoenixNativeGpuiPalette>>,
    revision: Arc<RwLock<u64>>,
}

impl PhoenixThemeBridge {
    pub fn new(initial: PhoenixNativeGpuiPalette) -> Self {
        Self {
            active_palette: Arc::new(RwLock::new(initial)),
            revision: Arc::new(RwLock::new(1)),
        }
    }

    pub fn update_from_theme(&self, palette: &GpuiThemePalette) -> u64 {
        let converted = PhoenixNativeGpuiPalette::from_theme_palette(palette);
        *self.active_palette.write() = converted;
        let mut rev = self.revision.write();
        *rev += 1;
        *rev
    }

    pub fn snapshot(&self) -> (u64, PhoenixNativeGpuiPalette) {
        (*self.revision.read(), *self.active_palette.read())
    }
}
