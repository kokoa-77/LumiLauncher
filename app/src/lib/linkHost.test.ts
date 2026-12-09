import { describe, expect, it } from "vitest";
import type { InstanceSummary, LanOffer, SessionSnapshot } from "@/lib/bindings";
import {
  formatCountdown,
  lanOfferKey,
  parseLanPortInput,
  pickDefaultHostInstanceId,
} from "./linkHost";

function makeInstance(id: string, name = id): InstanceSummary {
  return {
    id,
    name,
    gameVersion: "1.20.4",
    loader: null,
    auxiliaryLoaders: [],
    pack: null,
    packVersion: null,
    packSource: null,
    packProjectId: null,
    packVersionId: null,
    packRollback: null,
    createdAt: 0,
    lastPlayed: null,
    group: null,
    pinnedAt: null,
    linked: null,
    coverUrl: null,
    coverFit: "cover",
    coverPreset: null,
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

describe("linkHost 工具函数", () => {
  it("校验局域网端口输入（可选与必填模式）", () => {
    expect(parseLanPortInput("", false)).toEqual({ ok: true, port: null });
    expect(parseLanPortInput("   ", false)).toEqual({ ok: true, port: null });
    expect(parseLanPortInput("", true)).toEqual({ ok: false, code: "emptyPort" });
    expect(parseLanPortInput("  ", true)).toEqual({ ok: false, code: "emptyPort" });

    expect(parseLanPortInput("51234", false)).toEqual({ ok: true, port: 51234 });
    expect(parseLanPortInput(" 25565 ", true)).toEqual({ ok: true, port: 25565 });
    expect(parseLanPortInput("1", true)).toEqual({ ok: true, port: 1 });
    expect(parseLanPortInput("65535", true)).toEqual({ ok: true, port: 65535 });

    for (const bad of ["0", "65536", "abc", "-1", "12.3", "51234px"]) {
      expect(parseLanPortInput(bad, false)).toEqual({ ok: false, code: "invalidPort" });
      expect(parseLanPortInput(bad, true)).toEqual({ ok: false, code: "invalidPort" });
    }
  });

  it("格式化房主离开倒计时为 MM:SS", () => {
    expect(formatCountdown(600)).toBe("10:00");
    expect(formatCountdown(65)).toBe("01:05");
    expect(formatCountdown(0)).toBe("00:00");
    expect(formatCountdown(-12)).toBe("00:00");
  });

  it("按局域网检测、运行中会话、首个实例顺序挑选默认开房实例", () => {
    const instances = [makeInstance("a"), makeInstance("b"), makeInstance("c")];
    const offer: LanOffer = {
      instanceId: "c",
      port: 51234,
      protocolVersion: 765,
      manual: false,
    };

    expect(pickDefaultHostInstanceId(instances, { b: makeSession("b", "inWorld") }, offer)).toBe(
      "c",
    );
    expect(pickDefaultHostInstanceId(instances, { b: makeSession("b", "inWorld") }, null)).toBe(
      "b",
    );
    expect(pickDefaultHostInstanceId(instances, { b: makeSession("b", "exited") }, null)).toBe("a");
    expect(pickDefaultHostInstanceId([], {}, null)).toBe("");
    expect(lanOfferKey(offer)).toBe("c:51234");
  });
});
