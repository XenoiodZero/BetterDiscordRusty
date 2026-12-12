use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use cssparser::{Parser, ParserInput, Token};
use rd_meta::{AddonMeta, MetaError};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::gpui_palette::GpuiThemePalette;

#[derive(Debug, Error)]
pub enum ThemeError {
    #[error("Failed to parse theme JSDoc metadata: {0}")]
    Meta(#[from] MetaError),
    #[error("I/O error handling theme stylesheet: {0}")]
    Io(#[from] std::io::Error),
    #[error("Failed to fetch remote `@import` stylesheet `{url}`: {reason}")]
    ImportFetch { url: String, reason: String },
}

/// Complete parsed & analyzed representation of a BetterDiscord `.theme.css` or `custom.css`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledTheme {
    pub meta: Option<AddonMeta>,
    pub raw_css: String,
    /// Full CSS with resolved `@import` stylesheets inlined (ready for Electron `<bd-themes>`).
    pub bundled_electron_css: String,
    pub imports: Vec<String>,
    pub raw_variables: BTreeMap<String, String>,
    pub resolved_variables: BTreeMap<String, String>,
    /// Number of non-root structural DOM rules (e.g., `.sidebar > .container`) that apply on Electron
    /// but have no DOM equivalent on native Project Phoenix GPUI.
    pub dom_selector_rule_count: usize,
    /// Transpiled GPUI color/font/radius palette ready for native Project Phoenix injection.
    pub phoenix_palette: GpuiThemePalette,
}

impl CompiledTheme {
    /// Returns human-readable compatibility notes when running this theme on Project Phoenix (Rust + GPUI).
    pub fn phoenix_compatibility_summary(&self) -> String {
        let slots = self.phoenix_palette.mapped_core_slot_count();
        let total_colors = self.phoenix_palette.resolved_colors.len();
        if self.dom_selector_rule_count == 0 {
            format!(
                "Full GPUI token theme ({slots} core slots, {total_colors} color variables mapped)"
            )
        } else {
            format!(
                "Partial GPUI support: {slots} core slots & {total_colors} color tokens mapped; {} DOM-specific CSS selector rules skipped (no HTML DOM in Phoenix)",
                self.dom_selector_rule_count
            )
        }
    }
}

/// Parses a CSS stylesheet using Mozilla Servo's `cssparser` to extract `@import` URLs,
/// `:root`/theme custom properties (`--*`), and DOM selector counts.
pub fn compile_css_stylesheet(
    css: &str,
    filename: Option<&Path>,
    require_meta: bool,
) -> Result<CompiledTheme, ThemeError> {
    let meta = match AddonMeta::parse_from_source(css, filename) {
        Ok(m) => Some(m),
        Err(e) if require_meta => return Err(ThemeError::Meta(e)),
        Err(_) => None,
    };

    let mut imports = Vec::new();
    let mut raw_variables = BTreeMap::new();
    let mut dom_selector_rule_count = 0usize;

    extract_css_tokens(
        css,
        &mut imports,
        &mut raw_variables,
        &mut dom_selector_rule_count,
    );

    let resolved_variables = resolve_css_var_references(&raw_variables);
    let phoenix_palette = GpuiThemePalette::from_resolved_variables(&resolved_variables);

    Ok(CompiledTheme {
        meta,
        raw_css: css.to_string(),
        bundled_electron_css: css.to_string(),
        imports,
        raw_variables,
        resolved_variables,
        dom_selector_rule_count,
        phoenix_palette,
    })
}

/// Compiles a theme and optionally fetches + caches remote `https://` `@import` stylesheets
/// so variable overrides defined in upstream base stylesheets (like ClearVision/Midnight base imports)
/// also resolve into `phoenix_palette` and `bundled_electron_css`.
#[cfg(not(target_arch = "wasm32"))]
pub fn compile_theme_with_imports(
    css: &str,
    filename: Option<&Path>,
    cache_dir: Option<&Path>,
    max_depth: usize,
) -> Result<CompiledTheme, ThemeError> {
    let meta = Some(AddonMeta::parse_from_source(css, filename)?);
    let mut visited = BTreeSet::new();
    let bundled = inline_remote_imports(css, cache_dir, max_depth, &mut visited);

    let mut compiled = compile_css_stylesheet(&bundled, filename, false)?;
    compiled.meta = meta;
    compiled.raw_css = css.to_string();
    compiled.bundled_electron_css = bundled;
    Ok(compiled)
}

#[cfg(not(target_arch = "wasm32"))]
fn inline_remote_imports(
    css: &str,
    cache_dir: Option<&Path>,
    depth_remaining: usize,
    visited: &mut BTreeSet<String>,
) -> String {
    if depth_remaining == 0 {
        return css.to_string();
    }

    let import_re = Regex::new(
        r#"(?m)^\s*@import\s+(?:url\(\s*['"]?(https://[^'")\s]+)['"]?\s*\)|['"](https://[^'"]+)['"])\s*;?"#,
    )
    .expect("valid import regex");

    let mut output = String::with_capacity(css.len());
    let mut last_end = 0;

    for caps in import_re.captures_iter(css) {
        let m = caps.get(0).expect("full match");
        output.push_str(&css[last_end..m.start()]);
        last_end = m.end();

        let url = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|g| g.as_str())
            .unwrap_or("");

        if url.is_empty() || !visited.insert(url.to_string()) {
            continue;
        }

        match fetch_or_read_cached_css(url, cache_dir) {
            Ok(remote_css) => {
                let expanded =
                    inline_remote_imports(&remote_css, cache_dir, depth_remaining - 1, visited);
                output.push_str("\n/* --- inlined @import: ");
                output.push_str(url);
                output.push_str(" --- */\n");
                output.push_str(&expanded);
                output.push('\n');
            }
            Err(err) => {
                tracing::warn!("Preserving original @import after fetch error for {url}: {err}");
                output.push_str(m.as_str());
            }
        }
    }

    output.push_str(&css[last_end..]);
    output
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch_or_read_cached_css(url: &str, cache_dir: Option<&Path>) -> Result<String, ThemeError> {
    let cache_path = cache_dir.map(|dir| {
        let mut hasher = Sha256::new();
        hasher.update(url.as_bytes());
        let digest = hex::encode(hasher.finalize());
        dir.join(format!("{digest}.css"))
    });

    if let Some(ref path) = cache_path {
        if path.is_file() {
            if let Ok(cached) = std::fs::read_to_string(path) {
                return Ok(cached);
            }
        }
    }

    let resp = ureq::get(url)
        .set("User-Agent", "RustyDiscord-ThemeEngine/0.1")
        .call()
        .map_err(|e| ThemeError::ImportFetch {
            url: url.to_string(),
            reason: e.to_string(),
        })?;

    let body = resp.into_string().map_err(|e| ThemeError::ImportFetch {
        url: url.to_string(),
        reason: e.to_string(),
    })?;

    if let Some(path) = cache_path {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, &body);
    }

    Ok(body)
}

fn extract_css_tokens(
    css: &str,
    imports: &mut Vec<String>,
    variables: &mut BTreeMap<String, String>,
    dom_selector_rule_count: &mut usize,
) {
    let mut input = ParserInput::new(css);
    let mut parser = Parser::new(&mut input);

    let mut selector_buf = String::new();

    while !parser.is_exhausted() {
        let token = match parser.next_including_whitespace() {
            Ok(t) => t.clone(),
            Err(_) => break,
        };

        match token {
            Token::AtKeyword(ref kw) if kw.eq_ignore_ascii_case("import") => {
                selector_buf.clear();
                if let Some(url) = consume_import_rule(&mut parser) {
                    imports.push(url);
                }
            }
            Token::AtKeyword(_) => {
                selector_buf.clear();
                // For @media / @supports / @keyframes, skip prelude up to `{` or `;`
                while let Ok(t) = parser.next_including_whitespace() {
                    match t {
                        Token::Semicolon => break,
                        Token::CurlyBracketBlock => break,
                        _ => {}
                    }
                }
            }
            Token::CurlyBracketBlock => {
                let selector = selector_buf.trim().to_string();
                selector_buf.clear();

                let is_theme_root = is_root_theme_selector(&selector);
                if !selector.is_empty() && !is_theme_root {
                    *dom_selector_rule_count += 1;
                }

                let _ = parser.parse_nested_block(|block_parser| {
                    extract_declarations_from_block(block_parser, variables);
                    Ok::<(), cssparser::ParseError<'_, ()>>(())
                });
            }
            Token::Semicolon => {
                selector_buf.clear();
            }
            other => {
                append_token_text(&mut selector_buf, &other);
            }
        }
    }
}

fn is_root_theme_selector(selector: &str) -> bool {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
        return true;
    }
    trimmed.split(',').all(|part| {
        let p = part.trim();
        matches!(
            p,
            ":root"
                | "html"
                | "body"
                | ".theme-dark"
                | ".theme-light"
                | ".theme-midnight"
                | ".visual-refresh"
        ) || p.starts_with(":root")
            || p.starts_with(".theme-dark")
            || p.starts_with(".theme-light")
    })
}

fn consume_import_rule(parser: &mut Parser<'_, '_>) -> Option<String> {
    let mut found_url: Option<String> = None;
    while let Ok(tok) = parser.next_including_whitespace() {
        match tok {
            Token::QuotedString(ref s) | Token::UnquotedUrl(ref s) => {
                if found_url.is_none() {
                    found_url = Some(s.as_ref().to_string());
                }
            }
            Token::Function(ref name) if name.eq_ignore_ascii_case("url") => {
                let _ = parser.parse_nested_block(|inner| {
                    while let Ok(inner_tok) = inner.next_including_whitespace() {
                        if let Token::QuotedString(ref s) = *inner_tok {
                            if found_url.is_none() {
                                found_url = Some(s.as_ref().to_string());
                            }
                        }
                    }
                    Ok::<(), cssparser::ParseError<'_, ()>>(())
                });
            }
            Token::Semicolon => break,
            _ => {}
        }
    }
    found_url
}

fn extract_declarations_from_block(
    parser: &mut Parser<'_, '_>,
    variables: &mut BTreeMap<String, String>,
) {
    while !parser.is_exhausted() {
        // Look for `--custom-prop: <value>;`
        let prop_name = loop {
            match parser.next_including_whitespace() {
                Ok(Token::WhiteSpace(_)) | Ok(Token::Semicolon) => continue,
                Ok(Token::Ident(ref ident)) if ident.starts_with("--") => {
                    break Some(ident.as_ref().to_string());
                }
                Ok(_) => {
                    // Skip non-variable declaration up to `;`
                    while let Ok(tok) = parser.next_including_whitespace() {
                        if matches!(tok, Token::Semicolon) {
                            break;
                        }
                    }
                }
                Err(_) => break None,
            }
        };

        let Some(name) = prop_name else {
            break;
        };

        // Expect Colon
        let mut saw_colon = false;
        while let Ok(tok) = parser.next_including_whitespace() {
            match tok {
                Token::WhiteSpace(_) => continue,
                Token::Colon => {
                    saw_colon = true;
                    break;
                }
                Token::Semicolon => break,
                _ => break,
            }
        }
        if !saw_colon {
            continue;
        }

        let mut val_buf = String::new();
        while !parser.is_exhausted() {
            let tok = match parser.next_including_whitespace() {
                Ok(t) => t.clone(),
                Err(_) => break,
            };
            if matches!(tok, Token::Semicolon) {
                break;
            }
            append_token_to_css_value(&mut val_buf, &tok, parser);
        }

        let clean_val = val_buf.trim().to_string();
        if !clean_val.is_empty() {
            variables.insert(name, clean_val);
        }
    }
}

fn append_token_to_css_value(buf: &mut String, tok: &Token<'_>, parser: &mut Parser<'_, '_>) {
    match tok {
        Token::Function(ref fn_name) => {
            buf.push_str(fn_name.as_ref());
            buf.push('(');
            let _ = parser.parse_nested_block(|inner| {
                while !inner.is_exhausted() {
                    let next_tok = match inner.next_including_whitespace() {
                        Ok(t) => t.clone(),
                        Err(_) => break,
                    };
                    append_token_to_css_value(buf, &next_tok, inner);
                }
                Ok::<(), cssparser::ParseError<'_, ()>>(())
            });
            buf.push(')');
        }
        other => append_token_text(buf, other),
    }
}

fn append_token_text(buf: &mut String, tok: &Token<'_>) {
    match tok {
        Token::WhiteSpace(_) => {
            if !buf.ends_with(' ') && !buf.is_empty() {
                buf.push(' ');
            }
        }
        Token::Ident(ref s) => buf.push_str(s.as_ref()),
        Token::IDHash(ref s) | Token::Hash(ref s) => {
            buf.push('#');
            buf.push_str(s.as_ref());
        }
        Token::QuotedString(ref s) => {
            buf.push('"');
            buf.push_str(s.as_ref());
            buf.push('"');
        }
        Token::Number { value, .. } => buf.push_str(&value.to_string()),
        Token::Percentage { unit_value, .. } => {
            buf.push_str(&format!("{}%", unit_value * 100.0));
        }
        Token::Dimension {
            value, ref unit, ..
        } => {
            buf.push_str(&value.to_string());
            buf.push_str(unit.as_ref());
        }
        Token::Comma => buf.push_str(", "),
        Token::Delim(c) => buf.push(*c),
        Token::Colon => buf.push(':'),
        _ => {}
    }
}

/// Evaluates `var(--name)` and `var(--name, fallback)` references across extracted CSS custom properties.
pub fn resolve_css_var_references(raw: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let var_re = Regex::new(r"var\(\s*(--[A-Za-z0-9_-]+)\s*(?:,\s*([^)]+))?\)")
        .expect("valid css var() regex");

    let mut resolved = BTreeMap::new();
    for key in raw.keys() {
        let mut current = raw[key].clone();
        for _depth in 0..8 {
            if !current.contains("var(") {
                break;
            }
            let next = var_re
                .replace_all(&current, |caps: &regex::Captures<'_>| {
                    let ref_name = &caps[1];
                    if let Some(target) = raw.get(ref_name) {
                        target.clone()
                    } else if let Some(fallback) = caps.get(2) {
                        fallback.as_str().trim().to_string()
                    } else {
                        caps[0].to_string()
                    }
                })
                .into_owned();
            if next == current {
                break;
            }
            current = next;
        }
        resolved.insert(key.clone(), current);
    }
    resolved
}
