/**
 * Lumi 截图矩阵（命令：pnpm visual）
 *
 * 一次截齐「页面 × 浅 / 深 × high / balanced / lite × 缩放」，输出 PNG 和一张 HTML 总览，
 * 设过基线时总览里每张图都能和基线并排切换，用来验收设计系统改动，不再一页页抽查。
 *
 * - 不引入新的 npm 依赖：用 Node 自带的 fetch 和 WebSocket 走 Chrome 调试协议（CDP）
 * - 切主题、档位走开发版钩子 window.__lumiVisual（app/src/dev/visualHooks.ts），只改内存里的状态、不写设置文件
 * - 缩放用 CDP 模拟设备像素比，不改界面缩放设置
 *
 * 两种目标：
 * - app（默认）：带 WebView2 调试端口启动开发版（target/debug/launcher-app.exe + vite），游戏目录必须用
 *   MCL_GAME_DIR 指向测试目录。测完关掉窗口（调试端口开着时本机任何程序都能控制它），加 --reopen 再不带端口重开
 * - preview：无界面 Edge 打开 preview.html（假后端、假数据，不用开启动器，结果更稳定，但没有后端的预模糊图）
 *
 * 选项（pnpm visual -- <选项>）：
 *   --target app|preview          默认 app
 *   --pages home,instances,...    只截这几页（home instances instance discover settings skin menu）
 *   --themes light,dark           --tiers high,balanced,lite           --scales 1,1.5
 *   --size 1200x800               视口大小（CSS 像素，默认是窗口的默认大小 1200×800；最小尺寸用 940x600 再跑一组）
 *   --label 名字                  输出文件夹名的后缀
 *   --set-baseline                把这次设成基线，之后每次的总览都和它对比
 *   --no-baseline                 这次不和基线对比
 *   --reopen                      app 模式测完后不带调试端口重开开发版
 *   --rebuild <文件夹>            不截图，只按现在的基线重算那一次的差异、重写总览
 *
 * 环境变量：
 *   LUMI_VISUAL_OUT       输出根目录（默认系统临时目录下的 lumi-visual），每次一个带时间的子文件夹
 *   LUMI_VISUAL_PORT      调试端口（默认 9333）
 *   LUMI_VISUAL_BINARY    开发版程序（默认 target/debug/launcher-app.exe）
 *   LUMI_VISUAL_EDGE      preview 模式用的 Edge（默认找系统安装的位置）
 *   LUMI_VISUAL_INSTANCE  实例详情页截哪个实例（名字或 ID，默认最近玩过的）
 *   MCL_GAME_DIR          app 模式必须设
 */

import { execFile, execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import zlib from "node:zlib";
import { formatHygieneIssues, VIEWPORT_HYGIENE_EXPRESSION } from "../lib/viewport-hygiene.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "../..");
const VITE_PORT = 1420;
const VITE_ORIGIN = `http://localhost:${VITE_PORT}`;

const PAGES = [
  { id: "home", name: "首页" },
  { id: "instances", name: "实例库" },
  { id: "instance", name: "实例详情 · 内容" },
  { id: "discover", name: "发现" },
  { id: "lab", name: "实验室" },
  { id: "link", name: "联机" },
  { id: "settings", name: "设置 · 外观" },
  { id: "skin", name: "皮肤工坊" },
  { id: "menu", name: "菜单展开" },
  // 开发版的设计系统页：页里已经左右并排两种主题，所以只按第一个主题截；整页分段截再拼成一张长图
  { id: "system", name: "设计系统（整页）", wholePage: true },
];
const PAGE_BY_ID = Object.fromEntries(PAGES.map((p) => [p.id, p]));
const THEMES = ["light", "dark"];
const TIERS = ["high", "balanced", "lite"];
const THEME_NAMES = { light: "浅色", dark: "深色" };

// ---------- 参数 ----------

function parseArgs(argv) {
  const options = {
    target: "app",
    pages: PAGES.map((p) => p.id),
    themes: THEMES,
    tiers: TIERS,
    scales: [1, 1.5],
    width: 1200,
    height: 800,
    lang: null,
    hygiene: false,
    label: "",
    setBaseline: false,
    useBaseline: true,
    reopen: false,
    rebuild: null,
  };
  const list = (value, allowed, name) => {
    const items = String(value ?? "")
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    for (const item of items) {
      if (allowed && !allowed.includes(item)) fail(`${name} 不认识「${item}」，可选：${allowed.join(" ")}`);
    }
    if (items.length === 0) fail(`${name} 不能为空`);
    return items;
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    const next = () => {
      const value = argv[++i];
      if (value === undefined) fail(`${arg} 后面缺少值`);
      return value;
    };
    switch (arg) {
      case "--":
        break;
      case "--target": {
        const value = next();
        if (value !== "app" && value !== "preview") fail("--target 只能是 app 或 preview");
        options.target = value;
        break;
      }
      case "--pages":
        options.pages = list(
          next(),
          PAGES.map((p) => p.id),
          "--pages",
        );
        break;
      case "--themes":
        options.themes = list(next(), THEMES, "--themes");
        break;
      case "--tiers":
        options.tiers = list(next(), TIERS, "--tiers");
        break;
      case "--scales":
        options.scales = list(next(), null, "--scales").map((s) => {
          const n = Number(s);
          if (!Number.isFinite(n) || n < 0.5 || n > 4) fail(`--scales 里的「${s}」不是 0.5–4 之间的数`);
          return n;
        });
        break;
      case "--size": {
        const match = /^(\d+)x(\d+)$/.exec(next());
        if (!match) fail("--size 的格式是 宽x高，例如 1200x800");
        options.width = Number(match[1]);
        options.height = Number(match[2]);
        break;
      }
      case "--label":
        options.label = next().replace(/[^\w一-鿿-]+/g, "-");
        break;
      case "--lang": {
        const value = next();
        if (value !== "zh-CN" && value !== "en") fail("--lang 只能是 zh-CN 或 en");
        options.lang = value;
        break;
      }
      case "--hygiene":
        options.hygiene = true;
        break;
      case "--set-baseline":
        options.setBaseline = true;
        break;
      case "--no-baseline":
        options.useBaseline = false;
        break;
      case "--reopen":
        options.reopen = true;
        break;
      case "--rebuild":
        options.rebuild = next();
        break;
      default:
        fail(`不认识的选项：${arg}`);
    }
  }
  return options;
}

class Precondition extends Error {}

function fail(message) {
  throw new Precondition(message);
}

// ---------- 小工具 ----------

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function log(message) {
  process.stdout.write(`${message}\n`);
}

function stamp(date = new Date()) {
  const pad = (n) => String(n).padStart(2, "0");
  return `${date.getFullYear()}${pad(date.getMonth() + 1)}${pad(date.getDate())}-${pad(date.getHours())}${pad(date.getMinutes())}${pad(date.getSeconds())}`;
}

function portOpen(port, host = "127.0.0.1") {
  return new Promise((resolve) => {
    const socket = net.connect({ port, host });
    socket.setTimeout(800);
    socket.once("connect", () => {
      socket.destroy();
      resolve(true);
    });
    socket.once("timeout", () => {
      socket.destroy();
      resolve(false);
    });
    socket.once("error", () => resolve(false));
  });
}

async function waitFor(what, check, timeoutMs, intervalMs = 250) {
  const start = Date.now();
  for (;;) {
    try {
      const value = await check();
      if (value) return value;
    } catch {
      // 页面切换、进程还没起来时会失败，接着等
    }
    if (Date.now() - start > timeoutMs) throw new Error(`等了 ${Math.round(timeoutMs / 1000)} 秒还没${what}`);
    await sleep(intervalMs);
  }
}

/** Windows 上结束一个进程树（只用在本脚本自己启动的进程上） */
function killTree(child) {
  if (!child || child.exitCode !== null) return;
  if (process.platform === "win32") {
    try {
      execFileSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore" });
    } catch {
      // 已经退出
    }
  } else {
    child.kill("SIGTERM");
  }
}

function waitExit(child, timeoutMs) {
  if (!child || child.exitCode !== null) return Promise.resolve(true);
  return new Promise((resolve) => {
    const timer = setTimeout(() => resolve(false), timeoutMs);
    child.once("exit", () => {
      clearTimeout(timer);
      resolve(true);
    });
  });
}

/** 正在运行的 Lumi（开发版或安装版）：单实例锁会让新开的窗口把参数转给它然后自己退出，调试端口就不生效 */
function runningLumi() {
  if (process.platform !== "win32") return Promise.resolve([]);
  return new Promise((resolve) => {
    execFile("tasklist", ["/FO", "CSV", "/NH"], { windowsHide: true }, (error, stdout) => {
      if (error) {
        resolve([]);
        return;
      }
      const found = [];
      for (const line of stdout.split(/\r?\n/)) {
        const cells = line.split('","').map((c) => c.replace(/^"|"$/g, ""));
        const name = (cells[0] ?? "").toLowerCase();
        if (name === "launcher-app.exe" || name === "lumi.exe") found.push(`${cells[0]}（PID ${cells[1]}）`);
      }
      resolve(found);
    });
  });
}

function gitInfo() {
  const run = (args) => {
    try {
      return execFileSync("git", args, { cwd: REPO_ROOT, encoding: "utf8" }).trim();
    } catch {
      return null;
    }
  };
  const status = run(["status", "--porcelain"]);
  return {
    commit: run(["rev-parse", "--short", "HEAD"]),
    branch: run(["rev-parse", "--abbrev-ref", "HEAD"]),
    dirty: status === null ? null : status.length > 0,
  };
}

// ---------- PNG ----------
// CDP 截图是 8 位、不隔行的 PNG（WebView2 给 RGBA，无界面 Edge 给 RGB）。这里只解这两种，
// 用来认出空白截图、把设计系统页分段截的图拼成一张长图。

/** 解成 RGBA；不是上面两种格式时返回 null */
export function decodePng(png) {
  if (png.toString("ascii", 1, 4) !== "PNG") return null;
  let pos = 8;
  let width = 0;
  let height = 0;
  let colorType = 0;
  let depth = 0;
  let interlace = 0;
  const idat = [];
  while (pos + 8 <= png.length) {
    const length = png.readUInt32BE(pos);
    const type = png.toString("ascii", pos + 4, pos + 8);
    const data = png.subarray(pos + 8, pos + 8 + length);
    if (type === "IHDR") {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      depth = data[8];
      colorType = data[9];
      interlace = data[12];
    } else if (type === "IDAT") {
      idat.push(data);
    } else if (type === "IEND") {
      break;
    }
    pos += 12 + length;
  }
  const bpp = colorType === 6 ? 4 : colorType === 2 ? 3 : 0;
  if (bpp === 0 || depth !== 8 || interlace !== 0) return null;
  const raw = zlib.inflateSync(Buffer.concat(idat));
  const stride = width * bpp;
  const rgba = Buffer.alloc(width * height * 4);
  let previous = Buffer.alloc(stride);
  let current = Buffer.alloc(stride);
  for (let y = 0; y < height; y++) {
    const rowStart = y * (stride + 1);
    const filter = raw[rowStart];
    for (let x = 0; x < stride; x++) {
      const value = raw[rowStart + 1 + x];
      const left = x >= bpp ? current[x - bpp] : 0;
      const up = previous[x];
      const upLeft = x >= bpp ? previous[x - bpp] : 0;
      let predicted = 0;
      if (filter === 1) predicted = left;
      else if (filter === 2) predicted = up;
      else if (filter === 3) predicted = (left + up) >> 1;
      else if (filter === 4) {
        const p = left + up - upLeft;
        const pa = Math.abs(p - left);
        const pb = Math.abs(p - up);
        const pc = Math.abs(p - upLeft);
        predicted = pa <= pb && pa <= pc ? left : pb <= pc ? up : upLeft;
      }
      current[x] = (value + predicted) & 255;
    }
    const out = y * width * 4;
    if (bpp === 4) {
      current.copy(rgba, out);
    } else {
      for (let x = 0; x < width; x++) {
        rgba[out + x * 4] = current[x * 3];
        rgba[out + x * 4 + 1] = current[x * 3 + 1];
        rgba[out + x * 4 + 2] = current[x * 3 + 2];
        rgba[out + x * 4 + 3] = 255;
      }
    }
    [previous, current] = [current, previous];
  }
  return { width, height, rgba };
}

/** RGBA 编成 PNG（每行不做预测，压缩交给 zlib） */
export function encodePng(width, height, rgba) {
  const stride = width * 4;
  const raw = Buffer.alloc(height * (stride + 1));
  for (let y = 0; y < height; y++) rgba.copy(raw, y * (stride + 1) + 1, y * stride, (y + 1) * stride);
  const chunk = (type, data) => {
    const head = Buffer.alloc(8);
    head.writeUInt32BE(data.length, 0);
    head.write(type, 4, "ascii");
    const crc = Buffer.alloc(4);
    crc.writeUInt32BE(zlib.crc32(Buffer.concat([head.subarray(4), data])) >>> 0, 0);
    return Buffer.concat([head, data, crc]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", zlib.deflateSync(raw, { level: 6 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

/** 两张图逐像素比：任一通道差超过 24 算变了（滤掉抗锯齿和环境光点的细碎变化）。尺寸不同时返回 null */
export function diffRatio(aPng, bPng) {
  const a = decodePng(aPng);
  const b = decodePng(bPng);
  if (!a || !b || a.width !== b.width || a.height !== b.height) return null;
  let changed = 0;
  const x = a.rgba;
  const y = b.rgba;
  for (let i = 0; i < x.length; i += 4) {
    if (
      Math.abs(x[i] - y[i]) > 24 ||
      Math.abs(x[i + 1] - y[i + 1]) > 24 ||
      Math.abs(x[i + 2] - y[i + 2]) > 24 ||
      Math.abs(x[i + 3] - y[i + 3]) > 24
    ) {
      changed++;
    }
  }
  return changed / (a.width * a.height);
}

/** 给每张图算和基线的差异，写进 shot.diff（0–1；尺寸变了是 "size"；基线没有这张是 undefined） */
function compareWithBaseline(runDir, manifest, baseline) {
  const key = (s) => `${s.scale}|${s.theme}|${s.tier}|${s.page}`;
  const before = new Map();
  for (const shot of baseline.manifest.shots ?? []) {
    if (shot.file && !shot.skipped && !shot.error) before.set(key(shot), path.join(baseline.dir, shot.file));
  }
  let compared = 0;
  for (const shot of manifest.shots) {
    delete shot.diff;
    const old = before.get(key(shot));
    if (!old || shot.skipped || shot.error || !fs.existsSync(old)) continue;
    const ratio = diffRatio(fs.readFileSync(path.join(runDir, shot.file)), fs.readFileSync(old));
    shot.diff = ratio === null ? "size" : Math.round(ratio * 10000) / 10000;
    compared++;
  }
  return compared;
}

/**
 * 截图里全透明像素的占比（0–1）。窗口最小化或停止绘制时 CDP 照样返回一张图，但整张都是透明的，
 * 要靠这个认出来。认不出格式、或者没有透明通道的图返回 0。
 */
export function blankRatio(png) {
  const image = decodePng(png);
  if (!image) return 0;
  let transparent = 0;
  for (let i = 3; i < image.rgba.length; i += 4) if (image.rgba[i] === 0) transparent++;
  return transparent / (image.width * image.height);
}

// ---------- CDP ----------

class Cdp {
  static async connect(url) {
    const ws = new WebSocket(url);
    await new Promise((resolve, reject) => {
      ws.addEventListener("open", resolve, { once: true });
      ws.addEventListener("error", () => reject(new Error(`连不上调试端口：${url}`)), { once: true });
    });
    return new Cdp(ws);
  }

  constructor(ws) {
    this.ws = ws;
    this.nextId = 1;
    this.pending = new Map();
    ws.addEventListener("message", (event) => {
      const message = JSON.parse(typeof event.data === "string" ? event.data : Buffer.from(event.data).toString());
      if (message.id === undefined) return;
      const waiter = this.pending.get(message.id);
      if (!waiter) return;
      this.pending.delete(message.id);
      clearTimeout(waiter.timer);
      if (message.error) waiter.reject(new Error(`${waiter.method}：${message.error.message}`));
      else waiter.resolve(message.result);
    });
    ws.addEventListener("close", () => {
      for (const waiter of this.pending.values()) {
        clearTimeout(waiter.timer);
        waiter.reject(new Error("调试连接断开了"));
      }
      this.pending.clear();
    });
  }

  send(method, params = {}, timeoutMs = 30_000) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${method} 超过 ${Math.round(timeoutMs / 1000)} 秒没有回应`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer, method });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  async evaluate(expression, timeoutMs = 30_000) {
    const result = await this.send(
      "Runtime.evaluate",
      { expression, awaitPromise: true, returnByValue: true },
      timeoutMs,
    );
    if (result.exceptionDetails) {
      const detail = result.exceptionDetails.exception?.description ?? result.exceptionDetails.text;
      throw new Error(`页面里出错：${detail}`);
    }
    return result.result.value;
  }

  close() {
    try {
      this.ws.close();
    } catch {
      // 已经断开
    }
  }
}

async function listTargets(port) {
  const response = await fetch(`http://127.0.0.1:${port}/json/list`);
  return response.json();
}

// ---------- 页面里执行的片段 ----------

/**
 * 等页面静下来：字体就绪、视口里的图片加载完、骨架屏（.lumi-skeleton）都换成了内容、
 * 没有在跑的有限动画（循环的环境光效不算），再画两帧
 */
function settleScript(minMs, maxMs) {
  return `(async () => {
    const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
    const frame = () => new Promise((r) => requestAnimationFrame(() => r()));
    const start = performance.now();
    await document.fonts.ready;
    await sleep(${minMs});
    const inView = (el) => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 && r.bottom > 0 && r.right > 0 && r.top < innerHeight && r.left < innerWidth;
    };
    const describe = (el) => {
      if (!el || !el.tagName) return "?";
      const cls = typeof el.className === "string" ? el.className : el.getAttribute("class") || "";
      return el.tagName.toLowerCase() + (cls ? "." + cls.trim().split(/\\s+/).slice(0, 3).join(".") : "");
    };
    let quietSince = null;
    let busy = null;
    while (performance.now() - start < ${maxMs}) {
      const moving = document.getAnimations().filter((a) => {
        if (a.playState !== "running") return false;
        const end = a.effect && a.effect.getComputedTiming().endTime;
        return typeof end === "number" && Number.isFinite(end);
      });
      const images = [...document.images].filter((img) => !img.complete && inView(img));
      // 只算像占位块的骨架（有的地方借 lumi-skeleton 给 6px 小圆点做呼吸，那不是在加载）
      const skeletons = [...document.querySelectorAll(".lumi-skeleton")].filter((el) => {
        const r = el.getBoundingClientRect();
        return r.width >= 12 && r.height >= 8 && inView(el);
      });
      if (moving.length === 0 && images.length === 0 && skeletons.length === 0) {
        busy = null;
        if (quietSince === null) quietSince = performance.now();
        if (performance.now() - quietSince >= 250) break;
      } else {
        quietSince = null;
        busy = [
          ...moving.slice(0, 3).map((a) => "动画 " + (a.animationName || a.transitionProperty || a.id || "WAAPI") + " @ " + describe(a.effect && a.effect.target)),
          ...images.slice(0, 2).map((img) => "图片 " + (img.currentSrc || img.src).slice(0, 80)),
          ...(skeletons.length ? ["骨架屏 " + skeletons.length + " 个"] : []),
        ].join("；");
      }
      await sleep(80);
    }
    await frame();
    await frame();
    return { ms: Math.round(performance.now() - start), busy };
  })()`;
}

// 优先点实例卡片（role="button" 的卡）上的「⋮」：菜单项多、有危险项；没有卡片再用页面里第一个菜单按钮
const MENU_TRIGGER_SCRIPT = `(() => {
  const main = document.querySelector("main") ?? document.body;
  const visible = (node) => node.getClientRects().length > 0;
  const el =
    [...main.querySelectorAll('[role="button"] [aria-haspopup="menu"]')].find(visible) ??
    [...main.querySelectorAll('[aria-haspopup="menu"]')].find(visible);
  if (!el) return null;
  el.scrollIntoView({ block: "center", inline: "center" });
  const r = el.getBoundingClientRect();
  return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
})()`;

// ---------- 目标：开发版 / 预览页 ----------

async function ensureVite(cleanup) {
  if (await portOpen(VITE_PORT)) return;
  log(`vite 没在跑，启动 pnpm --dir app dev（端口 ${VITE_PORT}）……`);
  const vite = spawn("pnpm", ["--dir", "app", "dev"], {
    cwd: REPO_ROOT,
    shell: process.platform === "win32",
    stdio: "ignore",
    windowsHide: true,
  });
  cleanup.vite = vite;
  await waitFor("等到 vite 启动", () => portOpen(VITE_PORT), 60_000, 500);
}

async function startApp(options, port, cleanup) {
  if (!process.env.MCL_GAME_DIR) {
    fail("app 模式必须设 MCL_GAME_DIR 指向测试游戏目录（不碰自己的游戏数据）；不想开启动器可以用 --target preview");
  }
  const running = await runningLumi();
  if (running.length > 0) {
    fail(
      `Lumi 正在运行：${running.join("、")}。截图要开一个带调试端口的新窗口，请先关掉它再跑；或者改用 --target preview。`,
    );
  }
  if (await portOpen(port)) fail(`调试端口 ${port} 已被占用，换一个：设 LUMI_VISUAL_PORT`);
  const binary = process.env.LUMI_VISUAL_BINARY || path.join(REPO_ROOT, "target", "debug", "launcher-app.exe");
  if (!fs.existsSync(binary)) fail(`找不到开发版程序：${binary}（先编译，或设 LUMI_VISUAL_BINARY）`);

  await ensureVite(cleanup);
  log("启动带调试端口的开发版……");
  // 窗口被别的窗口挡住时，WebView2 默认当它不可见、停止绘制，截到的是一张全透明的图；
  // 这几个开关让它挡住了也照常画（最小化还是不行，见 blankRatio 的检查）
  const browserArgs = [
    `--remote-debugging-port=${port}`,
    `--remote-allow-origins=http://127.0.0.1:${port}`,
    "--disable-features=CalculateNativeWinOcclusion",
    "--disable-backgrounding-occluded-windows",
    "--disable-renderer-backgrounding",
    "--disable-background-timer-throttling",
  ];
  const app = spawn(binary, [], {
    cwd: REPO_ROOT,
    env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: browserArgs.join(" ") },
    stdio: "ignore",
  });
  cleanup.app = app;
  cleanup.binary = binary;
  const target = await waitFor(
    "等到开发版窗口",
    async () => {
      if (app.exitCode !== null) throw new Precondition(`开发版启动后马上退出了（退出码 ${app.exitCode}）`);
      const targets = await listTargets(port);
      return targets.find((t) => t.type === "page" && t.url.startsWith(VITE_ORIGIN));
    },
    90_000,
    500,
  ).catch((error) => {
    if (error instanceof Precondition) throw error;
    throw new Error(`${error.message}（开发版没有打开调试端口，或者页面没连上 vite）`);
  });
  return Cdp.connect(target.webSocketDebuggerUrl);
}

function findEdge() {
  const candidates = [
    process.env.LUMI_VISUAL_EDGE,
    process.env["ProgramFiles(x86)"] &&
      path.join(process.env["ProgramFiles(x86)"], "Microsoft", "Edge", "Application", "msedge.exe"),
    process.env.ProgramFiles && path.join(process.env.ProgramFiles, "Microsoft", "Edge", "Application", "msedge.exe"),
  ].filter(Boolean);
  return candidates.find((candidate) => fs.existsSync(candidate)) ?? null;
}

async function startPreview(options, port, outRoot, cleanup) {
  const edge = findEdge();
  if (!edge) fail("找不到 Edge，设 LUMI_VISUAL_EDGE 指向 msedge.exe");
  if (await portOpen(port)) fail(`调试端口 ${port} 已被占用，换一个：设 LUMI_VISUAL_PORT`);
  await ensureVite(cleanup);
  const profile = path.join(outRoot, ".edge-profile");
  fs.rmSync(profile, { recursive: true, force: true });
  cleanup.profile = profile;
  log("启动无界面 Edge 打开 preview.html……");
  const browser = spawn(
    edge,
    [
      "--headless=new",
      `--remote-debugging-port=${port}`,
      `--remote-allow-origins=http://127.0.0.1:${port}`,
      `--user-data-dir=${profile}`,
      "--no-first-run",
      "--no-default-browser-check",
      // 不登录、不同步、不装扩展：新建的配置会被 Edge 自动登录系统账号、同步下扩展，扩展弹出的「已更新」页
      // 和同步确认框会把预览页挤到后台，后台页不再出新帧，每张截图都要干等几十秒
      "--disable-sync",
      "--disable-extensions",
      "--disable-component-extensions-with-background-pages",
      "--hide-scrollbars",
      `--window-size=${options.width},${options.height}`,
      "about:blank",
    ],
    { stdio: "ignore", windowsHide: true },
  );
  cleanup.browser = browser;
  const target = await waitFor(
    "等到 Edge 的调试端口",
    async () => (await listTargets(port)).find((t) => t.type === "page"),
    30_000,
  );
  const cdp = await Cdp.connect(target.webSocketDebuggerUrl);
  const previewUrl = options.lang
    ? `${VITE_ORIGIN}/preview.html?lang=${encodeURIComponent(options.lang)}`
    : `${VITE_ORIGIN}/preview.html`;
  await cdp.send("Page.navigate", { url: previewUrl });
  return cdp;
}

/** 收尾：关掉自己开的窗口和进程 */
async function teardown(cleanup, cdp, options) {
  if (cleanup.app) {
    if (cdp && cleanup.app.exitCode === null) {
      // 和标题栏的关闭按钮走同一个窗口接口，正常退出
      await cdp
        .evaluate(`window.__TAURI_INTERNALS__.invoke("plugin:window|close", { label: "main" })`, 5_000)
        .catch(() => undefined);
    }
    cdp?.close();
    if (!(await waitExit(cleanup.app, 10_000))) {
      log("开发版 10 秒内没有自己退出，结束这个进程（只结束本脚本开的那个）");
      killTree(cleanup.app);
    }
    if (options.reopen) {
      const env = { ...process.env };
      delete env.WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS;
      spawn(cleanup.binary, [], { cwd: REPO_ROOT, env, stdio: "ignore", detached: true }).unref();
      log("已不带调试端口重开开发版");
    }
  } else {
    cdp?.close();
  }
  if (cleanup.browser) {
    killTree(cleanup.browser);
    await waitExit(cleanup.browser, 5_000);
  }
  if (cleanup.profile) fs.rmSync(cleanup.profile, { recursive: true, force: true });
  if (cleanup.vite) {
    if (options.reopen && cleanup.app) log("vite 留着给重开的开发版用");
    else killTree(cleanup.vite);
  }
}

// ---------- 截图 ----------

async function pressKey(cdp, key, code, keyCode) {
  for (const type of ["keyDown", "keyUp"]) {
    await cdp.send("Input.dispatchKeyEvent", { type, key, code, windowsVirtualKeyCode: keyCode });
  }
}

async function click(cdp, x, y) {
  await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  await sleep(120);
  await cdp.send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", clickCount: 1 });
  await cdp.send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 });
}

/** 收起上一张留下的浮层，鼠标挪到窗口底边中间，免得停在某个按钮上 */
async function resetUi(cdp, options) {
  await cdp.evaluate("window.__lumiVisual.closeAll()");
  await pressKey(cdp, "Escape", "Escape", 27);
  await cdp.send("Input.dispatchMouseEvent", {
    type: "mouseMoved",
    x: Math.round(options.width / 2),
    y: options.height - 3,
  });
}

async function goto(cdp, hash) {
  await cdp.evaluate(`(() => { if (location.hash !== ${JSON.stringify(hash)}) location.hash = ${JSON.stringify(hash)}; })()`);
}

/** 把一页摆到要截的样子；返回 null 表示可以截，返回字符串是跳过的原因 */
async function stage(cdp, page, context) {
  switch (page) {
    case "home":
      await goto(cdp, "#/");
      return null;
    case "instances":
      await goto(cdp, "#/instances");
      return null;
    case "instance":
      if (!context.instance) return "没有实例";
      await goto(cdp, `#/instances/${encodeURIComponent(context.instance.id)}?tab=content`);
      return null;
    case "discover":
      await goto(cdp, "#/discover");
      return null;
    case "lab":
      await goto(cdp, "#/lab");
      return null;
    case "link":
      await goto(cdp, "#/link");
      return null;
    case "settings":
      await goto(cdp, "#/instances");
      await cdp.evaluate(settleScript(400, 4000), 20_000);
      await cdp.evaluate(`window.__lumiVisual.openSettings("appearance")`);
      return null;
    case "skin": {
      await goto(cdp, "#/");
      await cdp.evaluate(settleScript(400, 4000), 20_000);
      const opened = await cdp.evaluate("window.__lumiVisual.openSkin()");
      return opened ? null : "没有账号，打不开皮肤工坊";
    }
    case "system":
      await goto(cdp, "#/dev/system");
      return null;
    case "menu": {
      await goto(cdp, "#/instances");
      await cdp.evaluate(settleScript(600, 6000), 20_000);
      const point = await cdp.evaluate(MENU_TRIGGER_SCRIPT);
      if (!point) return "实例库里没有找到菜单按钮";
      await sleep(200);
      await click(cdp, point.x, point.y);
      return null;
    }
    default:
      return `不认识的页面 ${page}`;
  }
}

/**
 * 循环的环境动画（首页封面的极慢推近、光点、呼吸光）截图前暂停并拨回起点，截完再放开：
 * 不然每张截到的相位不同，和基线比会有一大片假的差异
 */
const FREEZE_LOOPS = `(async () => {
  const loops = document.getAnimations().filter((a) => a.playState === "running" && a.effect && a.effect.getComputedTiming().iterations === Infinity);
  for (const a of loops) { a.pause(); a.currentTime = 0; }
  window.__lumiFrozen = loops;
  await new Promise((ok) => requestAnimationFrame(() => requestAnimationFrame(ok)));
  return loops.length;
})()`;
const THAW_LOOPS = `(() => { for (const a of window.__lumiFrozen ?? []) a.play(); window.__lumiFrozen = []; })()`;

/** 截一张图；截到的整张透明（窗口最小化、停止绘制）就让页面重画再截，三次都不行算失败 */
async function captureVisible(cdp) {
  for (let attempt = 1; ; attempt++) {
    // 先把预览页提到最前：别的标签页抢到前台时，后台页不出新帧，截图会一直等下一帧
    await cdp.send("Page.bringToFront").catch(() => undefined);
    const { data } = await cdp.send("Page.captureScreenshot", { format: "png" }, 60_000);
    const png = Buffer.from(data, "base64");
    if (blankRatio(png) < 0.5) return png;
    if (attempt >= 3) {
      throw new Error("截到的是一张空白图：开发版窗口可能被最小化了，还原窗口后重跑");
    }
    await cdp.send("Page.bringToFront").catch(() => undefined);
    await sleep(1000);
  }
}

function setViewport(cdp, width, height, scale) {
  return cdp.send("Emulation.setDeviceMetricsOverride", {
    width,
    height,
    deviceScaleFactor: scale,
    mobile: false,
    screenWidth: width,
    screenHeight: height,
  });
}

/** 设计系统页「悬停 / 按下 / 聚焦」三列：按页面打的 data-force-node 标记，用调试协议强制伪类 */
async function forcePseudoStates(cdp) {
  await cdp.send("DOM.enable");
  await cdp.send("CSS.enable");
  const { root } = await cdp.send("DOM.getDocument", { depth: 0 });
  const { nodeIds } = await cdp.send("DOM.querySelectorAll", {
    nodeId: root.nodeId,
    selector: "[data-force-node]",
  });
  for (const nodeId of nodeIds) {
    const { attributes } = await cdp.send("DOM.getAttributes", { nodeId });
    const index = attributes.indexOf("data-force-node");
    const classes = (attributes[index + 1] ?? "").split(",").filter(Boolean);
    await cdp.send("CSS.forcePseudoState", { nodeId, forcedPseudoClasses: classes });
  }
  return nodeIds;
}

async function clearPseudoStates(cdp, nodeIds) {
  for (const nodeId of nodeIds) {
    await cdp.send("CSS.forcePseudoState", { nodeId, forcedPseudoClasses: [] }).catch(() => undefined);
  }
  await cdp.send("CSS.disable").catch(() => undefined);
  await cdp.send("DOM.disable").catch(() => undefined);
}

/** 把分段截的图按各自的滚动位置叠成一张（后一段盖住重叠的部分） */
function stitch(slices, scale) {
  const parts = slices.map(({ top, png }) => {
    const image = decodePng(png);
    if (!image) throw new Error("截图格式解不开，没法拼接");
    return { top: Math.round(top * scale), image };
  });
  const width = parts[0].image.width;
  const height = Math.max(...parts.map(({ top, image }) => top + image.height));
  const rgba = Buffer.alloc(width * height * 4);
  for (const { top, image } of parts) {
    image.rgba.copy(rgba, top * width * 4, 0, Math.min(image.height, height - top) * width * 4);
  }
  return encodePng(width, height, rgba);
}

const CAPTURE_ROOT = 'document.querySelector("[data-capture-root]")';
/** 整页截图每段多高（CSS 像素）：太高会超过显卡纹理上限，截出来重复或空白 */
const SLICE_HEIGHT = 2000;
/** 整页截图的视口宽度：设计系统页的交互态表格有七列，窗口默认宽度放不下 */
const WHOLE_PAGE_WIDTH = 1480;

/** 整页截图：页面自己的滚动容器（data-capture-root）一段一段滚过去截，再拼起来 */
async function captureWholePage(cdp, options, scale) {
  const width = Math.max(options.width, WHOLE_PAGE_WIDTH);
  await setViewport(cdp, width, options.height, scale);
  await cdp.evaluate(settleScript(200, 2000), 20_000);
  const height = await cdp.evaluate(
    `(() => { const r = ${CAPTURE_ROOT}; if (!r) return 0; r.style.scrollbarWidth = "none"; r.scrollTop = 0; return r.scrollHeight; })()`,
  );
  if (!height) {
    await setViewport(cdp, options.width, options.height, scale);
    return captureVisible(cdp);
  }
  const sliceHeight = Math.min(height, SLICE_HEIGHT);
  await setViewport(cdp, width, sliceHeight, scale);
  let forced = [];
  try {
    await cdp.evaluate(settleScript(300, 3000), 20_000);
    const total = await cdp.evaluate(`${CAPTURE_ROOT}.scrollHeight`);
    forced = await forcePseudoStates(cdp);
    const slices = [];
    for (let want = 0; ; want += sliceHeight) {
      const top = await cdp.evaluate(
        `(async () => { const r = ${CAPTURE_ROOT}; r.scrollTop = ${want}; await new Promise((ok) => requestAnimationFrame(() => requestAnimationFrame(ok))); return r.scrollTop; })()`,
      );
      if (slices.length > 0 && top <= slices[slices.length - 1].top) break;
      slices.push({ top, png: await captureVisible(cdp) });
      if (top + sliceHeight >= total) break;
    }
    return stitch(slices, scale);
  } finally {
    await clearPseudoStates(cdp, forced);
    await cdp
      .evaluate(`(() => { const r = ${CAPTURE_ROOT}; if (r) { r.scrollTop = 0; r.style.scrollbarWidth = ""; } })()`)
      .catch(() => undefined);
    await setViewport(cdp, options.width, options.height, scale);
  }
}

/** 每一页至少等多久（毫秒）：皮肤工坊要加载 3D、发现要等搜索结果 */
const MIN_SETTLE = {
  home: 1200,
  instances: 900,
  instance: 900,
  discover: 1500,
  settings: 900,
  skin: 1800,
  menu: 700,
  system: 1200,
};
/** 每一页最多等多久：发现要联网搜索，多给一些 */
const MAX_SETTLE = { discover: 20_000 };

async function runMatrix(cdp, options, runDir, baselineInstanceId) {
  await cdp.send("Emulation.setFocusEmulationEnabled", { enabled: true }).catch(() => undefined);
  log("等界面读完设置和实例……");
  await waitFor(
    "等到界面准备好（设置、硬件信息、实例列表）",
    () => cdp.evaluate("Boolean(window.__lumiVisual && window.__lumiVisual.ready())"),
    90_000,
  );
  await cdp.evaluate("window.__lumiVisual.prepare()");
  if (options.lang) {
    await cdp.evaluate(`window.__lumiVisual.setLanguage(${JSON.stringify(options.lang)})`);
  }
  // 截图按固定尺寸排版（调试协议模拟视口），窗口真实尺寸更小时，截图期间窗口里看到的画面会被裁掉一截；
  // 截出来的图不受影响。先说清楚，免得看到窗口底部「少了一截」以为界面坏了
  const windowSize = await cdp.evaluate("[window.innerWidth, window.innerHeight]");
  if (windowSize[0] < options.width || windowSize[1] < options.height) {
    log(
      `提示：窗口实际 ${windowSize[0]}×${windowSize[1]}，截图按 ${options.width}×${options.height} 排版。截图期间窗口里的画面右边 / 底部会被裁掉，截出来的图是完整的，截完恢复`,
    );
  }

  // 实例详情页截哪个：指定的 > 基线用的那个（前后对比才是同一个实例）> 最近玩过的
  const instances = await cdp.evaluate("window.__lumiVisual.instances()");
  const wanted = process.env.LUMI_VISUAL_INSTANCE || baselineInstanceId || null;
  const instance =
    (wanted && instances.find((i) => i.id === wanted || i.name === wanted)) ||
    [...instances].sort((a, b) => (b.lastPlayed ?? 0) - (a.lastPlayed ?? 0))[0] ||
    null;
  if (wanted && instance && instance.id !== wanted && instance.name !== wanted) {
    log(`没找到实例「${wanted}」，改用「${instance.name}」`);
  }
  const context = { instance };

  const shots = [];
  // 整页的页面只按第一个主题截
  const shouldShoot = (page, theme) => !PAGE_BY_ID[page].wholePage || theme === options.themes[0];
  const total =
    options.scales.length *
    options.tiers.length *
    options.themes.reduce((sum, theme) => sum + options.pages.filter((page) => shouldShoot(page, theme)).length, 0);
  let done = 0;
  for (const scale of options.scales) {
    await setViewport(cdp, options.width, options.height, scale);
    for (const theme of options.themes) {
      await cdp.evaluate(`window.__lumiVisual.setTheme(${JSON.stringify(theme)})`);
      for (const tier of options.tiers) {
        for (const page of options.pages) {
          if (!shouldShoot(page, theme)) continue;
          done++;
          const relative = path.join(String(Math.round(scale * 100)), `${theme}-${tier}`, `${page}.png`);
          const shot = { scale, theme, tier, page, file: relative.split(path.sep).join("/") };
          const label = `[${done}/${total}] ${Math.round(scale * 100)}% ${THEME_NAMES[theme]} ${tier} ${page}`;
          try {
            await resetUi(cdp, options);
            await cdp.evaluate(`window.__lumiVisual.setTier(${JSON.stringify(tier)})`);
            const skipped = await stage(cdp, page, context);
            if (skipped) {
              shot.skipped = skipped;
              log(`${label}  跳过：${skipped}`);
            } else {
              const settled = await cdp.evaluate(
                settleScript(MIN_SETTLE[page] ?? 900, MAX_SETTLE[page] ?? 9000),
                45_000,
              );
              shot.settleMs = settled.ms;
              // 等满了还没静下来：记下是谁在动，截图照截
              if (settled.busy) shot.unsettled = settled.busy;
              shot.state = await cdp.evaluate("window.__lumiVisual.state()");
              if (options.hygiene) {
                const hygieneReport = await cdp.evaluate(VIEWPORT_HYGIENE_EXPRESSION);
                shot.hygiene = hygieneReport;
                const hygieneSummary = formatHygieneIssues(label, hygieneReport);
                if (hygieneSummary) {
                  shot.error = hygieneSummary;
                  log(`${label}  卫生检查不通过：\n${hygieneSummary}`);
                }
              }
              shot.frozenLoops = await cdp.evaluate(FREEZE_LOOPS);
              const png = await (PAGE_BY_ID[page].wholePage
                ? captureWholePage(cdp, options, scale)
                : captureVisible(cdp)
              ).finally(() => cdp.evaluate(THAW_LOOPS).catch(() => undefined));
              const file = path.join(runDir, relative);
              fs.mkdirSync(path.dirname(file), { recursive: true });
              fs.writeFileSync(file, png);
              const mismatch =
                shot.state.theme !== theme || shot.state.gpuTier !== tier ? "（状态没对上，见清单）" : "";
              const restless = shot.unsettled ? `（没等到静止：${shot.unsettled}）` : "";
              log(`${label}  ${shot.settleMs} 毫秒${mismatch}${restless}`);
            }
          } catch (error) {
            shot.error = error instanceof Error ? error.message : String(error);
            log(`${label}  失败：${shot.error}`);
          }
          shots.push(shot);
        }
      }
    }
  }
  await resetUi(cdp, options).catch(() => undefined);
  await cdp.send("Emulation.clearDeviceMetricsOverride").catch(() => undefined);
  return { shots, instance, windowSize };
}

// ---------- 总览 ----------

function readBaseline(outRoot, runDir) {
  const pointer = path.join(outRoot, "baseline.txt");
  if (!fs.existsSync(pointer)) return null;
  const dir = fs.readFileSync(pointer, "utf8").trim();
  const manifestFile = path.join(dir, "manifest.json");
  if (!dir || path.resolve(dir) === path.resolve(runDir) || !fs.existsSync(manifestFile)) return null;
  try {
    return { dir, manifest: JSON.parse(fs.readFileSync(manifestFile, "utf8")) };
  } catch {
    return null;
  }
}

function escapeHtml(text) {
  return String(text).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
}

function urlFrom(runDir, absolute) {
  return path
    .relative(runDir, absolute)
    .split(path.sep)
    .map((part) => (part === ".." ? part : encodeURIComponent(part)))
    .join("/");
}

function writeOverview(runDir, manifest, baseline) {
  const key = (s) => `${s.scale}|${s.theme}|${s.tier}|${s.page}`;
  const baselineShots = new Map();
  if (baseline) {
    for (const shot of baseline.manifest.shots ?? []) {
      if (shot.file && !shot.skipped && !shot.error) {
        baselineShots.set(key(shot), urlFrom(runDir, path.join(baseline.dir, shot.file)));
      }
    }
  }
  const pageName = Object.fromEntries(PAGES.map((p) => [p.id, p.name]));
  const combos = manifest.options.themes.flatMap((theme) => manifest.options.tiers.map((tier) => ({ theme, tier })));
  const cell = (scale, theme, tier, page) => {
    const shot = manifest.shots.find(
      (s) => s.scale === scale && s.theme === theme && s.tier === tier && s.page === page,
    );
    if (!shot) return "<td></td>";
    if (shot.skipped) return `<td class="note">跳过：${escapeHtml(shot.skipped)}</td>`;
    if (shot.error) return `<td class="note bad">失败：${escapeHtml(shot.error)}</td>`;
    const current = shot.file.split("/").map(encodeURIComponent).join("/");
    const before = baselineShots.get(key(shot));
    const tall = PAGE_BY_ID[page]?.wholePage ? ' class="tall"' : "";
    const caption = `${pageName[page]} · ${THEME_NAMES[theme]} · ${tier} · ${Math.round(scale * 100)}%`;
    let tag = "";
    if (baseline && !before) tag = '<span class="tag">基线无此图</span>';
    else if (shot.diff === "size") tag = '<span class="tag hot">尺寸变了</span>';
    else if (typeof shot.diff === "number") {
      const percent = shot.diff * 100;
      const text = percent < 0.05 ? "没变" : `变化 ${percent < 10 ? percent.toFixed(1) : Math.round(percent)}%`;
      tag = `<span class="tag${percent >= 0.5 ? " hot" : ""}">${text}</span>`;
    }
    return `<td><figure${tall} data-current="${current}" data-baseline="${before ?? ""}" data-caption="${escapeHtml(caption)}"><img loading="lazy" src="${current}" alt="${escapeHtml(caption)}">${tag}</figure></td>`;
  };
  const gridPages = manifest.options.pages.filter((page) => !PAGE_BY_ID[page]?.wholePage);
  const wholePages = manifest.options.pages.filter((page) => PAGE_BY_ID[page]?.wholePage);
  const sections = manifest.options.scales
    .map((scale) => {
      const head = combos.map((c) => `<th>${THEME_NAMES[c.theme]} · ${c.tier}</th>`).join("");
      const rows = gridPages
        .map((page) => {
          const cells = combos.map(({ theme, tier }) => cell(scale, theme, tier, page)).join("");
          return `<tr><th class="row">${escapeHtml(pageName[page])}</th>${cells}</tr>`;
        })
        .join("");
      // 整页的页面只按第一个主题截：单独一排，按档位分列，缩略图只露上半截
      const theme = manifest.options.themes[0];
      const whole = wholePages
        .map((page) => {
          const tierHead = manifest.options.tiers.map((tier) => `<th>${tier}</th>`).join("");
          const cells = manifest.options.tiers.map((tier) => cell(scale, theme, tier, page)).join("");
          return `<table><thead><tr><th></th>${tierHead}</tr></thead><tbody><tr><th class="row">${escapeHtml(pageName[page])}</th>${cells}</tr></tbody></table>`;
        })
        .join("");
      const grid = gridPages.length
        ? `<table><thead><tr><th></th>${head}</tr></thead><tbody>${rows}</tbody></table>`
        : "";
      return `<section><h2>${Math.round(scale * 100)}% 缩放</h2>${grid}${whole}</section>`;
    })
    .join("");
  const failed = manifest.shots.filter((s) => s.error).length;
  const skipped = manifest.shots.filter((s) => s.skipped).length;
  const git = manifest.git;
  const info = [
    `目标：${manifest.target === "app" ? "开发版" : "预览页（假数据）"}`,
    `提交：${git.commit ?? "未知"}${git.dirty ? "（有未提交改动）" : ""}`,
    `视口：${manifest.options.width}×${manifest.options.height}`,
    manifest.instance ? `实例详情用：${manifest.instance.name}` : null,
    `共 ${manifest.shots.length} 张，失败 ${failed}，跳过 ${skipped}`,
    baseline ? `基线：${baseline.manifest.label || path.basename(baseline.dir)}（${baseline.manifest.git?.commit ?? "?"}）` : "没有基线",
  ]
    .filter(Boolean)
    .map(escapeHtml)
    .join(" · ");

  const html = `<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<title>Lumi 截图矩阵 ${escapeHtml(manifest.name)}</title>
<style>
  :root { color-scheme: dark; font-family: "Microsoft YaHei UI", system-ui, sans-serif; background: #15161a; color: #e6e6ea; }
  body { margin: 0; padding: 20px 24px 60px; }
  header { position: sticky; top: 0; z-index: 2; background: #15161acc; backdrop-filter: blur(8px); padding: 8px 0 12px; }
  h1 { font-size: 18px; margin: 0 0 4px; }
  h2 { font-size: 16px; margin: 28px 0 10px; }
  .info { font-size: 12px; color: #a0a0aa; }
  .bar { margin-top: 8px; display: flex; gap: 8px; align-items: center; font-size: 12px; }
  button { font: inherit; color: inherit; background: #2a2b33; border: 1px solid #3a3b45; border-radius: 999px; padding: 4px 12px; cursor: pointer; }
  button[aria-pressed="true"] { background: #3d5afe; border-color: #3d5afe; }
  table { border-collapse: separate; border-spacing: 8px; }
  th { font-size: 12px; font-weight: 600; color: #a0a0aa; text-align: left; }
  th.row { min-width: 88px; max-width: 88px; vertical-align: middle; font-size: 13px; color: #e6e6ea; }
  td { vertical-align: top; }
  figure { position: relative; margin: 0; width: 280px; cursor: zoom-in; }
  figure img { display: block; width: 100%; border-radius: 6px; outline: 1px solid #ffffff1a; }
  figure.tall img { height: 420px; object-fit: cover; object-position: top; }
  .tag { position: absolute; left: 6px; top: 6px; font-size: 11px; background: #000a; padding: 2px 6px; border-radius: 6px; }
  .tag.hot { background: #b26a00e6; color: #fff; }
  .showing-baseline figure[data-baseline]:not([data-baseline=""]) img { outline: 2px solid #ffb300; }
  .note { width: 280px; font-size: 12px; color: #a0a0aa; }
  .bad { color: #ff6b6b; }
  dialog { padding: 0; border: 0; background: #000; max-width: 96vw; max-height: 96vh; }
  dialog img { display: block; max-width: 96vw; max-height: 90vh; image-rendering: auto; }
  dialog.scroll { overflow: auto; }
  dialog.scroll img { max-height: none; width: min(96vw, 1400px); }
  dialog p { margin: 0; padding: 6px 10px; font-size: 12px; color: #ddd; }
  ::backdrop { background: #000c; }
</style>
</head>
<body>
<header>
  <h1>Lumi 截图矩阵 · ${escapeHtml(manifest.name)}</h1>
  <div class="info">${info}</div>
  <div class="bar">${baseline ? '<button id="toggle" aria-pressed="false">看基线（B）</button><span>点图放大；放大后按 B 在现在和基线之间切换</span>' : "<span>点图放大</span>"}</div>
</header>
${sections}
<dialog id="viewer"><img alt=""><p></p></dialog>
<script>
  let showBaseline = false;
  const viewer = document.getElementById("viewer");
  let open = null;
  function srcOf(fig) {
    return showBaseline && fig.dataset.baseline ? fig.dataset.baseline : fig.dataset.current;
  }
  function render() {
    document.body.classList.toggle("showing-baseline", showBaseline);
    for (const fig of document.querySelectorAll("figure")) fig.querySelector("img").src = srcOf(fig);
    const toggle = document.getElementById("toggle");
    if (toggle) toggle.setAttribute("aria-pressed", String(showBaseline));
    if (open) {
      viewer.querySelector("img").src = srcOf(open);
      viewer.querySelector("p").textContent = open.dataset.caption + (showBaseline && open.dataset.baseline ? " · 基线" : " · 现在");
    }
  }
  document.addEventListener("click", (event) => {
    const fig = event.target.closest("figure");
    if (fig) { open = fig; viewer.classList.toggle("scroll", fig.classList.contains("tall")); render(); viewer.showModal(); return; }
    if (event.target.id === "toggle") { showBaseline = !showBaseline; render(); return; }
    if (event.target === viewer || event.target.closest("dialog")) { viewer.close(); open = null; }
  });
  document.addEventListener("keydown", (event) => {
    if (event.key === "b" || event.key === "B") { showBaseline = !showBaseline; render(); }
  });
</script>
</body>
</html>
`;
  const file = path.join(runDir, "index.html");
  fs.writeFileSync(file, html);
  return file;
}

// ---------- 主流程 ----------

async function main() {
  const options = parseArgs(process.argv.slice(2));
  const port = Number(process.env.LUMI_VISUAL_PORT || 9333);
  if (!Number.isInteger(port) || port < 1024 || port > 65535) fail("LUMI_VISUAL_PORT 要是 1024–65535 之间的整数");
  const outRoot = path.resolve(process.env.LUMI_VISUAL_OUT || path.join(os.tmpdir(), "lumi-visual"));
  if (options.rebuild) {
    const dir = path.resolve(options.rebuild);
    const manifestFile = path.join(dir, "manifest.json");
    if (!fs.existsSync(manifestFile)) fail(`${dir} 里没有 manifest.json`);
    const manifest = JSON.parse(fs.readFileSync(manifestFile, "utf8"));
    const baseline = readBaseline(outRoot, dir);
    if (baseline) log(`和基线比了 ${compareWithBaseline(dir, manifest, baseline)} 张`);
    fs.writeFileSync(manifestFile, `${JSON.stringify(manifest, null, 2)}\n`);
    log(`总览：${writeOverview(dir, manifest, baseline)}`);
    return;
  }
  const name = `${stamp()}${options.label ? `-${options.label}` : ""}`;
  const runDir = path.join(outRoot, name);

  const cleanup = {};
  let cdp = null;
  let interrupted = false;
  const onSignal = () => {
    if (interrupted) return;
    interrupted = true;
    log("收到中断，正在收尾……");
    teardown(cleanup, cdp, { ...options, reopen: false }).finally(() => process.exit(130));
  };
  process.on("SIGINT", onSignal);

  const baseline = options.useBaseline && !options.setBaseline ? readBaseline(outRoot, runDir) : null;
  if (baseline && baseline.manifest.target !== options.target) {
    log(`基线是用 ${baseline.manifest.target} 截的，这次是 ${options.target}，对比时注意数据不同`);
  }

  let result;
  try {
    cdp =
      options.target === "app"
        ? await startApp(options, port, cleanup)
        : await startPreview(options, port, outRoot, cleanup);
    fs.mkdirSync(runDir, { recursive: true });
    const started = Date.now();
    result = await runMatrix(cdp, options, runDir, baseline?.manifest.instance?.id);
    log(`截完了，用时 ${Math.round((Date.now() - started) / 1000)} 秒`);
  } finally {
    if (!interrupted) await teardown(cleanup, cdp, options);
  }

  const manifest = {
    name,
    label: options.label,
    createdAt: new Date().toISOString(),
    target: options.target,
    git: gitInfo(),
    options: {
      pages: options.pages,
      themes: options.themes,
      tiers: options.tiers,
      scales: options.scales,
      width: options.width,
      height: options.height,
    },
    instance: result.instance ? { id: result.instance.id, name: result.instance.name } : null,
    windowSize: result.windowSize,
    shots: result.shots,
  };
  if (baseline) {
    const compared = compareWithBaseline(runDir, manifest, baseline);
    const changed = manifest.shots.filter((s) => s.diff === "size" || (typeof s.diff === "number" && s.diff >= 0.005));
    log(`和基线比了 ${compared} 张，${changed.length} 张变化超过 0.5%`);
  }
  fs.writeFileSync(path.join(runDir, "manifest.json"), `${JSON.stringify(manifest, null, 2)}\n`);
  const overview = writeOverview(runDir, manifest, baseline);
  if (options.setBaseline) {
    fs.writeFileSync(path.join(outRoot, "baseline.txt"), `${runDir}\n`);
    log("已设为基线，之后每次的总览都会和它对比");
  }
  log(`总览：${overview}`);
  const failed = result.shots.filter((s) => s.error).length;
  if (failed > 0) {
    log(`有 ${failed} 张失败`);
    process.exitCode = 1;
  }
}

// 被别的脚本 import（比如单独测 blankRatio）时不跑
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main().catch((error) => {
  if (error instanceof Precondition) {
    log(`没法开始：${error.message}`);
    process.exitCode = 2;
  } else {
    log(`出错了：${error instanceof Error ? (error.stack ?? error.message) : String(error)}`);
    process.exitCode = 1;
  }
});
