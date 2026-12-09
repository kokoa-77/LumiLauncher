import { Radio, Settings } from "lucide-react";
import { useEffect } from "react";
import { useTranslation } from "react-i18next";
import { LumiIcon } from "@/components/art/LumiIcon";
import { LinkComponentCard } from "@/components/link/LinkComponentCard";
import { Button } from "@/components/ui/Button";
import { EmptyState } from "@/components/ui/EmptyState";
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
        <Notice tone="danger" role="alert" title={t("link.errorTitle")}>
          {getBackendErrorMessage(snapshot.error)}
        </Notice>
      )}

      {snapshot && snapshot.role === "idle" && snapshot.lastEnd && (
        <Notice tone="info" role="status">
          {t(`link.endReason.${snapshot.lastEnd}`)}
        </Notice>
      )}

      {snapshot?.component && <LinkComponentCard component={snapshot.component} />}

      {loaded ? (
        <EmptyState
          icon={Radio}
          illustration={<IconTile icon={<LumiIcon name="link" size={20} active />} size={48} />}
          title={t("link.emptyTitle")}
          hint={t("link.emptyHint")}
        />
      ) : (
        <div className="flex justify-center py-14">
          <LightSpinner className="size-6 text-fg-muted" />
        </div>
      )}

      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
        <section className="lumi-mat-card flex flex-col gap-2 rounded-panel p-4">
          <SectionTitle title={t("link.hostGuideTitle")} />
          <p className="text-fg-muted text-xs leading-relaxed">{t("link.hostGuideBody")}</p>
        </section>
        <section className="lumi-mat-card flex flex-col gap-2 rounded-panel p-4">
          <SectionTitle title={t("link.guestGuideTitle")} />
          <p className="text-fg-muted text-xs leading-relaxed">{t("link.guestGuideBody")}</p>
        </section>
      </div>

      <Notice tone="info" title={t("link.securityNoticeTitle")}>
        {t("link.securityNoticeBody")}
      </Notice>
    </div>
  );
}
