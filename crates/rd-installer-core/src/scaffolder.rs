use std::path::{Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ScaffoldError {
    #[error("Failed to create Rust plugin project files: {0}")]
    Io(#[from] std::io::Error),
    #[error("Plugin directory `{0}` already exists and is non-empty")]
    AlreadyExists(PathBuf),
}

/// Scaffolds a ready-to-compile Rust `.wasm` plugin crate for RustyDiscord (`rdcli plugin new`).
pub fn scaffold_rust_wasm_plugin(
    parent_dir: &Path,
    plugin_name: &str,
    author: &str,
) -> Result<PathBuf, ScaffoldError> {
    let crate_slug: String = plugin_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();

    let struct_ident: String = plugin_name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(|seg| {
            let mut chars = seg.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect();

    let project_dir = parent_dir.join(&crate_slug);
    if project_dir.exists()
        && std::fs::read_dir(&project_dir)
            .map(|mut i| i.next().is_some())
            .unwrap_or(false)
    {
        return Err(ScaffoldError::AlreadyExists(project_dir));
    }

    std::fs::create_dir_all(project_dir.join("src"))?;
    std::fs::create_dir_all(project_dir.join(".cargo"))?;

    let cargo_toml = format!(
        r#"[package]
name = "{crate_slug}"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
rd-plugin-sdk = {{ git = "https://github.com/BetterDiscord/BetterDiscord", branch = "main" }}
serde = {{ version = "1.0", features = ["derive"] }}
serde_json = "1.0"
"#
    );

    let cargo_config = r#"[build]
target = "wasm32-unknown-unknown"
"#;

    let lib_rs = format!(
        r#"use rd_plugin_sdk::prelude::*;

#[rd_plugin(
    name = "{plugin_name}",
    author = "{author}",
    version = "0.1.0",
    description = "Sandboxed Rust/Wasm plugin for RustyDiscord (Electron & Project Phoenix)",
    permissions = ["storage", "ui:toast"]
)]
#[derive(Default)]
pub struct {struct_ident};

impl RustyPlugin for {struct_ident} {{
    fn on_start(&mut self, ctx: &PluginContext) -> PluginResult<()> {{
        ctx.log_info("{plugin_name} started!");
        ctx.show_toast("{plugin_name} enabled!", ToastKind::Success);
        Ok(())
    }}

    fn on_stop(&mut self, ctx: &PluginContext) -> PluginResult<()> {{
        ctx.log_info("{plugin_name} stopped.");
        Ok(())
    }}

    fn on_event(&mut self, _ctx: &PluginContext, _event: DiscordEvent) -> PluginResult<Option<String>> {{
        Ok(None)
    }}
}}
"#
    );

    std::fs::write(project_dir.join("Cargo.toml"), cargo_toml)?;
    std::fs::write(project_dir.join(".cargo").join("config.toml"), cargo_config)?;
    std::fs::write(project_dir.join("src").join("lib.rs"), lib_rs)?;

    Ok(project_dir)
}
