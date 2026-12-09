import { openUrl } from "@tauri-apps/plugin-opener";
import { CircleCheck, Download, ExternalLink, FileArchive, FolderSearch } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { unwrap } from "@/lib/api";
import { commands, type LinkComponentInfo } from "@/lib/bindings";
import { formatSize } from "@/lib/format";
import { jobAmount, jobFraction } from "@/lib/jobs";
import { logError, reportError } from "@/lib/report";
import { useGameStore } from "@/stores/game";
import { useLinkStore } from "@/stores/link";
import { Button } from "../ui/Button";
import { LightSpinner } from "../ui/LightSpinner";
import { Notice } from "../ui/Notice";
import { ProgressBar } from "../ui/ProgressBar";
import { SectionTitle } from "../ui/SectionTitle";
import { Tag } from "../ui/Tag";

const FIREWALL_ACK_KEY = "lumi.link.firewallAck";

function readFirewallAck(): boolean {
  try {
    return window.localStorage.getItem(FIREWALL_ACK_KEY) === "1";
  } catch (error: unknown) {
    logError(error, "读取联机防火墙确认记录");
    return false;
  }
}

/** 联机底层组件（EasyTier）状态、任务中心一键下载与手动压缩包认领卡片。 */
export function LinkComponentCard({ component }: { component: LinkComponentInfo }) {
  const { t } = useTranslation();
  const [busyAction, setBusyAction] = useState<"install" | "import" | null>(null);
  const [firewallAck, setFirewallAck] = useState<boolean>(() => readFirewallAck());
  const applySnapshot = useLinkStore((s) => s.applySnapshot);
  const activeJob = useGameStore(
    (s) =>
      Object.values(s.jobs).find((j) => j.key === "link-component" && j.state === "running") ??
      null,
  );

  const dismissFirewallNotice = () => {
    setFirewallAck(true);
    try {
      window.localStorage.setItem(FIREWALL_ACK_KEY, "1");
    } catch (error: unknown) {
      logError(error, "保存联机防火墙确认记录");
    }
  };

  const handleInstall = async () => {
    if (busyAction || activeJob) return;
    setBusyAction("install");
    try {
      unwrap(await commands.linkComponentInstall());
    } catch (error: unknown) {
      reportError(error, "下载联机组件");
    } finally {
      setBusyAction(null);
    }
  };

  const handleCancelInstall = async () => {
    if (!activeJob) return;
    try {
      await commands.jobsCancel(activeJob.id);
    } catch (error: unknown) {
      reportError(error, "取消下载联机组件");
    }
  };

  const handleOpenRelease = () => {
    if (!component.releaseUrl) return;
    openUrl(component.releaseUrl).catch((error: unknown) => reportError(error, "打开组件发布页"));
  };

  const handleImport = async (mode: "watch" | "pick" | "cancel") => {
    if (busyAction || activeJob) return;
    setBusyAction("import");
    try {
      const next = unwrap(await commands.linkComponentImport(mode));
      applySnapshot(next);
    } catch (error: unknown) {
      reportError(error, "导入联机组件");
    } finally {
      setBusyAction(null);
    }
  };

  if (component.state === "unsupported") {
    return (
      <Notice tone="warning" title={t("link.component.unsupportedTitle")}>
        {t("link.component.unsupportedBody")}
      </Notice>
    );
  }

  if (component.state === "installed") {
    return (
      <div className="flex flex-col gap-3">
        <section className="lumi-mat-card flex flex-wrap items-center justify-between gap-3 rounded-panel px-4 py-3">
          <div className="flex min-w-0 items-center gap-2.5">
            <CircleCheck className="size-4 shrink-0 text-success" aria-hidden />
            <span className="truncate font-medium text-fg text-sm">
              {t("link.component.title")}
            </span>
            <Tag tone="success">
              {t("link.component.installedBadge", { version: component.version })}
            </Tag>
          </div>
          <p className="text-fg-muted text-xs">{t("link.component.installedHint")}</p>
        </section>

        {!firewallAck && (
          <Notice
            tone="warning"
            title={t("link.firewallNoticeTitle")}
            action={
              <Button variant="ghost" size="sm" onClick={dismissFirewallNotice}>
                {t("link.firewallNoticeDismiss")}
              </Button>
            }
          >
            {t("link.firewallNoticeBody")}
          </Notice>
        )}
      </div>
    );
  }

  const statusTone =
    component.state === "corrupt"
      ? "danger"
      : component.state === "unknown"
        ? "neutral"
        : "warning";
  const sizeText =
    component.archiveSize != null && component.archiveSize > 0
      ? formatSize(component.archiveSize)
      : null;
  const amountText = activeJob ? jobAmount(activeJob.progress, t) : null;

  return (
    <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <SectionTitle title={t("link.component.title")} />
          <Tag tone={statusTone}>{t(`link.component.state.${component.state}`)}</Tag>
        </div>
        {component.archiveName && (
          <span className="font-mono text-fg-muted text-xs">
            {sizeText ? `${component.archiveName} · ${sizeText}` : component.archiveName}
          </span>
        )}
      </div>

      <p className="text-fg-muted text-xs leading-relaxed">
        {component.state === "corrupt"
          ? t("link.component.corruptHint")
          : t("link.component.missingHint", { version: component.version })}
      </p>

      {activeJob ? (
        <div className="flex flex-col gap-2">
          <div className="flex items-center justify-between gap-2 text-xs">
            <span className="text-fg">{t("link.component.downloadingLabel")}</span>
            <div className="flex items-center gap-3">
              {amountText && <span className="font-mono text-fg-muted">{amountText}</span>}
              <Button variant="ghost" size="sm" onClick={() => void handleCancelInstall()}>
                {t("link.component.cancelBtn")}
              </Button>
            </div>
          </div>
          <ProgressBar
            value={jobFraction(activeJob.progress)}
            label={t("link.component.downloadingLabel")}
          />
        </div>
      ) : (
        <div className="flex flex-col gap-2.5 border-line border-t pt-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Button
              variant="primary"
              size="md"
              disabled={busyAction !== null || component.state === "unknown"}
              onClick={() => void handleInstall()}
            >
              <Download className="size-4" aria-hidden />
              {t("link.component.downloadBtn")}
            </Button>

            <div className="flex flex-wrap items-center gap-2">
              <Button variant="ghost" size="sm" onClick={handleOpenRelease}>
                <ExternalLink className="size-4" aria-hidden />
                {t("link.component.openRelease")}
              </Button>
              <Button
                variant={component.watchingImport ? "outline" : "secondary"}
                size="sm"
                disabled={busyAction !== null}
                onClick={() => void handleImport(component.watchingImport ? "cancel" : "watch")}
              >
                <FolderSearch className="size-4" aria-hidden />
                {component.watchingImport
                  ? t("link.component.stopWatchBtn")
                  : t("link.component.watchBtn")}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                disabled={busyAction !== null}
                onClick={() => void handleImport("pick")}
              >
                <FileArchive className="size-4" aria-hidden />
                {t("link.component.pickBtn")}
              </Button>
            </div>
          </div>

          {component.archiveName && (
            <p className="text-fg-muted text-xs">
              {t("link.component.manualHint", { name: component.archiveName })}
            </p>
          )}
        </div>
      )}

      {component.watchingImport && component.archiveName && (
        <div className="flex items-center gap-2 text-fg-muted text-xs">
          <LightSpinner className="size-4 shrink-0" />
          <span>{t("link.component.watchingHint", { name: component.archiveName })}</span>
        </div>
      )}

      {component.importNotice && <Notice tone="warning">{component.importNotice}</Notice>}
    </section>
  );
}
