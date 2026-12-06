import { afterEach, describe, expect, it, vi } from "vitest";

const handlers = vi.hoisted(() => ({}) as Record<string, (event: { payload?: unknown }) => void>);

vi.mock("@/lib/bindings", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/bindings")>();
  // 每个事件的 listen 只记下回调，测试里手动触发
  const events = new Proxy(
    {},
    {
      get: (_target, name: string) => ({
        listen: async (callback: (event: { payload?: unknown }) => void) => {
          handlers[name] = callback;
          return () => {};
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
    },
  };
});
vi.mock("./accounts", () => ({ initAccountEvents: async () => () => {} }));
vi.mock("./claims", () => ({ initClaimEvents: async () => () => {} }));
vi.mock("./drops", () => ({ initDropEvents: async () => () => {} }));

import { useGameStore } from "./game";
import { initGameEvents } from "./gameEvents";

afterEach(() => {
  useGameStore.setState(useGameStore.getInitialState());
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
