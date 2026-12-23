import { create } from "zustand";
import { unwrap } from "@/lib/api";
import {
  type AppInfo,
  commands,
  type DeepLinkTarget,
  events,
  type GameDirInfo,
  type ImageFit,
  type ImageKind,
  type Settings,
  type SettingsSnapshot,
} from "@/lib/bindings";
import { cachedLowEnd, type EffectsLevel, resolveEffects } from "@/lib/effects";
import { reportError } from "@/lib/report";

/** 首页铺满整窗的封面（首页设置，外壳画在最底下） */
export interface Backdrop {
  url: string;
  /** 截图、自动封面、自己选的图、还是只有世界自带的 64×64 小图标（小图标平滑放大当一片柔和的颜色） */
  kind: ImageKind | null;
  /** 自己选的图可能是「完整显示」（立绘靠右） */
  fit: ImageFit;
  /** 是否为动态视频封面（`.mp4` / `.webm`） */
  isVideo?: boolean;
}

/** 设置弹窗的分类 */
export type SettingsSection =
  | "appearance"
  | "language"
  | "game"
  | "sync"
  | "java"
  | "worlds"
  | "download"
  | "link"
  | "about";

interface AppStore {
  info: AppInfo | null;
  settings: Settings | null;
  gameDir: GameDirInfo | null;
  /** 这台电脑是不是低配（「画面效果：自动」时用）；还没检测过为 null */
  lowEnd: boolean | null;
  /** 设置弹窗：开着时是哪一类，关着为 null */
  settingsSection: SettingsSection | null;
  /** 设置搜索或诊断跳转时自动展开/滚动的高亮目标 ID */
  settingsFocusId: string | null;
  /** 命令面板（Ctrl + K）开着吗 */
  paletteOpen: boolean;
  /** 当前页面自己报的名字（项目详情页读到名字后填，标题栏「现在在哪」的最后一级用） */
  pageTitle: string | null;
  setPageTitle: (title: string | null) => void;
  /** 收到经后端校验的安全深链预览请求 */
  deepLink: DeepLinkTarget | null;
  setDeepLink: (target: DeepLinkTarget | null) => void;
  /** 本地 7 日游玩周报弹窗开关 */
  weeklyReportOpen: boolean;
  setWeeklyReportOpen: (open: boolean) => void;
  /** 「本次更新内容」弹窗开关 */
  whatsNewOpen: boolean;
  setWhatsNewOpen: (open: boolean) => void;
  /** 首页的世界封面；不在首页或者这个世界没有图时为 null */
  backdrop: Backdrop | null;
  setBackdrop: (backdrop: Backdrop | null) => void;
  /** 弹出系统窗口换游戏目录；换成功返回 true */
  chooseGameDir: () => Promise<boolean>;
  /** 显示窗口前读取界面设置，并订阅后端的设置变化。 */
  boot: () => Promise<void>;
  /** 首帧后读取设置页和硬件判断所需的信息。 */
  loadAppDetails: () => Promise<void>;
  /** 重新向后端要一次设置（后端自己改了设置之后） */
  refreshSettings: () => Promise<void>;
  /**
   * 改设置：在手里最新的那份上改，只把改了的那几项交给后端（游戏目录这类有专门按钮的不在这里改）。
   * 界面立刻变，多次修改依次提交；保存失败只退回失败的那一项。
   */
  updateSettings: (change: (current: Settings) => Settings) => Promise<void>;
  setLowEnd: (lowEnd: boolean) => void;
  openSettings: (section?: SettingsSection, focusId?: string | null) => void;
  clearSettingsFocus: () => void;
  closeSettings: () => void;
  setPaletteOpen: (open: boolean) => void;
}

/** 设置补丁：设置 JSON 的一部分，只含改了的那几项 */
type SettingsPatch = Record<string, unknown>;

const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** `next` 比 `prev` 改了哪几项：对象逐层比，别的值（含数组）不一样就整个换。没改返回 null */
export function settingsDiff(prev: unknown, next: unknown): SettingsPatch | null {
  if (!isPlainObject(prev) || !isPlainObject(next)) return null;
  const patch: SettingsPatch = {};
  for (const [key, value] of Object.entries(next)) {
    const before = prev[key];
    if (isPlainObject(before) && isPlainObject(value)) {
      const inner = settingsDiff(before, value);
      if (inner) patch[key] = inner;
    } else if (JSON.stringify(before) !== JSON.stringify(value)) {
      patch[key] = value;
    }
  }
  return Object.keys(patch).length > 0 ? patch : null;
}

/** 把补丁合并到设置上（和后端一样：对象逐层合并，别的值整个换掉） */
export function mergeSettingsPatch<T>(base: T, patch: SettingsPatch): T {
  if (!isPlainObject(base)) return base;
  const merged: Record<string, unknown> = { ...base };
  for (const [key, value] of Object.entries(patch)) {
    const before = merged[key];
    merged[key] =
      isPlainObject(before) && isPlainObject(value) ? mergeSettingsPatch(before, value) : value;
  }
  return merged as T;
}

/** 后端确认过的最新设置（版本号最大的那份） */
let confirmedSettings: SettingsSnapshot | null = null;
/** 已经改到界面上、后端还没回话的补丁，按提交顺序 */
let pendingPatches: SettingsPatch[] = [];
/** 补丁一个一个交 */
let settingsQueue: Promise<void> = Promise.resolve();
let stopSettingsEvents: Promise<() => void> | null = null;

/** 界面上显示的设置：后端确认的那份，再叠上还没回话的改动 */
function shownSettings(): Settings | null {
  if (!confirmedSettings) return null;
  return pendingPatches.reduce<Settings>(
    (shown, patch) => mergeSettingsPatch(shown, patch),
    confirmedSettings.settings,
  );
}

function dropPending(patch: SettingsPatch) {
  pendingPatches = pendingPatches.filter((p) => p !== patch);
}

/** 收到后端的设置（读到的、改完回的、事件推来的）：比手里旧的丢掉 */
function acceptSettings(snapshot: SettingsSnapshot) {
  if (!confirmedSettings || snapshot.revision >= confirmedSettings.revision) {
    confirmedSettings = snapshot;
  }
  useAppStore.setState({ settings: shownSettings() });
}

/** 测试用：清掉模块里记着的设置状态 */
export function resetSettingsSyncForTest() {
  confirmedSettings = null;
  pendingPatches = [];
  settingsQueue = Promise.resolve();
  stopSettingsEvents = null;
}

export const useAppStore = create<AppStore>((set, get) => ({
  info: null,
  settings: null,
  gameDir: null,
  lowEnd: cachedLowEnd(),
  settingsSection: null,
  settingsFocusId: null,
  paletteOpen: false,
  pageTitle: null,
  deepLink: null,
  weeklyReportOpen: false,
  whatsNewOpen: false,
  backdrop: null,

  setBackdrop(backdrop) {
    const current = get().backdrop;
    if (
      current?.url === backdrop?.url &&
      current?.kind === backdrop?.kind &&
      current?.fit === backdrop?.fit &&
      Boolean(current?.isVideo) === Boolean(backdrop?.isVideo)
    ) {
      return;
    }
    set({ backdrop });
  },

  async boot() {
    // 先订阅再读：读的同时后端改了也不会漏
    if (!stopSettingsEvents) {
      stopSettingsEvents = events.settingsChanged.listen(({ payload }) => acceptSettings(payload));
    }
    await stopSettingsEvents;
    acceptSettings(await commands.settingsGet());
  },

  async refreshSettings() {
    acceptSettings(await commands.settingsGet());
  },

  async loadAppDetails() {
    const [info, gameDir] = await Promise.all([commands.appInfo(), commands.gameDirInfo()]);
    set((current) => ({ info, gameDir: current.gameDir ?? gameDir }));
  },

  async chooseGameDir() {
    try {
      const chosen = unwrap(await commands.gameDirChoose());
      if (!chosen) return false;
      set({ gameDir: chosen });
      acceptSettings(await commands.settingsGet());
      return true;
    } catch (error) {
      reportError(error, "更换游戏目录");
      return false;
    }
  },

  updateSettings(change) {
    const current = get().settings;
    if (!current) return Promise.resolve();
    const patch = settingsDiff(current, change(current));
    if (!patch) return Promise.resolve();
    pendingPatches.push(patch);
    set({ settings: shownSettings() });
    const submit = async () => {
      try {
        const saved = unwrap(await commands.settingsPatch(JSON.stringify(patch)));
        dropPending(patch);
        acceptSettings(saved);
      } catch (error) {
        dropPending(patch);
        set({ settings: shownSettings() });
        reportError(error, "保存设置");
      }
    };
    settingsQueue = settingsQueue.then(submit);
    return settingsQueue;
  },

  setLowEnd(lowEnd) {
    set({ lowEnd });
  },

  openSettings(section = "appearance", focusId = null) {
    set({ settingsSection: section, settingsFocusId: focusId });
  },

  clearSettingsFocus() {
    set({ settingsFocusId: null });
  },

  closeSettings() {
    set({ settingsSection: null, settingsFocusId: null });
  },

  setPageTitle(pageTitle) {
    set({ pageTitle });
  },

  setPaletteOpen(paletteOpen) {
    set({ paletteOpen });
  },

  setDeepLink(deepLink) {
    set({ deepLink });
  },

  setWeeklyReportOpen(weeklyReportOpen) {
    set({ weeklyReportOpen });
  },

  setWhatsNewOpen(whatsNewOpen) {
    set({ whatsNewOpen });
  },
}));

/** 现在实际用的画面效果（设置里选的，或者自动判断的） */
export function useEffectsLevel(): EffectsLevel {
  const mode = useAppStore((s) => s.settings?.appearance.effects ?? "auto");
  const lowEnd = useAppStore((s) => s.lowEnd);
  return resolveEffects(mode, lowEnd ?? false);
}
