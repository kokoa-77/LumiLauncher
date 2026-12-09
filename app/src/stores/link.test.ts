import { afterEach, describe, expect, it, vi } from "vitest";
import type { LinkSnapshot } from "@/lib/bindings";

const handlers = vi.hoisted(
  () => ({}) as Record<string, (event: { payload: LinkSnapshot }) => void>,
);
const stopped = vi.hoisted(() => [] as string[]);
const logError = vi.hoisted(() => vi.fn());

function makeSnapshot(overrides: Partial<LinkSnapshot> = {}): LinkSnapshot {
  return {
    role: "idle",
    phase: "idle",
    roomCode: null,
    lanOffer: null,
    hostName: null,
    hostInstanceId: null,
    players: [],
    manifest: null,
    matchedInstance: null,
    localProxyPort: null,
    boundAccountUuid: null,
    boundAccountName: null,
    tunnelMode: "standard",
    error: null,
    lastEnd: null,
    hostAwayRemainingSecs: null,
    component: {
      state: "installed",
      version: "2.6.4",
      releaseUrl: "https://github.com/EasyTier/EasyTier/releases/tag/v2.6.4",
      archiveUrl:
        "https://github.com/EasyTier/EasyTier/releases/download/v2.6.4/easytier-windows-x86_64-v2.6.4.zip",
      archiveName: "easytier-windows-x86_64-v2.6.4.zip",
      archiveSize: 32657720,
      watchingImport: false,
      importNotice: null,
    },
    revision: 1,
    ...overrides,
  };
}

vi.mock("@/lib/bindings", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/bindings")>();
  return {
    ...actual,
    events: {
      ...actual.events,
      linkUpdated: {
        listen: async (callback: (event: { payload: LinkSnapshot }) => void) => {
          handlers.linkUpdated = callback;
          return () => {
            stopped.push("linkUpdated");
          };
        },
      },
    },
    commands: {
      ...actual.commands,
      linkStatus: vi.fn(async () => makeSnapshot({ revision: 1 })),
      linkPlayerAvatar: vi.fn(async () => ({ status: "ok" as const, data: null as string | null })),
    },
  };
});

vi.mock("@/lib/report", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/report")>()),
  logError,
}));

import { commands } from "@/lib/bindings";
import {
  initLinkEvents,
  reconcileLinkOnFocus,
  resetLinkAvatarCacheForTest,
  resetLinkReconcileForTest,
  useLinkStore,
} from "./link";

afterEach(() => {
  useLinkStore.setState(useLinkStore.getInitialState());
  for (const key of Object.keys(handlers)) delete handlers[key];
  stopped.length = 0;
  logError.mockClear();
  vi.mocked(commands.linkStatus).mockClear();
  vi.mocked(commands.linkPlayerAvatar).mockClear();
  resetLinkAvatarCacheForTest();
  resetLinkReconcileForTest();
});

describe("联机前端状态同步", () => {
  it("初始化时拉取快照、接收新 revision 事件并在卸载时取消订阅", async () => {
    const stop = await initLinkEvents();
    await Promise.resolve();

    expect(commands.linkStatus).toHaveBeenCalledTimes(1);
    expect(useLinkStore.getState().loaded).toBe(true);
    expect(useLinkStore.getState().snapshot?.revision).toBe(1);

    // 新版本推送正常覆盖
    handlers.linkUpdated?.({
      payload: makeSnapshot({ role: "host", phase: "ready", roomCode: "LUMI-TEST", revision: 4 }),
    });
    expect(useLinkStore.getState().snapshot?.phase).toBe("ready");
    expect(useLinkStore.getState().snapshot?.revision).toBe(4);

    // 较旧的乱序快照会被丢弃
    handlers.linkUpdated?.({
      payload: makeSnapshot({ role: "idle", phase: "idle", revision: 3 }),
    });
    expect(useLinkStore.getState().snapshot?.phase).toBe("ready");
    expect(useLinkStore.getState().snapshot?.revision).toBe(4);

    stop();
    expect(stopped).toEqual(["linkUpdated"]);
  });

  it("窗口回到前台对账按 5 秒节流并静默记录读取异常", async () => {
    const t0 = 100_000;
    vi.mocked(commands.linkStatus).mockResolvedValueOnce(makeSnapshot({ revision: 5 }));

    await reconcileLinkOnFocus(t0);
    await reconcileLinkOnFocus(t0 + 1_000);
    await reconcileLinkOnFocus(t0 + 4_999);
    expect(commands.linkStatus).toHaveBeenCalledTimes(1);
    expect(useLinkStore.getState().snapshot?.revision).toBe(5);

    vi.mocked(commands.linkStatus).mockRejectedValueOnce(new Error("ipc offline"));
    await reconcileLinkOnFocus(t0 + 5_000);
    expect(commands.linkStatus).toHaveBeenCalledTimes(2);
    expect(logError).toHaveBeenCalledTimes(1);
  });

  it("忽略当前局域网提示条后，同端口不再提示，直到端口变化或清空后再次出现", () => {
    const offerA = { instanceId: "inst-1", port: 51234, protocolVersion: 765, manual: false };
    const offerB = { instanceId: "inst-1", port: 51235, protocolVersion: 765, manual: false };
    const store = useLinkStore.getState();

    store.applySnapshot(makeSnapshot({ lanOffer: offerA, revision: 2 }));
    expect(useLinkStore.getState().dismissedOfferKey).toBeNull();

    store.dismissLanOffer("inst-1:51234");
    expect(useLinkStore.getState().dismissedOfferKey).toBe("inst-1:51234");

    // 同一端口继续推送心跳快照时保持忽略
    store.applySnapshot(makeSnapshot({ lanOffer: offerA, revision: 3 }));
    expect(useLinkStore.getState().dismissedOfferKey).toBe("inst-1:51234");

    // 换用新端口时清除忽略，提示重新出现
    store.applySnapshot(makeSnapshot({ lanOffer: offerB, revision: 4 }));
    expect(useLinkStore.getState().dismissedOfferKey).toBeNull();

    store.dismissLanOffer("inst-1:51235");
    expect(useLinkStore.getState().dismissedOfferKey).toBe("inst-1:51235");

    // 退回主菜单导致 lanOffer 清空后，忽略记忆同步清理
    store.applySnapshot(makeSnapshot({ lanOffer: null, revision: 5 }));
    expect(useLinkStore.getState().dismissedOfferKey).toBeNull();
  });

  it("仅在内存中保留当前访客会话房间码，回到空闲或切为房主时自动清空", () => {
    const store = useLinkStore.getState();
    store.setGuestRoomCode("LUMI-7K4M-9P2Q-XW8R-3N6V");
    expect(useLinkStore.getState().guestRoomCode).toBe("LUMI-7K4M-9P2Q-XW8R-3N6V");

    store.applySnapshot(makeSnapshot({ role: "guest", phase: "ready", revision: 2 }));
    expect(useLinkStore.getState().guestRoomCode).toBe("LUMI-7K4M-9P2Q-XW8R-3N6V");

    store.applySnapshot(makeSnapshot({ role: "idle", phase: "idle", revision: 3 }));
    expect(useLinkStore.getState().guestRoomCode).toBeNull();

    store.setGuestRoomCode("LUMI-7K4M-9P2Q-XW8R-3N6V");
    store.setGuestRejoining(true);
    // 重加入过程收到离开的 idle 快照时，暂不清空内存房间码
    store.applySnapshot(makeSnapshot({ role: "idle", phase: "idle", revision: 4 }));
    expect(useLinkStore.getState().guestRoomCode).toBe("LUMI-7K4M-9P2Q-XW8R-3N6V");

    store.setGuestRejoining(false);
    store.applySnapshot(makeSnapshot({ role: "host", phase: "waitingLan", revision: 5 }));
    expect(useLinkStore.getState().guestRoomCode).toBeNull();
  });

  it("按规范化 UUID 拉取玩家头像并去重缓存，异常时记日志不抛出", async () => {
    const uuid = "1C1A3A4E-0000-4000-8000-000000000099";
    const key = "1c1a3a4e000040008000000000000099";
    let resolveAvatar!: (val: { status: "ok"; data: string | null }) => void;
    vi.mocked(commands.linkPlayerAvatar).mockImplementationOnce(
      () =>
        new Promise<{ status: "ok"; data: string | null }>((resolve) => {
          resolveAvatar = resolve;
        }),
    );

    const store = useLinkStore.getState();
    store.loadPlayerAvatar(uuid);
    store.loadPlayerAvatar(uuid.toLowerCase());
    expect(commands.linkPlayerAvatar).toHaveBeenCalledTimes(1);

    resolveAvatar({ status: "ok", data: "data:image/png;base64,ZmFrZQ==" });
    await vi.waitFor(() => {
      expect(useLinkStore.getState().playerAvatars[key]).toBe("data:image/png;base64,ZmFrZQ==");
    });

    // 命中内存缓存后再次触发不再重复请求后端
    store.loadPlayerAvatar(uuid);
    expect(commands.linkPlayerAvatar).toHaveBeenCalledTimes(1);

    // 失败时记录错误日志，不写入假缓存且释放去重占位以便重试
    const uuidErr = "1c1a3a4e-0000-4000-8000-000000000098";
    vi.mocked(commands.linkPlayerAvatar).mockRejectedValueOnce(new Error("avatar net error"));
    store.loadPlayerAvatar(uuidErr);
    await vi.waitFor(() => {
      expect(logError).toHaveBeenCalledTimes(1);
    });
  });
});
