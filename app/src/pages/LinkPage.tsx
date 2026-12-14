import { Copy, Settings } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSearchParams } from "react-router";
import { toast } from "sonner";
import { LumiIcon } from "@/components/art/LumiIcon";
import { LinkComponentCard } from "@/components/link/LinkComponentCard";
import { LinkGuestEntryCard } from "@/components/link/LinkGuestEntryCard";
import { LinkGuestRoomCard } from "@/components/link/LinkGuestRoomCard";
import { LinkHostEntryCard } from "@/components/link/LinkHostEntryCard";
import { LinkHostRoomCard } from "@/components/link/LinkHostRoomCard";
import { Button } from "@/components/ui/Button";
import { IconTile } from "@/components/ui/IconTile";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Notice } from "@/components/ui/Notice";
import { SectionTitle } from "@/components/ui/SectionTitle";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import { getBackendErrorMessage } from "@/lib/backendErrors";
import { commands } from "@/lib/bindings";
import { PAGE } from "@/lib/layout";
import { linkPhaseTagTone } from "@/lib/linkPlayers";
import { logError, reportError } from "@/lib/report";
import { useAppStore } from "@/stores/app";
import { useLinkStore } from "@/stores/link";

export function LinkPage() {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  const preferredInstanceId = searchParams.get("instance");
  const snapshot = useLinkStore((s) => s.snapshot);
  const loaded = useLinkStore((s) => s.loaded);
  const guestRejoining = useLinkStore((s) => s.guestRejoining);
  const applySnapshot = useLinkStore((s) => s.applySnapshot);
  const clearGuestRoomCode = useLinkStore((s) => s.clearGuestRoomCode);
  const refresh = useLinkStore((s) => s.refresh);
  const openSettings = useAppStore((s) => s.openSettings);
  const [copyingDiagnostics, setCopyingDiagnostics] = useState(false);

  useEffect(() => {
    void refresh().catch((error: unknown) => logError(error, "刷新联机状态"));
  }, [refresh]);

  const handleCopyDiagnostics = async () => {
    if (copyingDiagnostics) return;
    setCopyingDiagnostics(true);
    try {
      const text = await commands.linkDiagnostics();
      await navigator.clipboard.writeText(text);
      toast.success(t("link.diagnosticsCopied"));
    } catch (error: unknown) {
      reportError(error, "复制联机诊断信息");
    } finally {
      setCopyingDiagnostics(false);
    }
  };

  const errorAction = snapshot?.error ? (
    <>
      <Button
        variant="ghost"
        size="sm"
        disabled={copyingDiagnostics}
        onClick={() => void handleCopyDiagnostics()}
      >
        <Copy className="size-4" aria-hidden />
        {t("link.copyDiagnostics")}
      </Button>
      {snapshot.error.code === "link.directFailed" && (
        <Button variant="secondary" size="sm" onClick={() => openSettings("link")}>
          {t("link.openSettings")}
        </Button>
      )}
    </>
  ) : undefined;

  return (
    <div className={`${PAGE} flex flex-col gap-6`}>
      <header className="lumi-mat-float flex flex-wrap items-center justify-between gap-4 rounded-panel px-5 py-4">
        <div className="flex min-w-0 items-center gap-3">
          <IconTile icon={<LumiIcon name="link" size={20} active />} size={40} />
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <h1 className="truncate font-semibold text-fg text-lg">{t("link.title")}</h1>
              <Tag tone="accent">{t("link.experimentalBadge")}</Tag>
            </div>
            <p className="mt-0.5 truncate text-fg-muted text-xs">{t("link.subtitle")}</p>
          </div>
        </div>

        <div className="flex items-center gap-2">
          {snapshot && snapshot.role !== "idle" && (
            <>
              <Tag tone="neutral">{t(`link.roles.${snapshot.role}`)}</Tag>
              <Tag tone={linkPhaseTagTone(snapshot.phase)}>
                {t(`link.phases.${snapshot.phase}`)}
              </Tag>
            </>
          )}
          <Button variant="ghost" size="sm" onClick={() => openSettings("link")}>
            <Settings className="size-4" aria-hidden />
            {t("link.openSettings")}
          </Button>
        </div>
      </header>

      {snapshot?.error && (
        <Notice tone="danger" role="alert" title={t("link.errorTitle")} action={errorAction}>
          {getBackendErrorMessage(snapshot.error)}
        </Notice>
      )}

      {snapshot && snapshot.role === "idle" && snapshot.lastEnd && (
        <Notice tone="info" role="status">
          {t(`link.endReason.${snapshot.lastEnd}`)}
        </Notice>
      )}

      {loaded && snapshot ? (
        snapshot.role === "host" ? (
          <>
            {snapshot.component && snapshot.component.state !== "installed" && (
              <LinkComponentCard component={snapshot.component} />
            )}
            <LinkHostRoomCard snapshot={snapshot} />
          </>
        ) : snapshot.role === "guest" ? (
          <>
            {snapshot.component && snapshot.component.state !== "installed" && (
              <LinkComponentCard component={snapshot.component} />
            )}
            <LinkGuestRoomCard snapshot={snapshot} />
          </>
        ) : guestRejoining ? (
          <section className="lumi-mat-card flex flex-wrap items-center justify-between gap-4 rounded-panel p-5">
            <div className="flex items-center gap-3">
              <LightSpinner className="size-5 shrink-0 text-accent" />
              <div>
                <p className="font-medium text-fg text-sm">{t("link.guest.rejoiningTitle")}</p>
                <p className="mt-0.5 text-fg-muted text-xs">{t("link.guest.rejoiningHint")}</p>
              </div>
            </div>
            <Button
              variant="secondary"
              size="sm"
              onClick={() => {
                void commands
                  .linkLeave()
                  .then(unwrap)
                  .then((next) => {
                    clearGuestRoomCode();
                    applySnapshot(next);
                  })
                  .catch((error: unknown) => reportError(error, "取消重新加入房间"));
              }}
            >
              {t("common.cancel")}
            </Button>
          </section>
        ) : (
          <>
            {snapshot.component && <LinkComponentCard component={snapshot.component} />}
            <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <SectionTitle title={t("link.visitGuide.title")} />
                <Tag tone="accent">{t("link.visitGuide.badge")}</Tag>
              </div>
              <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
                <div className="lumi-mat-well flex flex-col gap-1 rounded-panel-inner p-3.5">
                  <div className="font-medium text-fg text-xs">
                    {t("link.visitGuide.step1Title")}
                  </div>
                  <p className="text-fg-muted text-xs leading-relaxed">
                    {t("link.visitGuide.step1Body")}
                  </p>
                </div>
                <div className="lumi-mat-well flex flex-col gap-1 rounded-panel-inner p-3.5">
                  <div className="font-medium text-fg text-xs">
                    {t("link.visitGuide.step2Title")}
                  </div>
                  <p className="text-fg-muted text-xs leading-relaxed">
                    {t("link.visitGuide.step2Body")}
                  </p>
                </div>
                <div className="lumi-mat-well flex flex-col gap-1 rounded-panel-inner p-3.5">
                  <div className="font-medium text-fg text-xs">
                    {t("link.visitGuide.step3Title")}
                  </div>
                  <p className="text-fg-muted text-xs leading-relaxed">
                    {t("link.visitGuide.step3Body")}
                  </p>
                </div>
              </div>
            </section>
            <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
              <LinkHostEntryCard
                snapshot={snapshot}
                preferredInstanceId={preferredInstanceId}
                onOpenSettings={() => openSettings("link")}
              />
              <LinkGuestEntryCard snapshot={snapshot} onOpenSettings={() => openSettings("link")} />
            </div>
          </>
        )
      ) : (
        <div className="flex justify-center py-14">
          <LightSpinner className="size-6 text-fg-muted" />
        </div>
      )}

      <Notice tone="info" title={t("link.securityNoticeTitle")}>
        {t("link.securityNoticeBody")}
      </Notice>
    </div>
  );
}
