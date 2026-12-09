// 实例、游戏会话、后台任务的状态。后端事件在 initGameEvents 里统一订阅，组件只读这里。

import { toast } from "sonner";
import { create } from "zustand";
import { CommandError, unwrap } from "@/lib/api";
import { getBackendErrorMessage } from "@/lib/backendErrors";
import {
  type AppError,
  type BackupAsk,
  commands,
  type InstanceSummary,
  type JobSnapshot,
  type LogLine,
  type MemoryCheck,
  type PreflightReport,
  type RecentServer,
  type RecentWorld,
  type SessionSnapshot,
} from "@/lib/bindings";
import i18n from "@/lib/i18n";
import { logError, reportError } from "@/lib/report";
import { microsoftLoginReasons, useAccountStore } from "./accounts";
import { useLinkStore } from "./link";

/** 前端日志保留上限：打开日志查看时保留 5000 行，后台静默实例只保留最近 500 行省内存 */
export const MAX_LOG_LINES = 5000;
export const MAX_BACKGROUND_LOG_LINES = 500;
/** 已结束的任务在前端 Store 最多保留最近 20 条（完整记录在后端下载历史） */
const MAX_FINISHED_JOBS = 20;
let recentWorldsRequest = 0;
let nextLogSeq = 1;

export function tagLogLines(lines: LogLine[]): Array<LogLine & { _seq: number }> {
  return lines.map((line) => ({ ...line, _seq: nextLogSeq++ }));
}

export function pruneFinishedJobs(jobs: Record<string, JobSnapshot>): Record<string, JobSnapshot> {
  const finished = Object.values(jobs).filter((j) => j.state !== "running" && j.state !== "paused");
  if (finished.length <= MAX_FINISHED_JOBS) return jobs;
  finished.sort((a, b) => (b.finishedAt ?? b.startedAt ?? 0) - (a.finishedAt ?? a.startedAt ?? 0));
  const dropIds = new Set(finished.slice(MAX_FINISHED_JOBS).map((j) => j.id));
  const next: Record<string, JobSnapshot> = {};
  for (const [id, job] of Object.entries(jobs)) {
    if (!dropIds.has(id)) next[id] = job;
  }
  return next;
}

/** 即时拒绝和后台联网核验失败共用同一个登录或重试入口。 */
export function showLaunchAuthIssue(
  { code, message }: Pick<AppError, "code" | "message">,
  retry: () => void,
): boolean {
  if (microsoftLoginReasons.has(code)) {
    useAccountStore.getState().setAddOpen(true, code, retry);
    return true;
  }

  let explanation = getBackendErrorMessage({ code, message });
  switch (code) {
    case "auth.expired":
    case "auth.verify_failed":
      explanation = i18n.t("account.microsoft.verifyFailed");
      break;
    case "auth.timeout":
      explanation = i18n.t("account.microsoft.verifyTimeout");
      break;
    case "auth.authorization_changed":
      explanation = getBackendErrorMessage({ code: "auth.account_changed", message });
      break;
    case "auth.account_changed":
      break;
    default:
      return false;
  }
  toast.error(explanation, {
    action: { label: i18n.t("account.microsoft.retry"), onClick: retry },
  });
  return true;
}

/** 启动前检查发现空闲内存不够，等用户选怎么办 */
export interface MemoryShort {
  instanceId: string;
  world?: string;
  server?: string;
  linkPlay?: boolean;
  check: MemoryCheck;
}

/** 启动前本地预检发现必崩风险，等用户选怎么办 */
const PREFLIGHT_MUTED_KEY = "mcl.preflightMuted";

function readMutedPreflight(): Record<string, true> {
  try {
    const raw =
      typeof localStorage !== "undefined" ? localStorage.getItem(PREFLIGHT_MUTED_KEY) : null;
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return {};
    const out: Record<string, true> = {};
    for (const id of parsed) {
      if (typeof id === "string" && id.length > 0) out[id] = true;
    }
    return out;
  } catch {
    return {};
  }
}

function writeMutedPreflight(muted: Record<string, true>): void {
  try {
    if (typeof localStorage === "undefined") return;
    const ids = Object.keys(muted);
    if (ids.length === 0) localStorage.removeItem(PREFLIGHT_MUTED_KEY);
    else localStorage.setItem(PREFLIGHT_MUTED_KEY, JSON.stringify(ids));
  } catch {
    // 忽略存储配额等异常
  }
}

export interface PreflightAsk {
  instanceId: string;
  world?: string;
  server?: string;
  linkPlay?: boolean;
  report: PreflightReport;
}

export interface LaunchOptions {
  /** 这次给多少内存（MB），用户在「内存不够」的提示里选了少给一点时传 */
  memoryMb?: number;
  /** 不做启动前检查（用户在提示里已经选了「照样启动」） */
  skipCheck?: boolean;
  /** 不做启动前模组/Java 预检（用户在预检提示里已经选了「仍然启动」） */
  skipPreflight?: boolean;
  /** 是否走联机访客安全启动出口（`link_play`） */
  linkPlay?: boolean;
}

interface GameStore {
  instances: InstanceSummary[];
  instancesLoaded: boolean;
  sessions: Record<string, SessionSnapshot>;
  /** 正在做启动请求与内存检查的实例。 */
  pendingLaunches: Record<string, boolean>;
  jobs: Record<string, JobSnapshot>;
  logs: Record<string, LogLine[]>;
  /** 日志窗口当前看的实例；null 表示关着 */
  logInstance: string | null;
  /** 每次内容变化（安装、启用）加一，内容页据此刷新 */
  contentVersion: number;
  /** 每个实例的启动记录写完一次就加一，「日志」页签据此刷新列表 */
  recordsVersion: Record<string, number>;
  /** 每个实例最近玩的世界（首页换世界、实例封面用）；还没读完为 null */
  recentWorlds: RecentWorld[] | null;
  /** 各实例的多人服务器（首页直达、换世界/服务器用）；还没读完为 null */
  recentServers: RecentServer[] | null;
  /** 世界备份变了（备份、恢复、删除）就加一，备份列表和世界页签据此刷新 */
  backupsVersion: number;
  bumpBackups: () => void;
  /** 大世界第一次自动备份前问用户；没有为 null */
  backupAsk: BackupAsk | null;
  dismissBackupAsk: () => void;
  refreshRecentWorlds: () => Promise<void>;

  refreshInstances: () => Promise<void>;
  /**
   * 启动实例；给了 `world` 直接进这个存档，给了 `server` 直接进这个服务器（1.20 起）。
   * 先看一眼空闲内存（几毫秒）：够就直接启动，不够就把 `memoryShort` 填上，弹窗问用户怎么办。
   * 真的开始启动了返回 `true`（内存不够在等用户选、启动出错都是 `false`）
   */
  launch: (
    instanceId: string,
    world?: string,
    server?: string,
    options?: LaunchOptions,
  ) => Promise<boolean>;
  /** 联机访客一键进房启动：复用预检与内存弹窗并在后端绑定本地代理与关闭启动记录。 */
  launchLink: (instanceId: string, options?: LaunchOptions) => Promise<boolean>;
  /** 置顶 / 取消置顶 */
  setPinned: (instanceId: string, pinned: boolean) => Promise<void>;
  /** 挪到分组；`null` 是不分组 */
  setGroup: (instanceId: string, group: string | null) => Promise<void>;
  /** 分组改名；`to` 为 `null` 是解散分组 */
  renameGroup: (from: string, to: string | null) => Promise<void>;
  /** 正在选分组的实例（「移到分组」弹窗）；没有为 null */
  groupAsk: string | null;
  askGroup: (instanceId: string | null) => void;
  /** 在桌面上建快捷方式（给了 `world` 双击直接进这个世界） */
  createShortcut: (instanceId: string, world?: string) => Promise<void>;
  /** 空闲内存不够、等用户选怎么办；没有为 null */
  memoryShort: MemoryShort | null;
  dismissMemoryShort: () => void;
  /** 启动前预检发现问题、等用户选怎么办；没有为 null */
  preflightAsk: PreflightAsk | null;
  dismissPreflight: () => void;
  /** 已按实例关闭启动前预检提示的实例 ID 集合 */
  preflightMuted: Record<string, true>;
  /** 对指定实例永久关闭启动前预检提示（不影响其他实例，真正启动报错仍照常展示） */
  mutePreflight: (instanceId: string) => void;
  /** 重新开启指定实例的启动前预检提示 */
  unmutePreflight: (instanceId: string) => void;
  stop: (instanceId: string) => Promise<void>;
  /**
   * 点了「结束」：还在准备（下载、补文件）就直接取消；游戏进程已经起来了，
   * 先把 `stopAsk` 填上弹窗问一句（强行结束没保存的进度会丢）
   */
  requestStop: (instanceId: string) => void;
  /** 等用户确认要不要强行结束的实例；没有为 null */
  stopAsk: string | null;
  dismissStopAsk: () => void;
  openLog: (instanceId: string | null) => Promise<void>;
  /** 读这个实例的日志（不打开日志窗口；实例页的「日志」页签用） */
  loadLog: (instanceId: string) => Promise<void>;
  cancelJob: (jobId: string) => Promise<void>;
  pauseJob: (jobId: string) => Promise<void>;
  resumeJob: (jobId: string) => Promise<void>;
  /** 仅重试失败的文件条目，成功返回 true */
  retryFailedJob: (jobId: string) => Promise<boolean>;
  bumpContent: () => void;
  /** 任务中心（标题栏右上角）开着吗 */
  tasksOpen: boolean;
  /** 是哪个任务让任务中心自动打开的：它结束几秒后自动收起；自己点开的是 null，不自动收 */
  tasksAutoJob: string | null;
  setTasksOpen: (open: boolean) => void;
  /** 从任务中心收掉一条结束了的任务（只在界面上，后端不受影响） */
  dismissJob: (jobId: string) => void;
  /** 开始一个用户刚点的后台任务（拖进来的文件开始装）：自动打开任务中心看进度 */
  showTasksFor: (jobId: string) => void;
  /** 下载历史弹窗开着吗 */
  historyOpen: boolean;
  setHistoryOpen: (open: boolean) => void;
  /** 重试一个失败或取消的任务：新任务接替旧的那条；成功返回 true */
  retryJob: (jobId: string) => Promise<boolean>;
}

export const useGameStore = create<GameStore>((set, get) => ({
  instances: [],
  instancesLoaded: false,
  sessions: {},
  pendingLaunches: {},
  jobs: {},
  logs: {},
  logInstance: null,
  contentVersion: 0,
  recordsVersion: {},
  recentWorlds: null,
  recentServers: null,
  backupsVersion: 0,
  backupAsk: null,
  tasksOpen: false,
  tasksAutoJob: null,
  historyOpen: false,
  memoryShort: null,
  preflightAsk: null,
  preflightMuted: readMutedPreflight(),
  stopAsk: null,
  groupAsk: null,

  askGroup(instanceId) {
    set({ groupAsk: instanceId });
  },

  async setPinned(instanceId, pinned) {
    try {
      unwrap(await commands.instancesSetPinned(instanceId, pinned));
      await useGameStore.getState().refreshInstances();
    } catch (error) {
      reportError(error, pinned ? "置顶实例" : "取消置顶");
    }
  },

  async setGroup(instanceId, group) {
    try {
      unwrap(await commands.instancesSetGroup(instanceId, group));
      await useGameStore.getState().refreshInstances();
    } catch (error) {
      reportError(error, "移到分组");
    }
  },

  async renameGroup(from, to) {
    try {
      await commands.instancesRenameGroup(from, to);
      await useGameStore.getState().refreshInstances();
    } catch (error) {
      reportError(error, to ? "分组改名" : "解散分组");
    }
  },

  async createShortcut(instanceId, world) {
    try {
      const name = unwrap(await commands.shortcutCreate(instanceId, world ?? null));
      toast.success(i18n.t("shortcut.created", { name }), {
        description: i18n.t(world ? "shortcut.createdWorld" : "shortcut.createdInstance"),
      });
    } catch (error) {
      reportError(error, "创建桌面快捷方式");
    }
  },

  dismissMemoryShort() {
    set({ memoryShort: null });
  },

  dismissPreflight() {
    set({ preflightAsk: null });
  },

  mutePreflight(instanceId) {
    set((s) => {
      if (s.preflightMuted[instanceId]) return s;
      const next = { ...s.preflightMuted, [instanceId]: true as const };
      writeMutedPreflight(next);
      return { preflightMuted: next };
    });
  },

  unmutePreflight(instanceId) {
    set((s) => {
      if (!s.preflightMuted[instanceId]) return s;
      const { [instanceId]: _, ...rest } = s.preflightMuted;
      writeMutedPreflight(rest);
      return { preflightMuted: rest };
    });
  },

  bumpBackups() {
    set((s) => ({ backupsVersion: s.backupsVersion + 1 }));
  },

  dismissBackupAsk() {
    set({ backupAsk: null });
  },

  setTasksOpen(open) {
    set({ tasksOpen: open, tasksAutoJob: null });
  },

  showTasksFor(jobId) {
    set({ tasksOpen: true, tasksAutoJob: jobId });
  },

  setHistoryOpen(open) {
    // 从下载面板点「查看下载历史」：面板收起，弹窗打开
    set(
      open ? { historyOpen: true, tasksOpen: false, tasksAutoJob: null } : { historyOpen: false },
    );
  },

  async retryJob(jobId) {
    try {
      unwrap(await commands.jobsRetry(jobId));
      set((s) => {
        const { [jobId]: _, ...jobs } = s.jobs;
        return { jobs };
      });
      return true;
    } catch (error) {
      reportError(error, "重试任务");
      return false;
    }
  },

  async pauseJob(jobId) {
    try {
      await commands.jobsPause(jobId);
    } catch (error) {
      reportError(error, "暂停任务");
    }
  },

  async resumeJob(jobId) {
    try {
      await commands.jobsResume(jobId);
    } catch (error) {
      reportError(error, "恢复任务");
    }
  },

  async retryFailedJob(jobId) {
    try {
      unwrap(await commands.jobsRetryFailed(jobId));
      set((s) => {
        const { [jobId]: _, ...jobs } = s.jobs;
        return { jobs };
      });
      return true;
    } catch (error) {
      reportError(error, "重试失败项");
      return false;
    }
  },

  dismissJob(jobId) {
    set((s) => {
      const { [jobId]: _, ...jobs } = s.jobs;
      return { jobs };
    });
  },

  async refreshRecentWorlds() {
    const request = ++recentWorldsRequest;
    const [worldsResult, serversResult] = await Promise.allSettled([
      commands.worldsRecent().then(unwrap),
      commands.worldsRecentServers().then(unwrap),
    ]);
    // 较慢的启动扫描不能覆盖接入目录后已经得到的世界列表。
    if (request !== recentWorldsRequest) return;
    if (worldsResult.status === "fulfilled") {
      set({ recentWorlds: worldsResult.value });
    } else {
      // 读不到存档时首页退回普通卡片，不弹提示
      logError(worldsResult.reason, "读取最近的世界");
      set((s) => ({ recentWorlds: s.recentWorlds ?? [] }));
    }
    if (serversResult.status === "fulfilled") {
      set({ recentServers: serversResult.value });
    } else {
      logError(serversResult.reason, "读取最近的服务器");
      set((s) => ({ recentServers: s.recentServers ?? [] }));
    }
  },

  async refreshInstances() {
    try {
      const instances = await commands.instancesList();
      const existingIds = new Set(instances.map((i) => i.id));
      const currentMuted = get().preflightMuted;
      const mutedIds = Object.keys(currentMuted);
      if (mutedIds.some((id) => !existingIds.has(id))) {
        const cleaned: Record<string, true> = {};
        for (const id of mutedIds) {
          if (existingIds.has(id)) cleaned[id] = true;
        }
        writeMutedPreflight(cleaned);
        set({ instances, instancesLoaded: true, preflightMuted: cleaned });
      } else {
        set({ instances, instancesLoaded: true });
      }
    } catch (error) {
      set({ instancesLoaded: true });
      reportError(error, "读取实例列表");
    }
  },

  launchLink(instanceId, options = {}) {
    return get().launch(instanceId, undefined, undefined, { ...options, linkPlay: true });
  },

  async launch(instanceId, world, server, options = {}) {
    if (get().pendingLaunches[instanceId] === true) return false;
    set((s) => ({ pendingLaunches: { ...s.pendingLaunches, [instanceId]: true } }));
    try {
      const preflightMuted = get().preflightMuted[instanceId] === true;
      if (!options.skipPreflight && !options.skipCheck && !preflightMuted) {
        try {
          const report = unwrap(await commands.launchPreflight(instanceId));
          if (report.issues.length > 0) {
            set({
              preflightAsk: { instanceId, world, server, linkPlay: options.linkPlay, report },
            });
            return false;
          }
        } catch (error) {
          // 预检出错不拦着：照常启动
          logError(error, "启动前预检");
        }
      }
      if (!options.skipCheck && options.memoryMb === undefined) {
        try {
          const check = unwrap(await commands.memoryCheck(instanceId));
          if (check && !check.enough) {
            set({
              memoryShort: { instanceId, world, server, linkPlay: options.linkPlay, check },
            });
            return false;
          }
        } catch (error) {
          // 查不出来不拦着：照常启动
          logError(error, "启动前检查内存");
        }
      }
      // 新的一次启动：清空这个实例上次的日志
      set((s) => ({
        logs: { ...s.logs, [instanceId]: [] },
        memoryShort: null,
        preflightAsk: null,
      }));
      try {
        if (options.linkPlay) {
          unwrap(await commands.linkPlay(instanceId, options.memoryMb ?? null));
        } else {
          unwrap(
            await commands.launchStart(
              instanceId,
              world ?? null,
              world ? null : (server ?? null),
              options.memoryMb ?? null,
            ),
          );
        }
        return true;
      } catch (error) {
        if (
          error instanceof CommandError &&
          showLaunchAuthIssue(error, () => void get().launch(instanceId, world, server, options))
        ) {
          return false;
        }
        if (options.linkPlay && error instanceof CommandError && error.code.startsWith("link.")) {
          logError(error, "联机启动游戏");
          void useLinkStore
            .getState()
            .refresh()
            .catch((refreshErr: unknown) => logError(refreshErr, "刷新联机状态"));
          toast.error(getBackendErrorMessage(error));
          return false;
        }
        reportError(error, "启动游戏");
        return false;
      }
    } finally {
      set((s) => {
        const { [instanceId]: _, ...remaining } = s.pendingLaunches;
        return { pendingLaunches: remaining };
      });
    }
  },

  async stop(instanceId) {
    try {
      await commands.launchStop(instanceId);
    } catch (error) {
      reportError(error, "结束游戏");
    }
  },

  requestStop(instanceId) {
    const { jobs, stop } = useGameStore.getState();
    const preparing = Object.values(jobs).some(
      (j) => j.key === `launch:${instanceId}` && j.state === "running",
    );
    if (preparing) void stop(instanceId);
    else set({ stopAsk: instanceId });
  },

  dismissStopAsk() {
    set({ stopAsk: null });
  },

  async openLog(instanceId) {
    set({ logInstance: instanceId });
    if (instanceId) await useGameStore.getState().loadLog(instanceId);
  },

  async loadLog(instanceId) {
    try {
      const lines = await commands.launchLog(instanceId);
      set((s) => ({ logs: { ...s.logs, [instanceId]: lines } }));
    } catch (error) {
      reportError(error, "读取游戏日志");
    }
  },

  async cancelJob(jobId) {
    try {
      await commands.jobsCancel(jobId);
    } catch (error) {
      reportError(error, "取消任务");
    }
  },

  bumpContent() {
    set((s) => ({ contentVersion: s.contentVersion + 1 }));
  },
}));

export { initGameEvents, isActive, reconcileOnFocus, rememberCopy } from "./gameEvents";
