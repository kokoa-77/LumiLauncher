import { openUrl } from "@tauri-apps/plugin-opener";
import { ExternalLink } from "lucide-react";
import { AnimatePresence, m } from "motion/react";
import { type ReactNode, useEffect } from "react";
import { useTranslation } from "react-i18next";
import { formatSize } from "@/lib/format";
import { duration, ease } from "@/lib/motion";
import { reportError } from "@/lib/report";
import { useAppStore } from "@/stores/app";
import { useUpdateStore } from "@/stores/updates";
import { ReleaseNotesView } from "../ReleaseNotesView";
import { Button } from "../ui/Button";
import { LightSpinner } from "../ui/LightSpinner";
import { ProgressBar } from "../ui/ProgressBar";
import { Switch } from "../ui/Switch";
import { Group, Row } from "./parts";

const WEBSITE_URL = "https://lumilauncher.org";
const RELEASES_URL = "https://github.com/kokoa-77/LumiLauncher/releases";

function openExternalLink(url: string, label: string) {
  openUrl(url).catch((error: unknown) => reportError(error, label));
}

export function UpdateSettings() {
  const { t } = useTranslation();
  const mode = useUpdateStore((state) => state.mode);
  const status = useUpdateStore((state) => state.status);
  const loadMode = useUpdateStore((state) => state.loadMode);
  const check = useUpdateStore((state) => state.check);
  const install = useUpdateStore((state) => state.install);
  const settings = useAppStore((state) => state.settings);
  const updateSettings = useAppStore((state) => state.updateSettings);
  const label = t("settings.update.title");

  useEffect(() => {
    void loadMode();
  }, [loadMode]);

  const notes = "offer" in status ? status.offer.notes : null;
  const notesPanel = notes?.trim() ? (
    <div className="px-4 py-3">
      <h3 className="font-medium text-sm">{t("settings.update.notes")}</h3>
      <div className="mt-1.5 max-h-48 overflow-y-auto pr-1">
        <ReleaseNotesView body={notes} />
      </div>
    </div>
  ) : null;

  const autoCheckRow = settings ? (
    <Row
      label={t("settings.update.autoCheck")}
      hint={t("settings.update.autoCheckHint")}
      control={
        <Switch
          label={t("settings.update.autoCheck")}
          checked={settings.autoCheckUpdates}
          onChange={(autoCheckUpdates) =>
            void updateSettings((current) => ({ ...current, autoCheckUpdates }))
          }
        />
      }
    />
  ) : null;

  if (mode === "portable") {
    let portableHint = t("settings.update.portable");
    let portableControl: ReactNode;
    switch (status.kind) {
      case "checking":
        portableHint = t("settings.update.checking");
        portableControl = <LightSpinner className="size-4" />;
        break;
      case "available":
        portableHint = t("settings.update.available", { version: status.offer.version });
        portableControl = (
          <div className="flex flex-wrap items-center gap-2">
            <Button variant="primary" onClick={() => openExternalLink(WEBSITE_URL, "打开官网下载")}>
              <ExternalLink className="size-4" aria-hidden />
              {t("settings.update.websiteDownload")}
            </Button>
            <Button variant="outline" onClick={() => openExternalLink(RELEASES_URL, "打开发行页")}>
              {t("settings.update.releases")}
            </Button>
          </div>
        );
        break;
      default:
        if (status.kind === "current") {
          portableHint = t("settings.update.current");
        }
        portableControl = (
          <div className="flex flex-wrap items-center gap-2">
            <Button variant="outline" onClick={() => void check()}>
              {t("settings.update.check")}
            </Button>
            <Button variant="outline" onClick={() => openExternalLink(RELEASES_URL, "打开发行页")}>
              <ExternalLink className="size-4" aria-hidden />
              {t("settings.update.releases")}
            </Button>
          </div>
        );
        break;
    }

    return (
      <Group>
        <Row label={label} hint={portableHint} control={portableControl} />
        {status.kind === "checkError" && (
          <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-3">
            <p role="alert" className="text-danger text-xs">
              {t("settings.update.checkError", { message: status.message })}
            </p>
            <Button
              variant="outline"
              onClick={() => openExternalLink(WEBSITE_URL, "打开官网手动下载")}
            >
              <ExternalLink className="size-4" aria-hidden />
              {t("settings.update.manualDownload")}
            </Button>
          </div>
        )}
        {notesPanel}
      </Group>
    );
  }

  if (mode === "disabled") {
    return (
      <Group>
        <Row label={label} hint={t("settings.update.disabled")} control={null} />
        {autoCheckRow}
      </Group>
    );
  }

  let hint: string | undefined;
  let control: ReactNode;
  const progress = status.kind === "installing" ? status.progress : null;
  const downloaded = progress?.downloaded ?? 0;
  const total = progress?.total ?? 0;
  const transferring = progress !== null || status.kind === "handoff";
  const completedDownload = status.kind === "handoff" || (total > 0 && downloaded >= total);
  switch (status.kind) {
    case "checking":
      hint = t("settings.update.checking");
      control = <LightSpinner className="size-4" />;
      break;
    case "installing":
      hint = completedDownload
        ? t("settings.update.verifying")
        : t("settings.update.downloading", { version: status.offer.version });
      control = <LightSpinner className="size-4 text-accent" />;
      break;
    case "handoff":
      hint = t("settings.update.handoff");
      control = <LightSpinner className="size-4 text-accent" />;
      break;
    case "available":
    case "installError":
      hint = t("settings.update.available", { version: status.offer.version });
      control = (
        <Button variant="primary" onClick={() => void install()}>
          {t(
            status.kind === "installError"
              ? "settings.update.retryInstall"
              : "settings.update.install",
          )}
        </Button>
      );
      break;
    case "current":
    case "checkError":
    case "installRejected":
    case "idle":
      if (mode === null && status.kind === "idle") {
        hint = t("common.loading");
        control = <LightSpinner className="size-4" />;
      } else {
        if (status.kind === "current") hint = t("settings.update.current");
        control = (
          <Button variant="outline" onClick={() => void check()}>
            {t("settings.update.check")}
          </Button>
        );
      }
      break;
  }

  return (
    <Group>
      <Row label={label} hint={hint} control={control} />
      {autoCheckRow}
      <AnimatePresence initial={false}>
        {transferring && (
          <m.div
            key="update-progress"
            className="flex flex-col gap-2 px-4 py-3"
            initial={{ opacity: 0, y: 4 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0 }}
            transition={{ duration: duration.overlay, ease: ease.out }}
          >
            <ProgressBar
              value={completedDownload ? 1 : total > 0 ? downloaded / total : null}
              label={hint ?? label}
            />
            <p className="text-fg-muted text-xs tabular-nums">
              {status.kind === "handoff"
                ? t("settings.update.downloaded")
                : total > 0
                  ? t("settings.update.progressTotal", {
                      downloaded: formatSize(downloaded),
                      total: formatSize(total),
                    })
                  : t("settings.update.progress", { downloaded: formatSize(downloaded) })}
              {status.kind === "installing" &&
                progress?.bytesPerSec != null &&
                progress.bytesPerSec > 0 &&
                ` · ${formatSize(progress.bytesPerSec)}/s`}
              {status.kind === "installing" && progress?.sourceHost && ` · ${progress.sourceHost}`}
            </p>
          </m.div>
        )}
      </AnimatePresence>
      {"message" in status && (
        <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-3">
          <p role="alert" className="text-danger text-xs">
            {t(
              status.kind === "checkError"
                ? "settings.update.checkError"
                : "settings.update.installError",
              {
                message: status.message,
              },
            )}
          </p>
          <Button
            variant="outline"
            onClick={() => openExternalLink(WEBSITE_URL, "打开官网手动下载")}
          >
            <ExternalLink className="size-4" aria-hidden />
            {t("settings.update.manualDownload")}
          </Button>
        </div>
      )}
      {notesPanel}
    </Group>
  );
}
