import { CircleAlert, Copy, Crosshair, History } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import { type CrashDiagnosis, commands } from "@/lib/bindings";
import {
  buildRedactedCrashSummary,
  type CrashSummaryContext,
  resolveCrashDiagnosisHeadline,
  resolveCrashDiagnosisHint,
} from "@/lib/crashDiagnosis";
import { logError, reportError } from "@/lib/report";

export interface RecoveryActions {
  onJava: () => void;
  onMemory: () => void;
  onMods: () => void;
  onRepair?: () => void;
  onNormalLaunch?: () => void;
}

export function CrashAdvice({
  instanceId,
  recordId,
  record,
  actions,
}: {
  instanceId: string;
  recordId: string;
  record?: CrashSummaryContext;
  actions: RecoveryActions;
}) {
  const { t, i18n } = useTranslation();
  const navigate = useNavigate();
  const [diagnosis, setDiagnosis] = useState<CrashDiagnosis | null>(null);

  useEffect(() => {
    let current = true;
    commands
      .launchRecordDiagnosis(instanceId, recordId)
      .then(unwrap)
      .then((result) => {
        if (current) setDiagnosis(result);
      })
      .catch((error: unknown) => {
        logError(error, "分析启动失败原因");
        if (current) {
          setDiagnosis({
            kind: "unknown",
            rule: null,
            summary: null,
            evidence: null,
            suspects: [],
          });
        }
      });
    return () => {
      current = false;
    };
  }, [instanceId, recordId]);

  if (!diagnosis) return null;
  const kind = diagnosis.kind;
  const action = {
    java: actions.onJava,
    memory: actions.onMemory,
    dependency: actions.onMods,
    conflict: actions.onMods,
    files: actions.onRepair,
    quickPlay: actions.onNormalLaunch,
    unknown: undefined,
  }[kind];
  const headline = resolveCrashDiagnosisHeadline(diagnosis, i18n.language, t);
  const hint = resolveCrashDiagnosisHint(diagnosis, i18n.language, Boolean(actions.onRepair), t);
  const hasMultipleMods = (record?.mods?.length ?? 0) > 1;
  const showModRescue =
    kind === "conflict" || kind === "dependency" || kind === "unknown" || hasMultipleMods;

  const openTimeline = () => {
    navigate(`/instances/${encodeURIComponent(instanceId)}?tab=content&timeline=1`);
  };

  const openBisect = () => {
    navigate(`/lab/bisect?instance=${encodeURIComponent(instanceId)}`);
  };

  const copySummary = () => {
    const summary = buildRedactedCrashSummary({
      diagnosis,
      context: record,
      language: i18n.language,
      canRepairFiles: Boolean(actions.onRepair),
      t,
    });
    navigator.clipboard
      .writeText(summary)
      .then(() => toast.success(t("diagnostics.rescue.summaryCopied")))
      .catch((error: unknown) => reportError(error, "复制脱敏崩溃摘要"));
  };

  return (
    <div className="flex shrink-0 flex-col gap-2.5 rounded-panel lumi-mat-card p-3.5">
      <div className="flex items-start gap-2.5">
        <CircleAlert className="mt-0.5 size-4 shrink-0 text-danger" aria-hidden />
        <div role="status" className="min-w-0 flex-1 select-text">
          <p className="font-medium text-sm">{headline}</p>
          {hint && <p className="mt-0.5 text-fg-muted text-xs">{hint}</p>}
          {diagnosis.suspects.length > 0 && (
            <div className="mt-1.5 flex flex-wrap gap-1.5">
              {diagnosis.suspects.map((suspect) => (
                <Tag key={suspect}>{suspect}</Tag>
              ))}
            </div>
          )}
          {diagnosis.evidence && (
            <p className="mt-1.5 break-all font-mono text-fg-muted text-xs">{diagnosis.evidence}</p>
          )}
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-2 pl-6">
        {action && (
          <Button size="sm" variant="outline" onClick={action}>
            {t(`diagnostics.${kind}.action`)}
          </Button>
        )}
        {showModRescue && (
          <>
            <Button size="sm" variant="secondary" onClick={openTimeline}>
              <History className="size-4" aria-hidden />
              {t("diagnostics.rescue.timeline")}
            </Button>
            <Button size="sm" variant="secondary" onClick={openBisect}>
              <Crosshair className="size-4" aria-hidden />
              {t("diagnostics.rescue.bisect")}
            </Button>
          </>
        )}
        <Button size="sm" variant="secondary" onClick={copySummary}>
          <Copy className="size-4" aria-hidden />
          {t("diagnostics.rescue.copySummary")}
        </Button>
      </div>
    </div>
  );
}
