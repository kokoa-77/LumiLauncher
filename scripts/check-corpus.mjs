#!/usr/bin/env node
// 真实样本夹具门禁：`crates/*/tests/corpus/<样本>/` 里的文件会进公开仓库，必须脱敏、够小、写清来源。
// - 每个样本目录有 SOURCE.md
// - 只许文本格式；单个文件 ≤ 200 KiB，全部 ≤ 2 MiB
// - 不许出现：盘符绝对路径、用户目录、UUID、明文玩家名、令牌、邮箱、私钥
// 原始文件留在本机，用 scripts/corpus/redact.mjs 生成夹具。

import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, extname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const MAX_FILE = 200 * 1024;
const MAX_TOTAL = 2 * 1024 * 1024;
const ALLOWED_EXT = new Set([".json", ".txt", ".log", ".md", ".cfg", ".toml", ".xml", ".properties"]);

const RULES = [
  { name: "盘符绝对路径", re: /(?<![A-Za-z])[A-Za-z]:[\\/]/ },
  { name: "用户目录", re: /\/(?:Users|home)\/(?!<)[^/\s]+/ },
  { name: "UUID", re: /\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b/ },
  // 版本描述里的启动参数模板（`${auth_player_name}` 这类）不是明文
  { name: "明文玩家名", re: /Setting user: (?!<player>)\S/ },
  { name: "明文玩家名", re: /--username,? (?!<player>|\$\{)[^,\s\]]/ },
  { name: "明文 UUID 参数", re: /--uuid,? (?!<uuid>|\$\{)[^,\s\]]/ },
  { name: "明文令牌", re: /--accessToken,? (?!<redacted>|\$\{)[^,\s\]]/ },
  { name: "JWT 令牌", re: /\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}/ },
  { name: "邮箱", re: /[\w.+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}\b/ },
  { name: "私钥", re: /-----BEGIN [A-Z ]*PRIVATE KEY-----/ },
];

function walk(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) walk(full, out);
    else out.push(full);
  }
  return out;
}

const rel = (p) => relative(root, p).replaceAll("\\", "/");
const corpusRoots = [];
for (const base of ["crates", "app"]) {
  const dir = join(root, base);
  if (!existsSync(dir)) continue;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const corpus = join(dir, entry.name, "tests", "corpus");
    if (existsSync(corpus)) corpusRoots.push(corpus);
  }
}

const violations = [];
let total = 0;
let samples = 0;
let files = 0;
for (const corpus of corpusRoots) {
  for (const entry of readdirSync(corpus, { withFileTypes: true })) {
    if (!entry.isDirectory()) {
      violations.push(`${rel(join(corpus, entry.name))}：样本要放在各自的子目录里`);
      continue;
    }
    samples += 1;
    const sampleDir = join(corpus, entry.name);
    if (!existsSync(join(sampleDir, "SOURCE.md"))) {
      violations.push(`${rel(sampleDir)}：缺少 SOURCE.md（写清来源、对应问题、脱敏方式）`);
    }
    for (const file of walk(sampleDir)) {
      files += 1;
      const size = statSync(file).size;
      total += size;
      if (!ALLOWED_EXT.has(extname(file).toLowerCase())) {
        violations.push(`${rel(file)}：只许放文本格式的样本（${[...ALLOWED_EXT].join(" ")}）`);
        continue;
      }
      if (size > MAX_FILE) {
        violations.push(`${rel(file)}：${Math.round(size / 1024)} KiB，超过单文件上限 200 KiB，先用 redact.mjs 截取`);
      }
      const text = readFileSync(file, "utf8");
      const lines = text.split(/\r?\n/);
      for (const rule of RULES) {
        const at = lines.findIndex((line) => rule.re.test(line));
        if (at >= 0) violations.push(`${rel(file)}:${at + 1}：${rule.name}`);
      }
    }
  }
}
if (total > MAX_TOTAL) {
  violations.push(`样本合计 ${Math.round(total / 1024)} KiB，超过上限 2 MiB`);
}

if (violations.length > 0) {
  console.error(`真实样本检查没通过（${violations.length} 处）：`);
  for (const v of violations) console.error(`  - ${v}`);
  process.exit(1);
}
console.log(`真实样本：OK（${samples} 个样本，${files} 个文件，合计 ${Math.round(total / 1024)} KiB，已脱敏）`);
