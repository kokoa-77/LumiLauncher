import { LogOut, Users } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { unwrap } from "@/lib/api";
import { commands, type LinkSnapshot } from "@/lib/bindings";
import { formatManifestEnvSummary, isGuestAccountMismatched, normalizeUuid } from "@/lib/linkGuest";
import { rejoinGuestRoom } from "@/lib/linkGuestActions";
import { reportError } from "@/lib/report";
import { useAccountStore, useCurrentAccount } from "@/stores/accounts";
import { useLinkStore } from "@/stores/link";
import { Button } from "../ui/Button";
import { LightSpinner } from "../ui/LightSpinner";
import { Notice } from "../ui/Notice";
import { SectionTitle } from "../ui/SectionTitle";
import { Tag } from "../ui/Tag";

/** 访客房间面板卡片：展示连接进度、房主状态、账号一致性检查、成员摘要与离开操作。 */
export function LinkGuestRoomCard({ snapshot }: { snapshot: LinkSnapshot }) {
  const { t } = useTranslation();
  const accounts = useAccountStore((s) => s.accounts);
  const selectAccount = useAccountStore((s) => s.select);
  const setAddOpen = useAccountStore((s) => s.setAddOpen);
  const currentAccount = useCurrentAccount();
  const applySnapshot = useLinkStore((s) => s.applySnapshot);
  const clearGuestRoomCode = useLinkStore((s) => s.clearGuestRoomCode);
  const rejoining = useLinkStore((s) => s.guestRejoining);

  const [leaving, setLeaving] = useState(false);
  const [switchingAccount, setSwitchingAccount] = useState(false);

  const handleLeave = async () => {
    if (leaving) return;
    setLeaving(true);
    try {
      const next = unwrap(await commands.linkLeave());
      clearGuestRoomCode();
      applySnapshot(next);
    } catch (error: unknown) {
      reportError(error, "离开联机房间");
    } finally {
      setLeaving(false);
    }
  };

  const isConnectingOverlay =
    snapshot.phase === "checkingComponent" ||
    snapshot.phase === "startingTunnel" ||
    snapshot.phase === "closing" ||
    (snapshot.phase === "connectingGate" && snapshot.manifest === null);

  if (isConnectingOverlay) {
    const canCancel = snapshot.phase !== "closing";
    return (
      <section className="lumi-mat-card flex flex-wrap items-center justify-between gap-4 rounded-panel p-5">
        <div className="flex items-center gap-3">
          <LightSpinner className="size-5 shrink-0 text-accent" />
          <div>
            <p className="font-medium text-fg text-sm">{t(`link.phases.${snapshot.phase}`)}</p>
            <p className="mt-0.5 text-fg-muted text-xs">{t("link.guest.preparingHint")}</p>
          </div>
        </div>
        {canCancel && (
          <Button
            variant="secondary"
            size="sm"
            disabled={leaving}
            onClick={() => void handleLeave()}
          >
            {t("common.cancel")}
          </Button>
        )}
      </section>
    );
  }

  const accountMismatched = isGuestAccountMismatched(snapshot, currentAccount);
  const boundUuid = snapshot.boundAccountUuid ? normalizeUuid(snapshot.boundAccountUuid) : null;
  const boundAccountInStore = boundUuid
    ? (accounts.find((item) => normalizeUuid(item.uuid) === boundUuid) ?? null)
    : null;
  const boundDisplayName =
    snapshot.boundAccountName ?? boundAccountInStore?.name ?? t("link.guest.boundAccountFallback");

  const handleSwitchBack = async () => {
    if (!boundAccountInStore || switchingAccount) return;
    setSwitchingAccount(true);
    try {
      await selectAccount(boundAccountInStore.id);
    } catch (error: unknown) {
      reportError(error, "切换账号");
    } finally {
      setSwitchingAccount(false);
    }
  };

  const handleRejoinWithCurrent = () => {
    if (!currentAccount || rejoining) return;
    void rejoinGuestRoom(t("link.guest.reenterCodeHint"));
  };

  const phaseTone = snapshot.phase === "ready" ? "success" : "warning";
  const envSummary = snapshot.manifest
    ? formatManifestEnvSummary(snapshot.manifest, t("create.vanilla"))
    : null;
  const modCount = snapshot.manifest?.mods.length ?? 0;

  return (
    <section className="lumi-mat-card flex flex-col gap-5 rounded-panel p-5">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex flex-col gap-1.5">
          <div className="flex flex-wrap items-center gap-2">
            <SectionTitle
              title={t("link.guest.roomTitle", {
                host: snapshot.hostName ?? t("link.roles.host"),
              })}
            />
            <Tag tone={phaseTone}>{t(`link.phases.${snapshot.phase}`)}</Tag>
            <Tag tone="neutral">{t(`link.host.mode.${snapshot.tunnelMode}`)}</Tag>
          </div>
          <p className="text-fg-muted text-xs">
            {envSummary ? `${envSummary} · ` : ""}
            {t("link.guest.roomModsCount", { count: modCount })}
            {snapshot.boundAccountName
              ? ` · ${t("link.guest.boundAccountTag", { name: snapshot.boundAccountName })}`
              : ""}
          </p>
        </div>

        <Button
          variant="danger"
          size="sm"
          disabled={leaving || rejoining}
          onClick={() => void handleLeave()}
        >
          <LogOut className="size-4" aria-hidden />
          {leaving ? t("link.guest.leavingBtn") : t("link.guest.leaveBtn")}
        </Button>
      </div>

      {accountMismatched && (
        <Notice
          tone="warning"
          role="alert"
          title={t("link.guest.accountChangedTitle")}
          footer={
            currentAccount ? (
              <>
                {boundAccountInStore && (
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={switchingAccount || rejoining}
                    onClick={() => void handleSwitchBack()}
                  >
                    {t("link.guest.switchBackBtn", { name: boundDisplayName })}
                  </Button>
                )}
                <Button
                  variant="primary"
                  size="sm"
                  disabled={rejoining || switchingAccount}
                  onClick={handleRejoinWithCurrent}
                >
                  {rejoining ? <LightSpinner className="size-4" /> : null}
                  {t("link.guest.rejoinBtn")}
                </Button>
              </>
            ) : (
              <Button variant="primary" size="sm" onClick={() => setAddOpen(true)}>
                {t("link.host.signInBtn")}
              </Button>
            )
          }
        >
          {t("link.guest.accountChangedBody", { name: boundDisplayName })}
        </Notice>
      )}

      {snapshot.phase === "connectingGate" && (
        <Notice tone="warning" title={t("link.guest.reconnectingTitle")}>
          {t("link.guest.reconnectingBody")}
        </Notice>
      )}

      {snapshot.phase === "hostAway" && (
        <Notice tone="warning" title={t("link.guest.hostAwayTitle")}>
          {t("link.guest.hostAwayBody")}
        </Notice>
      )}

      <div className="flex flex-col gap-2 border-line border-t pt-3">
        <SectionTitle title={t("link.host.membersTitle")} count={snapshot.players.length} />

        {snapshot.players.length === 0 ? (
          <div className="flex items-center gap-2 text-fg-muted text-xs">
            <Users className="size-4 shrink-0" aria-hidden />
            <span>{t("link.guest.membersEmpty")}</span>
          </div>
        ) : (
          <div className="flex flex-wrap gap-2">
            {snapshot.players.map((player) => (
              <div
                key={player.uuid}
                className="lumi-mat-well flex items-center gap-2 rounded-row px-3 py-1.5 text-xs"
              >
                <span className="font-medium text-fg">{player.name}</span>
                <Tag tone={player.online ? "success" : "neutral"}>
                  {player.online ? t("link.host.memberOnline") : t("link.host.memberOffline")}
                </Tag>
              </div>
            ))}
          </div>
        )}
      </div>
    </section>
  );
}
