import { CircleAlert } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/Button";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import { type CrashDiagnosis, commands } from "@/lib/bindings";
import { resolveCrashDiagnosisHeadline } from "@/lib/crashDiagnosis";
import { logError } from "@/lib/report";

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
  actions,
}: {
  instanceId: string;
  recordId: string;
  actions: RecoveryActions;
}) {
  const { t, i18n } = useTranslation();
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
  const hasSpecificSummary =
    Boolean(diagnosis.rule) || (i18n.language === "zh-CN" && Boolean(diagnosis.summary));
  const hint =
    hasSpecificSummary && kind !== "unknown" && !(kind === "files" && !action)
      ? null
      : t(kind === "files" && !action ? "diagnostics.files.linked" : `diagnostics.${kind}.hint`);
  return (
    <div className="flex shrink-0 flex-wrap items-center gap-3 rounded-panel lumi-mat-card p-3">
      <CircleAlert className="size-4 shrink-0 self-start text-danger" aria-hidden />
      <div role="status" className="min-w-40 flex-1 select-text">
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
      {action && (
        <Button size="sm" variant="secondary" onClick={action}>
          {t(`diagnostics.${kind}.action`)}
        </Button>
      )}
    </div>
  );
}
