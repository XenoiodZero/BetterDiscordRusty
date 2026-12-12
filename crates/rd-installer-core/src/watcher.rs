use std::sync::mpsc::{channel, Receiver};

use notify::{Config, Event, RecommendedWatcher, RecursiveMode, Watcher};
use rd_core::DiscordChannel;

use crate::detector::{
    discover_discord_installations, inspect_discord_root, DiscordInstall, InjectionState,
};
use crate::injector::{install_into_discord, InjectionOutcome, PayloadArtifacts};

/// Monitors installed Discord directories for updates applied by Discord's Rust delta updater
/// (e.g., creation of a new `app-<version>` folder or replacement of `app.asar`) and automatically
/// re-applies RustyDiscord hooks so modifications survive client updates seamlessly.
pub struct UpdaterPersistenceMonitor {
    _watcher: RecommendedWatcher,
    pub reinjection_events: Receiver<Result<InjectionOutcome, String>>,
}

impl UpdaterPersistenceMonitor {
    pub fn start(
        installs: Vec<DiscordInstall>,
        artifacts: PayloadArtifacts,
    ) -> Result<Self, std::io::Error> {
        let (tx, rx) = channel();
        let tracked: Vec<(DiscordChannel, std::path::PathBuf)> = installs
            .iter()
            .map(|i| (i.channel, i.base_dir.clone()))
            .collect();

        let mut watcher = RecommendedWatcher::new(
            move |res: Result<Event, notify::Error>| {
                let Ok(ev) = res else {
                    return;
                };
                if !ev.kind.is_create() && !ev.kind.is_modify() {
                    return;
                }
                for (ch, root) in &tracked {
                    if ev.paths.iter().any(|p| p.starts_with(root)) {
                        if let Ok(Some(fresh)) = inspect_discord_root(*ch, root) {
                            if fresh.state == InjectionState::Clean {
                                let res = install_into_discord(&fresh, &artifacts)
                                    .map_err(|e| e.to_string());
                                let _ = tx.send(res);
                            }
                        }
                    }
                }
            },
            Config::default(),
        )
        .map_err(|e| std::io::Error::other(e.to_string()))?;

        for inst in &installs {
            if inst.base_dir.is_dir() {
                let _ = watcher.watch(&inst.base_dir, RecursiveMode::Recursive);
            }
        }

        Ok(Self {
            _watcher: watcher,
            reinjection_events: rx,
        })
    }

    /// Performs a one-shot check across all discovered installations and re-injects any channel
    /// whose hooks were overwritten by a Discord update.
    pub fn reconcile_once(artifacts: &PayloadArtifacts) -> Vec<Result<InjectionOutcome, String>> {
        let mut results = Vec::new();
        for inst in discover_discord_installations() {
            if inst.state == InjectionState::Clean {
                results.push(install_into_discord(&inst, artifacts).map_err(|e| e.to_string()));
            }
        }
        results
    }
}
