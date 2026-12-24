import { afterEach, describe, expect, it, vi } from "vitest";

const handlers = vi.hoisted(() => ({}) as Record<string, (event: { payload?: unknown }) => void>);
// 订阅失败的事件名；已取消订阅的事件名
const failing = vi.hoisted(() => new Set<string>());
const stopped = vi.hoisted(() => [] as string[]);
const logError = vi.hoisted(() => vi.fn());
const toastInfo = vi.hoisted(() => vi.fn());

vi.mock("sonner", () => ({
  toast: {
    info: toastInfo,
    success: vi.fn(),
    error: vi.fn(),
    warning: vi.fn(),
  },
}));

vi.mock("@/lib/bindings", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/bindings")>();
  // 每个事件的 listen 只记下回调，测试里手动触发
  const events = new Proxy(
    {},
    {
      get: (_target, name: string) => ({
        listen: async (callback: (event: { payload?: unknown }) => void) => {
          if (failing.has(name)) throw new Error(`listen ${name} failed`);
          handlers[name] = callback;
          return () => {
            stopped.push(name);
          };
        },
      }),
    },
  );
  return {
    ...actual,
    events,
    commands: {
      ...actual.commands,
      jobsList: vi.fn(async () => []),
      launchSessions: vi.fn(async () => []),
      deepLinkTake: vi.fn(async () => null),
      shortcutTake: vi.fn(async () => null),
      windowProgress: vi.fn(async () => null),
      appLog: vi.fn(async () => null),
    },
  };
});
vi.mock("@/lib/report", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/report")>()),
  logError,
}));
vi.mock("./accounts", () => ({ initAccountEvents: async () => () => {} }));
vi.mock("./claims", () => ({ initClaimEvents: async () => () => {} }));
vi.mock("./drops", () => ({ initDropEvents: async () => () => {} }));

import { commands } from "@/lib/bindings";
import { useAppStore } from "./app";
import { useGameStore } from "./game";
import * as gameEvents from "./gameEvents";
import { initGameEvents } from "./gameEvents";

afterEach(() => {
  useGameStore.setState(useGameStore.getInitialState());
  for (const key of Object.keys(handlers)) delete handlers[key];
  failing.clear();
  stopped.length = 0;
  logError.mockClear();
  toastInfo.mockClear();
  gameEvents.resetReconcileForTest();
});

const running = {
  id: "job-1",
  key: "content:inst-1:sodium",
  state: "running",
} as unknown as import("@/lib/bindings").JobSnapshot;

describe("某一个事件订阅失败", () => {
  it("别的订阅照常工作、能取消，日志写清是哪个事件", async () => {
    failing.add("backupAsk");
    useGameStore.setState({
      refreshInstances: vi.fn(async () => {}),
      refreshRecentWorlds: vi.fn(async () => {}),
    });

    const stop = await initGameEvents();

    handlers.jobUpdated?.({ payload: running });
    expect(useGameStore.getState().jobs["job-1"]?.state).toBe("running");
    expect(logError).toHaveBeenCalledWith(expect.anything(), expect.stringContaining("backupAsk"));

    stop();
    expect(stopped).toContain("jobUpdated");
    expect(stopped).toContain("gameLogBatch");
    expect(stopped).toHaveLength(8);
  });

  it("订完后读任务列表失败：记日志，照样返回取消函数", async () => {
    vi.mocked(commands.jobsList).mockRejectedValueOnce(new Error("ipc down"));
    useGameStore.setState({
      refreshInstances: vi.fn(async () => {}),
      refreshRecentWorlds: vi.fn(async () => {}),
    });

    const stop = await initGameEvents();

    expect(logError).toHaveBeenCalled();
    handlers.jobUpdated?.({ payload: running });
    expect(useGameStore.getState().jobs["job-1"]?.state).toBe("running");
    stop();
    expect(stopped).toHaveLength(9);
  });
});

describe("后端通知实例列表变了", () => {
  it("收到 instancesChanged 时重新读取实例和最近世界", async () => {
    const refreshInstances = vi.fn(async () => {});
    const refreshRecentWorlds = vi.fn(async () => {});
    useGameStore.setState({ refreshInstances, refreshRecentWorlds });
    const stop = await initGameEvents();
    refreshInstances.mockClear();
    refreshRecentWorlds.mockClear();

    const notify = handlers.instancesChanged;
    expect(notify).toBeDefined();
    notify?.({});

    expect(refreshInstances).toHaveBeenCalledTimes(1);
    expect(refreshRecentWorlds).toHaveBeenCalledTimes(1);
    stop();
  });
});

describe("窗口回到前台时和后端对账", () => {
  const finished = { ...running, state: "succeeded" } as typeof running;

  it("事件丢了：对账后任务变成已结束，设置也重新读", async () => {
    useGameStore.setState({
      refreshInstances: vi.fn(async () => {}),
      refreshRecentWorlds: vi.fn(async () => {}),
    });
    const refreshSettings = vi.fn(async () => {});
    useAppStore.setState({ refreshSettings });
    const stop = await initGameEvents();
    handlers.jobUpdated?.({ payload: running });
    vi.mocked(commands.jobsList).mockResolvedValueOnce([finished]);

    await gameEvents.reconcileOnFocus?.(Date.now() + 60_000);

    expect(useGameStore.getState().jobs["job-1"]?.state).toBe("succeeded");
    expect(refreshSettings).toHaveBeenCalledTimes(1);
    stop();
  });

  it("5 秒内最多对一次", async () => {
    useAppStore.setState({ refreshSettings: vi.fn(async () => {}) });
    const reconcile = gameEvents.reconcileOnFocus;
    expect(reconcile).toBeDefined();
    const t0 = Date.now() + 120_000;
    vi.mocked(commands.jobsList).mockClear();
    await reconcile?.(t0);
    await reconcile?.(t0 + 1_000);
    await reconcile?.(t0 + 4_999);
    expect(commands.jobsList).toHaveBeenCalledTimes(1);
    await reconcile?.(t0 + 5_000);
    expect(commands.jobsList).toHaveBeenCalledTimes(2);
  });
});

describe("正版离线宽限模式温和提示", () => {
  it("同一次运行仅提示一次，新的启动会再次提示，非离线宽限或已退出不提示", async () => {
    useGameStore.setState({
      refreshInstances: vi.fn(async () => {}),
      refreshRecentWorlds: vi.fn(async () => {}),
    });
    const stop = await initGameEvents();

    const base = {
      instanceId: "inst-1",
      startedAt: 1000,
      error: null,
      recordId: "rec-1",
      offlineGrace: true,
    };

    handlers.sessionUpdated?.({ payload: { ...base, state: { kind: "starting" } } });
    handlers.sessionUpdated?.({ payload: { ...base, state: { kind: "loading" } } });
    handlers.sessionUpdated?.({ payload: { ...base, state: { kind: "inWorld" } } });
    expect(toastInfo).toHaveBeenCalledTimes(1);

    // 非离线宽限或已退出状态不重复提示
    handlers.sessionUpdated?.({ payload: { ...base, state: { kind: "exited" } } });
    handlers.sessionUpdated?.({
      payload: { ...base, startedAt: 1500, offlineGrace: false, state: { kind: "starting" } },
    });
    expect(toastInfo).toHaveBeenCalledTimes(1);

    // 新一次离线宽限启动再次提示一次
    handlers.sessionUpdated?.({
      payload: { ...base, startedAt: 2000, state: { kind: "starting" } },
    });
    expect(toastInfo).toHaveBeenCalledTimes(2);
    stop();
  });
});
