import type { ConnectionKind, LinkPhase, LinkPlayer } from "@/lib/bindings";

/** 将 UUID 规范化为无横杠小写十六进制串，便于前后端与账户缓存一致索引。 */
export function normalizePlayerUuid(uuid: string): string {
  return uuid.trim().replaceAll("-", "").toLowerCase();
}

/** 格式化联机延迟显示（离线或未知时统一展示破折号）。 */
export function formatLatencyMs(latencyMs: number | null, online: boolean): string {
  if (!online || latencyMs === null || !Number.isFinite(latencyMs) || latencyMs < 0) {
    return "—";
  }
  return `${Math.round(latencyMs)} ms`;
}

/** 按延迟区间返回对应的设计系统语义字色类。 */
export function latencyToneClass(latencyMs: number | null, online: boolean): string {
  if (!online || latencyMs === null || !Number.isFinite(latencyMs) || latencyMs < 0) {
    return "text-fg-muted";
  }
  if (latencyMs <= 80) return "text-success";
  if (latencyMs <= 180) return "text-warning";
  return "text-danger";
}

/** 将传输方式映射为 `ui/Tag` 语义色调（直连绿、中转琥珀、其余中性）。 */
export function connectionTagTone(connection: ConnectionKind): "success" | "warning" | "neutral" {
  if (connection === "direct") return "success";
  if (connection === "relay") return "warning";
  return "neutral";
}

/** 将联机阶段映射为标题栏 `ui/Tag` 语义色调（就绪主色、异常危险色、其余中性）。 */
export function linkPhaseTagTone(phase: LinkPhase): "accent" | "danger" | "neutral" {
  if (phase === "ready") return "accent";
  if (phase === "error") return "danger";
  return "neutral";
}

/** 稳定排序房间玩家：本人最前 → 在线优先 → 延迟由低到高 → 用户名升序（不修改原数组）。 */
export function sortRoomPlayers(players: LinkPlayer[], selfUuid: string | null): LinkPlayer[] {
  const normalizedSelf = selfUuid ? normalizePlayerUuid(selfUuid) : "";
  return [...players].sort((a, b) => {
    const aSelf = normalizedSelf !== "" && normalizePlayerUuid(a.uuid) === normalizedSelf;
    const bSelf = normalizedSelf !== "" && normalizePlayerUuid(b.uuid) === normalizedSelf;
    if (aSelf !== bSelf) return aSelf ? -1 : 1;

    if (a.online !== b.online) return a.online ? -1 : 1;

    if (a.online && b.online) {
      const aLat = a.latencyMs ?? Number.POSITIVE_INFINITY;
      const bLat = b.latencyMs ?? Number.POSITIVE_INFINITY;
      if (aLat !== bLat) return aLat - bLat;
    }

    return a.name.localeCompare(b.name, undefined, { sensitivity: "base" });
  });
}

/** 汇总当前房间成员在线人数与直连 / 中转分布。 */
export function summarizePlayerConnections(players: LinkPlayer[]): {
  total: number;
  online: number;
  direct: number;
  relay: number;
} {
  let online = 0;
  let direct = 0;
  let relay = 0;
  for (const player of players) {
    if (!player.online) continue;
    online += 1;
    if (player.connection === "direct") direct += 1;
    else if (player.connection === "relay") relay += 1;
  }
  return {
    total: players.length,
    online,
    direct,
    relay,
  };
}
