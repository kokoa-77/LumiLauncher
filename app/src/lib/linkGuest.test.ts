import { describe, expect, it } from "vitest";
import type {
  AccountView,
  InstanceSummary,
  LinkSnapshot,
  ManifestDiff,
  PackManifest,
  SessionSnapshot,
} from "@/lib/bindings";
import {
  buildProxyAddress,
  formatManifestEnvSummary,
  getCompatibleInstances,
  hasActionableModDiff,
  isGuestAccountMismatched,
  isInstanceCompatibleWithManifest,
  normalizeUuid,
  parseInstanceLoaderKind,
  pickDefaultGuestInstanceId,
} from "./linkGuest";

function makeInstance(overrides: Partial<InstanceSummary> = {}): InstanceSummary {
  return {
    id: "inst-1",
    name: "Test Instance",
    gameVersion: "1.21.1",
    loader: null,
    auxiliaryLoaders: [],
    pack: null,
    packVersion: null,
    packSource: null,
    packProjectId: null,
    packVersionId: null,
    packRollback: null,
    createdAt: 0,
    lastPlayed: 100,
    group: null,
    pinnedAt: null,
    linked: null,
    coverUrl: null,
    coverFit: "cover",
    coverPreset: null,
    ...overrides,
  };
}

function makeManifest(overrides: Partial<PackManifest> = {}): PackManifest {
  return {
    gameVersion: "1.21.1",
    protocolVersion: 767,
    loader: { kind: "neoforge", version: "21.1.148" },
    mods: [],
    ...overrides,
  };
}

function makeSession(instanceId: string, kind: SessionSnapshot["state"]["kind"]): SessionSnapshot {
  return {
    instanceId,
    state:
      kind === "exited"
        ? { kind: "exited", code: 0 }
        : kind === "crashed"
          ? { kind: "crashed", code: 1, crash_report: null }
          : { kind },
    startedAt: 1,
    error: null,
    recordId: null,
  };
}

function makeAccount(uuid: string, name = "Guest"): AccountView {
  return {
    id: "acc-1",
    name,
    uuid,
    hasSkin: false,
    skinModel: "classic",
    skinHash: null,
    capes: [],
  };
}

describe("linkGuest 工具函数", () => {
  it("准确反解实例加载器并区分 Legacy Fabric 与 Fabric", () => {
    expect(parseInstanceLoaderKind(null)).toBeNull();
    expect(parseInstanceLoaderKind("")).toBeNull();
    expect(parseInstanceLoaderKind("NeoForge 21.1.248")).toBe("neoforge");
    expect(parseInstanceLoaderKind("Fabric 0.16.10")).toBe("fabric");
    expect(parseInstanceLoaderKind("Legacy Fabric 1.12.2")).toBe("legacyfabric");
    expect(parseInstanceLoaderKind("Forge 47.2.0")).toBe("forge");
    expect(parseInstanceLoaderKind("Quilt 0.26.0")).toBe("quilt");
    expect(parseInstanceLoaderKind("Babric 0.1.0")).toBe("babric");
  });

  it("按游戏版本与加载器种类严格判定实例兼容并按推荐、运行中、最近游玩排序", () => {
    const hostManifest = makeManifest({
      gameVersion: "1.21.1",
      loader: { kind: "fabric", version: "0.16.10" },
    });
    const wrongVer = makeInstance({
      id: "wrong-ver",
      gameVersion: "1.20.4",
      loader: "Fabric 0.15.11",
    });
    const legacyFabric = makeInstance({
      id: "legacy",
      gameVersion: "1.21.1",
      loader: "Legacy Fabric 0.1.0",
    });
    const fabricOld = makeInstance({
      id: "fabric-old",
      gameVersion: "1.21.1",
      loader: "Fabric 0.15.0",
      lastPlayed: 50,
    });
    const fabricRunning = makeInstance({
      id: "fabric-run",
      gameVersion: "1.21.1",
      loader: "Fabric 0.16.0",
      lastPlayed: 10,
    });
    const fabricMatched = makeInstance({
      id: "fabric-match",
      gameVersion: "1.21.1",
      loader: "Fabric 0.16.10",
      lastPlayed: 5,
    });

    expect(isInstanceCompatibleWithManifest(wrongVer, hostManifest)).toBe(false);
    expect(isInstanceCompatibleWithManifest(legacyFabric, hostManifest)).toBe(false);
    expect(isInstanceCompatibleWithManifest(fabricMatched, hostManifest)).toBe(true);

    const compatible = getCompatibleInstances(
      [wrongVer, legacyFabric, fabricOld, fabricRunning, fabricMatched],
      hostManifest,
      "fabric-match",
      { "fabric-run": makeSession("fabric-run", "inWorld") },
    );
    expect(compatible.map((item) => item.id)).toEqual(["fabric-match", "fabric-run", "fabric-old"]);
    expect(pickDefaultGuestInstanceId(compatible, "fabric-match")).toBe("fabric-match");
    expect(pickDefaultGuestInstanceId(compatible, "deleted-id")).toBe("fabric-match");
    expect(pickDefaultGuestInstanceId([], null)).toBe("");
  });

  it("格式化环境摘要、代理地址与可操作模组差异判定", () => {
    expect(formatManifestEnvSummary(makeManifest({ loader: null }), "原版")).toBe(
      "Minecraft 1.21.1 · 原版",
    );
    expect(formatManifestEnvSummary(makeManifest(), "原版")).toBe(
      "Minecraft 1.21.1 · NeoForge 21.1.148",
    );
    expect(buildProxyAddress(45678)).toBe("127.0.0.1:45678");

    const clean: ManifestDiff = {
      gameVersionMatch: true,
      loaderKindMatch: true,
      loaderVersionMatch: true,
      compatible: true,
      matchedCount: 5,
      missingCount: 0,
      extraCount: 2,
      versionDiffCount: 0,
      missing: [],
      extra: [],
      versionDiff: [],
    };
    expect(hasActionableModDiff(clean)).toBe(false);
    expect(hasActionableModDiff({ ...clean, missingCount: 1 })).toBe(true);
    expect(hasActionableModDiff({ ...clean, versionDiffCount: 1 })).toBe(true);
  });

  it("归一化 UUID 并在访客绑定账号与当前账号不一致时触发提示判定", () => {
    expect(normalizeUuid("550E8400-E29B-41D4-A716-446655440000")).toBe(
      "550e8400e29b41d4a716446655440000",
    );

    const guestSnap = {
      role: "guest",
      phase: "ready",
      boundAccountUuid: "550e8400-e29b-41d4-a716-446655440000",
    } as LinkSnapshot;

    expect(
      isGuestAccountMismatched(guestSnap, makeAccount("550E8400E29B41D4A716446655440000")),
    ).toBe(false);
    expect(
      isGuestAccountMismatched(guestSnap, makeAccount("00000000-0000-0000-0000-000000000001")),
    ).toBe(true);
    expect(isGuestAccountMismatched(guestSnap, null)).toBe(true);
    expect(isGuestAccountMismatched({ ...guestSnap, role: "host" }, null)).toBe(false);
  });
});
