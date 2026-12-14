import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { COMMAND_CATALOG, inferCommandVersion } from "./catalog";
import {
  buildCommand,
  defaultParamsOf,
  deleteCommandPreset,
  findCommandSpec,
  loadCommandPresets,
  saveCommandPreset,
} from "./generator";

vi.mock("@/lib/report", () => ({
  logError: vi.fn(),
  reportError: vi.fn(),
}));

describe("commandWorkshop", () => {
  beforeEach(() => {
    const store = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => {
        store.set(key, String(value));
      },
      removeItem: (key: string) => {
        store.delete(key);
      },
      clear: () => {
        store.clear();
      },
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("infers command version generation accurately across 1.13 to 26.x", () => {
    expect(inferCommandVersion("26.3")).toBe("1.21.4+");
    expect(inferCommandVersion("1.21.4")).toBe("1.21.4+");
    expect(inferCommandVersion("1.21.1")).toBe("1.20.5-1.21.3");
    expect(inferCommandVersion("1.20.5")).toBe("1.20.5-1.21.3");
    expect(inferCommandVersion("1.20.1")).toBe("1.19-1.20.4");
    expect(inferCommandVersion("1.18.2")).toBe("1.13-1.18.2");
  });

  it("adapts /give between modern data components and legacy NBT", () => {
    const give = findCommandSpec("give");
    const values = {
      ...defaultParamsOf(give),
      target: "@p",
      item: "minecraft:diamond_sword",
      count: "1",
      customName: "微光之刃",
      enchantId: "minecraft:sharpness",
      enchantLevel: "5",
    };

    const latest = buildCommand(give, "1.21.4+", values, true);
    expect(latest.command).toBe(
      '/give @p minecraft:diamond_sword[minecraft:custom_name="微光之刃",minecraft:enchantments={"minecraft:sharpness":5}]',
    );

    const mid = buildCommand(give, "1.20.5-1.21.3", values, false);
    expect(mid.command).toBe(
      'give @p minecraft:diamond_sword[minecraft:custom_name=\'"微光之刃"\',minecraft:enchantments={levels:{"minecraft:sharpness":5}}]',
    );

    const legacy = buildCommand(give, "1.19-1.20.4", values, true);
    expect(legacy.command).toBe(
      '/give @p minecraft:diamond_sword{display:{Name:\'{"text":"微光之刃"}\'},Enchantments:[{id:"minecraft:sharpness",lvl:5s}]}',
    );
  });

  it("adapts /locate and warns on @n in legacy versions", () => {
    const locate = findCommandSpec("locate");
    expect(
      buildCommand(locate, "1.21.4+", { kind: "biome", id: "minecraft:cherry_grove" }).command,
    ).toBe("/locate biome minecraft:cherry_grove");
    expect(
      buildCommand(locate, "1.13-1.18.2", { kind: "structure", id: "minecraft:stronghold" })
        .command,
    ).toBe("/locate stronghold");
    expect(
      buildCommand(locate, "1.13-1.18.2", { kind: "biome", id: "minecraft:plains" }).command,
    ).toBe("/locatebiome minecraft:plains");

    const tp = findCommandSpec("tp");
    const warned = buildCommand(tp, "1.19-1.20.4", { target: "@n", destination: "~ ~ ~" });
    expect(warned.warnings.length).toBe(1);
  });

  it("covers OP levels 0 through 4 in catalog", () => {
    const levels = new Set(COMMAND_CATALOG.map((c) => c.opLevel));
    expect([0, 1, 2, 3, 4].every((lvl) => levels.has(lvl as 0 | 1 | 2 | 3 | 4))).toBe(true);
  });

  it("persists presets and recovers safely from malformed JSON", () => {
    localStorage.setItem("lumi.lab.commandPresets.v1", "{broken");
    expect(loadCommandPresets()).toEqual([]);

    const saved = saveCommandPreset({
      name: "满级钻石剑",
      commandId: "give",
      version: "1.21.4+",
      values: { target: "@s", item: "minecraft:diamond_sword" },
      command: "/give @s minecraft:diamond_sword",
    });
    expect(saved.length).toBe(1);
    expect(loadCommandPresets()[0]?.name).toBe("满级钻石剑");

    const afterDelete = deleteCommandPreset(saved[0]!.id);
    expect(afterDelete).toEqual([]);
  });
});
