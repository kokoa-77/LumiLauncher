import { Check, Copy, Pencil, Power, Radio } from "lucide-react";
import { type FormEvent, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { CommandError, unwrap } from "@/lib/api";
import { getBackendErrorMessage } from "@/lib/backendErrors";
import { commands, type LinkPlayer, type LinkSnapshot } from "@/lib/bindings";
import { formatCountdown, parseLanPortInput } from "@/lib/linkHost";
import { logError, reportError } from "@/lib/report";
import { useAppStore } from "@/stores/app";
import { useGameStore } from "@/stores/game";
import { useLinkStore } from "@/stores/link";
import { Button } from "../ui/Button";
import { Dialog } from "../ui/Dialog";
import { TextInput } from "../ui/Field";
import { LightSpinner } from "../ui/LightSpinner";
import { Notice } from "../ui/Notice";
import { SectionTitle } from "../ui/SectionTitle";
import { Tag } from "../ui/Tag";
import { LinkPlayerList } from "./LinkPlayerList";

/** 房主房间管理卡片：展示房间码一键复制、局域网开放/离开状态、手动填端口与成员摘要。 */
export function LinkHostRoomCard({ snapshot }: { snapshot: LinkSnapshot }) {
  const { t } = useTranslation();
  const instances = useGameStore((s) => s.instances);
  const maxPlayers = useAppStore((s) => s.settings?.link.maxPlayers ?? 8);
  const applySnapshot = useLinkStore((s) => s.applySnapshot);

  const [closing, setClosing] = useState(false);
  const [copied, setCopied] = useState(false);
  const [editingPort, setEditingPort] = useState(false);
  const [portDraft, setPortDraft] = useState("");
  const [portValidationError, setPortValidationError] = useState<
    "emptyPort" | "invalidPort" | null
  >(null);
  const [portBackendError, setPortBackendError] = useState<string | null>(null);
  const [settingPort, setSettingPort] = useState(false);
  const [kickTarget, setKickTarget] = useState<LinkPlayer | null>(null);
  const [kickingUuid, setKickingUuid] = useState<string | null>(null);
  const [closeConfirmOpen, setCloseConfirmOpen] = useState(false);
  const copyTimerRef = useRef<number>(0);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current) window.clearTimeout(copyTimerRef.current);
    };
  }, []);

  useEffect(() => {
    if (snapshot.phase === "ready") {
      setEditingPort(false);
      setPortBackendError(null);
      setPortValidationError(null);
    }
  }, [snapshot.phase, snapshot.lanOffer?.port]);

  useEffect(() => {
    if (kickTarget && !snapshot.players.some((player) => player.uuid === kickTarget.uuid)) {
      setKickTarget(null);
    }
  }, [kickTarget, snapshot.players]);

  const hostInstance = useMemo(() => {
    if (!snapshot.hostInstanceId) return null;
    return instances.find((item) => item.id === snapshot.hostInstanceId) ?? null;
  }, [instances, snapshot.hostInstanceId]);

  const handleClose = async () => {
    if (closing) return;
    setClosing(true);
    try {
      const next = unwrap(await commands.linkHostClose());
      setCloseConfirmOpen(false);
      applySnapshot(next);
    } catch (error: unknown) {
      reportError(error, "关闭联机房间");
    } finally {
      setClosing(false);
    }
  };

  const handleRequestClose = () => {
    if (closing) return;
    if (snapshot.players.length > 0) {
      setCloseConfirmOpen(true);
      return;
    }
    void handleClose();
  };

  const handleConfirmKick = async () => {
    if (!kickTarget || kickingUuid !== null) return;
    const target = kickTarget;
    setKickingUuid(target.uuid);
    try {
      const next = unwrap(await commands.linkKick(target.uuid));
      applySnapshot(next);
      setKickTarget(null);
      toast.success(t("link.players.kickedToast", { name: target.name }));
    } catch (error: unknown) {
      reportError(error, "请出联机玩家");
    } finally {
      setKickingUuid(null);
    }
  };

  const handleCopyCode = async () => {
    if (!snapshot.roomCode) return;
    try {
      await navigator.clipboard.writeText(snapshot.roomCode);
      setCopied(true);
      toast.success(t("link.host.roomCodeCopied"));
      if (copyTimerRef.current) window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = window.setTimeout(() => setCopied(false), 2000);
    } catch (error: unknown) {
      reportError(error, t("link.host.copyRoomCode"));
    }
  };

  const handleSubmitPort = async (event: FormEvent) => {
    event.preventDefault();
    const parsed = parseLanPortInput(portDraft, true);
    if (!parsed.ok) {
      setPortValidationError(parsed.code);
      setPortBackendError(null);
      return;
    }
    if (parsed.port === null) return;
    setPortValidationError(null);
    setPortBackendError(null);
    setSettingPort(true);
    try {
      const next = unwrap(await commands.linkHostSetPort(parsed.port));
      applySnapshot(next);
      setPortDraft("");
      setEditingPort(false);
      toast.success(t("link.host.portAppliedToast", { port: parsed.port }));
    } catch (error: unknown) {
      if (error instanceof CommandError) {
        logError(error, "设置局域网端口");
        setPortBackendError(getBackendErrorMessage(error));
      } else {
        reportError(error, "设置局域网端口");
      }
    } finally {
      setSettingPort(false);
    }
  };

  if (
    snapshot.phase === "checkingComponent" ||
    snapshot.phase === "startingTunnel" ||
    snapshot.phase === "closing"
  ) {
    const canCancel = snapshot.phase !== "closing";
    return (
      <section className="lumi-mat-card flex flex-wrap items-center justify-between gap-4 rounded-panel p-5">
        <div className="flex items-center gap-3">
          <LightSpinner className="size-5 shrink-0 text-accent" />
          <div>
            <p className="font-medium text-fg text-sm">{t(`link.phases.${snapshot.phase}`)}</p>
            <p className="mt-0.5 text-fg-muted text-xs">{t("link.host.preparingHint")}</p>
          </div>
        </div>
        {canCancel && (
          <Button
            variant="secondary"
            size="sm"
            disabled={closing}
            onClick={() => void handleClose()}
          >
            {t("common.cancel")}
          </Button>
        )}
      </section>
    );
  }

  const phaseTone = snapshot.phase === "ready" ? "success" : "warning";
  const showManualForm =
    snapshot.phase === "waitingLan" || snapshot.phase === "hostAway" || editingPort;
  const modCount = snapshot.manifest?.mods.length ?? 0;

  return (
    <section className="lumi-mat-card flex flex-col gap-5 rounded-panel p-5">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex flex-col gap-1.5">
          <div className="flex flex-wrap items-center gap-2">
            <SectionTitle title={t("link.host.roomTitle")} />
            <Tag tone={phaseTone}>{t(`link.phases.${snapshot.phase}`)}</Tag>
            <Tag tone="neutral">{t(`link.host.mode.${snapshot.tunnelMode}`)}</Tag>
          </div>
          <p className="text-fg-muted text-xs">
            {hostInstance ? hostInstance.name : snapshot.hostInstanceId}
            {snapshot.manifest &&
              ` · ${snapshot.manifest.gameVersion}${
                snapshot.manifest.loader
                  ? ` · ${snapshot.manifest.loader.kind} ${snapshot.manifest.loader.version}`
                  : ""
              }`}
          </p>
        </div>

        <Button variant="danger" size="sm" disabled={closing} onClick={handleRequestClose}>
          <Power className="size-4" aria-hidden />
          {closing ? t("link.host.closingBtn") : t("link.host.closeBtn")}
        </Button>
      </div>

      {snapshot.roomCode && (
        <div className="flex flex-col gap-2">
          <span className="font-medium text-fg text-xs">{t("link.host.roomCodeLabel")}</span>
          <div className="lumi-mat-well flex flex-wrap items-center justify-between gap-3 rounded-panel px-4 py-3">
            <code className="select-all break-all font-mono font-semibold text-fg text-xl tracking-wider lumi-num">
              {snapshot.roomCode}
            </code>
            <Button variant="primary" size="md" onClick={() => void handleCopyCode()}>
              {copied ? (
                <Check className="size-4" aria-hidden />
              ) : (
                <Copy className="size-4" aria-hidden />
              )}
              {copied ? t("link.host.copiedBtn") : t("link.host.copyRoomCode")}
            </Button>
          </div>
          <p className="text-fg-muted text-xs">
            {snapshot.tunnelMode === "privacy"
              ? t("link.host.privacyCodeHint")
              : t("link.host.shareCodeHint")}
          </p>
        </div>
      )}

      {snapshot.phase === "ready" && snapshot.lanOffer && (
        <Notice
          tone="success"
          icon={Radio}
          title={t("link.host.lanReadyTitle")}
          action={
            <Button
              variant="ghost"
              size="sm"
              onClick={() => {
                setEditingPort((prev) => !prev);
                setPortBackendError(null);
                setPortValidationError(null);
              }}
            >
              <Pencil className="size-4" aria-hidden />
              {editingPort ? t("common.cancel") : t("link.host.changePortBtn")}
            </Button>
          }
        >
          <span>{t("link.host.lanReadyPortPrefix")} </span>
          <span className="font-mono font-semibold text-fg lumi-num">{snapshot.lanOffer.port}</span>{" "}
          <span>{t("link.host.lanReadyModsSuffix", { count: modCount })}</span>
        </Notice>
      )}

      {snapshot.phase === "waitingLan" && (
        <Notice tone="warning" title={t("link.host.waitingLanTitle")}>
          {t("link.host.waitingLanBody")}
        </Notice>
      )}

      {snapshot.phase === "hostAway" && (
        <Notice tone="warning" title={t("link.host.hostAwayTitle")}>
          <span>{t("link.host.hostAwayBodyPrefix")} </span>
          {snapshot.hostAwayRemainingSecs !== null && (
            <span className="font-mono font-semibold text-fg lumi-num">
              {formatCountdown(snapshot.hostAwayRemainingSecs)}{" "}
            </span>
          )}
          <span>{t("link.host.hostAwayBodySuffix")}</span>
        </Notice>
      )}

      {showManualForm && (
        <form
          onSubmit={(event) => void handleSubmitPort(event)}
          className="lumi-mat-well flex flex-col gap-2 rounded-panel p-3.5"
        >
          <div className="flex flex-wrap items-center gap-2">
            <div className="min-w-48 flex-1">
              <TextInput
                value={portDraft}
                onChange={(event) => {
                  setPortDraft(event.target.value);
                  if (portValidationError) setPortValidationError(null);
                  if (portBackendError) setPortBackendError(null);
                }}
                placeholder={t("link.host.manualPortPlaceholder")}
                inputMode="numeric"
                aria-label={t("link.host.manualPortLabel")}
                disabled={settingPort}
                className="font-mono lumi-num"
              />
            </div>
            <Button type="submit" variant="outline" size="md" disabled={settingPort}>
              {settingPort ? <LightSpinner className="size-4" /> : null}
              {t("link.host.applyPortBtn")}
            </Button>
          </div>
          {(portValidationError || portBackendError) && (
            <p className="text-danger text-xs" role="alert">
              {portValidationError
                ? t(`link.host.portError.${portValidationError}`)
                : portBackendError}
            </p>
          )}
        </form>
      )}

      <LinkPlayerList
        role="host"
        players={snapshot.players}
        maxPlayers={maxPlayers}
        kickingUuid={kickingUuid}
        onKickPlayer={setKickTarget}
      />

      <Dialog
        open={kickTarget !== null}
        onClose={() => {
          if (kickingUuid === null) setKickTarget(null);
        }}
        title={t("link.players.kickDialogTitle")}
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={kickingUuid !== null}
              onClick={() => setKickTarget(null)}
            >
              {t("common.cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              disabled={kickingUuid !== null}
              onClick={() => void handleConfirmKick()}
            >
              {kickingUuid !== null ? <LightSpinner className="size-4" /> : null}
              {t("link.players.kickConfirmBtn")}
            </Button>
          </>
        }
      >
        <p className="text-fg-muted text-sm leading-relaxed">
          {t("link.players.kickDialogBody", { name: kickTarget?.name ?? "" })}
        </p>
      </Dialog>

      <Dialog
        open={closeConfirmOpen}
        onClose={() => {
          if (!closing) setCloseConfirmOpen(false);
        }}
        title={t("link.host.closeConfirmTitle")}
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={closing}
              onClick={() => setCloseConfirmOpen(false)}
            >
              {t("common.cancel")}
            </Button>
            <Button
              variant="danger"
              size="sm"
              disabled={closing}
              onClick={() => void handleClose()}
            >
              {closing ? <LightSpinner className="size-4" /> : null}
              {t("link.host.closeConfirmBtn")}
            </Button>
          </>
        }
      >
        <p className="text-fg-muted text-sm leading-relaxed">
          {t("link.host.closeConfirmBody", { count: snapshot.players.length })}
        </p>
      </Dialog>
    </section>
  );
}
