import { RotateCcw } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { Notice } from "@/components/ui/Notice";
import { unwrap } from "@/lib/api";
import { type BisectSessionView, commands } from "@/lib/bindings";
import { logError, reportError } from "@/lib/report";

/**
 * 模组页顶部二分排错提醒横幅：检测到实例存在进行中的二分会话时立即告警并支持一键全量复原。
 */
export function BisectActiveBanner({
  instanceId,
  contentVersion,
  running,
  onRestored,
}: {
  instanceId: string;
  contentVersion: number;
  running: boolean;
  onRestored: () => void;
}) {
  const { t } = useTranslation();
  const [session, setSession] = useState<BisectSessionView | null>(null);
  const [restoring, setRestoring] = useState(false);

  useEffect(() => {
    void contentVersion;
    let cancelled = false;
    void (async () => {
      try {
        const next = unwrap(await commands.labBisectGet(instanceId));
        if (!cancelled) setSession(next);
      } catch (error) {
        logError(error, "检查二分排错状态");
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [instanceId, contentVersion]);

  if (!session) return null;

  return (
    <Notice
      tone="warning"
      title={t("content.bisectBanner.title", { round: session.round })}
      action={
        <Button
          size="sm"
          variant="secondary"
          disabled={running || restoring}
          onClick={() => {
            setRestoring(true);
            void (async () => {
              try {
                unwrap(await commands.labBisectAbort(instanceId));
                setSession(null);
                onRestored();
                toast.success(t("lab.bisect.abortedToast"));
              } catch (error) {
                reportError(error, t("content.bisectBanner.restoreBtn"));
              } finally {
                setRestoring(false);
              }
            })();
          }}
        >
          <RotateCcw className="size-4" aria-hidden />
          {t("content.bisectBanner.restoreBtn")}
        </Button>
      }
    >
      {t("content.bisectBanner.body")}
    </Notice>
  );
}
