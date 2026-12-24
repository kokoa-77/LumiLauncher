# Lumi Engineering & Contribution Rules

These are the mandatory engineering boundaries for pull requests to Lumi Launcher: layering, IPC contracts, UI check compliance, security, error handling, required checks, and performance budgets. Pull requests that violate them will not be merged.

See [ARCHITECTURE.md](../ARCHITECTURE.md) for the code layout, [CONTRIBUTING.md](../CONTRIBUTING.md) for how to contribute, and [TRADEMARK.md](../TRADEMARK.md) for brand and original artwork protection terms.

## 1. Product Statement & Decision Rule

**A launcher where there is always a game ready to click** — the fewest possible clicks from double-clicking the icon to being in the game.

Every new feature starts with one question: **does it get players into the game faster, or slower?** If slower, it is not built, or it waits.

## 2. Layers & Dependency Direction

```
app/src (React UI)
   │  calls the backend only through generated functions in app/src/lib/bindings.ts
   ▼
app/src-tauri (app shell) ── commands / events / windows / logging
   │  calls domain crates only; no core business logic here
   ▼
crates/* (pure Rust domain libraries) ── also reused by crates/cli
```

| From | To | Allowed |
|---|---|---|
| UI | generated `commands` / `events` from `@/lib/bindings` | ✅ |
| UI | raw `invoke("string")` calls | ❌ |
| App shell | workspace domain crates | ✅ |
| Domain crates (`crates/*`) | `tauri` or any UI-related crate | ❌ **Never** |

Workspace dependency direction is acyclic and enforced automatically by `pnpm check:dag` (`scripts/check-workspace-dag.mjs`). Lower layers must never depend on upper layers (`lumi-storage` serves L1 storage primitives for `lumi-saves`, `lumi-content`, and `lumi-modpack`; `lumi-platform` isolates OS HAL and controlled Win32/macOS/Linux boundaries).

## 3. UI Boundaries

- Do not add plugins that touch the system directly, such as `@tauri-apps/plugin-fs`, `@tauri-apps/plugin-shell`, or `@tauri-apps/plugin-process`
- The UI never constructs file paths and never touches tokens. It only uses opaque **IDs** (instance ID, account ID, job ID); the Rust backend resolves paths
- External links open only through `@tauri-apps/plugin-opener`

## 4. Interface Contract

- Command names follow `<domain>_<action>`, e.g. `settings_get`, `jobs_cancel` (exported as `commands.settingsGet`)
- Fallible commands return `Result<T, AppError>` with `code` (`<domain>.<reason>`), `message` (plain-language Chinese message), and `detail` (redacted technical details); English UI messages map by `code` under `error.backend.*` in `en.json`
- The frontend unwraps results via `unwrap()` from `@/lib/api`
- When adding or changing a command, update the core function, command handler, registration in `lib.rs`, regenerated `app/src/lib/bindings.ts` (`cargo test -p launcher-app`), and preview mocks (`app/src/dev/preview.tsx`) **in the same commit**
- `bindings.ts` is auto-generated — **never edit it by hand**
- Numbers crossing IPC use `f64` / `u32` / `i32` (never `u64` / `i64` / `usize`)

## 5. UI Consistency & Asset Boundaries

- **All user-visible copy** must go through i18n (`app/src/locales/zh-CN.json` and `en.json` with identical keys and placeholders, verified by unit tests). Avoid native browser `title` attributes
- **Reuse existing tokens, materials, and primitives**: use semantic classes backed by `app/src/styles/tokens.css`, container material classes (`lumi-mat-*`), and primitives in `app/src/components/ui/`
- **Forbidden in feature components** (enforced by `scripts/check-ui-consistency.mjs`): color literals (`#hex`, `rgb()`, `oklch()`), ad-hoc blur classes (`backdrop-blur-*`, `filter: blur`), ad-hoc radii (`rounded-full`, `rounded-[..]`), ad-hoc z-index (`z-[..]`), off-scale icon/font sizes, and hand-built duplicates of existing `ui/` primitives
- **Original visual assets**: the Lumi visual identity, custom iconography (`app/src/components/art/`), original illustrations (`app/src/assets/art/`), and detailed visual design guidelines are maintained by the project author and are **All Rights Reserved** — do not reuse, copy, or redistribute them in third-party projects or forks (see [TRADEMARK.md](../TRADEMARK.md) and [LICENSE](../LICENSE))

## 6. Motion & Accessibility Boundaries

- Animation uses **Motion** only; do not introduce a second animation or UI component library
- Animate only `transform` and `opacity`; `transition: all` and layout-property transitions (width, height, padding, position, shadow, radius) are forbidden
- Always respect reduced-motion preferences (OS and in-app) and lightweight effects mode (`data-fx="lite"`), and pause ambient effects while a game is running or the window is hidden
- Do not add ad-hoc per-component icon hover animations; follow the existing component conventions

## 7. Long Lists

Lists that may exceed 30 items must be virtualized (`@tanstack/react-virtual`, see `components/VirtualList.tsx`), without per-row stagger or per-row pointer tracking, and without heavy blur or shadow effects inside rows.

## 8. Security (Violations Will Not Be Merged)

1. The UI never touches paths or secrets (see §3)
2. Every untrusted path (modpack paths, archive entries, network file names) **must go through `safe_join`**
3. Every configuration write uses atomic writes (`write_json_atomic`)
4. Every download is verified by hash and size; on mismatch it is deleted and retried
5. All logs and diagnostics are redacted; wrap secret/token values in `Secret`
6. Launching Java, processors, wrappers, or servers passes arguments as an array — **never join them into a shell command string**
7. Official sources (Mojang, official loader repos, Modrinth, CurseForge) are the source of truth; any download source or custom HTTPS endpoint must verify every file against official SHA-1/SHA-256 and byte size (deleting and falling back to official on mismatch). Never derive or guess restricted CurseForge CDN URLs. Microsoft/Xbox/Mojang auth requests and CurseForge API keys are locked to their exact official hosts and must never be forwarded or redirected
8. Never copy code from incompatible-license projects. Any ported MIT / Apache code must state its source and retain its original license. New direct dependencies must pass `cargo deny check` and be listed in `app/src/components/settings/aboutData.ts`
9. Launching the game accepts only a Java Edition entitlement verified through Lumi's official Microsoft application and the matching official profile. When a previously verified Microsoft account with a valid refresh token in the OS credential store encounters a network or Microsoft service outage, Lumi permits a 30-day offline grace launch strictly for locally ready singleplayer and LAN play (direct multiplayer servers and Lumi Link always require online verification, and any explicit denial, ban, or token revocation from Microsoft/Xbox/Mojang is always hard-blocked). Offline/pirated account creation, external auth servers, and auth injectors remain strictly out of scope
10. Workspace root enforces `unsafe_code = "forbid"`. The sole exception is the isolated OS HAL crate (`crates/lumi-platform`), where each `unsafe` block contains a single audited call with a `// SAFETY:` justification (checked by `pnpm check:dag` and clippy)
11. Telemetry payloads must never contain credentials, OAuth/session tokens, API keys, link room codes or secrets, player names/UUIDs, local user paths, hardware fingerprints, proxy credentials, raw game logs, or stored client IP addresses; variable diagnostic strings must pass redaction before queuing
12. **P2P Link security boundaries**:
    - Use only the pinned official EasyTier binary release (`v2.6.4`, LGPL-3.0, executed as an isolated `--no-tun` child process). Both automatic downloads and manual archive imports must verify the official archive and allowlisted extracted files by exact byte size and SHA-256 via `safe_join`, and re-verify file hashes before every launch.
    - Never expose the local Minecraft LAN port directly to the tunnel: host tunnels allowlist only the loopback gate TCP port (`--tcp-whitelist <G>`, `--udp-whitelist 0`), guest tunnels deny all inbound ports (`--tcp-whitelist 0 --udp-whitelist 0`), RPC binds strictly to `127.0.0.1:<ephemeral>` with a `127.0.0.1/32` allowlist, and room network secrets are passed solely through `ET_NETWORK_SECRET` (never on the command line or in unredacted logs).
    - The authentication gate listens only on `127.0.0.1` and requires official Mojang session verification matching both player name and (where carried by the protocol) UUID; `serverId` is computed strictly inside `crates/lumi-auth` (`join_link` / `has_joined_link`) from a fixed domain tag, room binding digest, and both host and guest random nonces—never expose an API that accepts a caller-supplied `serverId` or custom session server host. Session verification and read-only official skin avatar lookups must use redirect-disabled clients pinned to official Mojang/Minecraft origins (`sessionserver.mojang.com`, `textures.minecraft.net`).
    - Link rooms exchange mod/loader metadata manifests only and **never transfer mod binaries or executable files**. Never bundle private relay nodes from other launchers; machine-local custom relay nodes stay machine-bound (`keep_machine_bound`, excluded from portable settings export/import). Room codes (`LUMI-...`), network secrets, and peer public IPs are redacted before logging, and child processes are cleaned up via OS job objects and verified `running.json` process metadata without killing unrelated processes by name.

## 9. Error Handling

- No `unwrap()` / `expect()` / `todo!()` / `dbg!()` in non-test Rust code
- No empty `catch` blocks or swallowed errors — always log at least one diagnostic line
- Frontend catches global errors, unhandled rejections, and React render errors (`ErrorBoundary`) — never a blank screen
- User-facing errors must be clear and actionable

## 10. Required Checks Before Committing

```powershell
pnpm check
```

This runs: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `pnpm check:dag`, `pnpm --dir app typecheck`, `pnpm --dir app lint`, `pnpm --dir app test`, `scripts/check-ui-consistency.mjs`, `pnpm check:scripts` (tests for the gate scripts themselves), `pnpm check:health`, and `pnpm check:corpus`.

`pnpm check:health` fails when an IPC command or event has no real call site in `app/src` (read from the syntax tree; comments and strings do not count), when settings are written outside the single entry, when a file swallows more errors than `scripts/code-health-baseline.json` allows (`let _ =` in Rust, empty `catch` or no-op `.catch` in TypeScript), or when an `events.*.listen(...)` call drops its unlisten handle. After fixing swallowed errors, tighten the baseline with `node scripts/check-code-health.mjs --update-baseline`.

For UI or dependency changes, also run:

```powershell
pnpm --dir app build
pnpm check:bundle
```

After changing core logic or IPC commands, verify locally with `pnpm dev`; launch/auth changes must be verified by actually launching Minecraft.

## 11. Dependencies

- Every new dependency must be lightweight, actively maintained, and license-compatible with `GPL-3.0-only` (enforced by `deny.toml` and `cargo-deny`)
- No second UI component library or animation library
- Pre-release crates (`specta`, `tauri-specta`, `specta-typescript`) and `tauri-plugin-updater` must be pinned to exact versions with `=`

## 12. Performance & Architecture Budget

Cold start to first screen < 0.8 s; click feedback < 100 ms; steady 60 fps without layout thrashing during navigation; first-screen JS within budget (default ≤ 320 KiB gzipped via `pnpm check:bundle`, configurable via `LUMI_BUNDLE_BUDGET_KIB`); routes, `skinview3d`, and heavy tools / all 9 Lab studios (`LabBisectStudio`, `LabServerDoctor`, `LabKeybindRadar`, `LabCoordAtlas`, `LabPackInspector`, `LabTimeMachine`, `LabWorldRepair`, `LabMigrationSandbox`, `LabSchematicStudio`) must be lazy-loaded via `React.lazy` with zero static impact on the first screen. Persistent storage uses `lumi-storage` Schema v2 (`SQLite WAL + FTS5`, `BLAKE3` + `SHA-1`/`SHA-256` CAS v2 dedup, and `FastCDC + Zstd` incremental world snapshots), and untrusted archives/NBT/blueprints enforce strict `Read::take` caps and `safe_join` checks.
