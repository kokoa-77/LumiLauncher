#!/usr/bin/env node
// Workspace crate DAG, Tauri isolation, and `unsafe` quarantine gate.
// Parses `cargo metadata --no-deps --format-version 1` so Cargo enforces layering statically.

import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

// Canonical workspace layer map (lower number = lower layer; dependencies must point strictly downward,
// except explicit intra-layer allowlist entries below).
const LAYER = new Map([
  ["workspace-hack", -1],
  ["lumi-foundation", 0],
  ["lumi-platform", 0],
  ["lumi-storage", 1],
  ["lumi-net", 1],
  ["lumi-instance", 1],
  ["lumi-meta", 2],
  ["lumi-auth", 3],
  ["lumi-java", 3],
  ["lumi-saves", 3],
  ["lumi-install", 4],
  ["lumi-content", 4],
  ["lumi-plugin", 4],
  ["lumi-modpack", 5],
  ["lumi-launch", 5],
  ["lumi-link", 5],
  ["launcher-core", 6],
  ["launcher-app", 7],
  ["launcher-cli", 7],
]);

// Explicit allowed edges within the same numeric layer.
const SAME_LAYER_ALLOWED = new Set(["lumi-platform->lumi-foundation"]);

// Strict per-crate forbidden dependency rules (cross-cutting isolation).
const FORBIDDEN_EXTERNAL = [
  {
    match: (dep) => dep === "tauri" || dep.startsWith("tauri-"),
    allowedOwners: new Set(["launcher-app", "workspace-hack"]),
    reason: "Only app/src-tauri (launcher-app) may depend on tauri crates",
  },
  {
    match: (dep) => dep === "rusqlite",
    allowedOwners: new Set(["lumi-storage", "launcher-core", "workspace-hack"]),
    reason: "SQLite access must stay quarantined inside lumi-storage (or launcher-core before M3 split)",
  },
  {
    match: (dep) => dep === "wasmi",
    allowedOwners: new Set(["lumi-plugin", "workspace-hack"]),
    reason: "WASM runtime must stay quarantined inside lumi-plugin",
  },
  {
    match: (dep) => dep === "reqwest",
    forbiddenOwners: new Set(["launcher-app"]),
    reason: "launcher-app (Tauri shell) must remain a thin IPC adapter; move HTTP logic to lumi-net or launcher-core",
  },
];

// Only this workspace directory may opt out of workspace `unsafe_code = "forbid"`.
const UNSAFE_ALLOWED_DIRS = new Set(["crates/lumi-platform"]);

const raw = execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], {
  cwd: root,
  encoding: "utf8",
  maxBuffer: 16 * 1024 * 1024,
});
const metadata = JSON.parse(raw);

const memberSet = new Set(metadata.workspace_members);
const packages = metadata.packages.filter((p) => memberSet.has(p.id));
const localNames = new Set(packages.map((p) => p.name));
const hasLumiStorage = localNames.has("lumi-storage");

const violations = [];
const adj = new Map();

for (const pkg of packages) {
  const from = pkg.name;
  const fromLayer = LAYER.get(from);
  if (fromLayer === undefined) {
    violations.push(`Unregistered workspace crate "${from}" — register its layer in scripts/check-workspace-dag.mjs`);
  }

  const edges = [];
  for (const dep of pkg.dependencies) {
    // Dev-dependencies are allowed for integration tests; only normal and build deps affect production DAG.
    if (dep.kind === "dev") continue;
    const to = dep.name;

    for (const rule of FORBIDDEN_EXTERNAL) {
      if (rule.match(to)) {
        // Once lumi-storage exists, launcher-core must no longer pull rusqlite directly.
        if (to === "rusqlite" && hasLumiStorage && from === "launcher-core") {
          violations.push(`${from} -> ${to}: rusqlite must be accessed only through lumi-storage`);
        } else if (rule.forbiddenOwners?.has(from)) {
          violations.push(`${from} -> ${to}: ${rule.reason}`);
        } else if (rule.allowedOwners && !rule.allowedOwners.has(from)) {
          violations.push(`${from} -> ${to}: ${rule.reason}`);
        }
      }
    }

    if (!localNames.has(to)) continue;
    edges.push(to);

    if (to === "workspace-hack") continue;
    const toLayer = LAYER.get(to);
    if (fromLayer === undefined || toLayer === undefined) continue;

    if (fromLayer < toLayer) {
      violations.push(`Reverse layer dependency: ${from} (L${fromLayer}) -> ${to} (L${toLayer})`);
    } else if (fromLayer === toLayer && !SAME_LAYER_ALLOWED.has(`${from}->${to}`)) {
      violations.push(`Disallowed same-layer dependency: ${from} (L${fromLayer}) -> ${to} (L${toLayer})`);
    }

    if (from === "lumi-plugin" && to !== "lumi-foundation") {
      violations.push(`lumi-plugin may only depend on lumi-foundation, found -> ${to}`);
    }
    if (from === "lumi-saves" && to === "lumi-net") {
      violations.push(`lumi-saves must remain offline (zero HTTP), found -> ${to}`);
    }
  }
  adj.set(from, edges);
}

// Cycle detection (DFS 3-color) across workspace crates.
const color = new Map();
const stack = [];
function dfs(node) {
  color.set(node, 1);
  stack.push(node);
  for (const next of adj.get(node) ?? []) {
    const state = color.get(next) ?? 0;
    if (state === 1) {
      const idx = stack.indexOf(next);
      violations.push(`Workspace crate cycle detected: ${[...stack.slice(idx), next].join(" -> ")}`);
    } else if (state === 0) {
      dfs(next);
    }
  }
  stack.pop();
  color.set(node, 2);
}
for (const name of localNames) {
  if ((color.get(name) ?? 0) === 0) dfs(name);
}

// Scan Rust sources for unauthorized `unsafe` opt-outs outside quarantined HAL crates.
function walkRs(dir, out = []) {
  if (!existsSync(dir)) return out;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "target" || entry.name === "node_modules") continue;
    const full = join(dir, entry.name);
    if (entry.isDirectory()) walkRs(full, out);
    else if (entry.name.endsWith(".rs") || entry.name === "Cargo.toml") out.push(full);
  }
  return out;
}

const unsafeOptOut = /#!?\[allow\([^)]*unsafe_code[^)]*\)\]|unsafe_code\s*=\s*"allow"/;
for (const pkg of packages) {
  const pkgDir = dirname(pkg.manifest_path);
  const relDir = relative(root, pkgDir).replaceAll("\\", "/");
  if (UNSAFE_ALLOWED_DIRS.has(relDir)) continue;
  for (const file of walkRs(pkgDir)) {
    const text = readFileSync(file, "utf8");
    if (unsafeOptOut.test(text)) {
      const relFile = relative(root, file).replaceAll("\\", "/");
      violations.push(`Unauthorized unsafe_code opt-out in ${relFile} (only ${[...UNSAFE_ALLOWED_DIRS].join(", ")} allowed)`);
    }
  }
}

if (violations.length > 0) {
  console.error(`Workspace DAG check failed (${violations.length} violation(s)):`);
  for (const v of violations) console.error(`  - ${v}`);
  process.exit(1);
}

console.log(
  `Workspace DAG: OK (${packages.length} crates checked, 0 cycles, Tauri & unsafe boundaries clean)`,
);
