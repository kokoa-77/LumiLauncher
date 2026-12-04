# Architecture

> For contributors and code reviewers: the repository layout, what each layer is responsible for, and the fixed steps for adding a feature. Contribution guidelines are in [CONTRIBUTING.md](CONTRIBUTING.md); design and engineering rules are in [docs/DESIGN.md](docs/DESIGN.md).

## Layout

```
.
├─ Cargo.toml              Rust workspace (17 acyclic crates, enforced by `pnpm check:dag`)
├─ package.json            pnpm workspace entry: pnpm dev / pnpm build / pnpm check / pnpm check:dag / pnpm check:health
├─ crates/
│  ├─ lumi-foundation/     L0 pure base (zero HTTP, zero SQLite): atomic fs, safe_join, settings, redact/Secret, paths, jobs, launch_meta, diagnosis DTOs, Hydrator trait
│  ├─ lumi-platform/       L0 OS HAL & sole audited `unsafe` quarantine: CoW reflink/hardlink materialization, process spawn, clipboard, WebView2 low-memory/suspend COM wrappers, Windows memory helpers
│  ├─ lumi-storage/        L1 sole direct SQLite owner: WAL+FTS5 catalog actor, CAS v2 (BLAKE3 + SHA-1/256), FastCDC+Zstd packfiles, LocalHydrator, v1→v2 migration, Modrinth DB reader
│  ├─ lumi-net/            L1 networking (zero SQLite): shared reqwest/rustls HTTP client, segmented Range downloader, DoH, live proxy watcher, SRV/ping, diagnostics, mclo.gs redaction
│  ├─ lumi-instance/       L1 instance model: instance.json, overrides, linked external launchers, atomic clone & Recycle Bin delete
│  ├─ lumi-meta/           L2 metadata: Mojang version manifest/JSON, Mojang news, MultiMC/Prism patches, rule evaluation
│  ├─ lumi-auth/           L3 authentication: official Microsoft OAuth 2.1 + PKCE + form_post, OS native keyring stores, skin/cape cache
│  ├─ lumi-java/           L3 Java runtime: cross-platform discovery, vendor probing, Temurin download & requirement matching
│  ├─ lumi-saves/          L3 offline world engine (zero HTTP): level.dat & NBT, backups, daily album, covers, thumbnails, datapacks, servers.dat, Coord & Seed Atlas
│  ├─ lumi-install/        L4 installer engine: vanilla asset/library verification & extraction, Fabric/Forge/NeoForge/Quilt/LegacyFabric/Babric installers & processors
│  ├─ lumi-content/        L4 content & resources: Modrinth/CurseForge clients, CAS content store, transactional history, dependency graph, drag-drop recognition, timeline & zh-names
│  ├─ lumi-plugin/         L4 sandboxed extensions (depends only on lumi-foundation): Tier 1 zero-script .lumitheme validator & Tier 2 capability contracts
│  ├─ lumi-modpack/        L5 modpacks: Modrinth/CurseForge/MultiMC import, export, resumable staging & 3-way lossless updates
│  ├─ lumi-launch/         L5 launch runtime: argument assembly, SessionPipe stdin credential delivery, preflight, log tracking, diagnostics, bisect & auto-cover capture
│  ├─ core/                L6 facade re-exporting L0–L5 domains + cross-domain orchestration (`external`, `sync`, `upgrade`, `shortcut`, `storage`, `deep_link`)
│  └─ cli/                 `mcl`, the command-line debugging tool
├─ app/
│  ├─ src-tauri/           App shell (zero direct `reqwest` or `rusqlite`, modular `game/` & `instances/` command domains, `lab.rs`, cross-platform `updates.rs`, `shortcuts.rs`)
│  └─ src/                 React UI (`pages/HomePage`, `InstancesPage`, `InstanceDetailPage`, `DiscoverPage`, `ProjectPage`, lazy `LabPage` + 9 lazy Lab studios)
└─ scripts/                DAG guard, UI consistency guard, code-health ratchet (0 grandfathered), bundle budget check, memory benchmark & headless screenshot exporter
```

## Startup Sequence

1. Rust registers plugins (single instance → window state → opener) → setup: initialize logging → apply Mica to the main window (Windows 11) → create the job registry and event forwarding → load settings → start the "force show after 5 seconds" fallback
2. The window starts **hidden** (`visible: false`)
3. Frontend: set the theme from the system light / dark preference → call `appInfo` + `settingsGet` → render → call `appReady` two frames later
4. The backend shows the window only after `appReady`, so the first frame users see is the complete UI — no white flash
5. If the frontend has not reported ready within 5 seconds (for example, a script failed to load), the backend shows the window anyway and logs a warning

## Adding a Feature

Taking "add a command" as the example:

1. **Core library**: implement the feature and its unit tests in `crates/core` (no Tauri). Types exported to the frontend get
   `#[cfg_attr(feature = "specta", derive(specta::Type))]`
2. **Command line** (optional, recommended): add a subcommand to `crates/cli` and get it working there first
3. **Command**: write a thin function in `app/src-tauri/src/commands.rs` (or the matching domain file) with `#[tauri::command]` and
   `#[specta::specta]`; fallible commands return `Result<T, AppError>`, adding a `From` conversion in `error.rs` if needed
4. **Register**: add it to `collect_commands![...]` in `lib.rs`
5. **Generate types**: run `cargo test -p launcher-app`; `app/src/lib/bindings.ts` updates automatically
6. **UI**: call it through `commands.xxx()`, unwrap the result with `unwrap()`, pass errors to `reportError`; text goes into both
   `zh-CN.json` and `en.json`
7. **Check**: `pnpm check` must pass, then run the app once with `pnpm dev`

Events work the same way: define a struct with `#[derive(..., specta::Type, tauri_specta::Event)]` in `events.rs`, add it to `collect_events![...]`, and listen in the frontend with `events.xxx.listen(...)`.

## Data Locations

| Data | Location |
|---|---|
| Settings | `%APPDATA%\com.lumilauncher.lumi\settings.json` (data from the pre-release ID `com.unnamed.mclauncher` is moved here on first launch, see `app/src-tauri/src/app_dirs.rs`) |
| Logs | `%LOCALAPPDATA%\com.lumilauncher.lumi\logs\launcher.<date>.log` (kept for 7 days). The same folder also holds WebView2 data (UI preferences such as "Cards / List") |
| Game directory | `MCL_GAME_DIR` environment variable (development) > the directory chosen in Settings → Game directory > `%APPDATA%\com.lumilauncher.lumi\minecraft` |
| Portable mode | Everything above lives in the `LumiData` folder next to `Lumi.exe` when `Lumi.portable` sits beside it |
| Instances | `<game dir>\instances\<name>\` (the instance folder is the game directory). Lumi's own files are in its `Lumi\` subfolder: `instance.json` (instance info and the version to launch), `content.json` (where installed content came from), `history.json` (change history, up to 100 entries), `journal.json` (an unfinished change; normally absent, rolled back at startup), `backups/` + `backups.json` (world backups), `world-notes.json` (world notes) |
| Content store | `<game dir>\.mcl-store\`: `objects\<first two chars>\<SHA-1>` (replaced or deleted files), `identity.json` (identification cache), `icons\` (icons read from files) |
| Temporary files | `<game dir>\.mcl-tmp\` (same drive as the game directory, deleted after installation; the system temp directory is not used). Modpacks downloaded for online installation go to `.mcl-tmp\packs\` and are deleted afterwards; leftovers are cleaned at startup |
| Window position | Saved automatically by the window state plugin |
