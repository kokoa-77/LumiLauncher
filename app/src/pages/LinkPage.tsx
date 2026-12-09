import { Settings } from "lucide-react";
import { useEffect } from "react";
import { useTranslation } from "react-i18next";
import { LumiIcon } from "@/components/art/LumiIcon";
import { LinkComponentCard } from "@/components/link/LinkComponentCard";
import { LinkHostEntryCard } from "@/components/link/LinkHostEntryCard";
import { LinkHostRoomCard } from "@/components/link/LinkHostRoomCard";
import { Button } from "@/components/ui/Button";
import { IconTile } from "@/components/ui/IconTile";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Notice } from "@/components/ui/Notice";
import { SectionTitle } from "@/components/ui/SectionTitle";
import { Tag } from "@/components/ui/Tag";
import { getBackendErrorMessage } from "@/lib/backendErrors";
import { PAGE } from "@/lib/layout";
import { logError } from "@/lib/report";
import { useAppStore } from "@/stores/app";
import { useLinkStore } from "@/stores/link";

export function LinkPage() {
  const { t } = useTranslation();
  const snapshot = useLinkStore((s) => s.snapshot);
  const loaded = useLinkStore((s) => s.loaded);
  const refresh = useLinkStore((s) => s.refresh);
  const openSettings = useAppStore((s) => s.openSettings);

  useEffect(() => {
    void refresh().catch((error: unknown) => logError(error, "刷新联机状态"));
  }, [refresh]);

  const errorAction =
    snapshot?.error?.code === "link.directFailed" ? (
      <Button variant="secondary" size="sm" onClick={() => openSettings("link")}>
        {t("link.openSettings")}
      </Button>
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
              <Tag tone="accent">{t(`link.phases.${snapshot.phase}`)}</Tag>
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
          <section className="lumi-mat-card flex flex-col gap-2 rounded-panel p-5">
            <SectionTitle title={t("link.guestGuideTitle")} />
            <p className="text-fg-muted text-xs leading-relaxed">
              {t("link.guestActiveHint", { host: snapshot.hostName ?? "" })}
            </p>
          </section>
        ) : (
          <>
            {snapshot.component && <LinkComponentCard component={snapshot.component} />}
            <div className="grid grid-cols-1 gap-4 lg:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)]">
              <LinkHostEntryCard snapshot={snapshot} onOpenSettings={() => openSettings("link")} />
              <section className="lumi-mat-card flex flex-col justify-between gap-3 rounded-panel p-5">
                <div className="flex flex-col gap-2">
                  <div className="flex items-center gap-2">
                    <SectionTitle title={t("link.guestGuideTitle")} />
                    <Tag tone="neutral">{t("link.guestPendingBadge")}</Tag>
                  </div>
                  <p className="text-fg-muted text-xs leading-relaxed">
                    {t("link.guestGuideBody")}
                  </p>
                </div>
                <p className="text-fg-muted text-xs leading-relaxed">
                  {t("link.guestPendingHint")}
                </p>
              </section>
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
