import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  HOME_PINS_KEY,
  loadHomePins,
  saveHomePins,
  serverPinKey,
  sortWithPinned,
  toggleHomePin,
  worldPinKey,
} from "./homePins";

function createMemoryStorage(): Storage {
  const store = new Map<string, string>();
  return {
    get length() {
      return store.size;
    },
    clear: () => store.clear(),
    getItem: (key) => store.get(key) ?? null,
    key: (index) => [...store.keys()][index] ?? null,
    removeItem: (key) => {
      store.delete(key);
    },
    setItem: (key, value) => {
      store.set(key, String(value));
    },
  };
}

describe("homePins", () => {
  beforeEach(() => {
    vi.stubGlobal("localStorage", createMemoryStorage());
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("构造稳定的世界与服务器置顶键", () => {
    expect(worldPinKey("inst-1", "MyWorld")).toBe("world:inst-1:MyWorld");
    expect(serverPinKey("inst-1", "  PLAY.Example.COM:25565 ")).toBe(
      "server:inst-1:play.example.com:25565",
    );
  });

  it("toggleHomePin 支持置顶前移、取消与 24 条上限", () => {
    const first = toggleHomePin([], "a");
    expect(first).toEqual({ next: ["a"], pinned: true });
    const second = toggleHomePin(first.next, "b");
    expect(second).toEqual({ next: ["b", "a"], pinned: true });
    expect(toggleHomePin(second.next, "a")).toEqual({ next: ["b"], pinned: false });

    const full = Array.from({ length: 24 }, (_, idx) => `k${idx}`);
    const capped = toggleHomePin(full, "new");
    expect(capped.pinned).toBe(true);
    expect(capped.next).toHaveLength(24);
    expect(capped.next[0]).toBe("new");
    expect(capped.next.includes("k23")).toBe(false);
  });

  it("sortWithPinned 将置顶项按置顶顺序提前且不修改原数组", () => {
    const items = ["a", "b", "c", "d"];
    const sorted = sortWithPinned(items, ["c", "a"], (x) => x);
    expect(sorted).toEqual(["c", "a", "b", "d"]);
    expect(items).toEqual(["a", "b", "c", "d"]);
  });

  it("loadHomePins 容错损坏 JSON 与非法元素", () => {
    localStorage.setItem(HOME_PINS_KEY, "{bad");
    expect(loadHomePins()).toEqual([]);

    localStorage.setItem(HOME_PINS_KEY, JSON.stringify(["w:1", 42, "", "w:1", "s:2"]));
    expect(loadHomePins()).toEqual(["w:1", "s:2"]);

    saveHomePins(["s:1", "s:2", "s:1"]);
    expect(loadHomePins()).toEqual(["s:1", "s:2"]);
  });
});
