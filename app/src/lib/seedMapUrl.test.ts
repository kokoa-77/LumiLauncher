import { describe, expect, it } from "vitest";
import { buildSeedMapUrl, mapChunkbasePlatform, normalizeSeedDimension } from "./seedMapUrl";

describe("seedMapUrl", () => {
  it("maps Java and 26.x game versions to Chunkbase platform ids", () => {
    expect(mapChunkbasePlatform("26.1")).toBe("java_1_21_4");
    expect(mapChunkbasePlatform("1.21.4")).toBe("java_1_21_4");
    expect(mapChunkbasePlatform("1.21.1")).toBe("java_1_21");
    expect(mapChunkbasePlatform("1.20.4")).toBe("java_1_20");
    expect(mapChunkbasePlatform("1.19.2")).toBe("java_1_19");
    expect(mapChunkbasePlatform("1.18.2")).toBe("java_1_18");
    expect(mapChunkbasePlatform(null)).toBe("java_1_21_4");
  });

  it("normalizes Minecraft dimension strings", () => {
    expect(normalizeSeedDimension("minecraft:the_nether")).toBe("nether");
    expect(normalizeSeedDimension("minecraft:the_end")).toBe("end");
    expect(normalizeSeedDimension("minecraft:overworld")).toBe("overworld");
    expect(normalizeSeedDimension(undefined)).toBe("overworld");
  });

  it("builds full Chunkbase URL preserving negative 64-bit seeds and coordinates", () => {
    const url = buildSeedMapUrl({
      seed: "-8429182736451928374",
      gameVersion: "1.21.4",
      x: 128.6,
      z: -511.2,
      dimension: "minecraft:the_nether",
    });
    expect(url).toBe(
      "https://www.chunkbase.com/apps/seed-map#seed=-8429182736451928374&platform=java_1_21_4&dimension=nether&x=129&z=-511&zoom=0.5",
    );
  });
});
