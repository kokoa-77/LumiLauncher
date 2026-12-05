import { AlertTriangle } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/Button";
import type { RuntimeNotice } from "@/lib/records";

/** 正常退出但日志中出现静默失效信号（Mixin 版本冲突 / Java Agent 挂载失败）时的非阻塞提示条。 */
export function RuntimeNoticeBanner({
  notices,
  onLocate,
}: {
  notices: readonly RuntimeNotice[];
  onLocate: (searchQuery: string) => void;
}) {
  const { t } = useTranslation();

  return (
    <div className="flex shrink-0 flex-col gap-2">
      {notices.map((notice) => {
        const titleKey =
          notice.kind === "mixin"
            ? "detail.logTab.runtimeNotice.mixinTitle"
            : "detail.logTab.runtimeNotice.javaagentTitle";
        const bodyKey =
          notice.kind === "mixin"
            ? "detail.logTab.runtimeNotice.mixinBody"
            : "detail.logTab.runtimeNotice.javaagentBody";

        return (
          <div
            key={notice.kind}
            className="flex flex-wrap items-start gap-3 rounded-row lumi-mat-card px-3.5 py-2.5"
          >
            <AlertTriangle className="mt-0.5 size-4 shrink-0 text-warning" aria-hidden />
            <div className="min-w-0 flex-1 space-y-1">
              <p className="font-medium text-fg text-sm">{t(titleKey)}</p>
              <p className="text-fg-muted text-xs leading-relaxed">{t(bodyKey)}</p>
              <p className="truncate font-mono text-fg-muted text-xs select-text">
                {notice.sample}
              </p>
            </div>
            <Button variant="secondary" size="sm" onClick={() => onLocate(notice.searchQuery)}>
              {t("detail.logTab.runtimeNotice.locateInLog")}
            </Button>
          </div>
        );
      })}
    </div>
  );
}
