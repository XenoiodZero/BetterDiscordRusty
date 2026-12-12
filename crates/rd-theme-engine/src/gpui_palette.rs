use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Normalized sRGB + Alpha color (`0.0..=1.0`) suitable for GPU shaders and GPUI color structs.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RgbaColor {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl RgbaColor {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_u8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
            a: f32::from(a) / 255.0,
        }
    }

    /// Converts RGBA to GPUI's native `Hsla` representation (`h, s, l, a` all in `0.0..=1.0`).
    pub fn to_gpui_hsla(self) -> GpuiHsla {
        let max = self.r.max(self.g).max(self.b);
        let min = self.r.min(self.g).min(self.b);
        let l = (max + min) * 0.5;

        if (max - min).abs() < f32::EPSILON {
            return GpuiHsla {
                h: 0.0,
                s: 0.0,
                l,
                a: self.a,
            };
        }

        let d = max - min;
        let s = if l > 0.5 {
            d / (2.0 - max - min)
        } else {
            d / (max + min)
        };

        let mut h = if (max - self.r).abs() < f32::EPSILON {
            (self.g - self.b) / d + if self.g < self.b { 6.0 } else { 0.0 }
        } else if (max - self.g).abs() < f32::EPSILON {
            (self.b - self.r) / d + 2.0
        } else {
            (self.r - self.g) / d + 4.0
        };
        h /= 6.0;

        GpuiHsla {
            h: h.clamp(0.0, 1.0),
            s: s.clamp(0.0, 1.0),
            l: l.clamp(0.0, 1.0),
            a: self.a.clamp(0.0, 1.0),
        }
    }
}

/// Memory-layout-compatible (`#[repr(C)]`) GPUI `Hsla` struct (`h, s, l, a: f32` in `0.0..=1.0`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GpuiHsla {
    pub h: f32,
    pub s: f32,
    pub l: f32,
    pub a: f32,
}

/// Transpiled Project Phoenix GPUI theme palette derived from a BetterDiscord `.theme.css` file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GpuiThemePalette {
    pub background_primary: Option<RgbaColor>,
    pub background_secondary: Option<RgbaColor>,
    pub background_secondary_alt: Option<RgbaColor>,
    pub background_tertiary: Option<RgbaColor>,
    pub background_floating: Option<RgbaColor>,
    pub brand_accent: Option<RgbaColor>,
    pub brand_hover: Option<RgbaColor>,
    pub text_normal: Option<RgbaColor>,
    pub text_muted: Option<RgbaColor>,
    pub text_link: Option<RgbaColor>,
    pub header_primary: Option<RgbaColor>,
    pub header_secondary: Option<RgbaColor>,
    pub interactive_normal: Option<RgbaColor>,
    pub interactive_hover: Option<RgbaColor>,
    pub interactive_active: Option<RgbaColor>,
    pub channels_default: Option<RgbaColor>,
    pub scrollbar_thumb: Option<RgbaColor>,
    pub status_positive: Option<RgbaColor>,
    pub status_warning: Option<RgbaColor>,
    pub status_danger: Option<RgbaColor>,
    pub font_primary: Option<String>,
    pub font_code: Option<String>,
    pub corner_radius_px: Option<f32>,
    /// All resolved `--*` color tokens available for custom GPUI views and plugins.
    pub resolved_colors: BTreeMap<String, RgbaColor>,
}

impl GpuiThemePalette {
    /// Builds a GPUI palette from resolved CSS custom properties (`--*`).
    pub fn from_resolved_variables(vars: &BTreeMap<String, String>) -> Self {
        let mut resolved_colors = BTreeMap::new();
        for (k, v) in vars {
            if let Some(color) = parse_css_color(v) {
                resolved_colors.insert(k.clone(), color);
            }
        }

        let pick_color = |candidates: &[&str]| -> Option<RgbaColor> {
            candidates
                .iter()
                .find_map(|key| resolved_colors.get(*key).copied())
        };

        let pick_text = |candidates: &[&str]| -> Option<String> {
            candidates
                .iter()
                .find_map(|key| vars.get(*key))
                .map(|s| s.trim().trim_matches(['"', '\'']).to_string())
                .filter(|s| !s.is_empty())
        };

        let corner_radius_px = ["--radius-md", "--border-radius", "--radius"]
            .iter()
            .find_map(|k| vars.get(*k))
            .and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok());

        Self {
            background_primary: pick_color(&[
                "--background-primary",
                "--bg-overlay-chat",
                "--bg-4",
                "--main-bg",
            ]),
            background_secondary: pick_color(&[
                "--background-secondary",
                "--bg-overlay-2",
                "--bg-3",
            ]),
            background_secondary_alt: pick_color(&["--background-secondary-alt", "--bg-overlay-3"]),
            background_tertiary: pick_color(&["--background-tertiary", "--bg-2"]),
            background_floating: pick_color(&["--background-floating", "--bg-1"]),
            brand_accent: pick_color(&[
                "--brand-experiment",
                "--brand-500",
                "--main-color",
                "--accent-color",
                "--accent-1",
            ]),
            brand_hover: pick_color(&[
                "--brand-experiment-560",
                "--brand-560",
                "--hover-color",
                "--accent-2",
            ]),
            text_normal: pick_color(&["--text-normal", "--text-3"]),
            text_muted: pick_color(&["--text-muted", "--text-4"]),
            text_link: pick_color(&["--text-link", "--main-color"]),
            header_primary: pick_color(&["--header-primary", "--text-1"]),
            header_secondary: pick_color(&["--header-secondary", "--text-2"]),
            interactive_normal: pick_color(&["--interactive-normal"]),
            interactive_hover: pick_color(&["--interactive-hover"]),
            interactive_active: pick_color(&["--interactive-active"]),
            channels_default: pick_color(&["--channels-default"]),
            scrollbar_thumb: pick_color(&["--scrollbar-thin-thumb", "--scrollbar-auto-thumb"]),
            status_positive: pick_color(&["--status-positive", "--green-360", "--online-color"]),
            status_warning: pick_color(&["--status-warning", "--yellow-360", "--idle-color"]),
            status_danger: pick_color(&["--status-danger", "--red-400", "--dnd-color"]),
            font_primary: pick_text(&["--font-primary", "--font", "--main-font"]),
            font_code: pick_text(&["--font-code", "--code-font"]),
            corner_radius_px,
            resolved_colors,
        }
    }

    /// Count of core semantic Phoenix GPUI slots populated by this theme.
    pub fn mapped_core_slot_count(&self) -> usize {
        [
            self.background_primary,
            self.background_secondary,
            self.background_secondary_alt,
            self.background_tertiary,
            self.background_floating,
            self.brand_accent,
            self.brand_hover,
            self.text_normal,
            self.text_muted,
            self.text_link,
            self.header_primary,
            self.header_secondary,
            self.interactive_normal,
            self.interactive_hover,
            self.interactive_active,
            self.channels_default,
            self.scrollbar_thumb,
            self.status_positive,
            self.status_warning,
            self.status_danger,
        ]
        .into_iter()
        .flatten()
        .count()
    }
}

/// Parses standard CSS color notations (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `rgb()`, `rgba()`, `hsl()`, `hsla()`).
pub fn parse_css_color(raw: &str) -> Option<RgbaColor> {
    let s = raw.trim().trim_end_matches("!important").trim();
    if s.eq_ignore_ascii_case("transparent") {
        return Some(RgbaColor::new(0.0, 0.0, 0.0, 0.0));
    }
    if s.eq_ignore_ascii_case("white") {
        return Some(RgbaColor::new(1.0, 1.0, 1.0, 1.0));
    }
    if s.eq_ignore_ascii_case("black") {
        return Some(RgbaColor::new(0.0, 0.0, 0.0, 1.0));
    }

    if let Some(hex_str) = s.strip_prefix('#') {
        return match hex_str.len() {
            3 => {
                let r = u8::from_str_radix(&hex_str[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex_str[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex_str[2..3], 16).ok()? * 17;
                Some(RgbaColor::from_u8(r, g, b, 255))
            }
            4 => {
                let r = u8::from_str_radix(&hex_str[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex_str[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex_str[2..3], 16).ok()? * 17;
                let a = u8::from_str_radix(&hex_str[3..4], 16).ok()? * 17;
                Some(RgbaColor::from_u8(r, g, b, a))
            }
            6 => {
                let r = u8::from_str_radix(&hex_str[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex_str[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex_str[4..6], 16).ok()?;
                Some(RgbaColor::from_u8(r, g, b, 255))
            }
            8 => {
                let r = u8::from_str_radix(&hex_str[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex_str[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex_str[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex_str[6..8], 16).ok()?;
                Some(RgbaColor::from_u8(r, g, b, a))
            }
            _ => None,
        };
    }

    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let normalized = inner.replace(['/', ','], " ");
        let parts: Vec<&str> = normalized.split_whitespace().collect();
        if parts.len() < 3 {
            return None;
        }
        let r = parse_channel_u8(parts[0])?;
        let g = parse_channel_u8(parts[1])?;
        let b = parse_channel_u8(parts[2])?;
        let a = if let Some(alpha_str) = parts.get(3) {
            parse_alpha(alpha_str)?
        } else {
            1.0
        };
        return Some(RgbaColor::new(
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            a,
        ));
    }

    if let Some(inner) = lower
        .strip_prefix("hsla(")
        .or_else(|| lower.strip_prefix("hsl("))
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let normalized = inner.replace(['/', ','], " ");
        let parts: Vec<&str> = normalized.split_whitespace().collect();
        if parts.len() < 3 {
            return None;
        }
        let h_deg: f32 = parts[0].trim_end_matches("deg").parse().ok()?;
        let sat = parts[1].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
        let light = parts[2].trim_end_matches('%').parse::<f32>().ok()? / 100.0;
        let alpha = if let Some(alpha_str) = parts.get(3) {
            parse_alpha(alpha_str)?
        } else {
            1.0
        };
        let (r, g, b) = hsl_to_rgb(h_deg.rem_euclid(360.0) / 360.0, sat, light);
        return Some(RgbaColor::new(r, g, b, alpha));
    }

    None
}

fn parse_channel_u8(part: &str) -> Option<u8> {
    if let Some(pct) = part.strip_suffix('%') {
        let v: f32 = pct.parse().ok()?;
        Some(((v.clamp(0.0, 100.0) / 100.0) * 255.0).round() as u8)
    } else {
        let v: f32 = part.parse().ok()?;
        Some(v.clamp(0.0, 255.0).round() as u8)
    }
}

fn parse_alpha(part: &str) -> Option<f32> {
    if let Some(pct) = part.strip_suffix('%') {
        Some((pct.parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0))
    } else {
        Some(part.parse::<f32>().ok()?.clamp(0.0, 1.0))
    }
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    if s <= f32::EPSILON {
        return (l, l, l);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue_to_rgb = |mut t: f32| -> f32 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            return p + (q - p) * 6.0 * t;
        }
        if t < 0.5 {
            return q;
        }
        if t < 2.0 / 3.0 {
            return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
        }
        p
    };
    (
        hue_to_rgb(h + 1.0 / 3.0),
        hue_to_rgb(h),
        hue_to_rgb(h - 1.0 / 3.0),
    )
}
