# RustyDiscord

A ground-up **Rust** rewrite and fork of [BetterDiscord](https://github.com/BetterDiscord/BetterDiscord) engineered for both Discord's native **Rust + GPUI ("Project Phoenix")** desktop client and Discord's **Electron** desktop client.

## Highlights

- **Dual-Target Architecture**: Auto-detects whether each installed Discord channel (`Stable`, `PTB`, `Canary`, `Development`) runs native **Project Phoenix (Rust + GPUI)** or **Electron (`app.asar`)** and deploys the matching native injector.
- **100% Drop-In BetterDiscord Compatibility**:
  - Reads `%APPDATA%/BetterDiscord` (`plugins/`, `themes/`, `data/`) directly with zero migration friction.
  - Runs existing `.plugin.js` (`window.BdApi`, `Webpack`, `Patcher`, `ReactUtils`, `ContextMenu`, `DOM`) and `.theme.css` on Electron, while running headless JS plugins via `rd-js-bridge` (Boa ECMAScript engine) and mapping `.theme.css` `:root` design tokens onto GPUI palettes on Project Phoenix.
- **Sandboxed Rust/Wasm Plugin SDK (`rd-plugin-sdk`)**: Write crash-isolated, fuel-metered `.wasm` plugins in Rust with `#[rd_plugin]` that run identically on both Project Phoenix and Electron.
- **Single-Binary CLI & Native GUI Installer (`rdcli` & `rustydiscord-installer`)**: Pure Rust replacements for `BetterDiscord/Installer` and `bdcli` with automatic Crash Guard (Safe Mode) and Discord Rust-updater persistence.

## Workspace Crates

| Crate | Role |
| :--- | :--- |
| `rd-core` | Addon lifecycle state machine, `SettingsManager`, `BdApi.Data` `JsonStore`, `BdApi.Net`, `notify` watcher |
| `rd-meta` | Upstream-compatible JSDoc metadata parser + static JS capability classifier |
| `rd-theme-engine` | `cssparser`-powered CSS validator, `@import` resolver, custom property cascade & GPUI palette transpiler |
| `rd-plugin-host` | Sandboxed `wasmi` WebAssembly runtime with capability permissions & CPU/memory fuel limits |
| `rd-plugin-sdk` / `rd-plugin-macros` | Author SDK (`#[rd_plugin]`) compiling Rust plugins to `.wasm` |
| `rd-js-bridge` | Pure-Rust Boa ECMAScript runtime providing headless `BdApi` compatibility on native Phoenix builds |
| `rd-phoenix-loader` | OS dynamic library proxy (`version.dll` / `DYLD_INSERT_LIBRARIES` / `LD_PRELOAD`) + Safe Mode sentinel |
| `rd-phoenix-hook` | SIMD binary signature scanner, inline detour manager, GPUI theme bridge & GPU overlay UI state |
| `rd-asar` | Pure-Rust Electron `.asar` archive reader, unpacker, packer & bootstrapper |
| `rd-electron-napi` | `napi-rs` native Node addon for Electron Main & Preload processes |
| `rd-electron-wasm` | `wasm-bindgen` Renderer core paired with `packages/bd-compat-shim` TypeScript V8 bridge |
| `rd-installer-core` | Multi-OS channel discovery, Phoenix vs. Electron binary fingerprinting, injection, repair & updater watcher |
| `rd-cli` | `rdcli` command-line installer, addon manager, and Rust plugin project generator |
| `rd-installer-gui` | Pure-Rust native desktop GUI installer built with `iced` |

## Git Remotes & Branches

- `upstream`: Tracks `https://github.com/BetterDiscord/BetterDiscord.git`.
- `upstream-ts`: Preserves the upstream TypeScript codebase untouched as a specification reference.
- `main`: Houses the RustyDiscord Cargo workspace monorepo.

To attach your personal GitHub fork:

```powershell
git remote add origin https://github.com/<your-username>/RustyDiscord.git
git push -u origin main
```

## License

Licensed under the [Apache License, Version 2.0](./LICENSE). See [NOTICE](./NOTICE) for upstream BetterDiscord attribution.
