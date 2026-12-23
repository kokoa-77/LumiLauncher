import { getCurrentWindow } from "@tauri-apps/api/window";
import { LazyMotion, MotionConfig } from "motion/react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { RouterProvider } from "react-router/dom";
import { Toaster, toast } from "sonner";
import { TooltipLayer } from "./components/ui/Tooltip";

const loadMotionFeatures = () => import("./lib/motionFeatures").then((mod) => mod.default);

import { unwrap } from "./lib/api";
import { commands } from "./lib/bindings";
import { applyEffects, isLowEnd, rememberLowEnd, resolveGpuTier } from "./lib/effects";
import { installIconStroke } from "./lib/iconStroke";
import { scheduleIdle } from "./lib/idle";
import { logError, reportError } from "./lib/report";
import { installFeatureTracker } from "./lib/telemetry";
import {
  applyBackdrop,
  applyReduceMotion,
  applyTheme,
  cachedThemeMode,
  type ResolvedTheme,
  rememberThemeMode,
  resolveTheme,
  systemPrefersDark,
  watchSystemTheme,
} from "./lib/theme";
import { applyAccent } from "./lib/themeEngine";
import { evaluateWhatsNewOnBoot } from "./lib/whatsNewState";
import { router } from "./router";
import { useAccountStore } from "./stores/accounts";
import { useAppStore, useEffectsLevel } from "./stores/app";
import { initDownloadMetricsEvents } from "./stores/downloadMetrics";
import { initGameEvents, reconcileOnFocus, useGameStore } from "./stores/game";
import { initLinkEvents, reconcileLinkOnFocus } from "./stores/link";
import { useUpdateStore } from "./stores/updates";

let windowThemeQueue: Promise<void> = Promise.resolve();

function syncNativeWindowTheme(resolved: ResolvedTheme): void {
  windowThemeQueue = windowThemeQueue.then(() =>
    getCurrentWindow()
      .setTheme(resolved)
      .catch((error: unknown) => logError(error, "设置窗口深浅色")),
  );
}

export function App() {
  const { t, i18n } = useTranslation();
  const boot = useAppStore((s) => s.boot);
  const loadAppDetails = useAppStore((s) => s.loadAppDetails);
  const effectsMode = useAppStore((s) => s.settings?.appearance.effects ?? "auto");
  const info = useAppStore((s) => s.info);
  const accountsLoaded = useAccountStore((s) => s.loaded);
  const onboarding = useAccountStore((s) => s.onboarding);
  const checkedWhatsNewRef = useRef(false);
  const settingsLoaded = useAppStore((s) => s.settings !== null);
  const savedThemeMode = useAppStore((s) => s.settings?.appearance.theme ?? null);
  const themeMode = savedThemeMode ?? cachedThemeMode() ?? "system";
  const reduceMotion = useAppStore((s) => s.settings?.appearance.reduceMotion ?? false);
  const uiScalePercent = useAppStore((s) => s.settings?.appearance.uiScalePercent ?? 100);
  const setLowEnd = useAppStore((s) => s.setLowEnd);
  const lowEnd = useAppStore((s) => s.lowEnd);
  const effects = useEffectsLevel();
  const hasRunningJob = useGameStore((s) =>
    Object.values(s.jobs).some((job) => job.state === "running"),
  );
  const sessionUiState = useGameStore((s) => {
    const activeSessions = Object.values(s.sessions);
    if (
      activeSessions.some(
        (item) =>
          item.state.kind === "mainMenu" ||
          item.state.kind === "connecting" ||
          item.state.kind === "inWorld",
      )
    ) {
      return "playing" as const;
    }
    if (
      activeSessions.some((item) => item.state.kind === "starting" || item.state.kind === "loading")
    ) {
      return "launching" as const;
    }
    if (activeSessions.some((item) => Boolean(item.error))) return "error" as const;
    return "idle" as const;
  });
  const [booted, setBooted] = useState(false);
  const [theme, setTheme] = useState<ResolvedTheme>(() => {
    const initial = resolveTheme(themeMode, systemPrefersDark());
    applyTheme(initial);
    return initial;
  });

  // 读取版本信息和设置，并同步预热 Motion 能力包；失败也要继续显示界面（用默认值），并报告错误
  useEffect(() => {
    void loadMotionFeatures();
    boot()
      .catch((error: unknown) => reportError(error, "启动器初始化"))
      .finally(() => setBooted(true));
  }, [boot]);

  // 同步当前界面语言到后端（供「默认游戏语言：跟随启动器」使用）
  useEffect(() => {
    void commands
      .appSetUiLanguage(i18n.language)
      .catch((error: unknown) => logError(error, "同步界面语言到后端"));
  }, [i18n.language]);

  useEffect(() => installFeatureTracker(router), []);

  // 订阅后端事件（任务进度、游戏状态、日志、10 Hz 传输指标、联机状态），读取实例列表
  useEffect(() => {
    let stop: (() => void) | undefined;
    let stopMetrics: (() => void) | undefined;
    let stopLink: (() => void) | undefined;
    let cancelled = false;
    initGameEvents()
      .then((unlisten) => {
        if (cancelled) unlisten();
        else stop = unlisten;
      })
      .catch((error: unknown) => reportError(error, "订阅后端事件"));
    initDownloadMetricsEvents()
      .then((unlisten) => {
        if (cancelled) unlisten();
        else stopMetrics = unlisten;
      })
      .catch((error: unknown) => logError(error, "订阅传输指标事件"));
    initLinkEvents()
      .then((unlisten) => {
        if (cancelled) unlisten();
        else stopLink = unlisten;
      })
      .catch((error: unknown) => logError(error, "订阅联机状态事件"));
    return () => {
      cancelled = true;
      stop?.();
      stopMetrics?.();
      stopLink?.();
    };
  }, []);

  // 读取账户列表和 Microsoft 登录可用状态
  useEffect(() => {
    void useAccountStore.getState().refresh();
  }, []);

  // 主题：手动选择或跟随系统，用 useLayoutEffect 同步写入 dataset.theme 根治昼夜虹膜转场竞态；
  // 等待设置加载完成后再同步原生窗口深浅色，避免 F5 刷新前误发 setTheme(null)
  useLayoutEffect(() => {
    const apply = (prefersDark: boolean) => {
      const resolved = resolveTheme(themeMode, prefersDark);
      applyTheme(resolved);
      setTheme(resolved);
      if (settingsLoaded) syncNativeWindowTheme(resolved);
    };
    if (savedThemeMode) rememberThemeMode(savedThemeMode);
    apply(systemPrefersDark());
    return watchSystemTheme(apply);
  }, [themeMode, savedThemeMode, settingsLoaded]);

  useEffect(() => applyReduceMotion(reduceMotion), [reduceMotion]);

  // 图标动效导演：首帧后异步加载，不占用首屏关键 JS 与冷启动解析时长
  useEffect(() => {
    let cleanup: (() => void) | undefined;
    let cancelled = false;
    const raf = requestAnimationFrame(() => {
      void import("./lib/iconMotion/director")
        .then(({ installIconMotion }) => {
          if (!cancelled) cleanup = installIconMotion();
        })
        .catch((error: unknown) => logError(error, "加载图标动效导演"));
    });
    return () => {
      cancelled = true;
      cancelAnimationFrame(raf);
      cleanup?.();
    };
  }, []);
  useEffect(() => installIconStroke(), []);

  useEffect(() => {
    void commands
      .appSetUiScale(uiScalePercent)
      .then(unwrap)
      .catch((error: unknown) => logError(error, "设置界面缩放比例"));
  }, [uiScalePercent]);

  // 关了「跟着世界变」：在哪一页都是自己选的主色（开着时由首页、实例页按世界换）
  const followWorld = useAppStore((s) => s.settings?.appearance.accentFollowWorld ?? true);
  const ownHue = useAppStore((s) => s.settings?.appearance.accentHue ?? null);
  const ownChroma = useAppStore((s) => s.settings?.appearance.accentChroma ?? null);
  useEffect(() => {
    if (followWorld || ownHue === null || ownChroma === null) return;
    applyAccent(ownHue, ownChroma);
  }, [followWorld, ownHue, ownChroma]);

  // 画面效果：完全使用后端只读探测的 gpuRenderer（零 WebGL 上下文激活，立省 80–130 MB GPU 进程常驻内存）
  useEffect(() => {
    const hardware = info
      ? {
          cores: navigator.hardwareConcurrency || 4,
          memoryMb: info.memoryMb,
          renderer: info.gpuRenderer ?? (lowEnd ? "software" : "hardware"),
        }
      : null;
    applyEffects(effects, resolveGpuTier(effects, hardware));
  }, [effects, info, lowEnd]);
  useEffect(() => {
    if (!info || effectsMode !== "auto") return;
    const hardware = {
      cores: navigator.hardwareConcurrency || 4,
      memoryMb: info.memoryMb,
      renderer: info.gpuRenderer ?? "hardware",
    };
    const low = isLowEnd(hardware);
    rememberLowEnd(low);
    setLowEnd(low);
    void commands
      .appLog(
        "info",
        `画面效果自动判断：${low ? "流畅" : "精美"}（${hardware.cores} 线程，内存 ${hardware.memoryMb ?? "未知"} MB，显卡 ${info.gpuRenderer ?? "未知"}）`,
      )
      .catch((error: unknown) => console.warn("[Lumi] 写入画面效果日志失败", error));
  }, [effectsMode, info, setLowEnd]);

  // 窗口看不见（最小化、被别的窗口完全挡住——WebView2 被挡住时也报 hidden）或游戏运行中，
  // 直接同步挂 data-lumi-paused="true"，零 React 整树重渲染且零 GPU 抢帧；
  // 失焦超过 3 秒或前台完全无操作超过 15 秒时，挂 data-lumi-idle="true"（保留全部黑曜石/白瓷液态玻璃绝不变实心，
  // 仅暂停无限环境动画与人物空转循环，消除 144–300Hz 高刷屏静置 CPU/GPU 消耗；鼠标移入或回焦 0ms 瞬间恢复）。
  useEffect(() => {
    const playing = sessionUiState === "playing";
    const busy = sessionUiState === "launching" || hasRunningJob;
    const lumiState =
      sessionUiState === "playing"
        ? "playing"
        : sessionUiState === "launching"
          ? "launching"
          : hasRunningJob
            ? "downloading"
            : sessionUiState;
    const root = document.documentElement.dataset;
    const BLUR_IDLE_MS = 3_000;
    const AFK_IDLE_MS = 15_000;
    let idleTimer = 0;
    let lastWakeAt = 0;

    const clearIdleTimer = () => {
      if (idleTimer) {
        window.clearTimeout(idleTimer);
        idleTimer = 0;
      }
    };

    const scheduleIdle = (delayMs: number) => {
      clearIdleTimer();
      if (playing || busy || document.visibilityState !== "visible") return;
      idleTimer = window.setTimeout(() => {
        idleTimer = 0;
        if (!playing && !busy && document.visibilityState === "visible") {
          root.lumiIdle = "true";
        }
      }, delayMs);
    };

    const wake = () => {
      const now = performance.now();
      // pointermove 高频触发时 500ms 内无需重复清表重建定时器（若已处于静驻态则 0ms 立即唤醒）
      const wasIdle = root.lumiIdle === "true";
      if (!wasIdle && now - lastWakeAt < 500) return;
      lastWakeAt = now;
      if (wasIdle) delete root.lumiIdle;
      scheduleIdle(document.hasFocus() ? AFK_IDLE_MS : BLUR_IDLE_MS);
    };

    const onBlur = () => {
      scheduleIdle(BLUR_IDLE_MS);
    };

    const onFocus = () => {
      if (root.lumiIdle === "true") delete root.lumiIdle;
      lastWakeAt = performance.now();
      scheduleIdle(AFK_IDLE_MS);
      // 回到前台和后端对一次账（5 秒内最多一次），补上离开时漏掉的事件
      void reconcileOnFocus();
      void reconcileLinkOnFocus();
    };

    const syncPause = () => {
      root.lumiState = lumiState;
      if (playing || document.visibilityState !== "visible") {
        clearIdleTimer();
        delete root.lumiIdle;
        root.lumiPaused = "true";
      } else {
        delete root.lumiPaused;
        if (busy) {
          clearIdleTimer();
          delete root.lumiIdle;
        } else {
          scheduleIdle(document.hasFocus() ? AFK_IDLE_MS : BLUR_IDLE_MS);
        }
      }
    };

    let unlistenFocus: (() => void) | undefined;
    let disposed = false;
    if ("__TAURI_INTERNALS__" in window) {
      void getCurrentWindow()
        .onFocusChanged(({ payload: focused }) => {
          if (focused) onFocus();
          else onBlur();
        })
        .then((fn) => {
          if (disposed) fn();
          else unlistenFocus = fn;
        })
        .catch((error: unknown) => logError(error, "订阅窗口焦点变化事件"));
    }

    syncPause();
    document.addEventListener("visibilitychange", syncPause);
    window.addEventListener("blur", onBlur);
    window.addEventListener("focus", onFocus);
    window.addEventListener("pointermove", wake, { passive: true });
    window.addEventListener("pointerdown", wake, { passive: true });
    window.addEventListener("keydown", wake, { passive: true });
    window.addEventListener("wheel", wake, { passive: true });
    document.documentElement.addEventListener("pointerenter", wake, { passive: true });
    return () => {
      disposed = true;
      unlistenFocus?.();
      clearIdleTimer();
      document.removeEventListener("visibilitychange", syncPause);
      window.removeEventListener("blur", onBlur);
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("pointermove", wake);
      window.removeEventListener("pointerdown", wake);
      window.removeEventListener("keydown", wake);
      window.removeEventListener("wheel", wake);
      document.documentElement.removeEventListener("pointerenter", wake);
    };
  }, [hasRunningJob, sessionUiState]);

  useEffect(() => {
    if (!info) return;
    applyBackdrop(info.backdrop);
    if (settingsLoaded) syncNativeWindowTheme(theme);
  }, [info, settingsLoaded, theme]);

  // 上次改到一半启动器被关掉的实例：后端启动时已经退回改之前，这里告诉用户一声
  useEffect(() => {
    if (!booted) return;
    commands
      .contentRecovered()
      .then(unwrap)
      .then((notes) => {
        for (const note of notes) {
          if (note.ok) {
            toast.info(
              t("safety.recovered", { instance: note.instanceName, summary: note.summary }),
              { duration: 12000 },
            );
          } else {
            toast.error(
              t("safety.recoverFailed", { instance: note.instanceName, message: note.message }),
              { duration: Number.POSITIVE_INFINITY },
            );
          }
        }
      })
      .catch((error: unknown) => reportError(error, "查看上次没做完的改动"));
  }, [booted, t]);

  // 第一帧画好后再通知后端显示窗口，避免白屏
  useEffect(() => {
    if (!booted || !accountsLoaded || !info?.version || checkedWhatsNewRef.current) return;
    checkedWhatsNewRef.current = true;
    const shouldOpen = evaluateWhatsNewOnBoot({
      currentVersion: info.version,
      isTauri: "__TAURI_INTERNALS__" in window,
      onboarding,
    });
    if (!shouldOpen) return;
    const timer = window.setTimeout(() => {
      const state = useAppStore.getState();
      if (
        state.settingsSection ||
        state.paletteOpen ||
        state.deepLink ||
        state.weeklyReportOpen ||
        useAccountStore.getState().onboarding
      ) {
        return;
      }
      state.setWhatsNewOpen(true);
    }, 800);
    return () => window.clearTimeout(timer);
  }, [booted, accountsLoaded, info?.version, onboarding]);

  useEffect(() => {
    if (!booted) return;
    let second = 0;
    let cancelDetails: () => void = () => {};
    let updateTimer = 0;
    let cancelled = false;
    const first = requestAnimationFrame(() => {
      second = requestAnimationFrame(() => {
        commands
          .appReady()
          .then(() => {
            if (cancelled) return;
            updateTimer = window.setTimeout(() => {
              if (cancelled || useAppStore.getState().settings?.autoCheckUpdates === false) return;
              void useUpdateStore
                .getState()
                .check(true)
                .then((offer) => {
                  if (cancelled || !offer) return;
                  toast.info(t("settings.update.available", { version: offer.version }), {
                    action: {
                      label: t("settings.update.view"),
                      onClick: () => useAppStore.getState().openSettings("about"),
                    },
                  });
                });
            }, 2500);
          })
          .catch((error: unknown) => reportError(error, "显示窗口"));
        cancelDetails = scheduleIdle(() => {
          void loadAppDetails().catch((error: unknown) => logError(error, "读取应用环境信息"));
        }, 1200);
      });
    });
    return () => {
      cancelled = true;
      window.clearTimeout(updateTimer);
      cancelAnimationFrame(first);
      cancelAnimationFrame(second);
      cancelDetails();
    };
  }, [booted, loadAppDetails, t]);

  if (!booted) return null;

  return (
    // 流畅模式和减少动效：位移、缩放类动画关掉，只留淡入淡出
    <LazyMotion features={loadMotionFeatures} strict>
      <MotionConfig reducedMotion={reduceMotion || effects === "lite" ? "always" : "user"}>
        <RouterProvider router={router} />
        <TooltipLayer />
        <Toaster position="top-right" offset={{ top: 56, right: 16 }} theme={theme} />
      </MotionConfig>
    </LazyMotion>
  );
}
