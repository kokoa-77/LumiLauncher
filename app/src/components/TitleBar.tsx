import { Check } from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate, useNavigationType } from "react-router";
import { unwrap } from "@/lib/api";
import { commands } from "@/lib/bindings";
import { useThemeIris } from "@/lib/interactions";
import { reportError } from "@/lib/report";
import { playLumiSound } from "@/lib/sound";
import { closeWindowWithMotion, minimizeWindowWithMotion } from "@/lib/windowMotion";
import { appWindowSingleton, useWindowMaximized } from "@/lib/windowSingleton";
import { ONBOARDING_FLOW, ONBOARDING_STEPS, useAccountStore } from "@/stores/accounts";
import { useAppStore } from "@/stores/app";
import { useGameStore } from "@/stores/game";
import { useUpdateStore } from "@/stores/updates";
import { AccountMenu } from "./account/AccountMenu";
import { LumiIcon, type LumiIconName } from "./art/LumiIcon";
import { TaskCenter } from "./TaskCenter";
import { Tooltip } from "./ui/Tooltip";

/** 标题栏右边的裸融图标按钮（搜索、昼夜切换、设置……） */
export function TitleIconButton({
  label,
  immersive = false,
  onClick,
  children,
}: {
  label: string;
  immersive?: boolean;
  onClick: (event: React.MouseEvent<HTMLButtonElement>) => void;
  children: ReactNode;
}) {
  return (
    <Tooltip label={label} side="bottom">
      <button
        type="button"
        aria-label={label}
        onClick={onClick}
        className={`lumi-melted-icon group/btn relative grid size-8 place-items-center rounded-pill ${
          immersive ? "text-on-hero-muted hover:text-on-hero" : "text-fg-muted hover:text-fg"
        }`}
      >
        {children}
      </button>
    </Tooltip>
  );
}

/** 窗口三键（最小化 / 最大化还原 / 关闭）：无边框融于顶栏，悬停微光或危险红高亮 */
function WindowButton({
  label,
  danger = false,
  immersive = false,
  melted = false,
  onClick,
  children,
}: {
  label: string;
  danger?: boolean;
  immersive?: boolean;
  melted?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  const interactive = danger
    ? "transition-[background-color,color] duration-(--motion-press) hover:bg-danger hover:text-on-danger"
    : "lumi-melted-icon";
  const tone = immersive ? "text-on-hero-muted hover:text-on-hero" : "text-fg-muted hover:text-fg";

  const button = (
    <button
      data-icon-still
      type="button"
      aria-label={label}
      onClick={onClick}
      className={`group/win grid place-items-center rounded-pill ${
        melted ? "size-8" : "h-full w-11 rounded-none"
      } ${interactive} ${tone}`}
    >
      {children}
    </button>
  );

  return melted ? (
    <Tooltip label={label} side="bottom">
      {button}
    </Tooltip>
  ) : (
    button
  );
}

/** 还原窗口双框图标（最大化态实时切换显示） */
/**
 * 窗口三键的图标：原生 10×10 矢量（和 Windows 11 自带的一样大），线宽 1 个物理像素、直线落在 .5 坐标上，
 * 不用 lucide 缩放（24 网格缩到 14、16 像素时线宽成了小数，发糊）。
 */
function WindowGlyph({ kind }: { kind: "min" | "max" | "restore" | "close" }) {
  return (
    <svg
      aria-hidden
      width={10}
      height={10}
      viewBox="0 0 10 10"
      fill="none"
      stroke="currentColor"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={`overflow-visible ${
        kind === "min" ? "lumi-icon-min" : kind === "close" ? "lumi-icon-close" : "lumi-icon-max"
      }`}
      style={{ strokeWidth: "var(--lumi-stroke-hair, 1px)" }}
    >
      {kind === "min" && <path d="M0.5 5.5h9" />}
      {kind === "max" && <rect x="0.5" y="0.5" width="9" height="9" rx="1.5" />}
      {kind === "restore" && (
        <>
          <rect x="0.5" y="2.5" width="7" height="7" rx="1.5" />
          <path d="M2.5 2.5V2a1.5 1.5 0 0 1 1.5-1.5h4A1.5 1.5 0 0 1 9.5 2v4A1.5 1.5 0 0 1 8 7.5h-.5" />
        </>
      )}
      {kind === "close" && <path d="M0.5 0.5l9 9M9.5 0.5l-9 9" />}
    </svg>
  );
}

/** 标题栏前进 / 后退：16 网格、1 物理像素线宽（和标题栏其他自绘图标同一套线宽） */
function ChevronGlyph({ dir }: { dir: "back" | "forward" }) {
  return (
    <svg
      aria-hidden
      width={16}
      height={16}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={dir === "back" ? "lumi-icon-back" : "lumi-icon-forward"}
      style={{ strokeWidth: "var(--lumi-stroke-16, 1px)" }}
    >
      <path d={dir === "back" ? "M10 3.5 5.5 8l4.5 4.5" : "M6 3.5 10.5 8 6 12.5"} />
    </svg>
  );
}

interface Crumb {
  label: string;
  to?: string;
  icon?: LumiIconName;
}

const DISCOVER_KINDS = ["modpack", "mod", "resourcePack", "shader", "map", "server", "favorites"];

function useCrumbs(): Crumb[] {
  const { t } = useTranslation();
  const location = useLocation();
  const instances = useGameStore((s) => s.instances);
  const pageTitle = useAppStore((s) => s.pageTitle);
  const parts = location.pathname.split("/").filter(Boolean).map(decodeURIComponent);
  const params = new URLSearchParams(location.search);
  const nameOf = (id: string) => instances.find((i) => i.id === id)?.name ?? id;
  const library: Crumb = { label: t("nav.instances"), to: "/instances", icon: "library" };

  if (parts[0] === "instances") {
    const crumbs: Crumb[] = [library];
    if (parts[1]) crumbs.push({ label: nameOf(parts[1]) });
    return crumbs;
  }
  if (parts[0] === "discover") {
    const instanceId = params.get("instance");
    const fromInstance = params.get("from") === "instance" && instanceId;
    const fromContent = params.get("from") === "content" && instanceId;
    const wanted = params.get("fromKind") === "favorites" ? "favorites" : params.get("kind");
    const kind = wanted && DISCOVER_KINDS.includes(wanted) ? wanted : "mod";
    const explore =
      kind === "favorites"
        ? t("kind.favorites")
        : t("discover.explore", { kind: t(`kind.${kind}`) });
    const listParams = new URLSearchParams(params);
    if (listParams.get("fromKind") === "favorites") listParams.set("kind", "favorites");
    listParams.delete("fromKind");
    const listUrl = parts[1] ? `/discover?${listParams.toString()}` : undefined;
    const crumbs: Crumb[] = fromContent
      ? [library, { label: nameOf(instanceId), to: `/instances/${encodeURIComponent(instanceId)}` }]
      : fromInstance
        ? [
            library,
            { label: nameOf(instanceId), to: `/instances/${encodeURIComponent(instanceId)}` },
            { label: t("detail.add"), to: listUrl },
          ]
        : [{ label: explore, icon: "discover", to: listUrl }];
    if (parts[1]) {
      const title = (location.state as { entry?: { hit: { title: string } } } | null)?.entry?.hit
        .title;
      crumbs.push({ label: title ?? pageTitle ?? t("titlebar.project") });
    }
    return crumbs;
  }
  if (parts[0] === "lab") {
    const crumbs: Crumb[] = [{ label: t("nav.lab"), to: "/lab", icon: "lab" }];
    if (parts[1]) {
      const toolKey = `lab.tools.${parts[1]}.title`;
      const translated = t(toolKey);
      crumbs.push({ label: translated === toolKey ? parts[1] : translated });
    }
    return crumbs;
  }
  if (parts[0] === "link") {
    return [{ label: t("nav.link"), to: "/link", icon: "link" }];
  }
  if (parts[0] === "dev") return [{ label: "组件展示页（开发版）" }];
  return [];
}

function useHistoryButtons() {
  const location = useLocation();
  const type = useNavigationType();
  const furthest = useRef(0);
  const idx = (window.history.state as { idx?: number } | null)?.idx ?? 0;
  useEffect(() => {
    furthest.current = type === "PUSH" ? idx : Math.max(furthest.current, idx);
  }, [location.key, type, idx]);
  return { canBack: idx > 0, canForward: idx < furthest.current };
}

function useHistoryKeys(canBack: boolean, canForward: boolean) {
  const navigate = useNavigate();
  const can = useRef({ canBack, canForward });
  useEffect(() => {
    can.current = { canBack, canForward };
  }, [canBack, canForward]);
  useEffect(() => {
    const go = (delta: -1 | 1) => {
      if (document.querySelector('[role="dialog"]')) return;
      if (delta < 0 ? !can.current.canBack : !can.current.canForward) return;
      navigate(delta);
    };
    const onMouse = (event: MouseEvent) => {
      if (event.button !== 3 && event.button !== 4) return;
      event.preventDefault();
      if (event.type === "mouseup") go(event.button === 3 ? -1 : 1);
    };
    const onKey = (event: KeyboardEvent) => {
      if (!event.altKey || event.ctrlKey || event.shiftKey || event.metaKey) return;
      if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
      event.preventDefault();
      go(event.key === "ArrowLeft" ? -1 : 1);
    };
    window.addEventListener("mousedown", onMouse);
    window.addEventListener("mouseup", onMouse);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onMouse);
      window.removeEventListener("mouseup", onMouse);
      window.removeEventListener("keydown", onKey);
    };
  }, [navigate]);
}

function HistoryButton({
  label,
  disabled,
  immersive = false,
  onClick,
  children,
}: {
  label: string;
  disabled: boolean;
  immersive?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      disabled={disabled}
      onClick={onClick}
      className={`lumi-melted-icon group/btn grid size-8 shrink-0 place-items-center rounded-pill disabled:pointer-events-none disabled:opacity-30 ${
        immersive ? "text-on-hero-muted hover:text-on-hero" : "text-fg-muted hover:text-fg"
      }`}
    >
      {children}
    </button>
  );
}

function OnboardingSteps() {
  const { t } = useTranslation();
  const step = useAccountStore((s) => s.onboardingStep);
  const reached = useAccountStore((s) => s.onboardingReached);
  const findBlocked = useAccountStore((s) => s.onboardingFindBlocked);
  const setStep = useAccountStore((s) => s.setOnboardingStep);
  const index = ONBOARDING_FLOW.indexOf(step);
  return (
    <ol aria-label={t("onboarding.steps")} className="flex items-center gap-1">
      {ONBOARDING_STEPS.map((item, i) => {
        const current = i === index;
        const done = i < index;
        const canGo = i <= reached && !current && !findBlocked;
        return (
          <li key={item}>
            <button
              type="button"
              disabled={!canGo}
              aria-current={current ? "step" : undefined}
              onClick={() => setStep(item)}
              // 现在这一步是「选中」（lumi-option 跟着 aria-current 铺浅底）；走过的几步是做完了的主色字
              className={`lumi-option lumi-press flex h-7 cursor-pointer items-center gap-1.5 rounded-pill px-3 text-sm disabled:cursor-default ${
                current ? "font-medium" : done ? "text-accent-text" : "text-fg-muted"
              }`}
            >
              {done ? (
                <Check className="size-4" aria-hidden />
              ) : (
                <span
                  aria-hidden
                  className={`size-1.5 rounded-pill ${current ? "bg-accent" : "bg-fg-muted/60"}`}
                />
              )}
              {t(`onboarding.step.${item}`)}
            </button>
          </li>
        );
      })}
    </ol>
  );
}

/**
 * 无边框融化顶控（2B Seamless Melted Top Bar）：
 * - 引导页保留原有分步导航；
 * - 主界面全程零背景、零底线：左上角为微光 Lumi 图标与文字字标（按需附带 < > 与面包屑），
 *   右上角仅保留裸融图标群与 30px 纯像素头像，悬停透出径向微光与 Tooltip。
 */
export function TitleBar({ launching = false }: { launching?: boolean }) {
  const { t } = useTranslation();
  const onboarding = useAccountStore((s) => s.onboarding);
  const onboardingStep = useAccountStore((s) => s.onboardingStep);
  const openSettings = useAppStore((s) => s.openSettings);
  const themeSetting = useAppStore((s) => s.settings?.appearance.theme ?? null);
  const closeToTray = useAppStore((s) => s.settings?.game.closeToTray ?? false);
  const updateSettings = useAppStore((s) => s.updateSettings);
  const setPaletteOpen = useAppStore((s) => s.setPaletteOpen);
  const triggerIris = useThemeIris();
  const navigate = useNavigate();
  const crumbs = useCrumbs();
  const location = useLocation();
  const immersive = location.pathname === "/" && !onboarding;
  const hasUpdate = useUpdateStore(
    (s) => s.status.kind === "available" || s.status.kind === "handoff",
  );
  const { canBack, canForward } = useHistoryButtons();
  useHistoryKeys(canBack, canForward);
  const maximized = useWindowMaximized();
  const [orbPulse, setOrbPulse] = useState(0);
  const [orbBurst, setOrbBurst] = useState(0);
  const orbStreakRef = useRef(0);
  const orbTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (orbTimerRef.current !== null) window.clearTimeout(orbTimerRef.current);
    };
  }, []);

  const handleOrbClick = () => {
    setOrbPulse((n) => n + 1);
    orbStreakRef.current += 1;
    if (orbTimerRef.current !== null) window.clearTimeout(orbTimerRef.current);
    if (orbStreakRef.current >= 5) {
      orbStreakRef.current = 0;
      setOrbBurst((n) => n + 1);
      playLumiSound("toggleOn");
    } else {
      playLumiSound("tick");
      orbTimerRef.current = window.setTimeout(() => {
        orbStreakRef.current = 0;
        orbTimerRef.current = null;
      }, 1200);
    }
  };

  const run = (action: () => Promise<void>, context: string) => () => {
    action().catch((error: unknown) => reportError(error, context));
  };

  const toggleDayNight = (event: React.MouseEvent<HTMLButtonElement>) => {
    const currentSettings = useAppStore.getState().settings;
    if (!currentSettings) return;
    const currentlyDark = document.documentElement.dataset.theme === "dark";
    const nextTheme = currentlyDark ? "light" : "dark";
    triggerIris(
      () => {
        void updateSettings((s) => ({
          ...s,
          appearance: { ...s.appearance, theme: nextTheme },
        }));
      },
      { clientX: event.clientX, clientY: event.clientY },
    );
  };

  const isDark =
    themeSetting === "dark" ||
    (themeSetting !== "light" &&
      typeof document !== "undefined" &&
      document.documentElement.dataset.theme === "dark");

  const chromeRetreat = immersive && launching ? "pointer-events-none opacity-20" : "opacity-100";
  const visibleCrumbs = crumbs.slice(1);

  if (onboarding) {
    return (
      <header
        data-tauri-drag-region
        className="relative z-(--z-chrome) grid h-[52px] shrink-0 grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] items-center gap-2"
      >
        <div data-tauri-drag-region className="flex min-w-0 items-center gap-2.5 pl-5 text-sm">
          <span
            data-tauri-drag-region
            className="inline-flex shrink-0 items-center gap-2 pr-1 font-semibold text-fg text-sm"
          >
            <span
              aria-hidden
              className="size-4 shrink-0 rounded-pill bg-accent shadow-[0_0_8px_var(--glow)]"
            />
            {t("app.name")}
          </span>
        </div>
        <div data-tauri-drag-region className="flex items-center justify-center">
          {onboardingStep !== "welcome" && <OnboardingSteps />}
        </div>
        <div className="flex h-full min-w-0 items-center justify-end">
          <WindowButton
            label={t("titlebar.minimize")}
            onClick={run(minimizeWindowWithMotion, "最小化窗口")}
          >
            <WindowGlyph kind="min" />
          </WindowButton>
          <WindowButton
            label={t("titlebar.maximize")}
            onClick={run(() => appWindowSingleton().toggleMaximize(), "最大化窗口")}
          >
            <WindowGlyph kind={maximized ? "restore" : "max"} />
          </WindowButton>
          <WindowButton
            danger
            label={t("titlebar.close")}
            onClick={run(closeWindowWithMotion, "关闭窗口")}
          >
            <WindowGlyph kind="close" />
          </WindowButton>
        </div>
      </header>
    );
  }

  return (
    <header
      data-tauri-drag-region
      className="absolute inset-x-0 top-0 z-(--z-chrome) flex h-14 items-center gap-3 px-6"
    >
      <div
        data-tauri-drag-region
        className={`flex min-w-0 items-center gap-2 text-sm transition-opacity duration-(--motion-enter) ${chromeRetreat}`}
      >
        {/* 品牌区给整数宽度：「Lumi」字宽是小数，会把后面的前进后退按钮推到半像素上 */}
        <div className="inline-flex w-20 shrink-0 items-center gap-2.5">
          <button
            type="button"
            aria-label={t("app.name")}
            onClick={handleOrbClick}
            className="relative grid size-[18px] shrink-0 cursor-pointer place-items-center rounded-pill"
          >
            {orbPulse > 0 && (
              <span
                key={orbPulse}
                aria-hidden
                className="lumi-orb-ripple pointer-events-none absolute -inset-1.5 rounded-pill border border-accent"
              />
            )}
            {orbBurst > 0 && (
              <span
                key={`burst-${orbBurst}`}
                aria-hidden
                className="pointer-events-none absolute inset-0"
              >
                {[0, 72, 144, 216, 288].map((deg) => (
                  <span
                    key={deg}
                    className="pointer-events-none absolute top-1/2 left-1/2"
                    style={{ transform: `rotate(${deg}deg)` }}
                  >
                    <span className="lumi-orb-burst-dot block size-1.5 -translate-x-1/2 -translate-y-1/2 rounded-pill bg-accent shadow-[0_0_8px_var(--accent)]" />
                  </span>
                ))}
              </span>
            )}
            <span
              key={`dot-${orbPulse}`}
              aria-hidden
              className={`size-[18px] rounded-pill bg-accent shadow-[0_0_12px_var(--glow)] transition-transform duration-(--motion-press) hover:scale-110 ${
                orbPulse > 0 ? "lumi-orb-bounce" : ""
              }`}
            />
          </button>
          {immersive ? (
            <span
              data-tauri-drag-region
              className="font-semibold text-base text-on-hero tracking-tight"
            >
              {t("app.name")}
            </span>
          ) : (
            <button
              type="button"
              onClick={() => navigate("/")}
              className="-mx-1 rounded-pill px-1 py-0.5 font-semibold text-base text-fg tracking-tight transition-opacity duration-(--motion-press) hover:opacity-80"
            >
              {t("app.name")}
            </button>
          )}
        </div>

        {(!immersive || canBack || canForward) && (
          <div className="flex min-w-0 items-center gap-0.5">
            <HistoryButton
              label={t("titlebar.back")}
              disabled={!canBack}
              immersive={immersive}
              onClick={() => navigate(-1)}
            >
              <ChevronGlyph dir="back" />
            </HistoryButton>
            <HistoryButton
              label={t("titlebar.forward")}
              disabled={!canForward}
              immersive={immersive}
              onClick={() => navigate(1)}
            >
              <ChevronGlyph dir="forward" />
            </HistoryButton>
            {visibleCrumbs.length > 0 && (
              <nav
                aria-label={t("titlebar.where")}
                className="ml-1 flex min-w-0 max-w-[260px] items-center"
              >
                <ol className="flex min-w-0 items-center gap-1">
                  {visibleCrumbs.map((crumb, i, arr) => {
                    const last = i === arr.length - 1;
                    return (
                      <li key={`${i}-${crumb.label}`} className="flex min-w-0 items-center gap-1">
                        {i > 0 && (
                          <span
                            className={`shrink-0 ${
                              immersive ? "text-on-hero-muted/60" : "text-fg-muted/55"
                            }`}
                          >
                            ›
                          </span>
                        )}
                        {crumb.to && !last ? (
                          <button
                            type="button"
                            onClick={() => crumb.to && navigate(crumb.to)}
                            className={`min-w-0 truncate rounded-pill px-1.5 py-0.5 text-xs transition-colors duration-(--motion-press) ${
                              immersive
                                ? "lumi-btn-ghost text-on-hero-muted hover:text-on-hero"
                                : "text-fg-muted hover:bg-surface-hover hover:text-fg"
                            }`}
                          >
                            {crumb.label}
                          </button>
                        ) : (
                          <span
                            data-tauri-drag-region
                            className={`min-w-0 truncate px-1 text-xs ${
                              last
                                ? `font-medium ${immersive ? "text-on-hero" : "text-fg"}`
                                : immersive
                                  ? "text-on-hero-muted"
                                  : "text-fg-muted"
                            }`}
                          >
                            {crumb.label}
                          </span>
                        )}
                      </li>
                    );
                  })}
                </ol>
              </nav>
            )}
          </div>
        )}
      </div>

      <div
        data-tauri-drag-region
        onDoubleClick={run(() => appWindowSingleton().toggleMaximize(), "最大化窗口")}
        className="h-full min-w-12 flex-1"
      />

      <div className="flex shrink-0 items-center justify-end gap-1.5">
        <div
          className={`flex items-center gap-1 transition-opacity duration-(--motion-enter) ${chromeRetreat}`}
        >
          <div className="mr-0.5 flex items-center">
            <AccountMenu immersive={immersive} iconOnly />
          </div>
          <TitleIconButton
            label={t("titlebar.search")}
            immersive={immersive}
            onClick={() => setPaletteOpen(true)}
          >
            <LumiIcon name="search" size={20} />
          </TitleIconButton>
          <TaskCenter immersive={immersive} melted />
          <TitleIconButton
            label={t("titlebar.themeToggle")}
            immersive={immersive}
            onClick={toggleDayNight}
          >
            {isDark ? <LumiIcon name="sun" size={20} /> : <LumiIcon name="moon" size={20} />}
          </TitleIconButton>
          {import.meta.env.DEV && (
            <TitleIconButton
              label="组件展示页（开发版）"
              immersive={immersive}
              onClick={() => navigate("/dev/components")}
            >
              <LumiIcon name="palette" size={20} />
            </TitleIconButton>
          )}
          <TitleIconButton
            label={t("titlebar.settings")}
            immersive={immersive}
            onClick={() => openSettings(hasUpdate ? "about" : undefined)}
          >
            <LumiIcon name="settings" size={20} />
            {hasUpdate && (
              <span
                aria-hidden
                className="absolute top-1.5 right-1.5 size-1.5 rounded-pill bg-accent shadow-[0_0_6px_var(--accent)]"
              />
            )}
          </TitleIconButton>
        </div>

        <span
          aria-hidden
          className={`mx-1 h-3.5 w-px shrink-0 ${
            immersive ? "bg-hero-chip-line/55" : "bg-line-strong/60"
          }`}
        />

        <div className="flex items-center gap-1">
          <WindowButton
            label={t("titlebar.minimize")}
            immersive={immersive}
            melted
            onClick={run(minimizeWindowWithMotion, "最小化窗口")}
          >
            <WindowGlyph kind="min" />
          </WindowButton>
          <WindowButton
            label={t("titlebar.maximize")}
            immersive={immersive}
            melted
            onClick={run(() => appWindowSingleton().toggleMaximize(), "最大化窗口")}
          >
            <WindowGlyph kind={maximized ? "restore" : "max"} />
          </WindowButton>
          <WindowButton
            danger
            label={t("titlebar.close")}
            immersive={immersive}
            melted
            onClick={run(async () => {
              if (closeToTray) {
                unwrap(await commands.appHideToTray());
              } else {
                await closeWindowWithMotion();
              }
            }, "关闭窗口")}
          >
            <WindowGlyph kind="close" />
          </WindowButton>
        </div>
      </div>
    </header>
  );
}
