import { Users, UserX } from "lucide-react";
import { useEffect, useMemo } from "react";
import { useTranslation } from "react-i18next";
import type { LinkPlayer } from "@/lib/bindings";
import {
  connectionTagTone,
  formatLatencyMs,
  latencyToneClass,
  normalizePlayerUuid,
  sortRoomPlayers,
  summarizePlayerConnections,
} from "@/lib/linkPlayers";
import { useAccountStore } from "@/stores/accounts";
import { useLinkStore } from "@/stores/link";
import { PlayerHead } from "../PlayerHead";
import { Button } from "../ui/Button";
import { HoverHint, Truncated } from "../ui/HoverCard";
import { LightSpinner } from "../ui/LightSpinner";
import { SectionTitle } from "../ui/SectionTitle";
import { Tag } from "../ui/Tag";

/** 联机房间成员列表：展示正版头像、直连/中转 Tag、lumi-num 延迟以及房主端请出操作。 */
export function LinkPlayerList({
  role,
  players,
  maxPlayers,
  selfUuid = null,
  kickingUuid = null,
  onKickPlayer,
}: {
  role: "host" | "guest";
  players: LinkPlayer[];
  maxPlayers?: number;
  selfUuid?: string | null;
  kickingUuid?: string | null;
  onKickPlayer?: (player: LinkPlayer) => void;
}) {
  const { t } = useTranslation();
  const accounts = useAccountStore((s) => s.accounts);
  const skins = useAccountStore((s) => s.skins);
  const playerAvatars = useLinkStore((s) => s.playerAvatars);
  const loadPlayerAvatar = useLinkStore((s) => s.loadPlayerAvatar);

  const sortedPlayers = useMemo(() => sortRoomPlayers(players, selfUuid), [players, selfUuid]);
  const summary = useMemo(() => summarizePlayerConnections(players), [players]);
  const normalizedSelf = selfUuid ? normalizePlayerUuid(selfUuid) : "";

  useEffect(() => {
    for (const player of players) {
      loadPlayerAvatar(player.uuid);
    }
  }, [loadPlayerAvatar, players]);

  const localSkinByUuid = useMemo(() => {
    const map = new Map<string, string>();
    for (const account of accounts) {
      if (!account.skinHash) continue;
      const skinUrl = skins[account.skinHash];
      if (!skinUrl) continue;
      const key = normalizePlayerUuid(account.uuid);
      if (key) map.set(key, skinUrl);
    }
    return map;
  }, [accounts, skins]);

  return (
    <div className="flex flex-col gap-3 border-line border-t pt-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <SectionTitle title={t("link.players.title")} count={players.length} />
        <div className="flex flex-wrap items-center gap-1.5">
          {summary.direct > 0 && (
            <Tag tone="success">{t("link.players.directCountTag", { count: summary.direct })}</Tag>
          )}
          {summary.relay > 0 && (
            <Tag tone="warning">{t("link.players.relayCountTag", { count: summary.relay })}</Tag>
          )}
          {role === "host" && maxPlayers !== undefined && (
            <Tag tone="neutral">{t("link.host.maxPlayersTag", { count: maxPlayers })}</Tag>
          )}
        </div>
      </div>

      {sortedPlayers.length === 0 ? (
        <div className="lumi-mat-well flex items-center gap-2.5 rounded-panel px-4 py-3 text-fg-muted text-xs">
          <Users className="size-4 shrink-0" aria-hidden />
          <span>
            {role === "host" ? t("link.players.emptyHost") : t("link.players.emptyGuest")}
          </span>
        </div>
      ) : (
        <ul className="flex flex-col gap-2">
          {sortedPlayers.map((player) => {
            const normUuid = normalizePlayerUuid(player.uuid);
            const isSelf = normalizedSelf !== "" && normUuid === normalizedSelf;
            const skin = localSkinByUuid.get(normUuid) ?? playerAvatars[normUuid] ?? null;
            const kickingThis = kickingUuid === player.uuid;
            const latencyText = formatLatencyMs(player.latencyMs, player.online);
            const latencyClass = latencyToneClass(player.latencyMs, player.online);

            return (
              <li
                key={player.uuid}
                className="lumi-mat-well flex flex-wrap items-center justify-between gap-3 rounded-row px-3.5 py-2.5"
              >
                <div className="flex min-w-0 flex-1 items-center gap-3">
                  <PlayerHead
                    name={player.name}
                    skin={skin}
                    className="size-8 shrink-0 rounded-pixel"
                  />
                  <div className="flex min-w-0 flex-wrap items-center gap-2">
                    <Truncated
                      text={player.name}
                      className="max-w-44 truncate font-medium text-fg text-sm"
                    />
                    {isSelf && <Tag tone="accent">{t("link.players.selfBadge")}</Tag>}
                    <Tag tone={player.online ? "success" : "warning"}>
                      {player.online ? t("link.players.online") : t("link.players.offline")}
                    </Tag>
                  </div>
                </div>

                <div className="flex shrink-0 items-center gap-2.5">
                  <HoverHint hint={t(`link.players.connectionHint.${player.connection}`)}>
                    <Tag tone={connectionTagTone(player.connection)}>
                      {t(`link.players.connection.${player.connection}`)}
                    </Tag>
                  </HoverHint>

                  <HoverHint hint={t("link.players.latencyHint")}>
                    <span
                      className={`inline-block min-w-14 text-right font-mono text-xs lumi-num ${latencyClass}`}
                    >
                      {latencyText}
                    </span>
                  </HoverHint>

                  {role === "host" && onKickPlayer && !isSelf && (
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={kickingUuid !== null}
                      onClick={() => onKickPlayer(player)}
                    >
                      {kickingThis ? (
                        <LightSpinner className="size-4" />
                      ) : (
                        <UserX className="size-4" aria-hidden />
                      )}
                      {t("link.players.kickBtn")}
                    </Button>
                  )}
                </div>
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
