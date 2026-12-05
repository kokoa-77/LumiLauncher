import {
  CheckCircle2,
  Crosshair,
  Play,
  RotateCcw,
  ShieldCheck,
  SkipForward,
  TriangleAlert,
} from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Notice } from "@/components/ui/Notice";
import { SectionTitle } from "@/components/ui/SectionTitle";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import {
  type BisectOutcome,
  type BisectSessionView,
  commands,
  type InstanceSummary,
} from "@/lib/bindings";
import { reportError } from "@/lib/report";
import { useGameStore } from "@/stores/game";

export function LabBisectStudio({ instance }: { instance: InstanceSummary }) {
  const { t } = useTranslation();
  const launch = useGameStore((s) => s.launch);
  const [session, setSession] = useState<BisectSessionView | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [confirmStart, setConfirmStart] = useState(false);

  const loadSession = useCallback(async () => {
    setLoading(true);
    try {
      const current = unwrap(await commands.labBisectGet(instance.id));
      setSession(current);
    } catch (error) {
      reportError(error, t("lab.tools.bisect.title"));
    } finally {
      setLoading(false);
    }
  }, [instance.id, t]);

  useEffect(() => {
    setConfirmStart(false);
    void loadSession();
  }, [loadSession]);

  const handleStart = async () => {
    setBusy(true);
    try {
      const next = unwrap(await commands.labBisectStart(instance.id));
      setSession(next);
      setConfirmStart(false);
      toast.success(t("lab.bisect.startedToast"));
    } catch (error) {
      reportError(error, t("lab.bisect.startBtn"));
    } finally {
      setBusy(false);
    }
  };

  const handleStep = async (outcome: BisectOutcome) => {
    setBusy(true);
    try {
      const next = unwrap(await commands.labBisectStep(instance.id, outcome));
      setSession(next);
      if (next.state === "found") {
        toast.success(t("lab.bisect.foundToast"));
      }
    } catch (error) {
      reportError(error, t("lab.tools.bisect.title"));
    } finally {
      setBusy(false);
    }
  };

  const handleAbort = async () => {
    setBusy(true);
    try {
      unwrap(await commands.labBisectAbort(instance.id));
      setSession(null);
      toast.success(t("lab.bisect.abortedToast"));
    } catch (error) {
      reportError(error, t("lab.bisect.abortBtn"));
    } finally {
      setBusy(false);
    }
  };

  const handleDisableCulprit = async () => {
    setBusy(true);
    try {
      const disabled = unwrap(await commands.labBisectDisableCulprit(instance.id));
      setSession(null);
      toast.success(t("lab.bisect.disabledToast", { count: disabled.length }));
    } catch (error) {
      reportError(error, t("lab.bisect.disableCulpritBtn"));
    } finally {
      setBusy(false);
    }
  };

  if (loading) {
    return (
      <div className="lumi-mat-card flex items-center justify-center gap-2.5 rounded-panel py-14 text-fg-muted text-sm">
        <LightSpinner className="size-4 text-accent-text" />
        <span>{t("common.loading")}</span>
      </div>
    );
  }

  if (!session) {
    return (
      <div className="flex flex-col gap-4">
        <Notice tone="info" title={t("lab.bisect.howItWorksTitle")}>
          {t("lab.bisect.howItWorksBody")}
        </Notice>

        <div className="lumi-mat-card flex flex-col items-start gap-4 rounded-panel p-6">
          <div className="flex items-center gap-2.5">
            <Crosshair className="size-5 text-accent-text" aria-hidden />
            <h2 className="font-semibold text-base text-fg">{t("lab.bisect.readyTitle")}</h2>
          </div>
          <p className="max-w-2xl text-fg-muted text-sm leading-relaxed">
            {t("lab.bisect.readyDesc", { instance: instance.name })}
          </p>
          {confirmStart ? (
            <div className="flex w-full flex-col gap-3">
              <Notice tone="warning" title={t("lab.bisect.confirmTitle")}>
                {t("lab.bisect.confirmBody")}
              </Notice>
              <div className="flex flex-wrap items-center gap-2.5">
                <Button variant="danger" disabled={busy} onClick={() => void handleStart()}>
                  <Crosshair className="size-4" aria-hidden />
                  <span>{t("lab.bisect.confirmStartBtn")}</span>
                </Button>
                <Button variant="ghost" disabled={busy} onClick={() => setConfirmStart(false)}>
                  <span>{t("common.cancel")}</span>
                </Button>
              </div>
            </div>
          ) : (
            <Button variant="primary" disabled={busy} onClick={() => setConfirmStart(true)}>
              <Crosshair className="size-4" aria-hidden />
              <span>{t("lab.bisect.startBtn")}</span>
            </Button>
          )}
        </div>
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-5">
      {/* 核心状态指标 */}
      <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
        <div className="lumi-mat-well rounded-panel-inner p-3.5">
          <div className="text-fg-muted text-xs">{t("lab.bisect.metricRound")}</div>
          <div className="mt-1 font-semibold text-lg text-fg">
            {session.round} / {session.estimatedRounds}
          </div>
        </div>
        <div className="lumi-mat-well rounded-panel-inner p-3.5">
          <div className="text-fg-muted text-xs">{t("lab.bisect.metricSuspects")}</div>
          <div className="mt-1 font-semibold text-lg text-fg">
            {session.suspectGroups} / {session.totalGroups}
          </div>
        </div>
        <div className="lumi-mat-well rounded-panel-inner p-3.5">
          <div className="text-fg-muted text-xs">{t("lab.bisect.metricPinned")}</div>
          <div className="mt-1 font-semibold text-lg text-fg">{session.pinnedLibraryCount}</div>
        </div>
        <div className="lumi-mat-well rounded-panel-inner p-3.5">
          <div className="text-fg-muted text-xs">{t("lab.bisect.metricActive")}</div>
          <div className="mt-1 font-semibold text-lg text-fg">{session.activeTestFiles.length}</div>
        </div>
      </div>

      {session.state === "found" ? (
        <div className="flex flex-col gap-4">
          <Notice tone="success" title={t("lab.bisect.foundTitle")}>
            {session.culprit ? (
              <div className="mt-1 flex flex-col gap-1">
                <div className="font-medium text-fg text-sm">{session.culprit.label}</div>
                <div className="font-mono text-fg-muted text-xs">
                  {session.culprit.files.join(", ")}
                </div>
              </div>
            ) : (
              t("lab.bisect.foundFallback")
            )}
          </Notice>

          <div className="flex flex-wrap items-center gap-3">
            <Button variant="primary" disabled={busy} onClick={() => void handleDisableCulprit()}>
              <ShieldCheck className="size-4" aria-hidden />
              <span>{t("lab.bisect.disableCulpritBtn")}</span>
            </Button>
            <Button variant="secondary" disabled={busy} onClick={() => void handleAbort()}>
              <RotateCcw className="size-4" aria-hidden />
              <span>{t("lab.bisect.abortBtn")}</span>
            </Button>
          </div>
        </div>
      ) : (
        <div className="lumi-mat-card flex flex-col gap-4 rounded-panel p-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <h2 className="font-semibold text-base text-fg">
                {t("lab.bisect.roundTitle", { round: session.round })}
              </h2>
              <p className="mt-0.5 text-fg-muted text-xs">{t("lab.bisect.roundHint")}</p>
            </div>
            <Button variant="primary" disabled={busy} onClick={() => void launch(instance.id)}>
              <Play className="size-4" aria-hidden />
              <span>{t("lab.bisect.launchTestBtn")}</span>
            </Button>
          </div>

          <div className="flex flex-wrap items-center gap-2.5 pt-1">
            <Button variant="danger" disabled={busy} onClick={() => void handleStep("crashed")}>
              <TriangleAlert className="size-4" aria-hidden />
              <span>{t("lab.bisect.markCrashed")}</span>
            </Button>
            <Button variant="secondary" disabled={busy} onClick={() => void handleStep("healthy")}>
              <CheckCircle2 className="size-4" aria-hidden />
              <span>{t("lab.bisect.markHealthy")}</span>
            </Button>
            <Button variant="ghost" disabled={busy} onClick={() => void handleStep("skip")}>
              <SkipForward className="size-4" aria-hidden />
              <span>{t("lab.bisect.markSkip")}</span>
            </Button>
            <div className="ml-auto">
              <Button variant="ghost" disabled={busy} onClick={() => void handleAbort()}>
                <RotateCcw className="size-4" aria-hidden />
                <span>{t("lab.bisect.abortBtn")}</span>
              </Button>
            </div>
          </div>
        </div>
      )}

      {/* 本轮开启的模组清单 */}
      <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-5">
        <SectionTitle
          title={t("lab.bisect.activeListTitle")}
          count={session.activeTestFiles.length}
        />
        <ul className="grid max-h-64 grid-cols-1 gap-2 overflow-y-auto pr-1 sm:grid-cols-2">
          {session.activeTestFiles.map((file) => (
            <li
              key={file}
              className="lumi-mat-well flex items-center justify-between gap-2 rounded-row px-3 py-2 text-xs"
            >
              <span className="truncate font-mono text-fg">{file}</span>
              <Tag tone="accent">{t("lab.bisect.testingTag")}</Tag>
            </li>
          ))}
        </ul>
      </section>
    </div>
  );
}
