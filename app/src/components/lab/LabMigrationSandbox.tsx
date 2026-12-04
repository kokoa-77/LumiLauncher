import {
  AlertTriangle,
  ArrowRight,
  CheckCircle2,
  CopyPlus,
  Play,
  Sparkles,
  TestTube2,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { EmptyState } from "@/components/ui/EmptyState";
import { TextInput } from "@/components/ui/Field";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Notice } from "@/components/ui/Notice";
import { SectionTitle } from "@/components/ui/SectionTitle";
import { Select } from "@/components/ui/Select";
import { Switch } from "@/components/ui/Switch";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import {
  commands,
  type InstanceSummary,
  type LoaderKind,
  type MigrationSimulationReport,
  type SandboxModStatus,
} from "@/lib/bindings";
import { reportError } from "@/lib/report";

const LOADER_OPTIONS: { value: LoaderKind; label: string }[] = [
  { value: "fabric", label: "Fabric" },
  { value: "neoforge", label: "NeoForge" },
  { value: "forge", label: "Forge" },
  { value: "quilt", label: "Quilt" },
];

function statusTone(
  status: SandboxModStatus,
): "success" | "accent" | "warning" | "danger" | "neutral" {
  switch (status) {
    case "compatible":
      return "success";
    case "directUpdate":
      return "accent";
    case "replacement":
      return "warning";
    case "missing":
      return "neutral";
    case "conflict":
      return "danger";
    case "disabled":
      return "neutral";
  }
}

export function LabMigrationSandbox({ instance }: { instance: InstanceSummary }) {
  const { t } = useTranslation();
  const navigate = useNavigate();

  const [gameVersions, setGameVersions] = useState<string[]>([
    instance.gameVersion,
    "1.21.1",
    "1.21.4",
  ]);
  const [targetGameVersion, setTargetGameVersion] = useState(instance.gameVersion);
  const [targetLoader, setTargetLoader] = useState<LoaderKind>(() => {
    const raw = (instance.loader ?? "").toLowerCase();
    if (raw.includes("neoforge")) return "neoforge";
    if (raw.includes("forge")) return "forge";
    if (raw.includes("quilt")) return "quilt";
    return "fabric";
  });
  const [customVersion, setCustomVersion] = useState("");
  const [filterStatus, setFilterStatus] = useState<"all" | SandboxModStatus>("all");

  const [running, setRunning] = useState(false);
  const [cloning, setCloning] = useState(false);
  const [cloneName, setCloneName] = useState("");
  const [includeWorlds, setIncludeWorlds] = useState(false);
  const [report, setReport] = useState<MigrationSimulationReport | null>(null);

  useEffect(() => {
    let cancelled = false;
    setReport(null);
    commands
      .catalogGameVersions()
      .then(unwrap)
      .then((versions) => {
        if (cancelled || versions.length === 0) return;
        setGameVersions(versions.slice(0, 80));
        setTargetGameVersion((prev) =>
          versions.includes(prev) ? prev : (versions[0] ?? instance.gameVersion),
        );
      })
      .catch(() => {
        // 离线时静默保留内置及实例版本选项，不弹错
      });
    return () => {
      cancelled = true;
    };
  }, [instance.id, instance.gameVersion]);

  const effectiveTargetVersion = customVersion.trim() || targetGameVersion;

  const handleSimulate = async () => {
    if (!effectiveTargetVersion) return;
    setRunning(true);
    try {
      const data = unwrap(
        await commands.labSandboxSimulate(instance.id, effectiveTargetVersion, targetLoader),
      );
      setReport(data);
    } catch (error) {
      reportError(error, t("lab.tools.sandbox.title"));
    } finally {
      setRunning(false);
    }
  };

  const handleCloneUpgrade = async () => {
    if (!effectiveTargetVersion) return;
    setCloning(true);
    try {
      const started = unwrap(
        await commands.labSandboxCloneUpgraded(
          instance.id,
          effectiveTargetVersion,
          { kind: targetLoader, version: "" },
          cloneName.trim() || null,
          includeWorlds,
        ),
      );
      toast.success(t("lab.sandbox.cloneStartedToast", { id: started.instanceId }));
      navigate("/instances");
    } catch (error) {
      reportError(error, t("lab.sandbox.cloneBtn"));
    } finally {
      setCloning(false);
    }
  };

  const filteredEntries = useMemo(() => {
    if (!report) return [];
    if (filterStatus === "all") return report.entries;
    return report.entries.filter((e) => e.status === filterStatus);
  }, [filterStatus, report]);

  return (
    <div className="flex flex-col gap-5">
      <Notice tone="info" title={t("lab.sandbox.safetyTitle")}>
        {t("lab.sandbox.safetyHint")}
      </Notice>

      {/* 目标配置栏 */}
      <section className="lumi-mat-card flex flex-wrap items-end justify-between gap-3 rounded-panel p-5">
        <div className="flex flex-wrap items-end gap-3">
          <div className="w-44">
            <Select
              label={t("lab.sandbox.targetMcLabel")}
              value={targetGameVersion}
              onChange={(v) => {
                setTargetGameVersion(v);
                setCustomVersion("");
              }}
              searchable={gameVersions.length > 8}
              options={gameVersions.map((v) => ({ value: v, label: v }))}
            />
          </div>
          <div className="w-40">
            <Select
              label={t("lab.sandbox.targetLoaderLabel")}
              value={targetLoader}
              onChange={(v) => setTargetLoader(v as LoaderKind)}
              options={LOADER_OPTIONS}
            />
          </div>
          <div className="w-44">
            <TextInput
              value={customVersion}
              onChange={(e) => setCustomVersion(e.target.value)}
              placeholder={t("lab.sandbox.customVersionPlaceholder")}
              aria-label={t("lab.sandbox.customVersionPlaceholder")}
            />
          </div>
        </div>

        <Button
          variant="primary"
          size="sm"
          disabled={running || !effectiveTargetVersion}
          onClick={() => void handleSimulate()}
        >
          {running ? <LightSpinner className="size-4" /> : <Play className="size-4" aria-hidden />}
          <span>{t("lab.sandbox.simulateBtn")}</span>
        </Button>
      </section>

      {!report && !running && (
        <EmptyState
          icon={TestTube2}
          title={t("lab.sandbox.idleTitle")}
          hint={t("lab.sandbox.idleHint")}
        />
      )}

      {report && (
        <>
          {report.lookupWarnings.map((warn, idx) => (
            <Notice key={`warn-${idx}`} tone="warning" title={t("lab.sandbox.warningTitle")}>
              {warn}
            </Notice>
          ))}

          {/* 统计总览与过滤芯片 */}
          <section className="lumi-mat-card flex flex-col gap-4 rounded-panel p-5">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex flex-wrap items-center gap-2 text-sm text-fg">
                <Tag tone="neutral">
                  {report.currentGameVersion} ({report.currentLoader ?? "vanilla"})
                </Tag>
                <ArrowRight className="size-4 text-fg-muted" aria-hidden />
                <Tag tone="accent">
                  {report.targetGameVersion} ({report.targetLoader})
                </Tag>
              </div>
              <Tag tone={report.readyToClone ? "success" : "danger"}>
                {report.readyToClone ? t("lab.sandbox.readyYes") : t("lab.sandbox.readyNo")}
              </Tag>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              {(
                [
                  ["all", report.counts.total],
                  ["compatible", report.counts.compatible],
                  ["directUpdate", report.counts.directUpdate],
                  ["replacement", report.counts.replacement],
                  ["missing", report.counts.missing],
                  ["conflict", report.counts.conflict],
                  ["disabled", report.counts.disabled],
                ] as const
              ).map(([key, count]) => (
                <Button
                  key={key}
                  variant={filterStatus === key ? "outline" : "ghost"}
                  size="sm"
                  onClick={() => setFilterStatus(key)}
                >
                  {t(`lab.sandbox.status.${key}`)} ({count})
                </Button>
              ))}
            </div>
          </section>

          {/* 因果冲突解释树 */}
          {report.conflictTrees.length > 0 && (
            <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-5">
              <SectionTitle
                title={t("lab.sandbox.conflictsTitle")}
                count={report.conflictTrees.length}
              />
              <ul className="flex flex-col gap-2.5">
                {report.conflictTrees.map((tree, idx) => (
                  <li
                    key={`${tree.fileName}-${tree.targetModId}-${idx}`}
                    className="lumi-mat-well flex flex-col gap-2 rounded-panel p-4"
                  >
                    <div className="flex flex-wrap items-center gap-2">
                      <AlertTriangle className="size-4 text-danger" aria-hidden />
                      <span className="font-semibold text-sm text-fg">{tree.summary}</span>
                    </div>
                    <ol className="flex flex-col gap-1 pl-6 text-fg-muted text-xs list-decimal">
                      {tree.steps.map((step, sIdx) => (
                        <li key={sIdx}>{step}</li>
                      ))}
                    </ol>
                  </li>
                ))}
              </ul>
            </section>
          )}

          {/* 模组逐项推演报告 */}
          <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-5">
            <SectionTitle title={t("lab.sandbox.entriesTitle")} count={filteredEntries.length} />

            {filteredEntries.length === 0 ? (
              <div className="flex items-center gap-2 text-fg-muted text-sm">
                <CheckCircle2 className="size-4 text-accent-text" aria-hidden />
                <span>{t("lab.sandbox.noFilteredEntries")}</span>
              </div>
            ) : (
              <ul className="flex flex-col gap-2">
                {filteredEntries.map((item) => (
                  <li
                    key={item.fileName}
                    className="lumi-mat-well flex flex-col gap-2 rounded-panel p-3.5"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex min-w-0 flex-wrap items-center gap-2">
                        <span className="font-semibold text-sm text-fg">{item.title}</span>
                        <Tag tone={statusTone(item.status)}>
                          {t(`lab.sandbox.status.${item.status}`)}
                        </Tag>
                        {item.currentVersion && (
                          <span className="text-fg-muted text-xs tabular-nums">
                            {item.currentVersion}
                            {item.targetVersion ? ` → ${item.targetVersion}` : ""}
                          </span>
                        )}
                      </div>
                      <span className="truncate text-fg-muted text-xs">{item.fileName}</span>
                    </div>
                    <p className="text-fg-muted text-xs">{item.reason}</p>
                    {item.replacement && item.replacement.targetSlugs.length > 0 && (
                      <div className="flex flex-wrap items-center gap-1.5">
                        <Sparkles className="size-4 text-accent-text" aria-hidden />
                        {item.replacement.targetSlugs.map((slug) => (
                          <Tag key={slug} tone="accent">
                            {slug}
                          </Tag>
                        ))}
                      </div>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </section>

          {/* 一键克隆升级 */}
          <section className="lumi-mat-card flex flex-wrap items-end justify-between gap-4 rounded-panel p-5">
            <div className="flex flex-wrap items-center gap-4">
              <div className="w-64">
                <TextInput
                  value={cloneName}
                  onChange={(e) => setCloneName(e.target.value)}
                  placeholder={t("lab.sandbox.cloneNamePlaceholder")}
                  aria-label={t("lab.sandbox.cloneNamePlaceholder")}
                />
              </div>
              <Switch
                label={t("lab.sandbox.includeWorlds")}
                checked={includeWorlds}
                onChange={setIncludeWorlds}
              />
            </div>
            <Button
              variant="primary"
              size="sm"
              disabled={cloning || !effectiveTargetVersion}
              onClick={() => void handleCloneUpgrade()}
            >
              {cloning ? (
                <LightSpinner className="size-4" />
              ) : (
                <CopyPlus className="size-4" aria-hidden />
              )}
              <span>{t("lab.sandbox.cloneBtn")}</span>
            </Button>
          </section>
        </>
      )}
    </div>
  );
}
