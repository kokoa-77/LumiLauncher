import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useSyncExternalStore } from "react";
import { logError } from "./report";
import { getWindowMotion, triggerWindowRestore } from "./windowMotion";

type AppWindow = ReturnType<typeof getCurrentWindow>;

let cachedWindow: AppWindow | null = null;
let maximizedState = false;
let initialized = false;
let subscribers = 0;
let unlistenResize: (() => void) | null = null;
let unlistenFocus: (() => void) | null = null;
let resizeTimer = 0;
const listeners = new Set<() => void>();

/** 全局唯一主窗口句柄，避免每次渲染创建新代理对象引发 useEffect 反复拆建 IPC 监听。 */
export function appWindowSingleton(): AppWindow {
  if (!cachedWindow) cachedWindow = getCurrentWindow();
  return cachedWindow;
}

function notify() {
  for (const listener of listeners) listener();
}

function syncMaximized() {
  if (!("__TAURI_INTERNALS__" in window)) return;
  const win = appWindowSingleton();
  win
    .isMaximized()
    .then((val) => {
      if (val !== maximizedState) {
        maximizedState = val;
        notify();
      }
    })
    .catch((error: unknown) => logError(error, "读取窗口最大化状态"));
  if (getWindowMotion() === "minimized") {
    win
      .isMinimized()
      .then((minimized) => {
        if (!minimized) triggerWindowRestore(true);
      })
      .catch((error: unknown) => logError(error, "读取窗口最小化状态"));
  }
}

function scheduleSync() {
  if (resizeTimer) window.clearTimeout(resizeTimer);
  resizeTimer = window.setTimeout(() => {
    resizeTimer = 0;
    syncMaximized();
  }, 80);
}

function ensureListening() {
  if (initialized) return;
  initialized = true;
  if (!("__TAURI_INTERNALS__" in window)) return;
  const win = appWindowSingleton();
  syncMaximized();
  void win
    .onResized(scheduleSync)
    .then((fn) => {
      if (subscribers === 0) fn();
      else unlistenResize = fn;
    })
    .catch((error: unknown) => logError(error, "订阅窗口尺寸变化事件"));
  void win
    .onFocusChanged(({ payload: focused }) => {
      if (focused) triggerWindowRestore(false);
    })
    .then((fn) => {
      if (subscribers === 0) fn();
      else unlistenFocus = fn;
    })
    .catch((error: unknown) => logError(error, "订阅窗口焦点事件"));
}

function releaseListening() {
  if (!initialized || subscribers > 0) return;
  initialized = false;
  if (resizeTimer) {
    window.clearTimeout(resizeTimer);
    resizeTimer = 0;
  }
  unlistenResize?.();
  unlistenResize = null;
  unlistenFocus?.();
  unlistenFocus = null;
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  subscribers += 1;
  ensureListening();
  return () => {
    listeners.delete(listener);
    subscribers = Math.max(0, subscribers - 1);
    releaseListening();
  };
}

function getSnapshot(): boolean {
  return maximizedState;
}

/** 共享节流后的主窗口最大化状态（AppShell 与 TitleBar 共用唯一一组 Tauri IPC 监听）。 */
export function useWindowMaximized(): boolean {
  const maximized = useSyncExternalStore(subscribe, getSnapshot, () => false);
  useEffect(() => {
    // 兜底确保初始帧在挂载后完成一次同步
    syncMaximized();
  }, []);
  return maximized;
}
