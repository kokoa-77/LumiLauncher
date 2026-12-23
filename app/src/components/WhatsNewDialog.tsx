import { openUrl } from "@tauri-apps/plugin-opener";
import { Sparkles } from "lucide-react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import whatsNewData from "@/data/whatsNew.json";
import { reportError } from "@/lib/report";
import { getWhatsNewAutoOpen, setWhatsNewAutoOpen } from "@/lib/whatsNewState";
import { useAppStore } from "@/stores/app";
import { Button } from "./ui/Button";
import { Checkbox } from "./ui/Checkbox";
import { Dialog } from "./ui/Dialog";
import { Tag } from "./ui/Tag";

type SectionKind = "added" | "changed" | "fixed";

const SECTION_DOT: Record<SectionKind, string> = {
  added: "bg-success",
  changed: "bg-accent",
  fixed: "bg-warning",
};

const CHANGELOG_ZH_URL = "https://lumilauncher.org/zh/changelog/";
const CHANGELOG_EN_URL = "https://lumilauncher.org/changelog/";

export function WhatsNewDialog() {
  const { t, i18n } = useTranslation();
  const open = useAppStore((s) => s.whatsNewOpen);
  const setOpen = useAppStore((s) => s.setWhatsNewOpen);
  const appVersion = useAppStore((s) => s.info?.version);
  const [autoOpen, setAutoOpen] = useState(() => getWhatsNewAutoOpen());

  const isZh = i18n.language.toLowerCase().startsWith("zh");
  const langKey = isZh ? "zh" : "en";
  const displayVersion = appVersion ?? whatsNewData.version;
  const changelogUrl = isZh ? CHANGELOG_ZH_URL : CHANGELOG_EN_URL;

  const close = () => setOpen(false);

  const handleToggleAutoOpen = (next: boolean) => {
    setAutoOpen(next);
    setWhatsNewAutoOpen(next);
  };

  return (
    <Dialog
      open={open}
      onClose={close}
      title={t("whatsNew.title")}
      wide
      className="max-w-xl"
      footer={
        <>
          <div className="mr-auto flex items-center gap-2">
            <Checkbox
              checked={autoOpen}
              onChange={(checked) => handleToggleAutoOpen(checked)}
              label={t("whatsNew.autoOpenLabel")}
            />
            <span className="text-fg-muted text-xs">{t("whatsNew.autoOpenLabel")}</span>
          </div>
          <Button
            variant="outline"
            onClick={() =>
              openUrl(changelogUrl).catch((error: unknown) =>
                reportError(error, t("whatsNew.fullChangelog")),
              )
            }
          >
            {t("whatsNew.fullChangelog")}
          </Button>
          <Button variant="primary" onClick={close}>
            {t("common.close")}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <div className="flex items-start justify-between gap-3 rounded-panel border border-line bg-surface-chip/50 px-4 py-3">
          <div className="flex min-w-0 items-start gap-2.5">
            <Sparkles className="mt-0.5 size-4 shrink-0 text-accent" aria-hidden />
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="font-semibold text-fg text-sm">Lumi Launcher v{displayVersion}</h3>
                <Tag tone="accent" className="font-mono tabular-nums">
                  {whatsNewData.date}
                </Tag>
              </div>
              <p className="mt-1 text-fg-muted text-xs leading-relaxed">
                {whatsNewData.summary[langKey]}
              </p>
            </div>
          </div>
        </div>

        <div className="flex flex-col divide-y divide-line overflow-hidden rounded-panel border border-line">
          {(
            whatsNewData.sections as Array<{
              kind: SectionKind;
              items: { zh: string; en: string }[];
            }>
          ).map((section) => (
            <div
              key={section.kind}
              className="grid grid-cols-[5.5rem_1fr] gap-3 px-4 py-3 max-sm:grid-cols-1 max-sm:gap-2"
            >
              <div className="flex items-start gap-2 pt-0.5">
                <span
                  aria-hidden
                  className={`mt-1.5 size-2 shrink-0 rounded-pill ${SECTION_DOT[section.kind]}`}
                />
                <span className="font-medium text-fg text-xs">
                  {t(`whatsNew.sections.${section.kind}`)}
                </span>
              </div>
              <ul className="flex flex-col gap-1.5">
                {section.items.map((item, idx) => (
                  <li
                    key={`${section.kind}-${idx}`}
                    className="flex gap-2 text-fg-muted text-xs leading-relaxed"
                  >
                    <span
                      aria-hidden
                      className="mt-1.5 size-1 shrink-0 rounded-pill bg-fg-muted/60"
                    />
                    <span className="min-w-0 flex-1">{item[langKey]}</span>
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </div>
      </div>
    </Dialog>
  );
}
