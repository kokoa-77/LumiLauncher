// 图标动效导演（docs/DESIGN.md 第 6 节）：全局只装一次，用事件委托统一播放所有图标的动作。
//
// 鼠标划进一个能点的东西（按钮、链接、页签、菜单项……）：整个图标先弹一下，各部件播自己的入场，
// 入场快结束时接上停留循环。移开时不打断：还在播的加速播完（循环把这一圈以至少 2.5 倍速走完，
// 一次性的动作加速到 0.5 秒内结束），所以鼠标快速扫过一排图标，每个都会完整地动一下。
// 按下由宿主自己缩（lumi-press，读 --press-scale），导演不在图标上另播压扁；
// 点击（含键盘回车）：各部件播点击动作，图标外扩一圈涟漪。
// 有部件入场动作的图标，整体只弹一半的幅度（部件自己在动，整体再大弹就乱了）；看不见的图标（透明度为 0）不播。
// 所有动作都从静止开始、回到静止结束，用 composite: add 叠加，随时开始随时停都不跳，
// 播完就从元素上移除（不留 transform，图标回到普通矢量绘制，不糊）。
// 流畅模式、减少动效下什么都不播；游戏运行或窗口失焦时循环收尾、不再开新的循环。
import { prefersReducedMotion } from "@/lib/mediaQuery";
import { DEFAULT_MOTION, frames, type IconClip, type IconMotion, motionFor } from "./presets";

/** 能触发图标动作的「宿主」 */
const HOST =
  'button, a[href], [role="button"], [role="tab"], [role="menuitem"], [role="option"], [role="switch"], [data-icon-host]';
/** 宿主太大（整张卡片）时不让卡片里的图标一起动，除非显式标了 data-icon-host */
const MAX_HOST_WIDTH = 360;
const MAX_HOST_HEIGHT = 80;
/** 一个宿主里最多带动几个图标（一个图标里同时动的部件最多 3 个，presets 单测管） */
const MAX_ICONS = 3;
/** 同一个部件、同一种动作最多叠几层（快速重复划进来、连点都看得到，又不会无限叠） */
const MAX_OVERLAP = 2;
/** 离开后：循环至少用几倍速走完这一圈；一次性的动作最晚多久结束 */
const WIND_DOWN_RATE = 2.5;
const WIND_DOWN_MAX_MS = 500;

/** 悬停轻：整个图标一碰就弹起来（`peak` 是最大放大倍数，回缩和回弹按比例跟着） */
function popClip(peak: number): IconClip {
  const amp = peak - 1;
  return {
    duration: 480,
    keyframes: frames("transform", [
      [0, "scale(1)"],
      [0.16, `scale(${1 + amp})`],
      [0.42, `scale(${1 - amp * 0.39})`],
      [0.68, `scale(${1 + amp * 0.22})`],
      [1, "scale(1)"],
    ]),
  };
}

/** 只有共有动作的图标（lucide 大多数）：整体弹 1.18 */
const POP = popClip(1.18);
/** 部件自己有入场动作的图标：整体只弹一半 */
export const POP_SOFT = popClip(1.09);

/** 每次点击外扩一圈涟漪（还在扩时再点就从头来） */
const RIPPLE: IconClip = {
  duration: 520,
  composite: "replace",
  keyframes: [
    {
      offset: 0,
      opacity: 0.6,
      transform: "scale(0.55)",
      easing: "cubic-bezier(0.2, 0.7, 0.3, 1)",
    },
    { offset: 1, opacity: 0, transform: "scale(1.5)" },
  ],
};

type AccentKind = "enter" | "activate" | "ripple";

/** 一次性的动作（每个元素按种类记，最多叠 MAX_OVERLAP 层） */
const accents = new Map<Element, Map<AccentKind, Animation[]>>();
/** 停留循环（每个元素一个） */
const loops = new Map<Element, Animation>();
/** 已经设好转动中心的部件 */
const primed = new WeakSet<Element>();
const activeHosts = new Set<Element>();

function motionAllowed(): boolean {
  const ds = document.documentElement.dataset;
  if (ds.fx !== "rich" || ds.reduceMotion === "true") return false;
  return !prefersReducedMotion();
}

function loopsAllowed(): boolean {
  return document.documentElement.dataset.lumiPaused !== "true";
}

function isLive(animation: Animation | undefined): animation is Animation {
  return !!animation && (animation.playState === "running" || animation.playState === "paused");
}

/** 宿主是否直接包含可动图标（纯 DOM 选择器零布局回流，先过滤无图标卡片/大容器再量尺寸） */
function hasOwnIcon(host: Element): boolean {
  for (const svg of host.querySelectorAll<SVGElement>('svg.lucide, svg[class*="lumi-kinetic-"]')) {
    if (svg.closest(HOST) === host && !svg.closest("[data-icon-still]")) return true;
  }
  return false;
}

function hostOf(node: EventTarget | null): Element | null {
  if (!(node instanceof Element)) return null;
  const host = node.closest(HOST);
  if (!host || host.closest("[data-icon-still]")) return null;
  if ((host as HTMLButtonElement).disabled || host.getAttribute("aria-disabled") === "true") {
    return null;
  }
  // 卡片（如 InstanceTile 的 role="button"）或纯文字按钮没有直接归属的图标，直接跳过，避免同步 getBoundingClientRect
  if (!hasOwnIcon(host)) return null;
  // 侧栏固定 40×40 导航项与显式标注宿主免去同步布局测量，确保点击切页第 0 帧零强制回流
  if (!host.hasAttribute("data-icon-host") && !host.hasAttribute("data-rail-to")) {
    const rect = host.getBoundingClientRect();
    if (rect.width > MAX_HOST_WIDTH || rect.height > MAX_HOST_HEIGHT) return null;
  }
  return host;
}

/** 宿主里「属于它自己」的图标（不算嵌在里面另一个可点元素里的） */
function iconsOf(host: Element): { svg: SVGElement; motion: IconMotion }[] {
  const candidates: { svg: SVGElement; motion: IconMotion }[] = [];
  for (const svg of host.querySelectorAll<SVGElement>('svg.lucide, svg[class*="lumi-kinetic-"]')) {
    if (candidates.length >= MAX_ICONS) break;
    if (svg.closest(HOST) !== host || svg.closest("[data-icon-still]")) continue;
    const motion = motionFor(svg.classList);
    if (motion === "none") continue;
    candidates.push({ svg, motion: motion ?? DEFAULT_MOTION });
  }
  // 仅当同一按钮内叠放多个切换图标（如菜单按钮的「⋯」和「×」）时才调用 checkVisibility，单图标按钮免同步样式回流
  if (candidates.length <= 1) return candidates;
  return candidates.filter(
    ({ svg }) =>
      typeof svg.checkVisibility !== "function" || svg.checkVisibility({ opacityProperty: true }),
  );
}

/** 图标里每个部件和它的动作（`:scope` 是图标本身） */
function partsOf(svg: SVGElement, motion: IconMotion) {
  const out: [Element, IconMotion["parts"][string]][] = [];
  for (const [selector, part] of Object.entries(motion.parts)) {
    const elements = selector === ":scope" ? [svg] : [...svg.querySelectorAll(selector)];
    for (const element of elements) {
      if (element !== svg && !primed.has(element) && element instanceof SVGElement) {
        // 部件绕自己的外框转（不写时绕中心）
        element.style.transformBox = "fill-box";
        element.style.transformOrigin = motion.origins?.[selector] ?? "50% 50%";
        primed.add(element);
      }
      out.push([element, part]);
    }
  }
  return out;
}

/** 整体弹多大：部件自己有入场动作时减半 */
export function popFor(motion: IconMotion): IconClip {
  return Object.values(motion.parts).some((part) => part.enter) ? POP_SOFT : POP;
}

function start(element: Element, clip: IconClip, iterations = 1): Animation {
  return element.animate(clip.keyframes, {
    duration: clip.duration,
    delay: clip.delay ?? 0,
    iterations,
    composite: clip.composite ?? "add",
  });
}

function accent(element: Element, kind: AccentKind, clip: IconClip, restart = false) {
  const kinds = accents.get(element) ?? new Map<AccentKind, Animation[]>();
  accents.set(element, kinds);
  const live = (kinds.get(kind) ?? []).filter(isLive);
  if (restart) {
    for (const animation of live) animation.cancel();
    kinds.set(kind, [start(element, clip)]);
    return;
  }
  // 叠加的动作可以叠两层；替换类（透明度、虚线）叠了会跳，只留一层
  const room = (clip.composite ?? "add") === "add" ? MAX_OVERLAP : 1;
  kinds.set(kind, live.length < room ? [...live, start(element, clip)] : live);
}

function loop(element: Element, clip: IconClip) {
  const current = loops.get(element);
  if (isLive(current)) {
    // 收尾途中又划回来：接着循环
    current.effect?.updateTiming({ iterations: Number.POSITIVE_INFINITY });
    current.updatePlaybackRate(1);
    return;
  }
  const animation = start(element, clip, Number.POSITIVE_INFINITY);
  loops.set(element, animation);
  animation.finished
    .then(() => {
      if (loops.get(element) === animation) loops.delete(element);
    })
    .catch(() => undefined);
}

/** 把还在动的加速收尾（不跳）：循环走完这一圈，一次性的在 0.5 秒内结束 */
function windDown(within: (element: Element) => boolean) {
  for (const [element, animation] of loops) {
    if (!within(element)) continue;
    const timing = animation.effect?.getComputedTiming();
    const iteration = timing?.currentIteration;
    if (!timing || iteration === null || iteration === undefined) {
      // 还在等 delay，画面上还没有它
      animation.cancel();
      loops.delete(element);
      continue;
    }
    const duration = Number(timing.duration);
    const intoCycle = Number(timing.localTime) - Number(timing.delay) - iteration * duration;
    const remaining = Math.max(0, duration - intoCycle);
    animation.effect?.updateTiming({ iterations: iteration + 1 });
    animation.updatePlaybackRate(Math.max(WIND_DOWN_RATE, remaining / WIND_DOWN_MAX_MS));
  }
  for (const [element, kinds] of accents) {
    if (!within(element)) continue;
    for (const animation of [...kinds.values()].flat().filter(isLive)) {
      const timing = animation.effect?.getComputedTiming();
      if (!timing) continue;
      const remaining = Number(timing.endTime) - Number(timing.localTime);
      const rate = remaining / WIND_DOWN_MAX_MS;
      if (rate > animation.playbackRate) animation.updatePlaybackRate(rate);
    }
  }
}

function enterHost(host: Element) {
  if (activeHosts.has(host)) return;
  activeHosts.add(host);
  if (!motionAllowed()) return;
  for (const { svg, motion } of iconsOf(host)) {
    accent(svg, "enter", popFor(motion));
    for (const [element, part] of partsOf(svg, motion)) {
      if (part.enter) accent(element, "enter", part.enter);
      if (part.idle && loopsAllowed()) loop(element, part.idle);
    }
  }
}

function leaveHost(host: Element) {
  if (!activeHosts.delete(host)) return;
  windDown((element) => host.contains(element));
}

function activate(host: Element) {
  if (!motionAllowed()) return;
  for (const { svg, motion } of iconsOf(host)) {
    const ripple = svg.querySelector(":scope > .lumi-icon-ripple");
    if (ripple) accent(ripple, "ripple", RIPPLE, true);
    for (const [element, part] of partsOf(svg, motion)) {
      if (part.activate) accent(element, "activate", part.activate);
    }
  }
}

function stopAll() {
  for (const animation of loops.values()) animation.cancel();
  loops.clear();
  for (const kinds of accents.values()) {
    for (const animation of [...kinds.values()].flat()) animation.cancel();
  }
  accents.clear();
}

export type IconPhase = "enter" | "idle" | "activate";

/**
 * 单独重播一个图标的某段动作（开发版设计系统页的「入场 / 停留 / 点击」按钮用）：
 * 停留循环只放两圈就停，不留常驻动画；流畅模式、减少动效下和平时一样什么都不播。
 */
export function replayIconMotion(svg: SVGElement, phase: IconPhase): void {
  if (!motionAllowed()) return;
  const motion = motionFor(svg.classList);
  if (motion === "none") return;
  const resolved = motion ?? DEFAULT_MOTION;
  if (phase === "enter") accent(svg, "enter", popFor(resolved), true);
  if (phase === "activate") {
    const ripple = svg.querySelector(":scope > .lumi-icon-ripple");
    if (ripple) accent(ripple, "ripple", RIPPLE, true);
  }
  for (const [element, part] of partsOf(svg, resolved)) {
    if (phase === "enter" && part.enter) accent(element, "enter", part.enter, true);
    if (phase === "activate" && part.activate) accent(element, "activate", part.activate, true);
    if (phase === "idle" && part.idle) start(element, part.idle, 2);
  }
}

/** 装上导演；返回卸载函数（App 卸载时调用） */
export function installIconMotion(): () => void {
  let sweep: number | null = null;
  const ensureSweep = () => {
    if (sweep !== null) return;
    // 仅存在活跃宿主或动画时才开启 2s 清理定时，清空后立即停表（空闲 0 唤醒）
    sweep = window.setInterval(() => {
      for (const host of activeHosts) {
        if (!host.isConnected) activeHosts.delete(host);
      }
      for (const [element, animation] of loops) {
        if (!element.isConnected) {
          animation.cancel();
          loops.delete(element);
        }
      }
      for (const [element, kinds] of accents) {
        const live = [...kinds.values()].flat().filter(isLive);
        if (!element.isConnected || live.length === 0) {
          for (const animation of live) animation.cancel();
          accents.delete(element);
        }
      }
      if (activeHosts.size === 0 && loops.size === 0 && accents.size === 0 && sweep !== null) {
        window.clearInterval(sweep);
        sweep = null;
      }
    }, 2000);
  };

  const onOver = (event: PointerEvent) => {
    if (!motionAllowed()) return;
    const host = hostOf(event.target);
    if (!host) return;
    if (event.relatedTarget instanceof Node && host.contains(event.relatedTarget)) return;
    enterHost(host);
    if (activeHosts.size > 0 || loops.size > 0 || accents.size > 0) ensureSweep();
  };
  const onOut = (event: PointerEvent) => {
    const target = event.target instanceof Element ? event.target.closest(HOST) : null;
    if (!target || !activeHosts.has(target)) return;
    if (event.relatedTarget instanceof Node && target.contains(event.relatedTarget)) return;
    // 键盘焦点还在上面时不收尾
    if (target.matches(":focus-visible")) return;
    leaveHost(target);
  };
  const onFocusIn = (event: FocusEvent) => {
    if (!motionAllowed()) return;
    const host = hostOf(event.target);
    if (host?.matches(":focus-visible")) {
      enterHost(host);
      if (activeHosts.size > 0 || loops.size > 0 || accents.size > 0) ensureSweep();
    }
  };
  const onFocusOut = (event: FocusEvent) => {
    const target = event.target instanceof Element ? event.target.closest(HOST) : null;
    if (target && activeHosts.has(target) && !target.matches(":hover")) leaveHost(target);
  };
  const onClick = (event: MouseEvent) => {
    if (!motionAllowed()) return;
    const host = hostOf(event.target);
    if (host) {
      activate(host);
      if (accents.size > 0) ensureSweep();
    }
  };
  // 游戏开始运行 / 窗口隐藏 / 切到流畅或减动效：收尾或停止循环
  const pauseWatcher = new MutationObserver(() => {
    if (!motionAllowed()) stopAll();
    else if (!loopsAllowed()) windDown(() => true);
  });
  pauseWatcher.observe(document.documentElement, {
    attributeFilter: ["data-lumi-paused", "data-fx", "data-reduce-motion"],
  });

  document.addEventListener("pointerover", onOver, true);
  document.addEventListener("pointerout", onOut, true);
  document.addEventListener("focusin", onFocusIn, true);
  document.addEventListener("focusout", onFocusOut, true);
  document.addEventListener("click", onClick, true);
  return () => {
    document.removeEventListener("pointerover", onOver, true);
    document.removeEventListener("pointerout", onOut, true);
    document.removeEventListener("focusin", onFocusIn, true);
    document.removeEventListener("focusout", onFocusOut, true);
    document.removeEventListener("click", onClick, true);
    if (sweep !== null) window.clearInterval(sweep);
    pauseWatcher.disconnect();
    stopAll();
    activeHosts.clear();
  };
}
