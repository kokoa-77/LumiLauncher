#!/usr/bin/env node
// 把玩家提供的原始文件（诊断包、日志、整合包清单）变成能进公开仓库的测试夹具：脱敏，日志可以只截关键段。
//
//   node scripts/corpus/redact.mjs <输入文件> <输出文件> [--head N] [--tail N] [--keep 正则]... [--context K] [--markers]
//
// 脱敏（总是做）：
// - 玩家名：从 `Setting user:`、`--username` 里认出来，全文替换成 <player>
// - UUID（8-4-4-4-12，以及 `--uuid` 后面的 32 位）→ <uuid>；用户目录 → <USER_HOME>；邮箱 → <email>
// - 盘符开头的绝对路径：从第一个认识的目录（.minecraft、.mcl-java、mods、versions……）开始保留，前面换成 <path>
// - JSON：每个字符串值都按上面处理，键名是 uuid / xuid / username 的值直接换成占位符
// 截取（只对文本、给了参数才做）：保留开头 N 行、结尾 N 行、匹配 --keep 的行及其前后 K 行，省略处写一行「[… 省略 N 行 …]」。
// --markers 等于加上一组结局判定要用的日志标记（和 lumi-launch 的 session.rs 保持一致）。
// 疑似公网 IPv4 只提示、不替换：版本号也长这样，要人工看一眼。
// 输出之后再跑 `node scripts/check-corpus.mjs` 确认干净。

import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, extname } from "node:path";

const OUTCOME_MARKERS = [
  "Setting user:",
  "Backend library:",
  "LWJGL Version",
  "Sound engine started",
  "Game took ",
  "Stopping!",
  "LiteLoader is shutting down",
  "logged in with entity id",
  "Connecting to ",
  "Couldn't connect to server",
  "Client disconnected with reason",
  "Stopping server",
  "Stopping singleplayer server",
  "---- Minecraft Crash Report ----",
  "#@!@# Game crashed!",
  "A mod crashed on startup!",
  "Crash report saved to:",
  "Exception in thread",
];

const PATH_ANCHORS = new Set([
  ".minecraft",
  ".mcl-java",
  ".mcl-store",
  ".mcl-tmp",
  "versions",
  "instances",
  "mods",
  "libraries",
  "assets",
  "crash-reports",
  "logs",
  "saves",
  "config",
  "natives",
]);

function parseArgs(argv) {
  const args = { keep: [], context: 2, head: 0, tail: 0 };
  const positional = [];
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === "--head") args.head = Number(argv[++i]);
    else if (a === "--tail") args.tail = Number(argv[++i]);
    else if (a === "--context") args.context = Number(argv[++i]);
    else if (a === "--keep") args.keep.push(new RegExp(argv[++i]));
    else if (a === "--markers") {
      for (const m of OUTCOME_MARKERS) args.keep.push(new RegExp(escapeRegExp(m)));
    } else positional.push(a);
  }
  if (positional.length !== 2) {
    console.error("用法：node scripts/corpus/redact.mjs <输入文件> <输出文件> [--head N] [--tail N] [--keep 正则]... [--context K] [--markers]");
    process.exit(2);
  }
  [args.input, args.output] = positional;
  return args;
}

function escapeRegExp(s) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** 从文本里认出玩家名（已经是占位符的跳过） */
function collectPlayerNames(text) {
  const names = new Set();
  const patterns = [/Setting user: ([^\s<][^\s]*)/g, /--username,? ([^,\s\]<][^,\s\]]*)/g];
  for (const re of patterns) {
    for (const m of text.matchAll(re)) names.add(m[1]);
  }
  // 只认符合 Minecraft 用户名规则的（3–16 位字母数字下划线），`${auth_player_name}` 这类模板不算
  return [...names].filter((n) => /^[A-Za-z0-9_]{3,16}$/.test(n));
}

function redactPath(raw) {
  const sep = raw.includes("\\") ? "\\" : "/";
  const parts = raw.slice(3).split(/[\\/]/);
  const at = parts.findIndex((p) => PATH_ANCHORS.has(p.toLowerCase()));
  if (at < 0) return "<path>";
  return ["<path>", ...parts.slice(at)].join(sep);
}

function redactText(text, players) {
  let out = text;
  for (const name of players) {
    out = out.replace(new RegExp(`(?<![A-Za-z0-9_])${escapeRegExp(name)}(?![A-Za-z0-9_])`, "g"), "<player>");
  }
  out = out
    .replace(/(?<![A-Za-z])[A-Za-z]:[\\/]Users[\\/][^\\/\s"',;)\]]+/g, "<USER_HOME>")
    .replace(/\/(?:Users|home)\/[^/\s"',;)\]]+/g, "<USER_HOME>")
    .replace(/\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b/g, "<uuid>")
    .replace(/(--uuid,? )[0-9a-fA-F]{32}\b/g, "$1<uuid>")
    .replace(/[\w.+-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}\b/g, "<email>")
    .replace(/(?<![A-Za-z])[A-Za-z]:[\\/][^\s"',;)\]]*/g, (m) => redactPath(m));
  return out;
}

const PLACEHOLDER_KEYS = new Map([
  ["uuid", "<uuid>"],
  ["xuid", "<redacted>"],
  ["username", "<player>"],
  ["playername", "<player>"],
  ["accesstoken", "<redacted>"],
]);

function redactJson(value, players) {
  // 整个值就是一个路径时按整串处理（路径里可能有空格）
  if (typeof value === "string" && /^[A-Za-z]:[\\/]/.test(value)) return redactText(redactPath(value), players);
  if (typeof value === "string") return redactText(value, players);
  if (Array.isArray(value)) return value.map((v) => redactJson(v, players));
  if (value && typeof value === "object") {
    const out = {};
    for (const [k, v] of Object.entries(value)) {
      const placeholder = PLACEHOLDER_KEYS.get(k.toLowerCase());
      out[k] = placeholder !== undefined && typeof v === "string" ? placeholder : redactJson(v, players);
    }
    return out;
  }
  return value;
}

function excerpt(lines, { head, tail, keep, context }) {
  if (!head && !tail && keep.length === 0) return lines;
  const wanted = new Array(lines.length).fill(false);
  for (let i = 0; i < Math.min(head, lines.length); i += 1) wanted[i] = true;
  for (let i = Math.max(0, lines.length - tail); i < lines.length; i += 1) wanted[i] = true;
  lines.forEach((line, i) => {
    if (keep.some((re) => re.test(line))) {
      for (let j = Math.max(0, i - context); j <= Math.min(lines.length - 1, i + context); j += 1) {
        wanted[j] = true;
      }
    }
  });
  const out = [];
  let skipped = 0;
  lines.forEach((line, i) => {
    if (wanted[i]) {
      if (skipped) out.push(`[… 省略 ${skipped} 行 …]`);
      skipped = 0;
      out.push(line);
    } else skipped += 1;
  });
  if (skipped) out.push(`[… 省略 ${skipped} 行 …]`);
  return out;
}

const args = parseArgs(process.argv.slice(2));
const raw = readFileSync(args.input, "utf8").replace(/^﻿/, "");
const players = collectPlayerNames(raw);
let result;
if (extname(args.input).toLowerCase() === ".json") {
  const parsed = JSON.parse(raw);
  const redacted = redactJson(parsed, players);
  // 没有要脱敏的内容就原样保留（不改排版，夹具和玩家给的文件逐字节一致）
  result =
    JSON.stringify(redacted) === JSON.stringify(parsed) ? raw : `${JSON.stringify(redacted, null, 2)}\n`;
} else {
  const eol = raw.includes("\r\n") ? "\r\n" : "\n";
  const lines = redactText(raw, players).split(/\r?\n/);
  if (lines.at(-1) === "") lines.pop();
  result = `${excerpt(lines, args).join(eol)}${eol}`;
}

const ipv4 = /(?<![\d.])(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)(?![\d.])/g;
const suspicious = new Set(
  [...result.matchAll(ipv4)]
    .map((m) => m[0])
    .filter((ip) => !/^(?:127\.|0\.|10\.|192\.168\.|255\.)/.test(ip)),
);

mkdirSync(dirname(args.output), { recursive: true });
writeFileSync(args.output, result);
console.log(`已写出 ${args.output}（${Buffer.byteLength(result)} 字节；认出玩家名 ${players.length} 个）`);
if (suspicious.size > 0) {
  console.warn(`疑似 IPv4（可能只是版本号，请人工确认）：${[...suspicious].slice(0, 10).join(", ")}`);
}
