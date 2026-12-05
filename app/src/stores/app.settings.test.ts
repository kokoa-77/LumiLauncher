/// <reference types="node" />
// 问题一（游戏目录被冲回默认）的回归测试：照 s1 沙盒里复现的步骤走一遍。
// 样本是复现时存下的两份 settings.json（crates/lumi-foundation/tests/corpus/s1-dir-rollback/）。
import { readFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { unwrap } from "@/lib/api";
import { commands, events, type Settings, type SettingsSnapshot } from "@/lib/bindings";
import { resetSettingsSyncForTest, useAppStore } from "./app";

vi.mock("@/lib/bindings", () => ({
  commands: {
    appLog: vi.fn(),
    settingsGet: vi.fn(),
    settingsPatch: vi.fn(),
    gameDirChoose: vi.fn(),
  },
  events: { settingsChanged: { listen: vi.fn() } },
}));

const corpus = (name: string): Settings =>
  JSON.parse(
    readFileSync(
      new URL(
        `../../../crates/lumi-foundation/tests/corpus/s1-dir-rollback/${name}`,
        import.meta.url,
      ),
      "utf8",
    ),
  ) as Settings;

/** 换完目录那一刻的设置（目录是新的，主题还是跟随系统） */
const dirChanged = corpus("settings-1-dir-changed.json");
/** 修前的结果：改完主题，目录被冲回 null */
const buggyResult = corpus("settings-2-theme-changed.json");
const NEW_DIR = dirChanged.game.directory;

const clone = <T>(value: T): T => structuredClone(value);
const isObject = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
/** 和后端一样：对象逐层合并，别的值整个换掉 */
const merge = (base: unknown, patch: unknown): unknown => {
  if (!isObject(base) || !isObject(patch)) return patch;
  const out: Record<string, unknown> = { ...base };
  for (const [key, value] of Object.entries(patch)) out[key] = merge(out[key], value);
  return out;
};

/** 假后端：和真后端一样只有一份设置和一个版本号；游戏目录只由「换目录」命令写入；改完发 settings-changed */
let backend: SettingsSnapshot;
/** 界面交上来的每个补丁 */
let sent: Record<string, unknown>[];
let publish: (snapshot: SettingsSnapshot) => void;

function backendChange(change: (s: Settings) => Settings, notify = true) {
  backend = { revision: backend.revision + 1, settings: change(clone(backend.settings)) };
  if (notify) publish(clone(backend));
}

function acceptPatch(text: string): SettingsSnapshot {
  const patch = JSON.parse(text) as Record<string, unknown>;
  sent.push(patch);
  backendChange((s) => merge(s, patch) as Settings);
  return clone(backend);
}

beforeEach(() => {
  backend = {
    revision: 0,
    settings: clone({ ...dirChanged, game: { ...dirChanged.game, directory: null } }),
  };
  sent = [];
  publish = () => undefined;
  vi.mocked(commands.appLog).mockResolvedValue(undefined);
  vi.mocked(events.settingsChanged.listen).mockImplementation(async (callback) => {
    publish = (payload) => callback({ id: 1, event: "settings-changed", payload });
    return () => undefined;
  });
  vi.mocked(commands.settingsGet).mockImplementation(async () => clone(backend));
  vi.mocked(commands.gameDirChoose).mockImplementation(async () => {
    backendChange((s) => ({ ...s, game: { ...s.game, directory: NEW_DIR } }));
    return { status: "ok", data: { path: NEW_DIR ?? "", locked: false } };
  });
  vi.mocked(commands.settingsPatch).mockImplementation(async (text) => ({
    status: "ok",
    data: acceptPatch(text),
  }));
});

afterEach(() => {
  vi.resetAllMocks();
  resetSettingsSyncForTest();
  useAppStore.setState(useAppStore.getInitialState());
});

/** 引导第 2 步「更改」：后端换了目录（界面手里那份设置这时还是旧的） */
async function onboardingChooseDir() {
  unwrap(await commands.gameDirChoose());
}

/** 引导第 3 步外观页改一项（`onboarding/steps.tsx` 的 `LookStep`） */
async function lookStepChange(change: (current: Settings) => Settings) {
  await useAppStore.getState().updateSettings(change);
}

const dark = (s: Settings): Settings => ({ ...s, appearance: { ...s.appearance, theme: "dark" } });

describe("问题一：引导里换目录后改外观", () => {
  it("改成深色以后，游戏目录还是刚换的那个", async () => {
    await useAppStore.getState().boot();
    await onboardingChooseDir();
    await lookStepChange(dark);

    expect(backend.settings.game.directory).toBe(NEW_DIR);
    expect(backend.settings.appearance.theme).toBe("dark");
    expect(backend.settings).not.toEqual(buggyResult);
    expect(backend.settings).toEqual(dark(dirChanged));
    // 只交了改的那一项，没有带上界面手里的旧目录
    expect(sent).toEqual([{ appearance: { theme: "dark" } }]);
    expect(useAppStore.getState().settings).toEqual(dark(dirChanged));
  });

  it("换目录的消息还没到界面时改主题，目录也不会被冲掉", async () => {
    await useAppStore.getState().boot();
    backendChange((s) => ({ ...s, game: { ...s.game, directory: NEW_DIR } }), false);
    expect(useAppStore.getState().settings?.game.directory).toBeNull();

    await lookStepChange(dark);

    expect(backend.settings).toEqual(dark(dirChanged));
    expect(sent).toEqual([{ appearance: { theme: "dark" } }]);
    // 后端回的是最新那份，界面也拿到了新目录
    expect(useAppStore.getState().settings?.game.directory).toBe(NEW_DIR);
  });
});

describe("设置只有一个主人", () => {
  it("一键切换直连之后改别的，代理还是直连", async () => {
    await useAppStore.getState().boot();
    backendChange((s) => ({
      ...s,
      download: { ...s.download, proxy: { ...s.download.proxy, mode: "direct" } },
    }));
    expect(useAppStore.getState().settings?.download.proxy.mode).toBe("direct");

    await useAppStore.getState().updateSettings((s) => ({ ...s, autoCheckUpdates: false }));

    expect(backend.settings.download.proxy.mode).toBe("direct");
    expect(sent).toEqual([{ autoCheckUpdates: false }]);
  });

  it("后到的旧版本不覆盖新的", async () => {
    await useAppStore.getState().boot();
    const newer = { revision: 5, settings: dark(backend.settings) };
    const older = { revision: 4, settings: clone(backend.settings) };
    publish(newer);
    publish(older);
    expect(useAppStore.getState().settings?.appearance.theme).toBe("dark");
  });

  it("连着改两项：第一项的结果先回来时，第二项不会在界面上闪回去", async () => {
    await useAppStore.getState().boot();
    const replies: (() => void)[] = [];
    vi.mocked(commands.settingsPatch).mockImplementation(
      (text) =>
        new Promise((resolve) => {
          replies.push(() => resolve({ status: "ok", data: acceptPatch(text) }));
        }),
    );

    const first = useAppStore.getState().updateSettings(dark);
    const second = useAppStore
      .getState()
      .updateSettings((s) => ({ ...s, appearance: { ...s.appearance, reduceMotion: true } }));
    const shown = () => useAppStore.getState().settings?.appearance;
    expect(shown()).toMatchObject({ theme: "dark", reduceMotion: true });

    const answer = (i: number) => {
      const reply = replies[i];
      if (!reply) throw new Error(`第 ${i + 1} 个补丁还没交上来`);
      reply();
    };
    await vi.waitFor(() => expect(replies).toHaveLength(1));
    answer(0);
    await first;
    expect(shown()).toMatchObject({ theme: "dark", reduceMotion: true });

    await vi.waitFor(() => expect(replies).toHaveLength(2));
    answer(1);
    await second;
    expect(shown()).toMatchObject({ theme: "dark", reduceMotion: true });
    expect(sent).toEqual([
      { appearance: { theme: "dark" } },
      { appearance: { reduceMotion: true } },
    ]);
  });

  it("保存失败只退回失败的那一项", async () => {
    await useAppStore.getState().boot();
    vi.mocked(commands.settingsPatch)
      .mockResolvedValueOnce({
        status: "error",
        error: { code: "settings.save_failed", message: "保存设置失败", detail: null },
      })
      .mockImplementation(async (text) => ({ status: "ok", data: acceptPatch(text) }));

    const first = useAppStore.getState().updateSettings(dark);
    const second = useAppStore
      .getState()
      .updateSettings((s) => ({ ...s, autoCheckUpdates: false }));
    await Promise.all([first, second]);

    const shown = useAppStore.getState().settings;
    expect(shown?.appearance.theme).toBe("system");
    expect(shown?.autoCheckUpdates).toBe(false);
    expect(backend.settings.appearance.theme).toBe("system");
  });

  it("没改出差别时什么都不交", async () => {
    await useAppStore.getState().boot();
    await useAppStore.getState().updateSettings((s) => ({ ...s }));
    expect(commands.settingsPatch).not.toHaveBeenCalled();
  });
});
