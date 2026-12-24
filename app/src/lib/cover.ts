// 世界封面处理：按需缩放截图并提取动态主色，
// 只有小图标的世界再做一张顺滑的颜色背景。
import { useEffect, useState } from "react";
import { resolveDefaultCover } from "@/components/art/coverPresets";
import { useAppStore } from "@/stores/app";
import type { InstanceSummary, Settings, WorldView } from "./bindings";
import { type AccentColor, pickAccent } from "./color";
import { scheduleIdle } from "./idle";
import { logError } from "./report";
import { applyAccent, DEFAULT_ACCENT } from "./themeEngine";

/** 自己选的主色（设置「外观 → 主色」）；没选过是默认的天空蓝 */
export function ownAccent(settings: Settings | null | undefined): { hue: number; chroma: number } {
  return {
    hue: settings?.appearance.accentHue ?? DEFAULT_ACCENT.hue,
    chroma: settings?.appearance.accentChroma ?? DEFAULT_ACCENT.chroma,
  };
}

/** 宽度按 320 像素一档往上取，同一个窗口大小只会生成一张缓存；物理宽度封顶 1920px 防 4K 解码爆内存 */
const STEP = 320;
const MAX_IMAGE_WIDTH_PX = 1920;

/** 给启动器图片协议的地址加上宽度：后端把大图缩到这么宽（小图原样返回） */
export function imageAt(url: string, cssWidth: number): string {
  const dpr = typeof window === "undefined" ? 1 : window.devicePixelRatio || 1;
  const px = Math.min(MAX_IMAGE_WIDTH_PX, Math.ceil((cssWidth * dpr) / STEP) * STEP);
  return `${url}${url.includes("?") ? "&" : "?"}w=${px}`;
}

/** 判断图片地址是否属于启动器本地或自定义协议资源（含 Windows 下 http://*.localhost）。 */
export function isLocalImageUrl(url: string | null | undefined): url is string {
  if (!url) return false;
  if (
    url.startsWith("mcl-image:") ||
    url.startsWith("asset:") ||
    url.startsWith("data:") ||
    url.startsWith("blob:")
  ) {
    return true;
  }
  if (/^https?:\/\/(mcl-image|asset)\.localhost(?:\/|$)/i.test(url)) {
    return true;
  }
  return !url.startsWith("http://") && !url.startsWith("https://");
}

/** 按封面来源决定展示 URL：本地资源按展示宽度请求缩略图，外部图保持原 URL。 */
export function resolveCoverUrl(url: string, cssWidth: number): string {
  return isLocalImageUrl(url) ? imageAt(url, cssWidth) : url;
}

export type HeroTone = "bright-photo" | "dark-photo";

/**
 * 检测首页侧栏与右上角图标后方区域的背景亮度与复杂度：
 * 太亮或太花（`bright`）时那一小块的暗角压重一点（tokens.css 的 data-hero-rail / data-hero-bar），
 * 图标照旧直接压在画面上，不加底（沉浸感和镜面通透感是这么设计的）。
 */
export interface HeroChrome {
  rail: "calm" | "bright";
  bar: "calm" | "bright";
}

/** 一块区域的平均亮度和起伏：平均很亮，或者亮的地方很多（平均 + 1.5 倍起伏），白图标就托不住了 */
function stripIsBright(sum: number, sumSq: number, count: number): boolean {
  if (count === 0) return false;
  const mean = sum / count;
  const spread = Math.sqrt(Math.max(0, sumSq / count - mean * mean));
  return mean >= 0.6 || mean + 1.5 * spread >= 0.85;
}

/** 一张封面采样一次得到的四样东西 */
interface CoverSample {
  /** 主色；整张很灰、挑不出来时是 null */
  accent: AccentColor | null;
  /** 缩成 8×8 的颜色格（data URL）。仅在确实需要柔化底色（icon / contain）时按需生成，常规截图跳过 PNG 编码 */
  soft: string | null;
  /** 是否已计算过 `soft`（未计算时后续调用 `useSoftCover` 会按需补算） */
  softComputed: boolean;
  /** 有一块地方是透明的（透明底的立绘）：后面不垫它自己的颜色格，不然会多出一个糊掉的影子 */
  transparent: boolean;
  /** 左下角主视觉区与顶部区域平均亮度，决定首页托字的纱轻一点还是重一点 */
  heroTone: HeroTone;
  /** 侧栏那一竖条、标题栏右上那一块是不是太亮、太花 */
  chrome: HeroChrome;
}

const cache = new Map<string, CoverSample>();
const CACHE_MAX = 128;
const pending = new Map<string, Promise<CoverSample>>();
const SAMPLE = 32;
const SOFT = 8;
const IDLE_READBACK_BATCH = 2;
const idleReadbackQueue: Array<() => void> = [];
let idleReadbackScheduled = false;

function enqueueIdleReadback(task: () => void): void {
  idleReadbackQueue.push(task);
  if (idleReadbackScheduled) return;
  idleReadbackScheduled = true;
  const flush = () => {
    idleReadbackScheduled = false;
    let count = 0;
    while (count < IDLE_READBACK_BATCH && idleReadbackQueue.length > 0) {
      const next = idleReadbackQueue.shift();
      next?.();
      count += 1;
    }
    if (idleReadbackQueue.length > 0) {
      idleReadbackScheduled = true;
      scheduleIdle(flush, 120);
    }
  };
  scheduleIdle(flush, 120);
}

const EMPTY: CoverSample = {
  accent: null,
  soft: null,
  softComputed: true,
  transparent: false,
  heroTone: "dark-photo",
  chrome: { rail: "calm", bar: "calm" },
};
/** 透明的像素超过这么多算「透明底」 */
const TRANSPARENT_SHARE = 0.05;

function touchCache(url: string, value: CoverSample) {
  if (cache.has(url)) cache.delete(url);
  cache.set(url, value);
  if (cache.size > CACHE_MAX) {
    const oldest = cache.keys().next().value;
    if (oldest !== undefined) cache.delete(oldest);
  }
}

function sample(url: string, idle: boolean, needSoft = false): Promise<CoverSample> {
  const cached = cache.get(url);
  if (cached && (!needSoft || cached.softComputed)) {
    touchCache(url, cached);
    return Promise.resolve(cached);
  }
  const pendingKey = needSoft ? `${url}::soft` : url;
  const running = pending.get(pendingKey) ?? (!needSoft ? pending.get(`${url}::soft`) : undefined);
  if (running) return running;
  const task = new Promise<CoverSample>((resolve) => {
    const img = new Image();
    img.crossOrigin = "anonymous";
    img.decoding = "async";
    const readPixels = () => {
      try {
        const canvas = document.createElement("canvas");
        canvas.width = SAMPLE;
        canvas.height = SAMPLE;
        const ctx = canvas.getContext("2d", { willReadFrequently: true });
        if (!ctx) return resolve(EMPTY);
        ctx.drawImage(img, 0, 0, SAMPLE, SAMPLE);

        let soft: string | null = cached?.soft ?? null;
        if (needSoft) {
          // 仅对需要柔和底色的 64×64 图标或完整显示立绘执行 8×8 PNG 编码，避免常规实例卡片浪费主线程
          const small = document.createElement("canvas");
          small.width = SOFT;
          small.height = SOFT;
          const smallCtx = small.getContext("2d");
          if (smallCtx) {
            smallCtx.imageSmoothingQuality = "high";
            smallCtx.drawImage(canvas, 0, 0, SOFT, SOFT);
            soft = small.toDataURL("image/png");
          }
        }

        if (cached) {
          resolve({ ...cached, soft, softComputed: true });
          return;
        }

        const pixels = ctx.getImageData(0, 0, SAMPLE, SAMPLE).data;
        const accent = pickAccent(pixels);
        let clear = 0;
        let bottomLumaSum = 0;
        let bottomCount = 0;
        let topLumaSum = 0;
        let topCount = 0;
        // 侧栏：最左边 3 格（约 9% 宽）、中间那一段高；标题栏右边：最上面 3 格、右边那组图标的位置
        const rail = { sum: 0, sq: 0, n: 0 };
        const bar = { sum: 0, sq: 0, n: 0 };
        for (let y = 0; y < SAMPLE; y += 1) {
          for (let x = 0; x < SAMPLE; x += 1) {
            const idx = (y * SAMPLE + x) * 4;
            const alpha = pixels[idx + 3] ?? 255;
            if (alpha < 128) {
              clear += 1;
              continue;
            }
            const luma =
              (0.2126 * (pixels[idx] ?? 0) +
                0.7152 * (pixels[idx + 1] ?? 0) +
                0.0722 * (pixels[idx + 2] ?? 0)) /
              255;
            if (x < 20 && y >= 18) {
              bottomLumaSum += luma;
              bottomCount += 1;
            }
            if (y < 6) {
              topLumaSum += luma;
              topCount += 1;
            }
            if (x < 3 && y >= 9 && y < 23) {
              rail.sum += luma;
              rail.sq += luma * luma;
              rail.n += 1;
            }
            if (y < 3 && x >= 20 && x < 30) {
              bar.sum += luma;
              bar.sq += luma * luma;
              bar.n += 1;
            }
          }
        }
        const transparent = clear / (SAMPLE * SAMPLE) > TRANSPARENT_SHARE;
        const bottomLuma = bottomCount > 0 ? bottomLumaSum / bottomCount : 0.35;
        const topLuma = topCount > 0 ? topLumaSum / topCount : 0.35;
        const heroTone: HeroTone =
          bottomLuma * 0.72 + topLuma * 0.28 >= 0.44 ? "bright-photo" : "dark-photo";
        const chrome: HeroChrome = {
          rail: stripIsBright(rail.sum, rail.sq, rail.n) ? "bright" : "calm",
          bar: stripIsBright(bar.sum, bar.sq, bar.n) ? "bright" : "calm",
        };
        resolve({ accent, soft, softComputed: needSoft, transparent, heroTone, chrome });
      } catch (error) {
        logError(error, "从截图取色");
        resolve(EMPTY);
      }
    };
    img.onload = () => {
      if (idle) enqueueIdleReadback(readPixels);
      else readPixels();
    };
    img.onerror = () => resolve(EMPTY);
    // 取色只要 64px 微缩图，直接请求 ?w=64 避免被 imageAt 的 STEP=320 放大 25 倍
    img.src = isLocalImageUrl(url) ? `${url}${url.includes("?") ? "&" : "?"}w=64` : url;
  }).then((result) => {
    const existing = cache.get(url);
    const merged: CoverSample =
      existing?.softComputed && !result.softComputed
        ? { ...result, soft: existing.soft, softComputed: true }
        : result;
    touchCache(url, merged);
    pending.delete(pendingKey);
    return merged;
  });
  pending.set(pendingKey, task);
  return task;
}

/** 采样结果：还在算时是 undefined；没有封面时是 null */
function useCoverSample(
  url: string | null | undefined,
  idle = false,
  needSoft = false,
  deferMs = 0,
): CoverSample | null | undefined {
  const [result, setResult] = useState<CoverSample | null | undefined>(() =>
    url ? cache.get(url) : null,
  );
  useEffect(() => {
    if (!url) {
      setResult((prev) => (prev === null ? prev : null));
      return;
    }
    let cancelled = false;
    const hit = cache.get(url);
    setResult((prev) => (prev === hit ? prev : hit));
    if (hit && (!needSoft || hit.softComputed)) return;

    const run = () => {
      void sample(url, idle, needSoft).then((r) => {
        if (!cancelled) setResult((prev) => (prev === r ? prev : r));
      });
    };

    if (deferMs > 0) {
      const timer = window.setTimeout(run, deferMs);
      return () => {
        cancelled = true;
        window.clearTimeout(timer);
      };
    }

    run();
    return () => {
      cancelled = true;
    };
  }, [url, idle, needSoft, deferMs]);
  return result;
}

/** 截图的主色：还在算时是 undefined，算不出（整张很灰）是 null；支持 `deferMs` 避开切页入场关键帧 */
export function useCoverAccent(
  url: string | null | undefined,
  idle = false,
  deferMs = 0,
): AccentColor | null | undefined {
  const result = useCoverSample(url, idle, false, deferMs);
  return result === undefined ? undefined : (result?.accent ?? null);
}

/**
 * 只有小图标的世界用的柔和背景（8×8 颜色格的 data URL）。`enabled` 为 false 时不算。
 * 和主色是同一次采样，不会多读一次图。
 */
export function useSoftCover(
  url: string | null | undefined,
  enabled: boolean,
  idle = false,
): string | null {
  const result = useCoverSample(enabled ? url : null, idle, enabled);
  return result?.soft ?? null;
}

/** 这张图是不是透明底（`enabled` 为 false 时不算，返回 false）；和主色是同一次采样 */
export function useCoverTransparent(
  url: string | null | undefined,
  enabled: boolean,
  idle = false,
): boolean {
  const result = useCoverSample(enabled ? url : null, idle, false);
  return result?.transparent ?? false;
}

/**
 * 区域亮度探针输出：决定首页遮罩采取亮图或暗图护眼策略（零额外图像解码）。
 * 没有图时返回 null（不挂 data-hero-tone，用主题默认值）；有图还在算时先按暗图处理，保证字看得清。
 */
export function useHeroTone(url: string | null | undefined): HeroTone | null {
  const result = useCoverSample(url, false);
  if (!url) return null;
  return result?.heroTone ?? "dark-photo";
}

/** 侧栏、标题栏右上那一块是不是太亮、太花（和亮度探针是同一次采样）；没有图时都算不亮 */
export function useHeroChrome(url: string | null | undefined): HeroChrome {
  const result = useCoverSample(url, false);
  return (url && result?.chrome) || EMPTY.chrome;
}

/**
 * 按当前世界封面动态切换界面主色；无法采样或尚未进入世界时回退至默认主色。
 * 设置里关了「跟着世界变」时一直用自己选的主色。
 */
export function useWorldAccent(color: AccentColor | null | undefined): void {
  const settings = useAppStore((s) => s.settings);
  const follow = settings?.appearance.accentFollowWorld ?? true;
  const { hue: ownHue, chroma: ownChroma } = ownAccent(settings);
  useEffect(() => {
    if (!follow) {
      applyAccent(ownHue, ownChroma);
      return;
    }
    if (color === undefined) return;
    const { hue, chroma } = color ?? { hue: ownHue, chroma: ownChroma };
    applyAccent(hue, chroma);
  }, [color, follow, ownHue, ownChroma]);
}

/** 不在世界里的「画面」（首次运行引导）：用自己选的主色 */
export function useOwnAccent(): void {
  const settings = useAppStore((s) => s.settings);
  const { hue, chroma } = ownAccent(settings);
  useEffect(() => {
    applyAccent(hue, chroma);
  }, [hue, chroma]);
}

/** 统一解析单个实例的主色（实例库卡片与实例详情页共享同一算法，彻底消除切页跳变） */
export function resolveInstanceAccent(
  instance: InstanceSummary,
  sampled: AccentColor | null | undefined,
): AccentColor {
  const { palette, isCustomPreset } = resolveDefaultCover(instance);
  if (isCustomPreset) {
    return { hue: palette.hue, chroma: palette.chroma };
  }
  return sampled ?? { hue: palette.hue, chroma: palette.chroma };
}

/** 实例详情页专用：统一取 `instance.coverUrl` / `world.imageUrl` / 预设色板并同步应用至整套界面 */
export function useInstanceAccent(
  instance: InstanceSummary | undefined,
  world: WorldView | undefined,
  ready: boolean,
): void {
  const isLocalCover = isLocalImageUrl(instance?.coverUrl);
  const sampled = useCoverAccent(isLocalCover ? instance?.coverUrl : world?.imageUrl);
  const accent =
    instance && ready && sampled !== undefined
      ? resolveInstanceAccent(instance, sampled)
      : undefined;
  useWorldAccent(accent);
}
