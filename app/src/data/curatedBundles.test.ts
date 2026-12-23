import { describe, expect, it } from "vitest";
import type { InstanceSummary } from "@/lib/bindings";
import { CURATED_BUNDLES, evaluateBundleCompatibility } from "./curatedBundles";

function fakeInstance(loader: string | null): InstanceSummary {
  return {
    id: "demo",
    name: "Demo",
    gameVersion: "1.21.1",
    loader,
    pack: null,
    packVersion: null,
    packSource: null,
    packProjectId: null,
    packVersionId: null,
    packRollback: null,
    createdAt: null,
    lastPlayed: null,
    group: null,
    pinnedAt: null,
    linked: null,
    coverUrl: null,
    coverFit: "cover",
    coverPreset: null,
  };
}

describe("CURATED_BUNDLES", () => {
  it("contains only canonical 8-char Modrinth project IDs with zero URLs", () => {
    expect(CURATED_BUNDLES).toHaveLength(3);
    for (const bundle of CURATED_BUNDLES) {
      for (const item of bundle.items) {
        expect(item.source).toBe("modrinth");
        expect(item.projectId).toMatch(/^[A-Za-z0-9]{8}$/);
        expect(item.title.includes("http")).toBe(false);
      }
    }
  });
});

describe("evaluateBundleCompatibility", () => {
  const fps = CURATED_BUNDLES[0]!;
  const shader = CURATED_BUNDLES[1]!;
  const creator = CURATED_BUNDLES[2]!;

  it("checks instance presence and vanilla vs loader compatibility", () => {
    expect(evaluateBundleCompatibility(fps, null)).toEqual({ kind: "noInstance" });
    expect(evaluateBundleCompatibility(fps, fakeInstance(null))).toEqual({ kind: "vanilla" });

    expect(evaluateBundleCompatibility(fps, fakeInstance("Fabric 0.16.10"))).toEqual({
      kind: "compatible",
    });
    expect(evaluateBundleCompatibility(fps, fakeInstance("NeoForge 21.1.248"))).toEqual({
      kind: "compatible",
    });
    expect(evaluateBundleCompatibility(fps, fakeInstance("Quilt 0.27.0"))).toEqual({
      kind: "compatible",
    });
    expect(evaluateBundleCompatibility(fps, fakeInstance("Forge 52.0.1"))).toEqual({
      kind: "unsupportedLoader",
      loader: "forge",
    });

    expect(evaluateBundleCompatibility(shader, fakeInstance("NeoForge 21.1.248"))).toEqual({
      kind: "compatible",
    });
    expect(evaluateBundleCompatibility(creator, fakeInstance("Fabric 0.16.10"))).toEqual({
      kind: "compatible",
    });
    expect(evaluateBundleCompatibility(creator, fakeInstance("NeoForge 21.1.248"))).toEqual({
      kind: "unsupportedLoader",
      loader: "neoforge",
    });
  });
});
