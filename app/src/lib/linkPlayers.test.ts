import { describe, expect, it } from "vitest";
import type { LinkPlayer } from "@/lib/bindings";
import {
  connectionTagTone,
  formatLatencyMs,
  latencyToneClass,
  linkPhaseTagTone,
  normalizePlayerUuid,
  sortRoomPlayers,
  summarizePlayerConnections,
} from "./linkPlayers";

function makePlayer(overrides: Partial<LinkPlayer> = {}): LinkPlayer {
  return {
    name: "Player",
    uuid: "1c1a3a4e-0000-4000-8000-000000000001",
    connection: "direct",
    latencyMs: 24,
    online: true,
    ...overrides,
  };
}

describe("linkPlayers 工具函数", () => {
  it("规范化玩家 UUID 为小写无横杠格式", () => {
    expect(normalizePlayerUuid("1C1A3A4E-0000-4000-8000-000000000003")).toBe(
      "1c1a3a4e000040008000000000000003",
    );
    expect(normalizePlayerUuid("  ")).toBe("");
  });

  it("按在线状态与延迟格式文本及语义色类", () => {
    expect(formatLatencyMs(24, true)).toBe("24 ms");
    expect(formatLatencyMs(0, true)).toBe("0 ms");
    expect(formatLatencyMs(null, true)).toBe("—");
    expect(formatLatencyMs(24, false)).toBe("—");

    expect(latencyToneClass(24, true)).toBe("text-success");
    expect(latencyToneClass(80, true)).toBe("text-success");
    expect(latencyToneClass(81, true)).toBe("text-warning");
    expect(latencyToneClass(180, true)).toBe("text-warning");
    expect(latencyToneClass(181, true)).toBe("text-danger");
    expect(latencyToneClass(null, true)).toBe("text-fg-muted");
    expect(latencyToneClass(15, false)).toBe("text-fg-muted");
  });

  it("映射传输方式到 Tag 语义色调", () => {
    expect(connectionTagTone("direct")).toBe("success");
    expect(connectionTagTone("relay")).toBe("warning");
    expect(connectionTagTone("local")).toBe("neutral");
    expect(connectionTagTone("unknown")).toBe("neutral");
  });

  it("按联机阶段映射标题栏 Tag 语义色调", () => {
    expect(linkPhaseTagTone("ready")).toBe("accent");
    expect(linkPhaseTagTone("error")).toBe("danger");
    for (const phase of [
      "idle",
      "checkingComponent",
      "startingTunnel",
      "waitingLan",
      "connectingGate",
      "hostAway",
      "closing",
    ] as const) {
      expect(linkPhaseTagTone(phase)).toBe("neutral");
    }
  });

  it("按本人最前、在线优先、延迟升序、用户名排序且不改动原数组", () => {
    const offline = makePlayer({
      name: "Alice",
      uuid: "00000000-0000-4000-8000-000000000010",
      connection: "relay",
      latencyMs: 30,
      online: false,
    });
    const slowRelay = makePlayer({
      name: "Bob",
      uuid: "00000000-0000-4000-8000-000000000011",
      connection: "relay",
      latencyMs: 112,
      online: true,
    });
    const fastDirect = makePlayer({
      name: "charlie",
      uuid: "00000000-0000-4000-8000-000000000012",
      connection: "direct",
      latencyMs: 16,
      online: true,
    });
    const noLatency = makePlayer({
      name: "Delta",
      uuid: "00000000-0000-4000-8000-000000000013",
      connection: "unknown",
      latencyMs: null,
      online: true,
    });
    const selfPlayer = makePlayer({
      name: "Zed",
      uuid: "00000000-0000-4000-8000-000000000014",
      connection: "local",
      latencyMs: null,
      online: true,
    });

    const input = [offline, slowRelay, fastDirect, noLatency, selfPlayer];
    const sorted = sortRoomPlayers(input, "00000000000040008000000000000014");

    expect(input.map((p) => p.name)).toEqual(["Alice", "Bob", "charlie", "Delta", "Zed"]);
    expect(sorted.map((p) => p.name)).toEqual(["Zed", "charlie", "Bob", "Delta", "Alice"]);
  });

  it("汇总在线与直连/中转玩家数", () => {
    const players = [
      makePlayer({ name: "Self", connection: "local", latencyMs: null, online: true }),
      makePlayer({ name: "A", connection: "direct", latencyMs: 18, online: true }),
      makePlayer({ name: "B", connection: "relay", latencyMs: 92, online: true }),
      makePlayer({ name: "C", connection: "direct", latencyMs: 40, online: false }),
    ];
    expect(summarizePlayerConnections(players)).toEqual({
      total: 4,
      online: 3,
      direct: 1,
      relay: 1,
    });
  });
});
