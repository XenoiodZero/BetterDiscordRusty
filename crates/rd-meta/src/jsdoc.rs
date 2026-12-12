use std::collections::BTreeMap;
use std::path::Path;

use regex::Regex;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum MetaError {
    #[error("No JSDoc metadata block (`/** ... */`) found in addon source")]
    MissingJsDocBlock,
    #[error("Malformed JSDoc metadata block (unterminated `/**`)")]
    UnterminatedJsDocBlock,
    #[error("Addon metadata is missing required `@name` field and has no fallback filename")]
    MissingName,
}

/// Represents a raw JSDoc field value, matching upstream BetterDiscord's `string | string[]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FieldValue {
    Single(String),
    Multiple(Vec<String>),
}

impl FieldValue {
    pub fn as_first_str(&self) -> &str {
        match self {
            Self::Single(s) => s.as_str(),
            Self::Multiple(list) => list.first().map(String::as_str).unwrap_or(""),
        }
    }

    pub fn push(&mut self, next: String) {
        match self {
            Self::Single(existing) => {
                let first = std::mem::take(existing);
                *self = Self::Multiple(vec![first, next]);
            }
            Self::Multiple(list) => list.push(next),
        }
    }
}

/// Structured BetterDiscord addon metadata parsed from `.plugin.js` or `.theme.css` JSDoc headers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddonMeta {
    pub id: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_link: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub invite: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub donate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patreon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_url: Option<String>,
    pub format: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, FieldValue>,
}

impl AddonMeta {
    /// Parses BetterDiscord JSDoc metadata from source text, falling back to `filename` for `id`/`name`
    /// when `@name` is omitted (matching upstream `AddonManager` recovery behavior).
    pub fn parse_from_source(source: &str, filename: Option<&Path>) -> Result<Self, MetaError> {
        let mut fields = parse_jsdoc_raw(source)?;

        let fallback_stem = filename.and_then(|p| {
            let file_name = p.file_name()?.to_str()?;
            Some(
                file_name
                    .trim_end_matches(".plugin.js")
                    .trim_end_matches(".theme.css")
                    .trim_end_matches(".plugin.wasm")
                    .trim_end_matches(".wasm")
                    .to_string(),
            )
        });

        let take_str = |map: &mut BTreeMap<String, FieldValue>, key: &str| -> Option<String> {
            map.remove(key)
                .map(|v| v.as_first_str().trim().to_string())
                .filter(|s| !s.is_empty())
        };

        let name = take_str(&mut fields, "name")
            .or_else(|| fallback_stem.clone())
            .ok_or(MetaError::MissingName)?;

        let id = fallback_stem.unwrap_or_else(|| name.clone());
        let author = take_str(&mut fields, "author").unwrap_or_else(|| "Unknown".to_string());
        let version = take_str(&mut fields, "version").unwrap_or_else(|| "0.0.0".to_string());
        let description = take_str(&mut fields, "description").unwrap_or_default();
        let author_id = take_str(&mut fields, "authorId");
        let author_link = take_str(&mut fields, "authorLink");
        let website = take_str(&mut fields, "website");
        let source_url = take_str(&mut fields, "source");
        let invite = take_str(&mut fields, "invite");
        let donate = take_str(&mut fields, "donate");
        let patreon = take_str(&mut fields, "patreon");
        let update_url = take_str(&mut fields, "updateUrl");
        let format = take_str(&mut fields, "format").unwrap_or_else(|| "jsdoc".to_string());

        Ok(Self {
            id,
            name,
            author,
            version,
            description,
            author_id,
            author_link,
            website,
            source: source_url,
            invite,
            donate,
            patreon,
            update_url,
            format,
            extra: fields,
        })
    }

    /// Parses `@version` as a strict Semantic Version when valid.
    pub fn parsed_semver(&self) -> Option<semver::Version> {
        let trimmed = self.version.trim().trim_start_matches('v');
        semver::Version::parse(trimmed).ok()
    }
}

/// Exact port of BetterDiscord's `src/common/utils/jsdoc.ts` `parseJsDoc`.
pub fn parse_jsdoc_raw(text: &str) -> Result<BTreeMap<String, FieldValue>, MetaError> {
    let (_, after_open) = text.split_once("/**").ok_or(MetaError::MissingJsDocBlock)?;
    let (block, _) = after_open
        .split_once("*/")
        .ok_or(MetaError::UnterminatedJsDocBlock)?;

    let split_re =
        Regex::new(r"[^\S\r\n]*?\r?(?:\r\n|\n)[^\S\r\n]*?\*[^\S\r\n]?").expect("valid jsdoc regex");

    let mut out: BTreeMap<String, FieldValue> = BTreeMap::new();
    let mut field = String::new();
    let mut accum = String::new();

    let flush = |out: &mut BTreeMap<String, FieldValue>, field: &str, accum: &str| {
        if field.is_empty() {
            return;
        }
        let trimmed = accum.trim().to_string();
        if let Some(existing) = out.get_mut(field) {
            existing.push(trimmed);
        } else {
            out.insert(field.to_string(), FieldValue::Single(trimmed));
        }
    };

    for raw_line in split_re.split(block) {
        // Also trim leading ` * ` if the opening `/**` had content or leading spaces on line 0
        let line = raw_line.trim_start_matches(['\r', '\n']);
        if line.is_empty() {
            continue;
        }

        let mut chars = line.chars();
        let first = chars.next();
        let second = chars.next();

        if first == Some('@') && second != Some(' ') && second.is_some() {
            flush(&mut out, &field, &accum);
            if let Some(space_idx) = line.find(' ') {
                field = line[1..space_idx].to_string();
                accum = line[space_idx + 1..].replace("\\n", "\n");
            } else {
                field = line[1..].to_string();
                accum.clear();
            }
        } else {
            let unescaped = line.replacen("\\n", "\n", 1);
            let unescaped = if let Some(stripped) = unescaped.strip_prefix("\\@") {
                format!("@{stripped}")
            } else {
                unescaped
            };
            accum.push(' ');
            accum.push_str(&unescaped);
        }
    }

    flush(&mut out, &field, &accum);
    out.insert(
        "format".to_string(),
        FieldValue::Single("jsdoc".to_string()),
    );
    Ok(out)
}
