import { useSyncExternalStore } from "react";

/**
 * 按需共享封面变形（InstancesPage ↔ InstanceDetailPage）：
 * 仅在点击某张实例卡进入详情或从详情返回实例库时，临时激活该单张实例的 `layoutId`，
 * 避免全列表常驻 20–30 个共享投影节点在切页缩放时触发 `demoteTransforms` 与全树强制回流。
 */

const MORPH_TTL_MS = 900;

let activeInstanceId: string | null = null;
let clearTimer: number | null = null;
const listeners = new Set<() => void>();

function notify() {
  for (const listener of listeners) listener();
}

function scheduleClear() {
  if (typeof window === "undefined") return;
  if (clearTimer !== null) window.clearTimeout(clearTimer);
  clearTimer = window.setTimeout(() => {
    clearTimer = null;
    if (activeInstanceId !== null) {
      activeInstanceId = null;
      notify();
    }
  }, MORPH_TTL_MS);
}

/** 交互触发（卡片按下/点击）：激活单个实例的共享封面过渡并通知该卡片更新。 */
export function armCoverMorph(instanceId: string): void {
  if (activeInstanceId === instanceId) {
    scheduleClear();
    return;
  }
  activeInstanceId = instanceId;
  scheduleClear();
  notify();
}

/** 渲染期同步预置（如从 `/instances/:id` 返回 `/instances`）：新挂载的匹配卡片首帧即可命中，不触发额外重渲染。 */
export function armCoverMorphSync(instanceId: string): void {
  activeInstanceId = instanceId;
  scheduleClear();
}

export function clearCoverMorph(): void {
  if (clearTimer !== null && typeof window !== "undefined") {
    window.clearTimeout(clearTimer);
    clearTimer = null;
  }
  if (activeInstanceId !== null) {
    activeInstanceId = null;
    notify();
  }
}

function subscribeCoverMorph(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** 仅当 `instanceId` 成为或离开唯一变形目标时返回布尔变化，其余卡片 0 重渲染。 */
export function useIsCoverMorph(instanceId: string): boolean {
  return useSyncExternalStore(
    subscribeCoverMorph,
    () => activeInstanceId === instanceId,
    () => false,
  );
}
