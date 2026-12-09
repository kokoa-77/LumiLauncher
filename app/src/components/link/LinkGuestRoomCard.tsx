import { Check, Copy, LogOut, PackagePlus, Play, Users } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { unwrap } from "@/lib/api";
import { commands, type LinkSnapshot } from "@/lib/bindings";
import {
  buildProxyAddress,
  formatManifestEnvSummary,
  getCompatibleInstances,
  hasActionableModDiff,
  isGuestAccountMismatched,
  normalizeUuid,
  pickDefaultGuestInstanceId,
} from "@/lib/linkGuest";
import { rejoinGuestRoom } from "@/lib/linkGuestActions";
import { reportError } from "@/lib/report";
import { useAccountStore, useCurrentAccount } from "@/stores/accounts";
import { isActive, useGameStore } from "@/stores/game";
import { useLinkStore } from "@/stores/link";
import { Button } from "../ui/Button";
import { EmptyState } from "../ui/EmptyState";
import { Field } from "../ui/Field";
import { LightSpinner } from "../ui/LightSpinner";
import { Notice } from "../ui/Notice";
import { SectionTitle } from "../ui/SectionTitle";
import { Select } from "../ui/Select";
import { Tag } from "../ui/Tag";
import { LinkManifestDiffPanel } from "./LinkManifestDiffPanel";

/** 访客房间面板卡片：展示连接进度、账号检查、兼容实例与清单对比、启动游戏或运行中直连复制。 */
export function LinkGuestRoomCard({ snapshot }: { snapshot: LinkSnapshot }) {
  const { t } = useTranslation();
  const accounts = useAccountStore((s) => s.accounts);
  const selectAccount = useAccountStore((s) => s.select);
  const setAddOpen = useAccountStore((s) => s.setAddOpen);
  const setStartNew = useAccountStore((s) => s.setStartNew);
  const currentAccount = useCurrentAccount();

  const instances = useGameStore((s) => s.instances);
  const instancesLoaded = useGameStore((s) => s.instancesLoaded);
  const sessions = useGameStore((s) => s.sessions);
  const pendingLaunches = useGameStore((s) => s.pendingLaunches);
  const refreshInstances = useGameStore((s) => s.refreshInstances);
  const launchLink = useGameStore((s) => s.launchLink);

  const applySnapshot = useLinkStore((s) => s.applySnapshot);
  const clearGuestRoomCode = useLinkStore((s) => s.clearGuestRoomCode);
  const rejoining = useLinkStore((s) => s.guestRejoining);

  const [leaving, setLeaving] = useState(false);
  const [switchingAccount, setSwitchingAccount] = useState(false);
  const [selectedInstanceId, setSelectedInstanceId] = useState("");
  const [copiedAddr, setCopiedAddr] = useState(false);
  const copyTimerRef = useRef<number>(0);

  useEffect(() => {
    if (!instancesLoaded) {
      void refreshInstances();
    }
  }, [instancesLoaded, refreshInstances]);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current) window.clearTimeout(copyTimerRef.current);
    };
  }, []);

  const matchedId = snapshot.matchedInstance?.instanceId ?? null;
  const compatibleInstances = useMemo(
    () => getCompatibleInstances(instances, snapshot.manifest, matchedId, sessions),
    [instances, matchedId, sessions, snapshot.manifest],
  );

  const effectiveInstanceId = useMemo(() => {
    if (selectedInstanceId && compatibleInstances.some((item) => item.id === selectedInstanceId)) {
      return selectedInstanceId;
    }
    return pickDefaultGuestInstanceId(compatibleInstances, matchedId);
  }, [compatibleInstances, matchedId, selectedInstanceId]);

  const instanceOptions = useMemo(
    () =>
      compatibleInstances.map((item) => {
        const details = [item.gameVersion, item.loader].filter(Boolean).join(" · ");
        const tags: string[] = [];
        if (item.id === matchedId) tags.push(t("link.guest.recommendedTag"));
        const session = sessions[item.id];
        if (session && isActive(session)) tags.push(t("link.host.runningInstanceTag"));
        const suffix = tags.length > 0 ? ` · ${tags.join(" · ")}` : "";
        return {
          value: item.id,
          label: `${item.name} (${details})${suffix}`,
        };
      }),
    [compatibleInstances, matchedId, sessions, t],
  );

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

  const proxyAddress =
    snapshot.localProxyPort !== null ? buildProxyAddress(snapshot.localProxyPort) : null;

  const handleCopyProxy = async () => {
    if (!proxyAddress) return;
    try {
      await navigator.clipboard.writeText(proxyAddress);
      setCopiedAddr(true);
      toast.success(t("link.guest.proxyCopiedToast"));
      if (copyTimerRef.current) window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = window.setTimeout(() => setCopiedAddr(false), 2000);
    } catch (error: unknown) {
      reportError(error, t("link.guest.copyProxyBtn"));
    }
  };

  const phaseTone = snapshot.phase === "ready" ? "success" : "warning";
  const envSummary = snapshot.manifest
    ? formatManifestEnvSummary(snapshot.manifest, t("create.vanilla"))
    : null;
  const modCount = snapshot.manifest?.mods.length ?? 0;

  const selectedIsMatched = Boolean(
    snapshot.matchedInstance && effectiveInstanceId === snapshot.matchedInstance.instanceId,
  );
  const hasActionableDiff =
    selectedIsMatched && snapshot.matchedInstance
      ? hasActionableModDiff(snapshot.matchedInstance.diff)
      : false;

  const anyRunning = Object.values(sessions).some((s) => isActive(s));
  const selectedRunning =
    effectiveInstanceId !== "" &&
    Boolean(sessions[effectiveInstanceId] && isActive(sessions[effectiveInstanceId]));
  const showRunningCopyOnly = (selectedRunning || anyRunning) && proxyAddress !== null;
  const launching = effectiveInstanceId !== "" && pendingLaunches[effectiveInstanceId] === true;
  const canPlay =
    effectiveInstanceId !== "" &&
    !accountMismatched &&
    snapshot.phase === "ready" &&
    !launching &&
    !rejoining;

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

      {!instancesLoaded ? (
        <div className="flex justify-center py-4">
          <LightSpinner className="size-5 text-fg-muted" />
        </div>
      ) : compatibleInstances.length > 0 && snapshot.manifest ? (
        <div className="flex flex-col gap-4 border-line border-t pt-4">
          <Field label={t("link.guest.instanceLabel")} hint={t("link.guest.instanceHint")}>
            <Select
              label={t("link.guest.instanceLabel")}
              value={effectiveInstanceId}
              options={instanceOptions}
              onChange={setSelectedInstanceId}
              disabled={launching || rejoining}
              searchable={compatibleInstances.length > 6}
              searchPlaceholder={t("link.host.instanceSearchPlaceholder")}
              emptySearchText={t("link.host.instanceSearchEmpty")}
            />
          </Field>

          {selectedIsMatched && snapshot.matchedInstance ? (
            <LinkManifestDiffPanel
              manifest={snapshot.manifest}
              diff={snapshot.matchedInstance.diff}
            />
          ) : (
            <Notice tone="info">{t("link.guest.manualInstanceNotice")}</Notice>
          )}
        </div>
      ) : (
        <EmptyState
          icon={PackagePlus}
          title={t("link.guest.noMatchTitle")}
          hint={t("link.guest.noMatchHint", { env: envSummary ?? "" })}
          action={
            <Button variant="primary" size="md" onClick={() => setStartNew(true)}>
              {t("link.guest.createInstanceBtn")}
            </Button>
          }
        />
      )}

      {showRunningCopyOnly ? (
        <div className="flex flex-col gap-3 border-line border-t pt-4">
          <Notice tone="info" title={t("link.guest.gameRunningTitle")}>
            {t("link.guest.gameRunningBody")}
          </Notice>
          <div className="lumi-mat-well flex flex-wrap items-center justify-between gap-3 rounded-panel px-4 py-3">
            <code className="select-all font-mono font-semibold text-base text-fg tracking-wider lumi-num">
              {proxyAddress}
            </code>
            <Button variant="primary" size="md" onClick={() => void handleCopyProxy()}>
              {copiedAddr ? (
                <Check className="size-4" aria-hidden />
              ) : (
                <Copy className="size-4" aria-hidden />
              )}
              {copiedAddr ? t("link.host.copiedBtn") : t("link.guest.copyProxyBtn")}
            </Button>
          </div>
        </div>
      ) : (
        compatibleInstances.length > 0 && (
          <div className="flex flex-wrap items-center justify-between gap-3 border-line border-t pt-4">
            <div className="flex flex-wrap items-center gap-2">
              {proxyAddress && (
                <div className="flex items-center gap-1.5 text-fg-muted text-xs">
                  <span>{t("link.guest.proxyFallbackLabel")}</span>
                  <code className="font-mono text-fg lumi-num">{proxyAddress}</code>
                  <Button variant="ghost" size="sm" onClick={() => void handleCopyProxy()}>
                    {copiedAddr ? (
                      <Check className="size-4" aria-hidden />
                    ) : (
                      <Copy className="size-4" aria-hidden />
                    )}
                    {copiedAddr ? t("link.host.copiedBtn") : t("link.guest.copyProxyBtn")}
                  </Button>
                </div>
              )}
            </div>

            <Button
              variant="primary"
              size="md"
              disabled={!canPlay}
              onClick={() => void launchLink(effectiveInstanceId)}
            >
              {launching ? (
                <LightSpinner className="size-4" />
              ) : (
                <Play className="size-4" aria-hidden />
              )}
              {launching
                ? t("link.guest.launchingBtn")
                : hasActionableDiff
                  ? t("link.guest.playAnywayBtn")
                  : t("link.guest.playBtn")}
            </Button>
          </div>
        )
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
