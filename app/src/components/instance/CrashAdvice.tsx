import { CircleAlert, Copy, Crosshair, History } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { IconButton } from "@/components/ui/IconButton";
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
  const [evidenceExpanded, setEvidenceExpanded] = useState(false);

  useEffect(() => {
    let current = true;
    setEvidenceExpanded(false);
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
  // 仅在模组冲突、缺前置或未知崩溃时展示回滚与二分入口，避免 Java/内存等明确病因下按钮拥挤
  const showModRescue = kind === "conflict" || kind === "dependency" || kind === "unknown";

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
    <div className="flex shrink-0 flex-wrap items-start gap-x-3 gap-y-2 rounded-panel lumi-mat-card px-3.5 py-2.5">
      <div className="flex min-w-56 flex-1 items-start gap-2.5">
        <CircleAlert className="mt-0.5 size-4 shrink-0 text-danger" aria-hidden />
        <div role="status" className="min-w-0 flex-1 select-text">
          <p className="font-medium text-sm leading-snug">{headline}</p>
          {hint && <p className="mt-0.5 text-fg-muted text-xs">{hint}</p>}
          {diagnosis.suspects.length > 0 && (
            <div className="mt-1.5 flex flex-wrap gap-1">
              {diagnosis.suspects.map((suspect) => (
                <Tag key={suspect}>{suspect}</Tag>
              ))}
            </div>
          )}
          {diagnosis.evidence && (
            <button
              type="button"
              onClick={() => setEvidenceExpanded((v) => !v)}
              aria-expanded={evidenceExpanded}
              className={`mt-1 block max-w-full cursor-pointer text-left font-mono text-fg-muted text-xs transition-colors duration-(--motion-press) hover:text-fg ${
                evidenceExpanded ? "break-all" : "truncate"
              }`}
            >
              {diagnosis.evidence}
            </button>
          )}
        </div>
      </div>
      <div className="flex shrink-0 flex-wrap items-center gap-1.5">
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
        <IconButton
          label={t("diagnostics.rescue.copySummary")}
          variant="secondary"
          size="sm"
          onClick={copySummary}
        >
          <Copy className="size-4" aria-hidden />
        </IconButton>
      </div>
    </div>
  );
}
