import type { InstanceSummary, LanOffer, SessionSnapshot } from "@/lib/bindings";
import { isActive } from "@/stores/game";

export type LanPortValidation =
  | { ok: true; port: number | null }
  | { ok: false; code: "emptyPort" | "invalidPort" };

/** 校验局域网端口号输入（可选模式允许留空，必填模式需 1–65535 纯整数）。 */
export function parseLanPortInput(raw: string, required: boolean): LanPortValidation {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return required ? { ok: false, code: "emptyPort" } : { ok: true, port: null };
  }
  if (!/^\d+$/.test(trimmed)) {
    return { ok: false, code: "invalidPort" };
  }
  const value = Number.parseInt(trimmed, 10);
  if (!Number.isInteger(value) || value < 1 || value > 65535) {
    return { ok: false, code: "invalidPort" };
  }
  return { ok: true, port: value };
}

/** 将剩余秒数格式化为 MM:SS 倒计时。 */
export function formatCountdown(totalSecs: number): string {
  const clamped = Math.max(0, Math.floor(totalSecs));
  const minutes = Math.floor(clamped / 60);
  const seconds = clamped % 60;
  return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
}

/** 按「已检测局域网 → 运行中实例 → 首个实例」顺序挑选默认开房实例 ID。 */
export function pickDefaultHostInstanceId(
  instances: InstanceSummary[],
  sessions: Record<string, SessionSnapshot>,
  lanOffer: LanOffer | null,
): string {
  if (lanOffer && instances.some((item) => item.id === lanOffer.instanceId)) {
    return lanOffer.instanceId;
  }
  const running = instances.find((item) => {
    const session = sessions[item.id];
    return session !== undefined && isActive(session);
  });
  if (running) return running.id;
  return instances[0]?.id ?? "";
}

/** 生成局域网检测快照的稳定唯一标识。 */
export function lanOfferKey(offer: Pick<LanOffer, "instanceId" | "port">): string {
  return `${offer.instanceId}:${offer.port}`;
}
