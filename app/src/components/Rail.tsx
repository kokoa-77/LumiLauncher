import { useReducedMotionConfig } from "motion/react";
import {
  lazy,
  type PointerEvent,
  type RefObject,
  Suspense,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { NavLink, useLocation } from "react-router";
import { logError } from "@/lib/report";
import { playLumiSound } from "@/lib/sound";
import { isActive, useGameStore } from "@/stores/game";
import { LumiIcon, type LumiIconName } from "./art/LumiIcon";
import { AmbientPing } from "./ui/AmbientPing";
import { Tooltip } from "./ui/Tooltip";

const NewInstanceDialog = lazy(async () => ({
  default: (await import("./NewInstanceDialog")).NewInstanceDialog,
}));

function RailTab({
  to,
  icon,
  label,
  shortcut,
  end = false,
  immersive = false,
  preload,
  onPress,
}: {
  to: string;
  icon: Extract<LumiIconName, "home" | "library" | "discover" | "lab" | "link">;
  label: string;
  shortcut: string;
  end?: boolean;
  immersive?: boolean;
  preload?: () => void;
  /** 鼠标一按下就告诉侧栏：光柱先动起来，不等页面切完 */
  onPress?: (to: string) => void;
}) {
  return (
    <Tooltip label={`${label} (${shortcut})`} side="right">
      <NavLink
        to={to}
        end={end}
        aria-label={label}
        data-rail-to={to}
        onPointerDown={(event: PointerEvent<HTMLAnchorElement>) => {
          if (event.button === 0 && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
            onPress?.(to);
          }
        }}
        onPointerEnter={preload}
        onFocus={preload}
        // 点击时图标的动作由图标动效导演播（lib/iconMotion），这里只放一声轻响
        onClick={() => playLumiSound("tick")}
        className={({ isActive: active, isPending }) =>
          `lumi-nav-link lumi-melted-icon lumi-press relative grid size-10 shrink-0 place-items-center rounded-pill aria-[current=page]:text-sel-fg ${
            active
              ? "is-active"
              : isPending
                ? immersive
                  ? "text-on-hero"
                  : "text-fg"
                : immersive
                  ? "text-on-hero-muted hover:text-on-hero"
                  : "text-fg-muted hover:text-fg"
          }`
        }
      >
        {({ isActive: active }) => (
          <>
            <span className="lumi-nav-hover relative flex items-center justify-center">
              <span className="lumi-nav-glyph flex">
                {/* 40px 按钮里放 20 网格图标：上下左右各留整 10px，线条落在整像素上 */}
                <LumiIcon name={icon} active={active} size={20} />
              </span>
            </span>
          </>
        )}
      </NavLink>
    </Tooltip>
  );
}

/** 光柱的高度（像素） */
const BEAM = 16;
/** 后面那条边晚出发多久（毫秒）：先拉长再收拢，像毛毛虫一样爬过去 */
const TRAIL_DELAY_MS = 120;
/** 与 spring.silky（stiffness 300 / damping 32 / mass 1）完全一致的物理弹簧参数 */
const BEAM_STIFFNESS = 300;
const BEAM_DAMPING = 32;

/** 现在在哪一项（侧栏四项之一；实例详情、项目详情、实验室工具也算在对应那一项下面） */
function railTargetOf(pathname: string): string | null {
  if (pathname === "/") return "/";
  if (pathname.startsWith("/instances")) return "/instances";
  if (pathname.startsWith("/discover")) return "/discover";
  if (pathname.startsWith("/lab")) return "/lab";
  if (pathname.startsWith("/link")) return "/link";
  return null;
}

interface BeamSample {
  tMs: number;
  top: number;
  bottom: number;
  vTop: number;
  vBottom: number;
}

function beamTransform(top: number, bottom: number): string {
  const sy = Math.max(0.25, (bottom - top) / BEAM);
  return `translate3d(0, ${top.toFixed(2)}px, 0) scaleY(${sy.toFixed(4)})`;
}

/** 预采样双边 120ms 错位弹簧轨迹，交由 WAAPI 合成器线程播放（零主线程 rAF 抢帧，视觉 100% 等价） */
function sampleBeamTrajectory(
  start: { top: number; bottom: number; vTop: number; vBottom: number },
  nextTop: number,
  nextBottom: number,
): { samples: BeamSample[]; keyframes: Keyframe[]; durationMs: number } {
  const down = nextTop > start.top;
  const stepMs = 10;
  const dt = stepMs / 1000;
  const maxMs = 900;
  let { top, bottom, vTop, vBottom } = start;
  const samples: BeamSample[] = [{ tMs: 0, top, bottom, vTop, vBottom }];

  const stepEdge = (val: number, vel: number, goal: number): [number, number] => {
    const accel = -BEAM_STIFFNESS * (val - goal) - BEAM_DAMPING * vel;
    const nextVel = vel + accel * dt;
    return [val + nextVel * dt, nextVel];
  };

  let elapsed = 0;
  while (elapsed < maxMs) {
    elapsed += stepMs;
    const moveBottom = down || elapsed >= TRAIL_DELAY_MS;
    const moveTop = !down || elapsed >= TRAIL_DELAY_MS;
    if (moveBottom) [bottom, vBottom] = stepEdge(bottom, vBottom, nextBottom);
    if (moveTop) [top, vTop] = stepEdge(top, vTop, nextTop);
    samples.push({ tMs: elapsed, top, bottom, vTop, vBottom });
    const settled =
      elapsed >= TRAIL_DELAY_MS &&
      Math.abs(top - nextTop) < 0.08 &&
      Math.abs(bottom - nextBottom) < 0.08 &&
      Math.abs(vTop) < 0.5 &&
      Math.abs(vBottom) < 0.5;
    if (settled) break;
  }

  const last = samples[samples.length - 1];
  if (last) {
    last.top = nextTop;
    last.bottom = nextBottom;
    last.vTop = 0;
    last.vBottom = 0;
  }
  const durationMs = Math.max(stepMs, elapsed);
  const keyframes: Keyframe[] = samples.map((s) => ({
    offset: s.tMs / durationMs,
    transform: beamTransform(s.top, s.bottom),
  }));
  return { samples, keyframes, durationMs };
}

/**
 * 整条侧栏共用的一根选中光柱：预采样上下双边 120ms 错位物理弹簧并通过 WAAPI 在合成器线程播放，
 * 往下走时下边先走、上边晚 120 毫秒；往上走反过来；高刷屏切页期间零主线程 rAF 抢帧。
 * 减少动效、流畅模式下直接跳过去。
 */
function RailBeam({
  navRef,
  target,
}: {
  navRef: RefObject<HTMLElement | null>;
  target: string | null;
}) {
  const beamRef = useRef<HTMLSpanElement>(null);
  const stateRef = useRef({ top: 0, bottom: BEAM, vTop: 0, vBottom: 0 });
  const animRef = useRef<{
    animation: Animation;
    startAt: number;
    durationMs: number;
    samples: BeamSample[];
  } | null>(null);
  const offsetsRef = useRef(new Map<string, number>());
  const placed = useRef(false);
  const reduced = useReducedMotionConfig();
  const [visible, setVisible] = useState(false);

  // 缓存侧栏各项相对 nav 顶部的偏移，仅在 nav 尺寸变化时重测，避免每次 pointerdown 同步 getBoundingClientRect
  useEffect(() => {
    const nav = navRef.current;
    if (!nav || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => {
      offsetsRef.current.clear();
    });
    ro.observe(nav);
    return () => ro.disconnect();
  }, [navRef]);

  useLayoutEffect(() => {
    const nav = navRef.current;
    const beam = beamRef.current;
    if (!nav || !beam || !target) {
      setVisible(false);
      return;
    }
    let nextTop = offsetsRef.current.get(target);
    if (nextTop === undefined) {
      const tab = nav.querySelector<HTMLElement>(`[data-rail-to="${target}"]`);
      if (!tab) {
        setVisible(false);
        return;
      }
      // 每一项外面包着提示框的定位层，offsetTop 量不准：按相对整条侧栏的位置算一次并缓存
      const navTop = nav.getBoundingClientRect().top;
      for (const item of nav.querySelectorAll<HTMLElement>("[data-rail-to]")) {
        const key = item.dataset.railTo;
        if (!key) continue;
        const rect = item.getBoundingClientRect();
        offsetsRef.current.set(key, rect.top - navTop + (rect.height - BEAM) / 2);
      }
      nextTop = offsetsRef.current.get(target);
      if (nextTop === undefined) {
        setVisible(false);
        return;
      }
    }
    setVisible(true);
    const nextBottom = nextTop + BEAM;
    const st = stateRef.current;

    // 若上一段动画仍在途中，从当前时刻的真实位置和速度无跳变接续
    if (animRef.current) {
      const { animation, startAt, durationMs, samples } = animRef.current;
      const elapsed = Math.min(durationMs, Math.max(0, performance.now() - startAt));
      const idx = Math.min(
        samples.length - 1,
        Math.round((elapsed / durationMs) * (samples.length - 1)),
      );
      const live = samples[idx];
      if (live) {
        st.top = live.top;
        st.bottom = live.bottom;
        st.vTop = live.vTop;
        st.vBottom = live.vBottom;
      }
      animation.cancel();
      animRef.current = null;
    }

    if (!placed.current || reduced || typeof beam.animate !== "function") {
      st.top = nextTop;
      st.bottom = nextBottom;
      st.vTop = 0;
      st.vBottom = 0;
      beam.style.transform = beamTransform(nextTop, nextBottom);
      placed.current = true;
      return;
    }

    if (Math.abs(st.top - nextTop) < 0.08 && Math.abs(st.bottom - nextBottom) < 0.08) {
      st.top = nextTop;
      st.bottom = nextBottom;
      st.vTop = 0;
      st.vBottom = 0;
      beam.style.transform = beamTransform(nextTop, nextBottom);
      return;
    }

    const { samples, keyframes, durationMs } = sampleBeamTrajectory(st, nextTop, nextBottom);
    const animation = beam.animate(keyframes, {
      duration: durationMs,
      easing: "linear",
      fill: "forwards",
    });
    const entry = { animation, startAt: performance.now(), durationMs, samples };
    animRef.current = entry;
    void animation.finished.then(
      () => {
        if (animRef.current !== entry) return;
        animRef.current = null;
        st.top = nextTop;
        st.bottom = nextBottom;
        st.vTop = 0;
        st.vBottom = 0;
        beam.style.transform = beamTransform(nextTop, nextBottom);
        animation.cancel();
      },
      (error: unknown) => {
        // 动画被连续点击中断时 WAAPI 会抛 AbortError，属正常取消
        if (error instanceof DOMException && error.name === "AbortError") return;
        logError(error, "侧栏选中光柱动画");
      },
    );

    return () => {
      if (animRef.current === entry) {
        const elapsed = Math.min(durationMs, Math.max(0, performance.now() - entry.startAt));
        const idx = Math.min(
          samples.length - 1,
          Math.round((elapsed / durationMs) * (samples.length - 1)),
        );
        const live = samples[idx];
        if (live) {
          st.top = live.top;
          st.bottom = live.bottom;
          st.vTop = live.vTop;
          st.vBottom = live.vBottom;
        }
        animation.cancel();
        animRef.current = null;
      }
    };
  }, [target, navRef, reduced]);

  return (
    <span
      ref={beamRef}
      aria-hidden
      className={`pointer-events-none absolute top-0 -left-2.5 h-4 w-[3px] origin-top rounded-pill bg-accent-text shadow-[0_0_10px_var(--accent)] transition-opacity duration-(--motion-toggle) ${
        visible ? "opacity-100" : "opacity-0"
      }`}
    />
  );
}

function preloadInstances() {
  void import("@/pages/InstancesPage").catch((error: unknown) => logError(error, "预加载实例库"));
}

function preloadDiscover() {
  void import("@/pages/DiscoverPage").catch((error: unknown) => logError(error, "预加载发现内容"));
}

function preloadLab() {
  void import("@/pages/LabPage").catch((error: unknown) => logError(error, "预加载实验室"));
}

function preloadLink() {
  void import("@/pages/LinkPage").catch((error: unknown) => logError(error, "预加载联机页面"));
}

/**
 * 1C 无轨隐形纯图标左栏（SideRail）：
 * - 零轨道底色、零侧边分割线、零方框外衣，5 枚纯裸图标直接融于左侧背景光影；
 * - 当前项仅以同源主色微光晕与左缘 3px 细光柱点亮，悬停浮出微光晕与右侧提示文字。
 */
export function SideRail({
  immersive = false,
  launching = false,
}: {
  immersive?: boolean;
  launching?: boolean;
}) {
  const { t } = useTranslation();
  const [creating, setCreating] = useState(false);
  const [creatingLoaded, setCreatingLoaded] = useState(false);
  const runningInstanceId = useGameStore(
    (s) => Object.values(s.sessions).find((session) => isActive(session))?.instanceId ?? null,
  );
  const openLog = useGameStore((s) => s.openLog);
  const location = useLocation();
  const navRef = useRef<HTMLElement>(null);
  // 按下就先动：按住的那一项先当成「选中」，页面切完（地址变了）或 700 毫秒没切成就回到真实位置
  const [pressed, setPressed] = useState<string | null>(null);
  // 地址一变就作废「按下」
  useEffect(() => {
    setPressed(null);
  }, [location.pathname]);
  useEffect(() => {
    if (!pressed) return;
    const timer = window.setTimeout(() => setPressed(null), 700);
    return () => window.clearTimeout(timer);
  }, [pressed]);
  const beamTarget = pressed ?? railTargetOf(location.pathname);

  // 垂直居中自己算、取整：用 top-1/2 加 -translate-y-1/2 时，侧栏高度是奇数就会整列落在半像素上，图标发虚
  const asideRef = useRef<HTMLElement>(null);
  const [top, setTop] = useState<number | null>(null);
  useLayoutEffect(() => {
    const aside = asideRef.current;
    const parent = aside?.offsetParent;
    if (!aside || !(parent instanceof HTMLElement)) return;
    const place = () => setTop(Math.round((parent.clientHeight - aside.offsetHeight) / 2));
    place();
    const observer = new ResizeObserver(place);
    observer.observe(parent);
    observer.observe(aside);
    return () => observer.disconnect();
  }, []);

  return (
    <>
      <aside
        ref={asideRef}
        style={top === null ? { top: 0 } : { top }}
        aria-label={t("nav.home")}
        className={`pointer-events-none absolute left-3.5 z-(--z-chrome) flex flex-col items-center gap-3.5 transition-opacity duration-(--motion-enter) ${
          top === null || (immersive && launching) ? "opacity-0" : "opacity-100"
        }`}
      >
        <nav
          ref={navRef}
          className="pointer-events-auto relative flex flex-col items-center gap-3.5"
          onPointerCancel={() => setPressed(null)}
        >
          <RailBeam navRef={navRef} target={beamTarget} />
          <RailTab
            to="/"
            icon="home"
            label={t("nav.home")}
            shortcut="Ctrl 1"
            end
            immersive={immersive}
            onPress={setPressed}
          />
          <RailTab
            to="/instances"
            icon="library"
            label={t("nav.instances")}
            shortcut="Ctrl 2"
            immersive={immersive}
            preload={preloadInstances}
            onPress={setPressed}
          />
          <RailTab
            to="/discover"
            icon="discover"
            label={t("nav.discover")}
            shortcut="Ctrl 3"
            immersive={immersive}
            preload={preloadDiscover}
            onPress={setPressed}
          />
          <RailTab
            to="/lab"
            icon="lab"
            label={t("nav.lab")}
            shortcut="Ctrl 4"
            immersive={immersive}
            preload={preloadLab}
            onPress={setPressed}
          />
          <RailTab
            to="/link"
            icon="link"
            label={t("nav.link")}
            shortcut="Ctrl 5"
            immersive={immersive}
            preload={preloadLink}
            onPress={setPressed}
          />
          <span
            aria-hidden
            className={`my-0.5 h-px w-4 ${immersive ? "bg-hero-chip-line/70" : "bg-line"}`}
          />
          <Tooltip label={t("nav.newInstance")} side="right">
            <button
              type="button"
              aria-label={t("nav.newInstance")}
              onClick={() => {
                setCreatingLoaded(true);
                setCreating(true);
              }}
              className={`lumi-melted-icon lumi-press group/plus grid size-10 shrink-0 place-items-center rounded-pill ${
                immersive ? "text-on-hero-muted hover:text-on-hero" : "text-fg-muted hover:text-fg"
              }`}
            >
              <LumiIcon name="add" size={20} />
            </button>
          </Tooltip>
          {runningInstanceId && (
            <Tooltip label={t("capsule.log")} side="right">
              <button
                type="button"
                aria-label={t("capsule.log")}
                onClick={() => void openLog(runningInstanceId)}
                className="lumi-melted-icon grid size-10 shrink-0 place-items-center rounded-pill"
              >
                <span className="relative flex size-2.5">
                  <AmbientPing className="bg-success" baseOpacity={0.65} />
                  <span className="relative inline-flex size-2.5 rounded-pill bg-success" />
                </span>
              </button>
            </Tooltip>
          )}
        </nav>
      </aside>
      {creatingLoaded && (
        <Suspense fallback={null}>
          <NewInstanceDialog open={creating} onClose={() => setCreating(false)} />
        </Suspense>
      )}
    </>
  );
}
