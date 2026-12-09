import { afterEach, describe, expect, it, vi } from "vitest";
import { commands } from "@/lib/bindings";
import { useGameStore } from "./game";

afterEach(() => {
  vi.restoreAllMocks();
  useGameStore.setState(useGameStore.getInitialState());
});

describe("联机访客启动流 (launchLink)", () => {
  it("预检与内存检查通过后调用 linkPlay 而非 launchStart", async () => {
    vi.spyOn(commands, "launchPreflight").mockResolvedValue({
      status: "ok",
      data: { checkedMods: 4, elapsedMs: 5, issues: [] },
    });
    vi.spyOn(commands, "memoryCheck").mockResolvedValue({
      status: "ok",
      data: {
        enough: true,
        wantedMb: 4096,
        spareMb: 8192,
        auto: false,
        fallbackMb: 4096,
        mods: 4,
        fromPack: false,
        totalMb: 16384,
        availableMb: 10240,
      },
    });
    const startSpy = vi.spyOn(commands, "launchStart");
    const linkPlaySpy = vi.spyOn(commands, "linkPlay").mockResolvedValue({
      status: "ok",
      data: null,
    });

    const started = await useGameStore.getState().launchLink("inst-1", { memoryMb: 3072 });

    expect(started).toBe(true);
    expect(startSpy).not.toHaveBeenCalled();
    expect(linkPlaySpy).toHaveBeenCalledWith("inst-1", 3072);
  });

  it("预检与内存弹窗保留 linkPlay 标记，确认续跑后继续走 linkPlay", async () => {
    vi.spyOn(commands, "launchPreflight").mockResolvedValue({
      status: "ok",
      data: {
        checkedMods: 2,
        elapsedMs: 3,
        issues: [
          {
            kind: "missingDependency",
            modName: "Iris",
            target: "sodium",
            detail: "iris.jar",
          },
        ],
      },
    });
    const linkPlaySpy = vi.spyOn(commands, "linkPlay").mockResolvedValue({
      status: "ok",
      data: null,
    });

    const pausedAtPreflight = await useGameStore.getState().launchLink("inst-1");
    expect(pausedAtPreflight).toBe(false);
    const ask = useGameStore.getState().preflightAsk;
    expect(ask?.linkPlay).toBe(true);

    vi.spyOn(commands, "memoryCheck").mockResolvedValue({
      status: "ok",
      data: {
        enough: false,
        wantedMb: 4096,
        spareMb: 2048,
        auto: false,
        fallbackMb: 2048,
        mods: 4,
        fromPack: false,
        totalMb: 16384,
        availableMb: 3072,
      },
    });
    const pausedAtMemory = await useGameStore
      .getState()
      .launch(ask!.instanceId, ask!.world, ask!.server, {
        skipPreflight: true,
        linkPlay: ask?.linkPlay,
      });
    expect(pausedAtMemory).toBe(false);
    const memAsk = useGameStore.getState().memoryShort;
    expect(memAsk?.linkPlay).toBe(true);

    const resumed = await useGameStore
      .getState()
      .launch(memAsk!.instanceId, memAsk!.world, memAsk!.server, {
        skipCheck: true,
        memoryMb: 2048,
        linkPlay: memAsk?.linkPlay,
      });
    expect(resumed).toBe(true);
    expect(linkPlaySpy).toHaveBeenCalledWith("inst-1", 2048);
  });
});
