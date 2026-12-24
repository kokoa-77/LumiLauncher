import { toast } from "sonner";
import { unwrap } from "@/lib/api";
import { getBackendErrorMessage } from "@/lib/backendErrors";
import {
  commands,
  events,
  type JobSnapshot,
  type PlayRequest,
  type SessionSnapshot,
} from "@/lib/bindings";
import i18n from "@/lib/i18n";
import { listenEach } from "@/lib/listen";
import { logError, reportError } from "@/lib/report";
import { playLumiSound } from "@/lib/sound";
import { initAccountEvents } from "./accounts";
import { useAppStore } from "./app";
import { initClaimEvents } from "./claims";
import { initDropEvents } from "./drops";
import {
  MAX_BACKGROUND_LOG_LINES,
  MAX_LOG_LINES,
  pruneFinishedJobs,
  showLaunchAuthIssue,
  tagLogLines,
  useGameStore,
} from "./game";

/** 正在运行（还没退出）的会话 */
export function isActive(session: SessionSnapshot | undefined): boolean {
  const kind = session?.state?.kind;
  return kind !== undefined && kind !== "exited" && kind !== "crashed";
}

/** 复制实例的任务 → 复制出来的实例 ID（复制完提示里「去看看」用） */
const copyTargets = new Map<string, string>();
/** 已提示过「正版离线宽限模式」的运行会话（按实例 + 启动时间去重，每次启动仅提示一次） */
const offlineGraceNotified = new Map<string, number | null>();

function maybeNotifyOfflineGrace(session: SessionSnapshot): void {
  if (!session.offlineGrace || !isActive(session)) return;
  const seen = offlineGraceNotified.get(session.instanceId);
  if (offlineGraceNotified.has(session.instanceId) && seen === session.startedAt) return;
  offlineGraceNotified.set(session.instanceId, session.startedAt);
  toast.info(i18n.t("capsule.offlineGraceToast"));
}

export function rememberCopy(jobId: string, instanceId: string): void {
  copyTargets.set(jobId, instanceId);
}

/** 导出、复制、版本切换/升级、整合包更新任务结束：刷新列表与内容，复制/克隆升级附带「去看看」 */
function onInstanceJob(payload: JobSnapshot, store: typeof useGameStore): void {
  const isExport = payload.key.startsWith("instance-export:");
  const isCopy = payload.key.startsWith("instance-copy:");
  const isUpgrade = payload.key.startsWith("instance-upgrade:");
  const isPackUpdate = payload.key.startsWith("modpack-update:");
  if (!isExport && !isCopy && !isUpgrade && !isPackUpdate) return;
  if (payload.state === "failed") {
    toast.error(
      i18n.t(
        isExport
          ? "export.failed"
          : isUpgrade
            ? "upgrade.failed"
            : isPackUpdate
              ? "packUpdate.failed"
              : "copy.failed",
      ),
      {
        description: payload.error ?? undefined,
      },
    );
    return;
  }
  if (payload.state !== "succeeded") return;
  if (isExport) {
    toast.success(i18n.t("export.done"), {
      description: payload.title,
      action: {
        label: i18n.t("export.reveal"),
        onClick: () =>
          void commands
            .instancesRevealExport(payload.id)
            .then(unwrap)
            .catch((error: unknown) => reportError(error, "打开导出的整合包所在文件夹")),
      },
    });
    return;
  }
  if (isPackUpdate) {
    void store.getState().refreshInstances();
    void store.getState().refreshRecentWorlds();
    store.getState().bumpContent();
    toast.success(i18n.t("packUpdate.done"), {
      description: payload.progress.message || payload.title,
    });
    return;
  }
  const target = (isUpgrade ? payload.instanceId : null) ?? copyTargets.get(payload.id);
  copyTargets.delete(payload.id);
  void store.getState().refreshInstances();
  void store.getState().refreshRecentWorlds();
  if (isUpgrade) store.getState().bumpContent();
  const detail = isUpgrade && payload.progress.message ? payload.progress.message : payload.title;
  const isCloneUpgrade =
    isUpgrade && target && target !== payload.key.slice("instance-upgrade:".length);
  const openTarget = isUpgrade ? (isCloneUpgrade ? target : null) : target;
  toast.success(i18n.t(isUpgrade ? "upgrade.done" : "copy.done"), {
    description: detail,
    action: openTarget
      ? {
          label: i18n.t("copy.open"),
          // 不从这里引用路由（会循环引用），哈希路由改地址就会跳过去
          onClick: () => {
            window.location.hash = `#/instances/${encodeURIComponent(openTarget)}`;
          },
        }
      : undefined,
  });
}

/**
 * 双击桌面快捷方式：直接启动；启动器窗口最小化着，要玩家处理的时候（内存不够、启动出错、
 * 准备失败、游戏崩溃）才把窗口拉出来。
 */
async function playFromShortcut(request: PlayRequest) {
  const store = useGameStore;
  const { instanceId } = request;
  if (!store.getState().instances.some((i) => i.id === instanceId)) {
    void commands.windowShow();
    toast.error(i18n.t("shortcut.missing"), { description: i18n.t("shortcut.missingHint") });
    return;
  }
  if (isActive(store.getState().sessions[instanceId])) {
    // 已经在玩了：把游戏留着，启动器拉出来让玩家看一眼
    void commands.windowShow();
    return;
  }
  const started = await store.getState().launch(instanceId, request.world ?? undefined);
  if (!started) {
    void commands.windowShow();
    return;
  }
  const stop = store.subscribe((state, before) => {
    const failed = Object.values(state.jobs).some(
      (j) =>
        j.key === `launch:${instanceId}` &&
        j.state === "failed" &&
        before.jobs[j.id]?.state === "running",
    );
    const kind = state.sessions[instanceId]?.state.kind;
    const crashed = kind === "crashed" && before.sessions[instanceId]?.state.kind !== "crashed";
    if (failed || crashed || state.memoryShort || state.preflightAsk) {
      void commands.windowShow();
      stop();
    } else if (kind === "inWorld" || kind === "mainMenu" || kind === "exited") {
      stop();
    }
  });
}

/** 任务栏图标上的进度：准备时按进度走，游戏窗口出来前一直转，其余不显示 */
function followTaskbarProgress() {
  let last: number | null | undefined;
  return useGameStore.subscribe((state, prev) => {
    if (state.jobs === prev.jobs && state.sessions === prev.sessions) return;
    const job = Object.values(state.jobs).find(
      (j) => j.key.startsWith("launch:") && j.state === "running",
    );
    let value: number | null = null;
    if (job) {
      const { done, total } = job.progress;
      value = total ? Math.round(((done ?? 0) / total) * 50) / 50 : -1;
    } else if (
      Object.values(state.sessions).some(
        (s) => s.state.kind === "starting" || s.state.kind === "loading",
      )
    ) {
      value = -1;
    }
    if (value === last) return;
    last = value;
    void commands.windowProgress(value);
  });
}

/** 窗口回到前台时和后端对账的最短间隔 */
export const RECONCILE_INTERVAL_MS = 5_000;
let lastReconcileAt = Number.NEGATIVE_INFINITY;

/** 以后端为准合并：同一个 ID 用后端的，后端没有的保留；返回合并结果和变了几条 */
function mergeFromBackend<T>(
  current: Record<string, T>,
  fresh: T[],
  key: (item: T) => string,
): { next: Record<string, T>; changed: number } {
  const next = { ...current };
  let changed = 0;
  for (const item of fresh) {
    const id = key(item);
    if (JSON.stringify(current[id]) !== JSON.stringify(item)) changed++;
    next[id] = item;
  }
  return { next, changed };
}

/**
 * 窗口回到前台：重新读任务、游戏会话和设置，补上睡眠唤醒、界面卡顿时漏掉的事件。
 * 5 秒内最多一次；不刷新实例列表（要读每个实例的目录，实例变化由 instancesChanged 管）。
 */
export async function reconcileOnFocus(now = Date.now()): Promise<void> {
  if (now - lastReconcileAt < RECONCILE_INTERVAL_MS) return;
  lastReconcileAt = now;
  const store = useGameStore;
  const [jobs, sessions, settings] = await Promise.allSettled([
    commands.jobsList(),
    commands.launchSessions(),
    useAppStore.getState().refreshSettings(),
  ]);
  let jobChanges = 0;
  let sessionChanges = 0;
  if (jobs.status === "fulfilled") {
    const merged = mergeFromBackend(store.getState().jobs, jobs.value, (j) => j.id);
    jobChanges = merged.changed;
    if (jobChanges > 0) store.setState({ jobs: pruneFinishedJobs(merged.next) });
  } else {
    logError(jobs.reason, "回到前台时读取任务列表");
  }
  if (sessions.status === "fulfilled") {
    const merged = mergeFromBackend(store.getState().sessions, sessions.value, (s) => s.instanceId);
    sessionChanges = merged.changed;
    if (sessionChanges > 0) store.setState({ sessions: merged.next });
    for (const session of sessions.value) maybeNotifyOfflineGrace(session);
  } else {
    logError(sessions.reason, "回到前台时读取游戏会话");
  }
  if (settings.status === "rejected") logError(settings.reason, "回到前台时读取设置");
  commands
    .appLog(
      "info",
      `窗口回到前台，和后端对账：任务 ${jobChanges} 条、会话 ${sessionChanges} 条有变化`,
    )
    .catch((error: unknown) => console.error("写入启动器日志失败", error));
}

/** 测试用：清掉对账节流的计时与离线宽限提示去重状态 */
export function resetReconcileForTest() {
  lastReconcileAt = Number.NEGATIVE_INFINITY;
  offlineGraceNotified.clear();
}

/** 订阅后端事件并读取初始状态。返回取消订阅的函数。 */
export async function initGameEvents(): Promise<() => void> {
  const store = useGameStore;
  // 先读取首页的数据，进度、日志、补件和拖放监听同时建立。
  const instancesReady = store.getState().refreshInstances();
  void store.getState().refreshRecentWorlds();
  const unlisten = await listenEach("游戏", {
    jobUpdated: () =>
      events.jobUpdated.listen(({ payload }) => {
        const previous = store.getState().jobs[payload.id];
        store.setState((s) => ({
          jobs: pruneFinishedJobs({ ...s.jobs, [payload.id]: payload }),
        }));
        // 拖进窗口装的文件：装完说一声，能直接开始游戏
        if (payload.key.startsWith("drop:") && previous?.state === "running") {
          const instanceId = payload.key.slice("drop:".length, payload.key.lastIndexOf(":"));
          const watching = store.getState().tasksOpen;
          if (payload.state === "succeeded") {
            store.getState().bumpContent();
            void store.getState().refreshRecentWorlds();
            if (!watching)
              toast.success(i18n.t("drop.done"), {
                description: payload.title,
                action: {
                  label: i18n.t("drop.play"),
                  onClick: () => void store.getState().launch(instanceId),
                },
              });
          } else if (payload.state === "failed" && !watching) {
            toast.error(i18n.t("drop.failed"), { description: payload.error ?? undefined });
          }
        }
        if (
          previous?.state !== payload.state &&
          (payload.state === "succeeded" || payload.state === "failed")
        ) {
          onInstanceJob(payload, store);
        }
        const justFinished = previous?.state === "running" && payload.state === "succeeded";
        if (!justFinished) return;
        if (!payload.key.startsWith("launch:")) playLumiSound("complete");
        if (
          payload.key.startsWith("instance-create:") ||
          payload.key.startsWith("modpack-import:")
        ) {
          void store.getState().refreshInstances();
          void store.getState().refreshRecentWorlds();
        }
        if (payload.key.startsWith("content:")) store.getState().bumpContent();
        // 世界备份、恢复做完：备份列表要刷新；恢复后世界的天数、封面也变了
        if (payload.key.startsWith("backup:")) {
          store.getState().bumpBackups();
          void store.getState().refreshRecentWorlds();
        }
      }),
    backupAsk: () =>
      events.backupAsk.listen(({ payload }) => {
        store.setState({ backupAsk: payload });
      }),
    // 后台重新扫了挂上的别家目录，实例有变化
    instancesChanged: () =>
      events.instancesChanged.listen(() => {
        void store.getState().refreshInstances();
        void store.getState().refreshRecentWorlds();
      }),
    shortcutPlay: () =>
      events.shortcutPlay.listen(({ payload }) => {
        void instancesReady.then(() => playFromShortcut(payload));
      }),
    deepLinkReceived: () =>
      events.deepLinkReceived.listen(({ payload }) => {
        useAppStore.getState().setDeepLink(payload);
      }),
    sessionUpdated: () =>
      events.sessionUpdated.listen(({ payload }) => {
        store.setState((s) => ({ sessions: { ...s.sessions, [payload.instanceId]: payload } }));
        maybeNotifyOfflineGrace(payload);
        // 启动后「上次游玩」变了，首页顺序要更新
        if (payload.state.kind === "starting") void store.getState().refreshInstances();
        // 游戏退出后天数、游玩时长、截图都会变
        if (payload.state.kind === "exited" || payload.state.kind === "crashed") {
          void store.getState().refreshRecentWorlds();
        }
      }),
    launchAuthBlocked: () =>
      events.launchAuthBlocked.listen(({ payload }) => {
        const { instanceId, world, serverAddress, memoryMb, linkPlay } = payload;
        const retry = () =>
          linkPlay
            ? void store.getState().launchLink(instanceId, { memoryMb: memoryMb ?? undefined })
            : void store
                .getState()
                .launch(instanceId, world ?? undefined, serverAddress ?? undefined, {
                  memoryMb: memoryMb ?? undefined,
                });
        if (!showLaunchAuthIssue(payload, retry)) toast.error(getBackendErrorMessage(payload));
      }),
    launchRecordSaved: () =>
      events.launchRecordSaved.listen(({ payload }) => {
        store.setState((s) => ({
          recordsVersion: {
            ...s.recordsVersion,
            [payload.instanceId]: (s.recordsVersion[payload.instanceId] ?? 0) + 1,
          },
        }));
      }),
    gameLogBatch: () =>
      events.gameLogBatch.listen(({ payload }) => {
        store.setState((s) => {
          const limit =
            s.logInstance === payload.instanceId ? MAX_LOG_LINES : MAX_BACKGROUND_LOG_LINES;
          const incoming = tagLogLines(payload.lines);
          const existing = s.logs[payload.instanceId] ?? [];
          const merged =
            existing.length + incoming.length <= limit
              ? [...existing, ...incoming]
              : [...existing, ...incoming].slice(-limit);
          return { logs: { ...s.logs, [payload.instanceId]: merged } };
        });
      }),
  });

  // 读不到现有任务和会话时只记日志：监听已经订上了，取消函数照样要交出去
  try {
    const [jobs, sessions, pendingDeepLink] = await Promise.all([
      commands.jobsList(),
      commands.launchSessions(),
      commands.deepLinkTake().catch(() => null),
    ]);
    if (pendingDeepLink) {
      useAppStore.getState().setDeepLink(pendingDeepLink);
    }
    store.setState((current) => ({
      jobs: { ...Object.fromEntries(jobs.map((j) => [j.id, j])), ...current.jobs },
      sessions: {
        ...Object.fromEntries(sessions.map((s) => [s.instanceId, s])),
        ...current.sessions,
      },
    }));
  } catch (error) {
    logError(error, "读取现有任务和游戏会话");
  }
  // 刚读过：这一刻算作对过一次账，紧接着的回到前台不再重复读
  lastReconcileAt = Date.now();
  const stopProgress = followTaskbarProgress();
  // 桌面快捷方式只需要实例和会话，不等待存档、截图或补件列表。
  void commands
    .shortcutTake()
    .then(async (request) => {
      if (!request) return;
      await instancesReady;
      await playFromShortcut(request);
    })
    .catch((error: unknown) => logError(error, "读取快捷方式的启动参数"));

  const [stopClaims, stopDrops, stopAccounts] = await Promise.all([
    initClaimEvents(),
    initDropEvents(),
    initAccountEvents(),
  ]);

  return () => {
    unlisten();
    stopProgress();
    stopClaims();
    stopDrops();
    stopAccounts();
  };
}
