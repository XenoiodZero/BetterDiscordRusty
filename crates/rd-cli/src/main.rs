use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use rd_core::{
    AddonKind, AddonManager, DataDirMode, DiscordChannel, JsonStore, RdPaths, SafeModeGuard,
};
use rd_installer_core::{
    discover_discord_installations, install_into_discord, list_imported_libraries,
    repair_discord_install, scaffold_rust_wasm_plugin, uninstall_from_discord, DetectedRuntime,
    PayloadArtifacts, UpdaterPersistenceMonitor,
};

#[derive(Debug, Parser)]
#[command(
    name = "rdcli",
    version,
    about = "RustyDiscord CLI — installer, addon manager, and Rust/Wasm plugin toolkit for Discord (Project Phoenix & Electron)"
)]
struct Cli {
    /// Release channel (`stable`, `ptb`, `canary`, `development`).
    #[arg(short, long, default_value = "stable", global = true)]
    channel: DiscordChannel,

    /// Use isolated `%APPDATA%/RustyDiscord` instead of sharing `%APPDATA%/BetterDiscord`.
    #[arg(long, global = true)]
    isolated_data: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum AddonFilter {
    All,
    Plugins,
    Themes,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Inspect discovered Discord installations, detected runtime (Phoenix Rust/GPUI vs Electron), and addon health.
    Status {
        /// Output machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inject RustyDiscord into a local Discord installation (auto-selects Phoenix native loader or Electron ASAR).
    Install {
        /// Optional path to custom Electron payload entry.
        #[arg(long)]
        electron_payload: Option<PathBuf>,
        /// Optional path to custom compiled Phoenix proxy library (`version.dll` / `.dylib` / `.so`).
        #[arg(long)]
        phoenix_loader: Option<PathBuf>,
    },
    /// Remove RustyDiscord and restore vanilla Discord files.
    Uninstall,
    /// Clear Safe Mode crash locks, clean stale hooks, and re-apply RustyDiscord injection.
    Repair,
    /// List, enable, or disable BetterDiscord/RustyDiscord plugins and themes.
    Addons {
        #[command(subcommand)]
        action: AddonAction,
    },
    /// Scaffold a new sandboxed Rust `.wasm` plugin crate using `rd-plugin-sdk`.
    Plugin {
        #[command(subcommand)]
        action: PluginAction,
    },
    /// Watch installed Discord folders and automatically re-inject after Discord's Rust updater runs.
    WatchUpdates,
}

#[derive(Debug, Subcommand)]
enum AddonAction {
    /// List discovered plugins (`.plugin.js`, `.plugin.wasm`) and themes (`.theme.css`).
    List {
        #[arg(long, value_enum, default_value_t = AddonFilter::All)]
        kind: AddonFilter,
    },
    /// Enable a plugin or theme by ID or `@name`.
    Enable { name: String },
    /// Disable a plugin or theme by ID or `@name`.
    Disable { name: String },
}

#[derive(Debug, Subcommand)]
enum PluginAction {
    /// Create a new Rust/Wasm plugin project (`Cargo.toml` + `#[rd_plugin]` template).
    New {
        /// Plugin display name (e.g. `MessageTimestamps`).
        name: String,
        /// Plugin `@author` field.
        #[arg(short, long, default_value = "RustyDiscord Developer")]
        author: String,
        /// Output parent directory.
        #[arg(short, long, default_value = ".")]
        out: PathBuf,
    },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    let cli = Cli::parse();
    let data_mode = if cli.isolated_data {
        DataDirMode::IsolatedRustyDiscord
    } else {
        DataDirMode::SharedBetterDiscord
    };

    match cli.command {
        Commands::Status { json } => cmd_status(cli.channel, data_mode, json),
        Commands::Install {
            electron_payload,
            phoenix_loader,
        } => {
            let installs = discover_discord_installations();
            let target = installs
                .into_iter()
                .find(|i| i.channel == cli.channel)
                .with_context(|| {
                    format!(
                        "No local installation found for {}",
                        cli.channel.display_name()
                    )
                })?;

            let outcome = install_into_discord(
                &target,
                &PayloadArtifacts {
                    electron_payload_dir: electron_payload,
                    phoenix_loader_library: phoenix_loader,
                    data_mode,
                },
            )?;
            println!("[OK] {}", outcome.summary);
            println!("     Engine   : {}", outcome.runtime_badge);
            println!("     Target   : {}", outcome.target_dir.display());
            println!("     Data Dir : {}", outcome.data_dir.display());
            Ok(())
        }
        Commands::Uninstall => {
            let installs = discover_discord_installations();
            let target = installs
                .into_iter()
                .find(|i| i.channel == cli.channel)
                .with_context(|| {
                    format!(
                        "No local installation found for {}",
                        cli.channel.display_name()
                    )
                })?;
            let msg = uninstall_from_discord(&target)?;
            println!("[OK] {msg}");
            Ok(())
        }
        Commands::Repair => {
            let installs = discover_discord_installations();
            let target = installs
                .into_iter()
                .find(|i| i.channel == cli.channel)
                .with_context(|| {
                    format!(
                        "No local installation found for {}",
                        cli.channel.display_name()
                    )
                })?;
            let outcome = repair_discord_install(
                &target,
                &PayloadArtifacts {
                    data_mode,
                    ..Default::default()
                },
            )?;
            println!("[REPAIRED] {}", outcome.summary);
            Ok(())
        }
        Commands::Addons { action } => cmd_addons(cli.channel, data_mode, action),
        Commands::Plugin { action } => match action {
            PluginAction::New { name, author, out } => {
                let created = scaffold_rust_wasm_plugin(&out, &name, &author)?;
                println!(
                    "[OK] Scaffolded Rust/Wasm plugin `{name}` at {}",
                    created.display()
                );
                println!("     Build with: cargo build --release --target wasm32-unknown-unknown");
                Ok(())
            }
        },
        Commands::WatchUpdates => {
            let installs = discover_discord_installations();
            if installs.is_empty() {
                bail!("No Discord installations found on this machine to watch.");
            }
            println!(
                "Watching {} Discord installation(s) for Rust delta-updater changes (Ctrl+C to stop)...",
                installs.len()
            );
            let monitor = UpdaterPersistenceMonitor::start(
                installs,
                PayloadArtifacts {
                    data_mode,
                    ..Default::default()
                },
            )?;
            for event in monitor.reinjection_events {
                match event {
                    Ok(outcome) => println!("[AUTO-REINJECTED] {}", outcome.summary),
                    Err(err) => eprintln!("[WARN] Auto-reinjection failed: {err}"),
                }
            }
            Ok(())
        }
    }
}

fn cmd_status(channel: DiscordChannel, data_mode: DataDirMode, as_json: bool) -> Result<()> {
    let installs = discover_discord_installations();
    let paths = RdPaths::resolve(data_mode, channel)?;
    let _ = paths.ensure_directories();

    let safe_state = SafeModeGuard::new(paths.engine_state_file.clone()).load_state();
    let store = Arc::new(JsonStore::new(paths.clone()));
    let mgr = AddonManager::new(store);
    let _ = mgr.discover_all();

    let plugins = mgr.list_plugins();
    let themes = mgr.list_themes();

    if as_json {
        let phoenix_imports: Vec<serde_json::Value> = installs
            .iter()
            .filter_map(|inst| match &inst.runtime {
                DetectedRuntime::PhoenixNative {
                    executable_path, ..
                } => Some(serde_json::json!({
                    "channel": inst.channel.as_slug(),
                    "executable": executable_path,
                    "importedLibraries": list_imported_libraries(executable_path),
                })),
                _ => None,
            })
            .collect();
        let report = serde_json::json!({
            "installations": installs,
            "phoenixBinaryImports": phoenix_imports,
            "dataDir": paths.base_dir,
            "engineState": safe_state,
            "pluginCount": plugins.len(),
            "themeCount": themes.len(),
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!("=== RustyDiscord Status ===");
    println!("Data Directory : {}", paths.base_dir.display());
    println!(
        "Safe Mode      : {}",
        if safe_state.force_safe_mode || safe_state.consecutive_failed_boots >= 1 {
            "ACTIVE (hooks paused after failed boot)"
        } else {
            "Healthy"
        }
    );
    println!(
        "Addons         : {} plugin(s), {} theme(s)\n",
        plugins.len(),
        themes.len()
    );

    if installs.is_empty() {
        println!("No Discord desktop installations detected in default OS locations.");
    } else {
        println!("Detected Discord Channels:");
        for inst in &installs {
            println!(
                "  - {:<20} v{:<12} [{}] -> {} ({})",
                inst.channel.display_name(),
                inst.version,
                inst.runtime.badge_label(),
                inst.state.label(),
                inst.app_dir.display()
            );
        }
    }
    Ok(())
}

fn cmd_addons(channel: DiscordChannel, data_mode: DataDirMode, action: AddonAction) -> Result<()> {
    let paths = RdPaths::resolve(data_mode, channel)?;
    paths.ensure_directories()?;
    let store = Arc::new(JsonStore::new(paths));
    let mgr = AddonManager::new(store);
    mgr.discover_all()?;

    match action {
        AddonAction::List { kind } => {
            if matches!(kind, AddonFilter::All | AddonFilter::Plugins) {
                println!("Plugins ({}):", mgr.list_plugins().len());
                for p in mgr.list_plugins() {
                    let state = if p.enabled { "ENABLED " } else { "disabled" };
                    let kind_tag = match p.kind {
                        AddonKind::WasmPlugin => "WASM/Universal",
                        AddonKind::JsPlugin if p.is_phoenix_compatible() => "JS/Universal",
                        AddonKind::JsPlugin => "JS/Electron-Only",
                        AddonKind::CssTheme => "Theme",
                    };
                    println!(
                        "  [{state}] {} v{} by {} ({kind_tag})",
                        p.meta.name, p.meta.version, p.meta.author
                    );
                }
            }
            if matches!(kind, AddonFilter::All | AddonFilter::Themes) {
                println!("Themes ({}):", mgr.list_themes().len());
                for t in mgr.list_themes() {
                    let state = if t.enabled { "ENABLED " } else { "disabled" };
                    let compat = t
                        .compiled_theme
                        .as_ref()
                        .map(|c| c.phoenix_compatibility_summary())
                        .unwrap_or_default();
                    println!(
                        "  [{state}] {} v{} by {} — {compat}",
                        t.meta.name, t.meta.version, t.meta.author
                    );
                }
            }
            Ok(())
        }
        AddonAction::Enable { name } => {
            if let Ok(p) = mgr.set_plugin_enabled(&name, true) {
                println!("[OK] Enabled plugin `{}`", p.meta.name);
            } else if let Ok(t) = mgr.set_theme_enabled(&name, true) {
                println!("[OK] Enabled theme `{}`", t.meta.name);
            } else {
                bail!("No plugin or theme matching `{name}` found.");
            }
            Ok(())
        }
        AddonAction::Disable { name } => {
            if let Ok(p) = mgr.set_plugin_enabled(&name, false) {
                println!("[OK] Disabled plugin `{}`", p.meta.name);
            } else if let Ok(t) = mgr.set_theme_enabled(&name, false) {
                println!("[OK] Disabled theme `{}`", t.meta.name);
            } else {
                bail!("No plugin or theme matching `{name}` found.");
            }
            Ok(())
        }
    }
}
