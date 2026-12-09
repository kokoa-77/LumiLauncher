import { create } from "zustand";
import { commands, events, type LinkSnapshot } from "@/lib/bindings";
import { lanOfferKey } from "@/lib/linkHost";
import { logError } from "@/lib/report";

interface LinkStore {
  snapshot: LinkSnapshot | null;
  loaded: boolean;
  dismissedOfferKey: string | null;
  applySnapshot(next: LinkSnapshot): void;
  dismissLanOffer(key: string): void;
  refresh(): Promise<LinkSnapshot>;
}

export const useLinkStore = create<LinkStore>((set, get) => ({
  snapshot: null,
  loaded: false,
  dismissedOfferKey: null,

  applySnapshot(next) {
    const { snapshot: current, dismissedOfferKey } = get();
    if (current && next.revision < current.revision) return;
    const nextOfferKey = next.lanOffer ? lanOfferKey(next.lanOffer) : null;
    const nextDismissed =
      dismissedOfferKey !== null && nextOfferKey === dismissedOfferKey ? dismissedOfferKey : null;
    set({ snapshot: next, loaded: true, dismissedOfferKey: nextDismissed });
  },

  dismissLanOffer(key) {
    set({ dismissedOfferKey: key });
  },

  async refresh() {
    const snapshot = await commands.linkStatus();
    get().applySnapshot(snapshot);
    return snapshot;
  },
}));

/** 窗口回到前台时与后端对账联机状态的最短间隔（毫秒） */
export const RECONCILE_LINK_INTERVAL_MS = 5_000;
let lastLinkReconcileAt = Number.NEGATIVE_INFINITY;

/** 窗口回到前台时主动刷新一次联机快照，补上睡眠或休眠期间漏掉的事件 */
export async function reconcileLinkOnFocus(now = Date.now()): Promise<void> {
  if (now - lastLinkReconcileAt < RECONCILE_LINK_INTERVAL_MS) return;
  lastLinkReconcileAt = now;
  try {
    await useLinkStore.getState().refresh();
  } catch (error: unknown) {
    logError(error, "回到前台时读取联机状态");
  }
}

/** 测试用：重置联机对账节流计时 */
export function resetLinkReconcileForTest(): void {
  lastLinkReconcileAt = Number.NEGATIVE_INFINITY;
}

/** 订阅后端联机状态事件并拉取初始快照。返回取消订阅的函数。 */
export async function initLinkEvents(): Promise<() => void> {
  const unlisten = await events.linkUpdated.listen(({ payload }) => {
    useLinkStore.getState().applySnapshot(payload);
  });
  void useLinkStore
    .getState()
    .refresh()
    .catch((error: unknown) => logError(error, "读取联机状态"));
  return () => {
    unlisten();
  };
}
