#!/usr/bin/env node
/**
 * 一键自动导出 Lumi Launcher 展示截图（公开仓 docs/screenshots/ + 可选同步到官网截图目录）。
 *
 * 用法：
 *   node scripts/visual/export-showcase.mjs [--website-dir <官网仓库根目录>]
 *
 * 特点：
 * - 零新增依赖：复用系统 Edge 无头模式 + Chrome DevTools Protocol (CDP)
 * - 自动启动临时 Vite 预览服务，依次切换 zh-CN / en × light / dark 并等待动效收敛后出图
 * - 结束后自动清理临时 Edge 与 Vite 进程
 */

import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "../..");
const DOCS_SHOTS = path.join(REPO_ROOT, "docs", "screenshots");
const VITE_PORT = 1420;
const VITE_ORIGIN = `http://localhost:${VITE_PORT}`;
const CDP_PORT = 9345;
const WIDTH = 1200;
const HEIGHT = 800;

function parseArgs(argv) {
  let websiteDir = null;
  let socialOnly = false;
  let skinPath = null;
  let skinModel = "slim";
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === "--website-dir") websiteDir = argv[++i] ?? null;
    else if (argv[i] === "--social-only") socialOnly = true;
    else if (argv[i] === "--skin") skinPath = argv[++i] ?? null;
    else if (argv[i] === "--skin-model") skinModel = argv[++i] === "classic" ? "classic" : "slim";
  }
  return { websiteDir, socialOnly, skinPath, skinModel };
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function portOpen(port) {
  return new Promise((resolve) => {
    const socket = net.connect(port, "127.0.0.1");
    socket.once("connect", () => {
      socket.destroy();
      resolve(true);
    });
    socket.once("error", () => resolve(false));
  });
}

async function waitFor(label, fn, timeoutMs = 45_000, stepMs = 300) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const value = await fn();
      if (value) return value;
    } catch {
      // 等待启动
    }
    await sleep(stepMs);
  }
  throw new Error(`等待超时：${label}`);
}

function findEdge() {
  const candidates = [
    process.env.LUMI_VISUAL_EDGE,
    process.env["ProgramFiles(x86)"] &&
      path.join(process.env["ProgramFiles(x86)"], "Microsoft", "Edge", "Application", "msedge.exe"),
    process.env.ProgramFiles && path.join(process.env.ProgramFiles, "Microsoft", "Edge", "Application", "msedge.exe"),
  ].filter(Boolean);
  return candidates.find((p) => fs.existsSync(p)) ?? null;
}

function killTree(child) {
  if (!child || child.exitCode !== null) return;
  if (process.platform === "win32") {
    try {
      execFileSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" });
    } catch {
      // 忽略已退出
    }
  } else {
    try {
      child.kill("SIGTERM");
    } catch {
      // 忽略
    }
  }
}

class Cdp {
  static async connect(url) {
    const ws = new WebSocket(url);
    await new Promise((resolve, reject) => {
      ws.addEventListener("open", resolve, { once: true });
      ws.addEventListener("error", () => reject(new Error(`连接失败: ${url}`)), { once: true });
    });
    return new Cdp(ws);
  }

  constructor(ws) {
    this.ws = ws;
    this.nextId = 1;
    this.pending = new Map();
    ws.addEventListener("message", (event) => {
      const msg = JSON.parse(typeof event.data === "string" ? event.data : Buffer.from(event.data).toString());
      if (msg.id === undefined) return;
      const waiter = this.pending.get(msg.id);
      if (!waiter) return;
      this.pending.delete(msg.id);
      clearTimeout(waiter.timer);
      if (msg.error) waiter.reject(new Error(`${waiter.method}: ${msg.error.message}`));
      else waiter.resolve(msg.result);
    });
  }

  send(method, params = {}, timeoutMs = 30_000) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`CDP 超时: ${method}`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer, method });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  async evaluate(expression) {
    const res = await this.send("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (res.exceptionDetails) {
      throw new Error(res.exceptionDetails.exception?.description || res.exceptionDetails.text);
    }
    return res.result.value;
  }

  close() {
    try {
      this.ws.close();
    } catch {
      // ignore
    }
  }
}

async function settle(cdp, extraMs = 700) {
  await cdp.evaluate(`(async () => {
    await document.fonts.ready;
    await new Promise(r => setTimeout(r, ${extraMs}));
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
  })()`);
}

async function captureTo(cdp, filePath) {
  await cdp.send("Page.bringToFront").catch(() => undefined);
  const { data } = await cdp.send("Page.captureScreenshot", { format: "png" }, 45_000);
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, Buffer.from(data, "base64"));
  console.log(`  [OK] ${path.relative(REPO_ROOT, filePath)}`);
}

async function navigateWithLang(cdp, lang, label) {
  const url = `${VITE_ORIGIN}/preview.html?lang=${lang}#/`;
  const alreadyLoaded = await cdp
    .evaluate(
      `Boolean(location.pathname.endsWith("/preview.html") && new URLSearchParams(location.search).get("lang") === ${JSON.stringify(lang)} && document.documentElement.lang === ${JSON.stringify(lang)} && window.__lumiVisual && window.__lumiVisual.ready())`,
    )
    .catch(() => false);
  if (alreadyLoaded) {
    await cdp.evaluate('location.hash = "#/";');
    return;
  }

  await cdp.evaluate("window.__lumiNavSentinel = 1").catch(() => undefined);
  await cdp.send("Page.navigate", { url });
  await waitFor(`${label} (初始加载)`, async () => {
    return await cdp.evaluate(
      "Boolean(!window.__lumiNavSentinel && window.__lumiVisual && window.__lumiVisual.ready())",
    );
  });
  const current = await cdp.evaluate("localStorage.getItem('mcl.language')");
  if (current !== lang) {
    await cdp.evaluate(`localStorage.setItem("mcl.language", ${JSON.stringify(lang)}); window.__lumiNavSentinel = 1;`);
    await cdp.send("Page.reload", { ignoreCache: true });
    await waitFor(`${label} (语言切换)`, async () => {
      return await cdp.evaluate(
        `Boolean(!window.__lumiNavSentinel && window.__lumiVisual && window.__lumiVisual.ready() && document.documentElement.lang === ${JSON.stringify(lang)})`,
      );
    });
  }
}

async function applySkinOverride(cdp, skinPath, skinModel) {
  if (!skinPath) return false;
  if (!fs.existsSync(skinPath)) {
    throw new Error(`指定的皮肤文件不存在：${skinPath}`);
  }
  const skinDataUrl = `data:image/png;base64,${fs.readFileSync(skinPath).toString("base64")}`;
  await cdp.evaluate(
    `window.__lumiVisual.setSkin(${JSON.stringify(skinDataUrl)}, ${JSON.stringify(skinModel || "slim")})`,
  );
  return true;
}

async function captureLocale(cdp, lang, outDir, { skinPath, skinModel } = {}) {
  await navigateWithLang(cdp, lang, `预览页就绪 (${lang})`);
  await cdp.evaluate("window.__lumiVisual.prepare()");
  await cdp.evaluate('window.__lumiVisual.setTier("high")');
  await applySkinOverride(cdp, skinPath, skinModel);

  const shots = [
    {
      name: "01-home-dark.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("dark"); location.hash = "#/";');
        await settle(cdp, 900);
      },
    },
    {
      name: "01-home-dark-blue.png",
      run: async () => {
        await cdp.evaluate(
          'window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("dark"); window.__lumiVisual.setAccent(230, 0.16); location.hash = "#/";',
        );
        await settle(cdp, 700);
      },
    },
    {
      name: "01-home-light.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("light"); location.hash = "#/";');
        await settle(cdp, 800);
      },
    },
    {
      name: "01-spotlight-dark.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("dark"); location.hash = "#/";');
        await settle(cdp, 500);
        await cdp.evaluate("window.__lumiVisual.openPalette()");
        await settle(cdp, 500);
      },
    },
    {
      name: "01-spotlight-light.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("light"); location.hash = "#/";');
        await settle(cdp, 500);
        await cdp.evaluate("window.__lumiVisual.openPalette()");
        await settle(cdp, 500);
      },
    },
    {
      name: "02-instances-dark.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("dark"); location.hash = "#/instances";');
        await settle(cdp, 750);
      },
    },
    {
      name: "02-instances-light.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("light"); location.hash = "#/instances";');
        await settle(cdp, 750);
      },
    },
    {
      name: "03-detail-dark.png",
      run: async () => {
        await cdp.evaluate(
          'window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("dark"); location.hash = "#/instances/Lumi%20Survival?tab=content";',
        );
        await settle(cdp, 750);
      },
    },
    {
      name: "03-detail-light.png",
      run: async () => {
        await cdp.evaluate(
          'window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("light"); location.hash = "#/instances/Lumi%20Survival?tab=content";',
        );
        await settle(cdp, 750);
      },
    },
    {
      name: "04-discover-dark.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("dark"); location.hash = "#/discover";');
        await settle(cdp, 800);
      },
    },
    {
      name: "04-discover-light.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("light"); location.hash = "#/discover";');
        await settle(cdp, 800);
      },
    },
    {
      name: "05-sync-dark.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("dark"); location.hash = "#/instances";');
        await settle(cdp, 400);
        await cdp.evaluate('window.__lumiVisual.openSettings("sync")');
        await settle(cdp, 600);
      },
    },
    {
      name: "05-sync-light.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("light"); location.hash = "#/instances";');
        await settle(cdp, 400);
        await cdp.evaluate('window.__lumiVisual.openSettings("sync")');
        await settle(cdp, 600);
      },
    },
    {
      name: "06-lab-dark.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("dark"); location.hash = "#/lab";');
        await settle(cdp, 750);
      },
    },
    {
      name: "06-lab-light.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("light"); location.hash = "#/lab";');
        await settle(cdp, 750);
      },
    },
    {
      name: "07-link-dark.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("dark"); location.hash = "#/link";');
        await settle(cdp, 750);
      },
    },
    {
      name: "07-link-light.png",
      run: async () => {
        await cdp.evaluate('window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("light"); location.hash = "#/link";');
        await settle(cdp, 750);
      },
    },
  ];

  for (const shot of shots) {
    await shot.run();
    await captureTo(cdp, path.join(outDir, shot.name));
  }
}

/**
 * 截取 1200×800 (2x) 英文深色首页，使用深邃星光光学风模板在无头 Edge 中渲染 1280×640 封面图。
 */
async function updateSocialPreview(cdp, websiteDir, { skinPath, skinModel } = {}) {
  const socialPath = path.join(DOCS_SHOTS, "social-preview.png");
  const iconPath = path.join(REPO_ROOT, "app", "src-tauri", "icons", "icon.png");
  if (!fs.existsSync(iconPath)) {
    throw new Error(`缺少应用图标：${iconPath}`);
  }

  // 严格匹配启动器默认 1200×800（3:2）窗口比例
  await cdp.send("Emulation.setDeviceMetricsOverride", {
    width: WIDTH,
    height: HEIGHT,
    deviceScaleFactor: 2,
    mobile: false,
  });

  await navigateWithLang(cdp, "en", "封面首页就绪 (en)");
  await cdp.evaluate(
    'window.__lumiVisual.prepare(); window.__lumiVisual.setTier("high"); window.__lumiVisual.closeAll(); window.__lumiVisual.setTheme("dark"); location.hash = "#/";',
  );

  const applied = await applySkinOverride(cdp, skinPath, skinModel);
  await settle(cdp, applied ? 1100 : 900);

  await cdp.send("Page.bringToFront").catch(() => undefined);
  const { data: heroB64 } = await cdp.send("Page.captureScreenshot", { format: "png" }, 45_000);
  const iconB64 = fs.readFileSync(iconPath).toString("base64");

  await cdp.send("Emulation.setDeviceMetricsOverride", {
    width: 1280,
    height: 640,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await cdp.send("Page.navigate", { url: "about:blank" });

  const coverHtml = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<style>
  *, *::before, *::after { box-sizing: border-box; }
  html, body {
    margin: 0;
    padding: 0;
    width: 1280px;
    height: 640px;
    overflow: hidden;
    font-family: "Inter", "Segoe UI Variable", "Segoe UI", system-ui, -apple-system, sans-serif;
    -webkit-font-smoothing: antialiased;
    text-rendering: optimizeLegibility;
    background: #060b16;
  }
  .canvas {
    position: relative;
    width: 1280px;
    height: 640px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 52px 0 64px;
    background:
      radial-gradient(660px 520px at 18% 28%, rgba(75, 140, 245, 0.26), transparent 66%),
      radial-gradient(720px 540px at 84% 80%, rgba(245, 184, 81, 0.20), transparent 64%),
      linear-gradient(140deg, #060b16 0%, #0b1326 52%, #0e1830 100%);
    color: #f8fafc;
  }
  .grid {
    position: absolute;
    inset: 0;
    background-image: radial-gradient(rgba(148, 163, 184, 0.14) 1px, transparent 1px);
    background-size: 26px 26px;
    mask-image: radial-gradient(ellipse 85% 80% at 50% 50%, #000 35%, transparent 100%);
    -webkit-mask-image: radial-gradient(ellipse 85% 80% at 50% 50%, #000 35%, transparent 100%);
    pointer-events: none;
  }
  .brand-col {
    position: relative;
    z-index: 2;
    width: 460px;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
  }
  .brand-row {
    display: flex;
    align-items: center;
    gap: 20px;
  }
  .icon-badge {
    width: 76px;
    height: 76px;
    border-radius: 20px;
    display: flex;
    align-items: center;
    justify-content: center;
    background: linear-gradient(145deg, rgba(24, 48, 96, 0.92), rgba(10, 20, 44, 0.96));
    border: 1px solid rgba(147, 197, 253, 0.30);
    box-shadow:
      0 14px 36px rgba(37, 99, 235, 0.28),
      inset 0 1px 0 rgba(255, 255, 255, 0.22);
    flex-shrink: 0;
  }
  .icon-badge img {
    width: 58px;
    height: 58px;
    display: block;
  }
  .wordmark {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .title {
    margin: 0;
    font-size: 66px;
    font-weight: 800;
    line-height: 0.95;
    letter-spacing: -0.03em;
    background: linear-gradient(110deg, #ffffff 10%, #dbeafe 60%, #93c5fd 100%);
    -webkit-background-clip: text;
    background-clip: text;
    color: transparent;
  }
  .subtitle-tag {
    font-size: 15px;
    font-weight: 700;
    letter-spacing: 0.30em;
    color: #7dd3fc;
    padding-left: 3px;
  }
  .tagline {
    margin: 24px 0 0;
    font-size: 22px;
    font-weight: 500;
    line-height: 1.45;
    color: #cbd5e1;
  }
  .pills {
    margin-top: 26px;
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .pill {
    display: inline-flex;
    align-items: center;
    height: 32px;
    padding: 0 14px;
    border-radius: 999px;
    background: rgba(15, 23, 42, 0.68);
    border: 1px solid rgba(148, 163, 184, 0.22);
    font-size: 13px;
    font-weight: 600;
    color: #e2e8f0;
    letter-spacing: 0.01em;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.08);
  }
  .stage-col {
    position: relative;
    z-index: 2;
    flex-shrink: 0;
  }
  .window-frame {
    width: 672px;
    height: 448px;
    border-radius: 14px;
    overflow: hidden;
    border: 1px solid rgba(255, 255, 255, 0.22);
    box-shadow:
      0 28px 72px rgba(2, 6, 23, 0.80),
      0 10px 24px rgba(2, 6, 23, 0.55);
    background: #0b101d;
  }
  .window-frame img {
    width: 100%;
    height: 100%;
    display: block;
  }
</style>
</head>
<body>
  <div class="canvas">
    <div class="grid"></div>
    <div class="brand-col">
      <div class="brand-row">
        <div class="icon-badge">
          <img src="data:image/png;base64,${iconB64}" alt="" />
        </div>
        <div class="wordmark">
          <h1 class="title">Lumi</h1>
          <div class="subtitle-tag">LAUNCHER</div>
        </div>
      </div>
      <p class="tagline">Jump straight back into your world.</p>
      <div class="pills">
        <span class="pill">Windows · macOS · Linux</span>
        <span class="pill">Open Source</span>
      </div>
    </div>
    <div class="stage-col">
      <div class="window-frame">
        <img src="data:image/png;base64,${heroB64}" alt="" />
      </div>
    </div>
  </div>
</body>
</html>`;

  const { frameTree } = await cdp.send("Page.getFrameTree");
  await cdp.send("Page.setDocumentContent", { frameId: frameTree.frame.id, html: coverHtml });
  await cdp.evaluate(`(async () => {
    await Promise.all(Array.from(document.images).map((img) =>
      img.complete ? Promise.resolve() : new Promise((r) => { img.onload = r; img.onerror = r; })
    ));
  })()`);
  await settle(cdp, 400);

  await cdp.send("Page.bringToFront").catch(() => undefined);
  const { data: coverB64 } = await cdp.send("Page.captureScreenshot", { format: "png" }, 45_000);
  const outBuf = Buffer.from(coverB64, "base64");
  fs.mkdirSync(path.dirname(socialPath), { recursive: true });
  fs.writeFileSync(socialPath, outBuf);
  console.log(`  [OK] ${path.relative(REPO_ROOT, socialPath)} (${Math.round(outBuf.length / 1024)} KiB)`);

  if (websiteDir) {
    const targets = [
      path.join(websiteDir, "public", "og-card.png"),
      path.join(websiteDir, "src", "assets", "screenshots", "social-preview.png"),
    ];
    for (const target of targets) {
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, outBuf);
    }
    console.log(`已同步封面与 OG 分享图 -> ${websiteDir}`);
  }
}

async function main() {
  const { websiteDir, socialOnly, skinPath, skinModel } = parseArgs(process.argv.slice(2));
  const edge = findEdge();
  if (!edge) throw new Error("未找到 Microsoft Edge，可设置 LUMI_VISUAL_EDGE 指向 msedge.exe");

  const baseTmp = process.env.LUMI_VISUAL_OUT || os.tmpdir();
  fs.mkdirSync(baseTmp, { recursive: true });
  const tmpRoot = fs.mkdtempSync(path.join(baseTmp, "lumi-showcase-"));
  const profileDir = path.join(tmpRoot, "edge-profile");
  const zhOut = path.join(tmpRoot, "zh");
  const enOut = path.join(tmpRoot, "en");
  let viteProc = null;
  let edgeProc = null;
  let cdp = null;

  try {
    if (!(await portOpen(VITE_PORT))) {
      console.log("启动临时 Vite 预览服务…");
      viteProc = spawn(process.platform === "win32" ? "pnpm.cmd" : "pnpm", ["--dir", "app", "dev"], {
        cwd: REPO_ROOT,
        stdio: "ignore",
        windowsHide: true,
        shell: process.platform === "win32",
      });
      await waitFor("Vite 1420 就绪", () => portOpen(VITE_PORT), 45_000, 400);
    }

    console.log("启动无头 Edge 截屏…");
    edgeProc = spawn(
      edge,
      [
        "--headless=new",
        `--remote-debugging-port=${CDP_PORT}`,
        `--remote-allow-origins=http://127.0.0.1:${CDP_PORT}`,
        `--user-data-dir=${profileDir}`,
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-sync",
        "--disable-extensions",
        "--disable-component-extensions-with-background-pages",
        "--hide-scrollbars",
        `--window-size=${WIDTH},${HEIGHT}`,
        "about:blank",
      ],
      { stdio: "ignore", windowsHide: true },
    );

    const target = await waitFor("Edge CDP 端口", async () => {
      const list = await (await fetch(`http://127.0.0.1:${CDP_PORT}/json/list`)).json();
      return list.find((item) => item.type === "page");
    });

    cdp = await Cdp.connect(target.webSocketDebuggerUrl);
    await cdp.send("Page.enable");
    await cdp.send("Emulation.setDeviceMetricsOverride", {
      width: WIDTH,
      height: HEIGHT,
      deviceScaleFactor: 1,
      mobile: false,
    });

    if (!socialOnly && websiteDir) {
      console.log("正在截取简体中文版界面（17 张）…");
      await captureLocale(cdp, "zh-CN", zhOut, { skinPath, skinModel });

      console.log("正在截取英文版界面（17 张）…");
      await captureLocale(cdp, "en", enOut, { skinPath, skinModel });

      // 同步私有官网双语深浅全套截图
      const webZh = path.join(websiteDir, "src", "assets", "screenshots", "zh");
      const webEn = path.join(websiteDir, "src", "assets", "screenshots", "en");
      fs.mkdirSync(webZh, { recursive: true });
      fs.mkdirSync(webEn, { recursive: true });
      for (const file of fs.readdirSync(zhOut)) {
        fs.copyFileSync(path.join(zhOut, file), path.join(webZh, file));
      }
      for (const file of fs.readdirSync(enOut)) {
        fs.copyFileSync(path.join(enOut, file), path.join(webEn, file));
      }
      console.log(`已同步 34 张双语深浅截图 -> ${websiteDir}`);
    }

    console.log("正在合成新版封面与 OG 分享图…");
    await updateSocialPreview(cdp, websiteDir, { skinPath, skinModel });
  } finally {
    cdp?.close();
    killTree(edgeProc);
    killTree(viteProc);
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
