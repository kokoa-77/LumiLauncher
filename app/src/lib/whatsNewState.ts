export const WHATS_NEW_LAST_SEEN_KEY = "lumi.lastSeenVersion";
export const WHATS_NEW_AUTO_OPEN_KEY = "lumi.whatsNewAutoOpen";

interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function defaultStorage(): StorageLike | null {
  try {
    return typeof window !== "undefined" ? window.localStorage : null;
  } catch {
    return null;
  }
}

export function getWhatsNewAutoOpen(storage: StorageLike | null = defaultStorage()): boolean {
  if (!storage) return true;
  try {
    return storage.getItem(WHATS_NEW_AUTO_OPEN_KEY) !== "false";
  } catch {
    return true;
  }
}

export function setWhatsNewAutoOpen(
  enabled: boolean,
  storage: StorageLike | null = defaultStorage(),
): void {
  if (!storage) return;
  try {
    storage.setItem(WHATS_NEW_AUTO_OPEN_KEY, enabled ? "true" : "false");
  } catch (error) {
    console.warn("[Lumi] 保存更新弹窗偏好失败", error);
  }
}

/**
 * 判断本次启动是否应当自动弹出「本次更新内容」。
 * - 非 Tauri 环境（preview、浏览器开发、视觉回归）永不自动弹出；
 * - 全新安装或处于首次引导期间，仅静默写入版本号，不打扰用户；
 * - 仅当存在历史版本号且与当前版本不同、并且用户未关闭自动弹出时返回 `true`。
 */
export function evaluateWhatsNewOnBoot({
  currentVersion,
  isTauri,
  onboarding,
  storage = defaultStorage(),
}: {
  currentVersion: string | null | undefined;
  isTauri: boolean;
  onboarding: boolean;
  storage?: StorageLike | null;
}): boolean {
  const version = currentVersion?.trim() ?? "";
  if (!version || !isTauri || !storage) {
    return false;
  }
  let previous: string | null = null;
  try {
    previous = storage.getItem(WHATS_NEW_LAST_SEEN_KEY)?.trim() || null;
    storage.setItem(WHATS_NEW_LAST_SEEN_KEY, version);
  } catch {
    return false;
  }
  if (onboarding || !previous || previous === version) {
    return false;
  }
  return getWhatsNewAutoOpen(storage);
}
