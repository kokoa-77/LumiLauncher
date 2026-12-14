import { Play, Radio, Settings2 } from "lucide-react";
import { type FormEvent, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { CommandError, unwrap } from "@/lib/api";
import { commands, type LinkSnapshot } from "@/lib/bindings";
import { parseLanPortInput, pickDefaultHostInstanceId } from "@/lib/linkHost";
import { logError, reportError } from "@/lib/report";
import { useAccountStore, useCurrentAccount } from "@/stores/accounts";
import { useAppStore } from "@/stores/app";
import { isActive, showLaunchAuthIssue, useGameStore } from "@/stores/game";
import { useLinkStore } from "@/stores/link";
import { LumiIcon } from "../art/LumiIcon";
import { Button } from "../ui/Button";
import { Field, TextInput } from "../ui/Field";
import { IconTile } from "../ui/IconTile";
import { LightSpinner } from "../ui/LightSpinner";
import { Notice } from "../ui/Notice";
import { SectionTitle } from "../ui/SectionTitle";
import { Select } from "../ui/Select";
import { Tag } from "../ui/Tag";

/** 空闲态房主开房入口卡片：自动推荐运行中实例与局域网端口，支持手动补录端口与校验。 */
export function LinkHostEntryCard({
  snapshot,
  preferredInstanceId,
  onOpenSettings,
}: {
  snapshot: LinkSnapshot;
  preferredInstanceId?: string | null;
  onOpenSettings: () => void;
}) {
  const { t } = useTranslation();
  const instances = useGameStore((s) => s.instances);
  const instancesLoaded = useGameStore((s) => s.instancesLoaded);
  const sessions = useGameStore((s) => s.sessions);
  const refreshInstances = useGameStore((s) => s.refreshInstances);
  const currentAccount = useCurrentAccount();
  const setAddOpen = useAccountStore((s) => s.setAddOpen);
  const linkSettings = useAppStore((s) => s.settings?.link ?? null);
  const applySnapshot = useLinkStore((s) => s.applySnapshot);
  const refreshLink = useLinkStore((s) => s.refresh);

  const recommendedId = useMemo(
    () => pickDefaultHostInstanceId(instances, sessions, snapshot.lanOffer),
    [instances, sessions, snapshot.lanOffer],
  );
  const [selectedId, setSelectedId] = useState("");
  const [portInput, setPortInput] = useState("");
  const [portError, setPortError] = useState<"emptyPort" | "invalidPort" | null>(null);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!instancesLoaded) {
      void refreshInstances();
    }
  }, [instancesLoaded, refreshInstances]);

  const effectiveInstanceId = useMemo(() => {
    if (selectedId && instances.some((item) => item.id === selectedId)) {
      return selectedId;
    }
    if (preferredInstanceId && instances.some((item) => item.id === preferredInstanceId)) {
      return preferredInstanceId;
    }
    return recommendedId;
  }, [instances, preferredInstanceId, recommendedId, selectedId]);

  const instanceOptions = useMemo(() => {
    const runningIds = new Set(
      Object.values(sessions)
        .filter((s) => isActive(s))
        .map((s) => s.instanceId),
    );
    const sorted = [...instances].sort((a, b) => {
      const aRun = runningIds.has(a.id) ? 0 : 1;
      const bRun = runningIds.has(b.id) ? 0 : 1;
      if (aRun !== bRun) return aRun - bRun;
      return (b.lastPlayed ?? 0) - (a.lastPlayed ?? 0);
    });
    return sorted.map((item) => {
      const details = [item.gameVersion, item.loader].filter(Boolean).join(" · ");
      const runningTag = runningIds.has(item.id) ? ` · ${t("link.host.runningInstanceTag")}` : "";
      return {
        value: item.id,
        label: `${item.name} (${details})${runningTag}`,
      };
    });
  }, [instances, sessions, t]);

  const detectedInstanceName = useMemo(() => {
    const offer = snapshot.lanOffer;
    if (!offer) return null;
    return instances.find((item) => item.id === offer.instanceId)?.name ?? offer.instanceId;
  }, [instances, snapshot.lanOffer]);

  const modeLabel = linkSettings?.privacyMode
    ? t("link.host.mode.privacy")
    : linkSettings?.directOnly
      ? t("link.host.mode.directOnly")
      : t("link.host.mode.standard");
  const maxPlayers = linkSettings?.maxPlayers ?? 8;
  const componentReady = snapshot.component?.state === "installed";
  const hasAccount = currentAccount !== null;
  const canOpen = componentReady && hasAccount && effectiveInstanceId.length > 0 && !submitting;

  const openRoom = async (port: number | null) => {
    if (!canOpen) return;
    setSubmitting(true);
    try {
      const next = unwrap(await commands.linkHostOpen(effectiveInstanceId, port));
      applySnapshot(next);
    } catch (error: unknown) {
      if (error instanceof CommandError) {
        if (
          error.code.startsWith("auth.") &&
          showLaunchAuthIssue(error, () => void openRoom(port))
        ) {
          return;
        }
        if (error.code.startsWith("link.")) {
          logError(error, "开启联机房间");
          void refreshLink().catch((refreshErr: unknown) => logError(refreshErr, "刷新联机状态"));
          return;
        }
      }
      reportError(error, "开启联机房间");
    } finally {
      setSubmitting(false);
    }
  };

  const handleSubmit = (event: FormEvent) => {
    event.preventDefault();
    const parsed = parseLanPortInput(portInput, false);
    if (!parsed.ok) {
      setPortError(parsed.code);
      return;
    }
    setPortError(null);
    void openRoom(parsed.port);
  };

  return (
    <section className="lumi-mat-card flex flex-col gap-4 rounded-panel p-5">
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 flex-1 items-center gap-3">
          <IconTile icon={<LumiIcon name="link" size={20} active />} size={40} />
          <div className="min-w-0">
            <SectionTitle title={t("link.host.entryTitle")} />
            <p className="mt-0.5 text-fg-muted text-xs leading-relaxed">
              {t("link.host.entrySubtitle")}
            </p>
          </div>
        </div>
        <Button variant="ghost" size="sm" onClick={onOpenSettings}>
          <Settings2 className="size-4" aria-hidden />
          {t("link.host.adjustSettings")}
        </Button>
      </div>

      {snapshot.lanOffer && (
        <Notice tone="success" title={t("link.host.detectedLanTitle")}>
          <span>
            {t("link.host.detectedLanBodyPrefix", { instance: detectedInstanceName ?? "" })}{" "}
          </span>
          <span className="font-mono font-semibold text-fg lumi-num">{snapshot.lanOffer.port}</span>
          <span>{t("link.host.detectedLanBodySuffix")}</span>
        </Notice>
      )}

      <form onSubmit={handleSubmit} className="flex flex-col gap-4">
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-[minmax(0,1fr)_180px]">
          <Field label={t("link.host.instanceLabel")} hint={t("link.host.instanceHint")}>
            <Select
              label={t("link.host.instanceLabel")}
              value={effectiveInstanceId}
              options={instanceOptions}
              onChange={setSelectedId}
              placeholder={t("link.host.noInstancePlaceholder")}
              disabled={instances.length === 0 || submitting}
              searchable={instances.length > 6}
              searchPlaceholder={t("link.host.instanceSearchPlaceholder")}
              emptySearchText={t("link.host.instanceSearchEmpty")}
            />
          </Field>

          <Field label={t("link.host.optionalPortLabel")} hint={t("link.host.optionalPortHint")}>
            <TextInput
              value={portInput}
              onChange={(event) => {
                setPortInput(event.target.value);
                if (portError) setPortError(null);
              }}
              placeholder={
                snapshot.lanOffer ? String(snapshot.lanOffer.port) : t("link.host.portPlaceholder")
              }
              inputMode="numeric"
              aria-label={t("link.host.optionalPortLabel")}
              disabled={submitting}
              className="font-mono text-xs placeholder:text-xs lumi-num"
            />
          </Field>
        </div>

        {portError && (
          <p className="text-danger text-xs" role="alert">
            {t(`link.host.portError.${portError}`)}
          </p>
        )}

        {!hasAccount && (
          <Notice
            tone="warning"
            title={t("link.host.noAccountTitle")}
            action={
              <Button variant="secondary" size="sm" onClick={() => setAddOpen(true)}>
                {t("link.host.signInBtn")}
              </Button>
            }
          >
            {t("link.host.noAccountBody")}
          </Notice>
        )}

        <div className="flex flex-wrap items-center justify-between gap-3 border-line border-t pt-3">
          <div className="flex flex-wrap items-center gap-2">
            <Tag tone="neutral">{modeLabel}</Tag>
            <Tag tone="neutral">{t("link.host.maxPlayersTag", { count: maxPlayers })}</Tag>
            {!componentReady && (
              <span className="text-fg-muted text-xs">{t("link.host.installComponentFirst")}</span>
            )}
          </div>

          <Button type="submit" variant="primary" size="md" disabled={!canOpen}>
            {submitting ? (
              <LightSpinner className="size-4" />
            ) : snapshot.lanOffer ? (
              <Radio className="size-4" aria-hidden />
            ) : (
              <Play className="size-4" aria-hidden />
            )}
            {submitting ? t("link.host.openingBtn") : t("link.host.openBtn")}
          </Button>
        </div>
      </form>
    </section>
  );
}
