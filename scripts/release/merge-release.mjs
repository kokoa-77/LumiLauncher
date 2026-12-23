#!/usr/bin/env node
/**
 * 合并全平台构建产物（Windows x64/arm64 + macOS universal + Linux x64/arm64）：
 * - 统一命名为 `LumiLauncher_<version>_...`
 * - 生成覆盖 6 个 Tauri Updater 平台键的唯一 `latest.json`（仅在签名模式下）
 * - 计算并输出 `SHA256SUMS.txt`
 */

import { createHash } from "node:crypto";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  statSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";

const REPO = process.env.GITHUB_REPOSITORY || "kokoa-77/LumiLauncher";

function parseArgs(argv) {
  const args = { inDir: "", outDir: "", version: "", signed: false, notesFile: "" };
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--in") args.inDir = argv[++i] ?? "";
    else if (token === "--out") args.outDir = argv[++i] ?? "";
    else if (token === "--version") args.version = argv[++i] ?? "";
    else if (token === "--signed") args.signed = true;
    else if (token === "--notes-file") args.notesFile = argv[++i] ?? "";
  }
  if (!args.inDir || !args.outDir || !args.version) {
    throw new Error(
      "用法: node merge-release.mjs --in <dir> --out <dir> --version <semver> [--signed] [--notes-file <path>]",
    );
  }
  return args;
}

const MAX_MANIFEST_NOTES_CHARS = 16000;

function trimManifestNotes(raw) {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  if (trimmed.length <= MAX_MANIFEST_NOTES_CHARS) return trimmed;
  const slice = trimmed.slice(0, MAX_MANIFEST_NOTES_CHARS);
  const lastNewline = slice.lastIndexOf("\n");
  const cut = lastNewline > MAX_MANIFEST_NOTES_CHARS * 0.6 ? slice.slice(0, lastNewline) : slice;
  return `${cut.trimEnd()}\n…`;
}

function walkFiles(dir) {
  const out = [];
  if (!existsSync(dir)) return out;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walkFiles(full));
    else if (entry.isFile()) out.push(full);
  }
  return out;
}

function sha256File(filePath) {
  const hash = createHash("sha256");
  hash.update(readFileSync(filePath));
  return hash.digest("hex");
}

function copyAs(src, outDir, targetName) {
  const dest = path.join(outDir, targetName);
  copyFileSync(src, dest);
  return dest;
}

function readTrimmed(filePath) {
  return readFileSync(filePath, "utf8").trim();
}

function releaseUrl(version, fileName) {
  return `https://github.com/${REPO}/releases/download/v${version}/${fileName}`;
}

function main() {
  const { inDir, outDir, version, signed, notesFile } = parseArgs(process.argv.slice(2));
  mkdirSync(outDir, { recursive: true });

  const platforms = {};
  const copied = [];

  const recordCopy = (src, targetName) => {
    copyAs(src, outDir, targetName);
    copied.push(targetName);
  };

  // 1. Windows x64 & arm64（已经由 New-WindowsRelease.ps1 产出规范命名文件与可选 latest.json）
  for (const arch of ["x64", "arm64"]) {
    const dir = path.join(inDir, `lumi-windows-${arch}`);
    if (!existsSync(dir)) continue;
    for (const file of walkFiles(dir)) {
      const name = path.basename(file);
      if (name === "SHA256SUMS.txt") continue;
      if (name === "latest.json") {
        if (signed) {
          const parsed = JSON.parse(readFileSync(file, "utf8"));
          Object.assign(platforms, parsed.platforms ?? {});
        }
        continue;
      }
      recordCopy(file, name);
    }
  }

  // 2. macOS Universal (.dmg + .app.tar.gz + .app.tar.gz.sig)
  const macDir = path.join(inDir, "lumi-macos-universal");
  if (existsSync(macDir)) {
    const macFiles = walkFiles(macDir);
    const dmg = macFiles.find((f) => f.endsWith(".dmg"));
    const appTar = macFiles.find((f) => f.endsWith(".app.tar.gz"));
    const appSig = macFiles.find((f) => f.endsWith(".app.tar.gz.sig"));

    if (dmg) {
      recordCopy(dmg, `LumiLauncher_${version}_universal.dmg`);
    }
    if (appTar) {
      const tarName = `LumiLauncher_${version}_universal.app.tar.gz`;
      recordCopy(appTar, tarName);
      if (signed && appSig) {
        const sigName = `${tarName}.sig`;
        recordCopy(appSig, sigName);
        const signature = readTrimmed(appSig);
        const url = releaseUrl(version, tarName);
        platforms["darwin-aarch64"] = { url, signature };
        platforms["darwin-x86_64"] = { url, signature };
      }
    }
  }

  // 3. Linux x64 & arm64 (.AppImage + .sig + .deb + .rpm)
  const linuxSpecs = [
    {
      dirName: "lumi-linux-x64",
      platformKey: "linux-x86_64",
      appImageName: `LumiLauncher_${version}_x64.AppImage`,
      debName: `LumiLauncher_${version}_amd64.deb`,
      rpmName: `LumiLauncher_${version}_x86_64.rpm`,
    },
    {
      dirName: "lumi-linux-arm64",
      platformKey: "linux-aarch64",
      appImageName: `LumiLauncher_${version}_arm64.AppImage`,
      debName: `LumiLauncher_${version}_arm64.deb`,
      rpmName: `LumiLauncher_${version}_aarch64.rpm`,
    },
  ];

  for (const spec of linuxSpecs) {
    const dir = path.join(inDir, spec.dirName);
    if (!existsSync(dir)) continue;
    const files = walkFiles(dir);
    const appImage = files.find((f) => f.endsWith(".AppImage"));
    const appImageSig = files.find((f) => f.endsWith(".AppImage.sig"));
    const deb = files.find((f) => f.endsWith(".deb"));
    const rpm = files.find((f) => f.endsWith(".rpm"));

    if (appImage) {
      recordCopy(appImage, spec.appImageName);
      if (signed && appImageSig) {
        recordCopy(appImageSig, `${spec.appImageName}.sig`);
        platforms[spec.platformKey] = {
          url: releaseUrl(version, spec.appImageName),
          signature: readTrimmed(appImageSig),
        };
      }
    }
    if (deb) recordCopy(deb, spec.debName);
    if (rpm) recordCopy(rpm, spec.rpmName);
  }

  if (copied.length === 0) {
    throw new Error(`未在 ${inDir} 中找到任何发布产物`);
  }

  if (signed) {
    if (Object.keys(platforms).length === 0) {
      throw new Error("签名模式下未能从各平台产物中收集到任何 updater 签名");
    }
    const notes = notesFile && existsSync(notesFile)
      ? trimManifestNotes(readFileSync(notesFile, "utf8"))
      : "";
    const latest = {
      version,
      ...(notes ? { notes } : {}),
      pub_date: new Date().toISOString(),
      platforms,
    };
    writeFileSync(path.join(outDir, "latest.json"), `${JSON.stringify(latest, null, 2)}\n`, "utf8");
  }

  // 生成统一 SHA256SUMS.txt
  const finalFiles = readdirSync(outDir)
    .filter((name) => name !== "SHA256SUMS.txt" && statSync(path.join(outDir, name)).isFile())
    .sort((a, b) => a.localeCompare(b));

  const sums = finalFiles.map((name) => `${sha256File(path.join(outDir, name))}  ${name}`);
  writeFileSync(path.join(outDir, "SHA256SUMS.txt"), `${sums.join("\n")}\n`, "utf8");

  console.log(`Merged ${finalFiles.length} release files for v${version}`);
  if (signed) {
    console.log(`Updater platforms: ${Object.keys(platforms).join(", ")}`);
  }
}

main();
