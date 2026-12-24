import {
  AnimatePresence,
  m,
  useIsPresent,
  usePresenceData,
  useReducedMotionConfig,
  type Variants,
} from "motion/react";
import {
  lazy,
  type ReactNode,
  Suspense,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate, useOutlet } from "react-router";
import { LightField } from "@/components/art/LightField";
import { GlobalModalHost } from "@/components/GlobalModalHost";
import { HomeBackdrop } from "@/components/HomeBackdrop";
import { LaunchCapsule } from "@/components/LaunchCapsule";
import { SideRail } from "@/components/Rail";
import { TitleBar } from "@/components/TitleBar";
import { Button } from "@/components/ui/Button";
import { Notice } from "@/components/ui/Notice";
import { commands, events } from "@/lib/bindings";
import { type HeroTone, useHeroChrome, useHeroTone } from "@/lib/cover";
import { duration, ease, pageVariants, type RouteDirection, routeDirection } from "@/lib/motion";
import { armCoverMorphSync } from "@/lib/routeMorph";
import {
  attachWindowShell,
  getWindowMotion,
  markWindowMinimizedSilently,
  minimizeWindowWithMotion,
  subscribeWindowMotion,
  triggerWindowRestore,
} from "@/lib/windowMotion";
import { useWindowMaximized } from "@/lib/windowSingleton";
import { useAccountStore } from "@/stores/accounts";
import { useAppStore } from "@/stores/app";
import { useGameStore } from "@/stores/game";
import { useLinkStore } from "@/stores/link";

const BOARD_CONTAIN_STYLE = { contain: "layout style" } as const;

function parseInstanceDetailId(pathname: string): string | null {
  const match = /^\/instances\/([^/]+)$/.exec(pathname);
  if (!match?.[1]) return null;
  try {
    return decodeURIComponent(match[1]);
  } catch {
    return match[1];
  }
}

/**
 * 路由过渡舞台：
 * - 退场第 0 帧立刻挂载 `data-route-exiting="true"`（临时关闭退场浮层实时模糊，避免在动态背景上逐帧 readback）；
 * - 仅在切页动画进行中临时挂载 `will-change: transform, opacity`，落地即撤除，零常驻显存占坑；
 * - 独立承载首页的 `data-hero-tone`，退场期间保持冻结不闪色，非首页完全隔离。
 */
function RouteStage({
  direction,
  variants,
  immersive,
  heroTone,
  children,
}: {
  direction: RouteDirection;
  variants: Variants;
  immersive: boolean;
  heroTone: HeroTone | null;
  children: ReactNode;
}) {
  const isPresent = useIsPresent();
  const exitDirection = usePresenceData() as RouteDirection | undefined;
  const stageRef = useRef<HTMLDivElement>(null);

  return (
    <m.div
      ref={stageRef}
      custom={isPresent ? direction : (exitDirection ?? direction)}
      variants={variants}
      initial="initial"
      animate="animate"
      exit="exit"
      data-route-exiting={isPresent ? undefined : "true"}
      data-hero-tone={immersive && heroTone ? heroTone : undefined}
      style={BOARD_CONTAIN_STYLE}
      onAnimationStart={() => {
        if (stageRef.current) stageRef.current.style.willChange = "transform, opacity";
      }}
      onAnimationComplete={() => {
        if (stageRef.current) stageRef.current.style.willChange = "";
      }}
      className={
        immersive
          ? "absolute inset-0 origin-center overflow-hidden"
          : "absolute inset-[56px_20px_20px_68px] origin-center overflow-hidden rounded-dialog border border-transparent"
      }
    >
      {immersive ? (
        children
      ) : (
        <div className="lumi-board-scroll size-full overflow-y-auto">{children}</div>
      )}
    </m.div>
  );
}

// 首次运行引导：只有全新安装用得到，按需加载
const Onboarding = lazy(async () => ({
  default: (await import("@/components/onboarding/Onboarding")).Onboarding,
}));

// 全局局域网开放提示条：仅当检测到局域网且空闲时懒加载
const LinkLanOfferBar = lazy(async () => ({
  default: (await import("@/components/link/LinkLanOfferBar")).LinkLanOfferBar,
}));

// 远程公告条：空闲时懒加载，仅在有活跃公告时渲染
const AnnouncementBanner = lazy(async () => ({
  default: (await import("@/components/AnnouncementBanner")).AnnouncementBanner,
}));

function LinkLanOfferSlot() {
  const active = useLinkStore((s) => s.snapshot?.role === "idle" && s.snapshot?.lanOffer !== null);
  if (!active) return null;
  return (
    <Suspense fallback={null}>
      <LinkLanOfferBar />
    </Suspense>
  );
}

/**
 * 整体布局：标题栏 + 窄图标栏 + 内容区（页面切换带过渡）。
 * 骨架「首页沉浸」：首页将世界封面或默认插画铺满窗口，在标题栏和侧栏后面。
 * 离开首页恢复普通的实底布局（docs/DESIGN.md）。
 */
export function AppShell() {
  const { t } = useTranslation();
  const location = useLocation();
  const navigate = useNavigate();
  const outlet = useOutlet();
  const [translocationWarn, setTranslocationWarn] = useState(false);

  useEffect(() => {
    let cancelled = false;
    commands
      .appTranslocationWarning()
      .then((warn) => {
        if (!cancelled && warn) {
          setTranslocationWarn(true);
        }
      })
      .catch(() => {
        // 忽略探测异常，不阻断主界面启动
      });
    return () => {
      cancelled = true;
    };
  }, []);
  const openSettings = useAppStore((s) => s.openSettings);
  const setPaletteOpen = useAppStore((s) => s.setPaletteOpen);
  const backdrop = useAppStore((s) => s.backdrop);
  const reduceMotion = useReducedMotionConfig();
  const homeReady = useGameStore(
    (s) =>
      s.instancesLoaded &&
      (s.instances.length === 0 || (s.recentWorlds !== null && s.recentServers !== null)),
  );
  const onboarding = useAccountStore((s) => s.onboarding);
  const immersive = location.pathname === "/" && !onboarding;
  const launching = useGameStore(
    (s) =>
      Object.keys(s.pendingLaunches).length > 0 ||
      Object.values(s.sessions).some(
        (session) => session.state.kind === "starting" || session.state.kind === "loading",
      ),
  );
  // 明暗跟着首页那张图算；下沉到 HomeBackdrop / 首页舞台 / 顶侧栏轻容器，避免切页第 0 帧改动根容器属性引发全树样式重算
  const heroUrl = backdrop && backdrop.kind !== "icon" ? backdrop.url : null;
  const heroTone = useHeroTone(heroUrl);
  // 封面在侧栏或标题栏右上角区域过亮时适当加深局部暗角以保证图标可读性
  const heroChrome = useHeroChrome(heroUrl);
  const previousPath = useRef(location.pathname);
  const direction = routeDirection(previousPath.current, location.pathname);
  // 从实例详情页返回实例库时同步预置那 1 张实例卡的共享封面变形，避免全列表常驻 layoutId
  if (location.pathname === "/instances" && previousPath.current !== location.pathname) {
    const returningId = parseInstanceDetailId(previousPath.current);
    if (returningId) armCoverMorphSync(returningId);
  }
  useEffect(() => {
    previousPath.current = location.pathname;
  }, [location.pathname]);
  const variants = useMemo(() => pageVariants(reduceMotion), [reduceMotion]);
  const boardRef = useRef<HTMLDivElement>(null);
  const boardInitial = useMemo(
    () => ({ opacity: 0, scale: reduceMotion ? 1 : 0.955 }),
    [reduceMotion],
  );
  const boardAnimate = useMemo(
    () => ({
      opacity: 1,
      scale: 1,
      transition: reduceMotion ? { duration: 0 } : { duration: 0.26, ease: ease.smooth },
    }),
    [reduceMotion],
  );
  const boardExit = useMemo(
    () => ({
      opacity: 0,
      scale: reduceMotion ? 1 : 0.97,
      transition: reduceMotion ? { duration: 0 } : { duration: 0.16, ease: ease.in },
    }),
    [reduceMotion],
  );

  // Ctrl + , 打开设置；Ctrl + K 命令面板；Ctrl + 1/2/3/4/5 侧栏快速切换
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.ctrlKey && event.key === ",") {
        event.preventDefault();
        openSettings();
      }
      if (event.ctrlKey && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setPaletteOpen(!useAppStore.getState().paletteOpen);
      }
      if (event.ctrlKey && !event.altKey && !event.shiftKey && !onboarding) {
        if (event.key === "1") {
          event.preventDefault();
          navigate("/");
        } else if (event.key === "2") {
          event.preventDefault();
          navigate("/instances");
        } else if (event.key === "3") {
          event.preventDefault();
          navigate("/discover");
        } else if (event.key === "4") {
          event.preventDefault();
          navigate("/lab");
        } else if (event.key === "5") {
          event.preventDefault();
          navigate("/link");
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [navigate, onboarding, openSettings, setPaletteOpen]);

  const maximized = useWindowMaximized();
  const windowMotion = useSyncExternalStore(subscribeWindowMotion, getWindowMotion);

  useEffect(() => {
    const root = document.documentElement.dataset;
    if (maximized) root.maximized = "true";
    else delete root.maximized;
    return () => {
      delete root.maximized;
    };
  }, [maximized]);

  // 最小化/还原后端通知只在 AppShell 挂载期间登记一次（聚焦兜底已由 windowSingleton 唯一托管）
  useEffect(() => {
    const unlistenMinimize = events.windowMinimizeRequested
      .listen(() => void minimizeWindowWithMotion(true))
      .catch(() => undefined);
    const unlistenMinimized = events.windowMinimized
      .listen(() => markWindowMinimizedSilently())
      .catch(() => undefined);
    const unlistenRestore = events.windowRestored
      .listen(() => triggerWindowRestore(true))
      .catch(() => undefined);
    return () => {
      void unlistenMinimize.then((unlisten) => unlisten?.());
      void unlistenMinimized.then((unlisten) => unlisten?.());
      void unlistenRestore.then((unlisten) => unlisten?.());
    };
  }, []);

  const windowShellClass = maximized
    ? "rounded-none border-0"
    : "rounded-dialog border border-line-strong/75 shadow-[inset_0_1px_0_var(--specular-top)]";
  // 淡出、透明、关闭时不接鼠标；动画本身由 lib/windowMotion 从当前样子接着播（不跳帧）
  const windowMotionClass =
    windowMotion === "minimizing" || windowMotion === "minimized" || windowMotion === "closing"
      ? "pointer-events-none"
      : "";

  return (
    <div
      ref={attachWindowShell}
      className={`relative flex size-full flex-col overflow-hidden bg-bg ${windowShellClass} ${windowMotionClass}`}
    >
      <AnimatePresence>
        {!onboarding && (
          <HomeBackdrop
            backdrop={backdrop}
            ready={homeReady}
            heroTone={heroTone}
            heroChrome={heroChrome}
            launching={launching}
            receded={!immersive}
          />
        )}
        {onboarding && (
          <m.div
            key="onboarding-sky"
            aria-hidden
            className="absolute inset-0"
            initial={{ opacity: 0 }}
            animate={{ opacity: 1, transition: { duration: duration.page, ease: ease.out } }}
            exit={{ opacity: 0, transition: { duration: duration.page, ease: ease.in } }}
          >
            <div className="absolute inset-0 bg-linear-to-b from-sky-top to-sky-bottom" />
            <LightField count={10} seed={11} className="absolute inset-0" />
          </m.div>
        )}
      </AnimatePresence>
      {onboarding ? (
        <>
          <TitleBar launching={launching} />
          <div className="relative flex min-h-0 flex-1">
            <Suspense fallback={null}>
              <Onboarding />
            </Suspense>
          </div>
        </>
      ) : (
        <div className="relative flex min-h-0 flex-1 overflow-hidden">
          <div className="contents" data-hero-tone={immersive && heroTone ? heroTone : undefined}>
            <TitleBar launching={launching} />
            <SideRail immersive={immersive} launching={launching} />
          </div>
          <main className="relative min-h-0 min-w-0 flex-1 overflow-hidden">
            {/* 玻璃内容板独立作底层兄弟节点，非首页间切页保持引用稳定零重算，仅在进出动画期挂载 will-change */}
            <AnimatePresence initial={false}>
              {!immersive && (
                <m.div
                  ref={boardRef}
                  key="board"
                  data-board
                  aria-hidden
                  style={BOARD_CONTAIN_STYLE}
                  className="lumi-mat-panel pointer-events-none absolute inset-[56px_20px_20px_68px] origin-center rounded-dialog"
                  initial={boardInitial}
                  animate={boardAnimate}
                  exit={boardExit}
                  onAnimationStart={() => {
                    if (boardRef.current) boardRef.current.style.willChange = "transform, opacity";
                  }}
                  onAnimationComplete={() => {
                    if (boardRef.current) boardRef.current.style.willChange = "";
                  }}
                />
              )}
            </AnimatePresence>

            {translocationWarn && (
              <div className="pointer-events-auto relative z-30 mx-auto mt-14 w-full max-w-3xl px-6">
                <Notice
                  tone="warning"
                  title={t("app.translocationWarningTitle")}
                  action={
                    <Button variant="ghost" size="sm" onClick={() => setTranslocationWarn(false)}>
                      {t("common.dismiss")}
                    </Button>
                  }
                >
                  {t("app.translocationWarningBody")}
                </Notice>
              </div>
            )}
            <Suspense fallback={null}>
              <AnnouncementBanner immersive={immersive} stackedBelowWarning={translocationWarn} />
            </Suspense>

            {/* 唯一一层路由出口：移除全局 LayoutGroup 避免子页面 layoutId 触发整页 demoteTransforms 与全树回流 */}
            <AnimatePresence initial={false} custom={direction}>
              <RouteStage
                key={location.pathname}
                direction={direction}
                variants={variants}
                immersive={immersive}
                heroTone={heroTone}
              >
                {outlet}
              </RouteStage>
            </AnimatePresence>
          </main>
        </div>
      )}
      <LaunchCapsule />
      {!onboarding && <LinkLanOfferSlot />}
      <GlobalModalHost />
    </div>
  );
}
