import { AlertTriangle, RefreshCw, Scissors, ShieldCheck, Trash2, Wrench } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { EmptyState } from "@/components/ui/EmptyState";
import { TextInput } from "@/components/ui/Field";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Notice } from "@/components/ui/Notice";
import { SectionTitle } from "@/components/ui/SectionTitle";
import { Select } from "@/components/ui/Select";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import {
  commands,
  type InstanceSummary,
  type ProblemEntity,
  type WorldHealthReport,
  type WorldView,
} from "@/lib/bindings";
import { reportError } from "@/lib/report";

const DIMENSION_OPTIONS = [
  { value: "minecraft:overworld", label: "Overworld (主世界)" },
  { value: "minecraft:the_nether", label: "The Nether (下界)" },
  { value: "minecraft:the_end", label: "The End (末地)" },
];

export function LabWorldRepair({ instance }: { instance: InstanceSummary }) {
  const { t } = useTranslation();
  const [worlds, setWorlds] = useState<WorldView[]>([]);
  const [worldFolder, setWorldFolder] = useState("");
  const [dimension, setDimension] = useState("minecraft:overworld");
  const [loadingWorlds, setLoadingWorlds] = useState(true);

  const [scanning, setScanning] = useState(false);
  const [busy, setBusy] = useState(false);
  const [report, setReport] = useState<WorldHealthReport | null>(null);

  const [maxTicks, setMaxTicks] = useState("1200");
  const [protectRadius, setProtectRadius] = useState("16");

  useEffect(() => {
    let cancelled = false;
    setLoadingWorlds(true);
    setReport(null);
    commands
      .worldsList(instance.id)
      .then(unwrap)
      .then((list) => {
        if (cancelled) return;
        setWorlds(list.worlds);
        setWorldFolder((prev) =>
          list.worlds.some((w) => w.folder === prev) ? prev : (list.worlds[0]?.folder ?? ""),
        );
      })
      .catch((err) => {
        if (!cancelled) reportError(err, t("lab.tools.world-repair.title"));
      })
      .finally(() => {
        if (!cancelled) setLoadingWorlds(false);
      });
    return () => {
      cancelled = true;
    };
  }, [instance.id, t]);

  const scan = useCallback(async () => {
    if (!worldFolder) return;
    setScanning(true);
    try {
      const data = unwrap(await commands.labRepairScanWorld(instance.id, worldFolder, dimension));
      setReport(data);
    } catch (error) {
      reportError(error, t("lab.tools.world-repair.title"));
    } finally {
      setScanning(false);
    }
  }, [dimension, instance.id, t, worldFolder]);

  useEffect(() => {
    if (worldFolder) {
      void scan();
    }
  }, [scan, worldFolder]);

  const handleRemoveEntity = async (ent: ProblemEntity) => {
    if (!worldFolder) return;
    setBusy(true);
    try {
      const outcome = unwrap(
        await commands.labRepairRemoveEntity(
          instance.id,
          worldFolder,
          dimension,
          ent.chunkX,
          ent.chunkZ,
          ent.entityIndex,
        ),
      );
      toast.success(
        t("lab.repair.removedEntityToast", {
          count: outcome.removedEntities,
          safety: outcome.safetySnapshotId,
        }),
      );
      await scan();
    } catch (error) {
      reportError(error, t("lab.repair.removeEntityBtn"));
    } finally {
      setBusy(false);
    }
  };

  const handleResetCorrupted = async () => {
    if (!worldFolder || !report || report.corruptedChunks.length === 0) return;
    setBusy(true);
    try {
      const coords = report.corruptedChunks.map((c) => ({ x: c.chunkX, z: c.chunkZ }));
      const outcome = unwrap(
        await commands.labRepairResetChunks(instance.id, worldFolder, dimension, coords),
      );
      toast.success(
        t("lab.repair.resetChunksToast", {
          count: outcome.removedChunks,
          safety: outcome.safetySnapshotId,
        }),
      );
      await scan();
    } catch (error) {
      reportError(error, t("lab.repair.resetChunksBtn"));
    } finally {
      setBusy(false);
    }
  };

  const handlePruneWilderness = async () => {
    if (!worldFolder) return;
    const ticks = Number.parseFloat(maxTicks.trim());
    const radius = Number.parseInt(protectRadius.trim(), 10);
    if (!Number.isFinite(ticks) || ticks < 0 || !Number.isFinite(radius) || radius < 0) {
      toast.error(t("lab.repair.invalidThreshold"));
      return;
    }
    setBusy(true);
    try {
      const outcome = unwrap(
        await commands.labRepairPruneChunks(instance.id, worldFolder, dimension, ticks, radius),
      );
      toast.success(
        t("lab.repair.prunedToast", {
          count: outcome.removedChunks,
          safety: outcome.safetySnapshotId,
        }),
      );
      await scan();
    } catch (error) {
      reportError(error, t("lab.repair.pruneBtn"));
    } finally {
      setBusy(false);
    }
  };

  const wildernessStats = useMemo(() => {
    if (!report) return { total: 0, lowActivity: 0, medium: 0, active: 0 };
    const limit = Number.parseFloat(maxTicks.trim());
    const threshold = Number.isFinite(limit) && limit >= 0 ? limit : 1200;
    let lowActivity = 0;
    let medium = 0;
    let active = 0;
    for (const cell of report.heatmap) {
      const ticks = cell.inhabitedTicks ?? 0;
      if (ticks <= threshold) lowActivity += 1;
      else if (ticks <= 12_000) medium += 1;
      else active += 1;
    }
    return { total: report.heatmap.length, lowActivity, medium, active };
  }, [maxTicks, report]);

  const heatmapGrid = useMemo(() => {
    if (!report || report.heatmap.length === 0) return null;
    let minX = Infinity;
    let maxX = -Infinity;
    let minZ = Infinity;
    let maxZ = -Infinity;
    let maxTicksSeen = 1;
    const byCoord = new Map<string, { ticks: number; corrupted: boolean }>();
    for (const c of report.heatmap) {
      const ticks = c.inhabitedTicks ?? 0;
      if (c.chunkX < minX) minX = c.chunkX;
      if (c.chunkX > maxX) maxX = c.chunkX;
      if (c.chunkZ < minZ) minZ = c.chunkZ;
      if (c.chunkZ > maxZ) maxZ = c.chunkZ;
      if (ticks > maxTicksSeen) maxTicksSeen = ticks;
      byCoord.set(`${c.chunkX},${c.chunkZ}`, {
        ticks,
        corrupted: c.corrupted,
      });
    }
    const spanX = maxX - minX + 1;
    const spanZ = maxZ - minZ + 1;
    const cols = Math.min(spanX, 24);
    const rows = Math.min(spanZ, 24);
    const stepX = Math.max(1, Math.ceil(spanX / cols));
    const stepZ = Math.max(1, Math.ceil(spanZ / rows));
    const cells: { key: string; corrupted: boolean; ratio: number; empty: boolean }[] = [];
    for (let r = 0; r < rows; r += 1) {
      const cz = minZ + r * stepZ;
      for (let c = 0; c < cols; c += 1) {
        const cx = minX + c * stepX;
        const hit = byCoord.get(`${cx},${cz}`);
        if (!hit) {
          cells.push({ key: `${c},${r}`, corrupted: false, ratio: 0, empty: true });
        } else {
          cells.push({
            key: `${c},${r}`,
            corrupted: hit.corrupted,
            ratio: Math.min(1, hit.ticks / maxTicksSeen),
            empty: false,
          });
        }
      }
    }
    return { cols, minX, maxX, minZ, maxZ, cells };
  }, [report]);

  if (loadingWorlds) {
    return (
      <div className="lumi-mat-card flex items-center justify-center gap-2.5 rounded-panel py-14 text-fg-muted text-sm">
        <LightSpinner className="size-4 text-accent-text" />
        <span>{t("common.loading")}</span>
      </div>
    );
  }

  if (worlds.length === 0) {
    return (
      <EmptyState icon={Wrench} title={t("lab.tm.noWorldsTitle")} hint={t("lab.tm.noWorldsHint")} />
    );
  }

  return (
    <div className="flex flex-col gap-5">
      <Notice tone="info" title={t("lab.repair.safetyTitle")}>
        {t("lab.repair.safetyHint")}
      </Notice>

      <section className="lumi-mat-card flex flex-wrap items-end justify-between gap-3 rounded-panel p-5">
        <div className="flex flex-wrap items-end gap-3">
          <div className="w-56">
            <Select
              label={t("lab.tm.worldLabel")}
              value={worldFolder}
              onChange={setWorldFolder}
              options={worlds.map((w) => ({ value: w.folder, label: w.name }))}
            />
          </div>
          <div className="w-48">
            <Select
              label={t("lab.repair.dimensionLabel")}
              value={dimension}
              onChange={setDimension}
              options={DIMENSION_OPTIONS}
            />
          </div>
        </div>

        <Button
          variant="secondary"
          size="sm"
          disabled={scanning || busy || !worldFolder}
          onClick={() => void scan()}
        >
          {scanning ? (
            <LightSpinner className="size-4" />
          ) : (
            <RefreshCw className="size-4" aria-hidden />
          )}
          <span>{t("lab.repair.scanBtn")}</span>
        </Button>
      </section>

      {report && (
        <>
          <div className="flex flex-wrap items-center gap-2">
            <Tag tone="neutral">{t("lab.repair.regionsTag", { count: report.scannedRegions })}</Tag>
            <Tag tone="neutral">{t("lab.repair.chunksTag", { count: report.totalChunks })}</Tag>
            <Tag tone={report.corruptedChunks.length > 0 ? "danger" : "success"}>
              {t("lab.repair.corruptTag", { count: report.corruptedChunks.length })}
            </Tag>
            <Tag tone={report.problemEntities.length > 0 ? "warning" : "success"}>
              {t("lab.repair.entitiesTag", { count: report.problemEntities.length })}
            </Tag>
          </div>

          {report.crashHint && (
            <Notice tone="warning" title={t("lab.repair.crashHintTitle")}>
              {report.crashHint}
            </Notice>
          )}

          {/* 损坏区块列表 */}
          <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-5">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <SectionTitle
                title={t("lab.repair.corruptTitle")}
                count={report.corruptedChunks.length}
              />
              {report.corruptedChunks.length > 0 && (
                <Button
                  variant="danger"
                  size="sm"
                  disabled={busy}
                  onClick={() => void handleResetCorrupted()}
                >
                  <Trash2 className="size-4" aria-hidden />
                  <span>{t("lab.repair.resetChunksBtn")}</span>
                </Button>
              )}
            </div>

            {report.corruptedChunks.length === 0 ? (
              <div className="flex items-center gap-2 text-fg-muted text-sm">
                <ShieldCheck className="size-4 text-accent-text" aria-hidden />
                <span>{t("lab.repair.noCorruptChunks")}</span>
              </div>
            ) : (
              <ul className="grid grid-cols-1 gap-2 md:grid-cols-2">
                {report.corruptedChunks.map((chunk) => (
                  <li
                    key={`${chunk.chunkX},${chunk.chunkZ}`}
                    className="lumi-mat-well flex flex-col gap-1 rounded-panel p-3 text-xs"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-semibold text-fg tabular-nums">
                        Chunk ({chunk.chunkX}, {chunk.chunkZ})
                      </span>
                      <Tag tone="danger">{chunk.regionFile}</Tag>
                    </div>
                    <p className="text-fg-muted">{chunk.reason}</p>
                  </li>
                ))}
              </ul>
            )}
          </section>

          {/* 异常实体剔除 */}
          <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-5">
            <SectionTitle
              title={t("lab.repair.entitiesTitle")}
              count={report.problemEntities.length}
            />

            {report.problemEntities.length === 0 ? (
              <div className="flex items-center gap-2 text-fg-muted text-sm">
                <ShieldCheck className="size-4 text-accent-text" aria-hidden />
                <span>{t("lab.repair.noProblemEntities")}</span>
              </div>
            ) : (
              <ul className="flex flex-col gap-2">
                {report.problemEntities.map((ent, idx) => (
                  <li
                    key={`${ent.chunkX}-${ent.chunkZ}-${ent.entityIndex}-${idx}`}
                    className="lumi-mat-well flex flex-wrap items-center justify-between gap-3 rounded-panel p-3.5"
                  >
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <AlertTriangle className="size-4 text-warning" aria-hidden />
                        <span className="font-semibold text-sm text-fg">{ent.entityId}</span>
                        <Tag tone="neutral">
                          Chunk ({ent.chunkX}, {ent.chunkZ}) #{ent.entityIndex}
                        </Tag>
                        {ent.fromCrashLog && (
                          <Tag tone="danger">{t("lab.repair.fromCrashTag")}</Tag>
                        )}
                      </div>
                      <p className="mt-1 text-fg-muted text-xs">{ent.reason}</p>
                    </div>
                    <Button
                      variant="danger"
                      size="sm"
                      disabled={busy}
                      onClick={() => void handleRemoveEntity(ent)}
                    >
                      <Trash2 className="size-4" aria-hidden />
                      <span>{t("lab.repair.removeEntityBtn")}</span>
                    </Button>
                  </li>
                ))}
              </ul>
            )}
          </section>

          {/* 荒野区块热力分析与修剪 */}
          <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-5">
            <SectionTitle title={t("lab.repair.pruneTitle")} />
            <p className="text-fg-muted text-xs">{t("lab.repair.pruneHint")}</p>

            <div className="flex flex-wrap items-center gap-2">
              <Tag tone="warning">
                {t("lab.repair.heatLow", { count: wildernessStats.lowActivity })}
              </Tag>
              <Tag tone="neutral">{t("lab.repair.heatMed", { count: wildernessStats.medium })}</Tag>
              <Tag tone="success">
                {t("lab.repair.heatActive", { count: wildernessStats.active })}
              </Tag>
            </div>

            {heatmapGrid && (
              <div className="lumi-mat-well flex flex-col gap-2 rounded-panel p-4">
                <div className="flex flex-wrap items-center justify-between gap-2 text-fg-muted text-xs">
                  <span>{t("lab.repair.heatmapGridTitle")}</span>
                  <span className="tabular-nums">
                    {t("lab.repair.heatmapRange", {
                      minX: heatmapGrid.minX,
                      maxX: heatmapGrid.maxX,
                      minZ: heatmapGrid.minZ,
                      maxZ: heatmapGrid.maxZ,
                    })}
                  </span>
                </div>
                <div
                  className="grid gap-0.5 self-start rounded-control bg-surface-hover p-2"
                  style={{
                    gridTemplateColumns: `repeat(${heatmapGrid.cols}, minmax(8px, 12px))`,
                  }}
                >
                  {heatmapGrid.cells.map((cell) => (
                    <div
                      key={cell.key}
                      className={`size-2.5 rounded-badge ${
                        cell.corrupted ? "bg-danger" : cell.empty ? "bg-fg/10" : "bg-accent"
                      }`}
                      style={
                        cell.corrupted || cell.empty
                          ? undefined
                          : { opacity: Math.max(0.2, cell.ratio) }
                      }
                    />
                  ))}
                </div>
                <div className="flex flex-wrap items-center gap-4 text-fg-muted text-xs">
                  <span className="inline-flex items-center gap-1.5">
                    <span className="size-2.5 rounded-badge bg-fg/10" aria-hidden />
                    {t("lab.repair.heatLegendEmpty")}
                  </span>
                  <span className="inline-flex items-center gap-1.5">
                    <span className="size-2.5 rounded-badge bg-accent" aria-hidden />
                    {t("lab.repair.heatActive", { count: wildernessStats.active })}
                  </span>
                  <span className="inline-flex items-center gap-1.5">
                    <span className="size-2.5 rounded-badge bg-danger" aria-hidden />
                    {t("lab.repair.heatLegendCorrupt")}
                  </span>
                </div>
              </div>
            )}

            <div className="flex flex-wrap items-end gap-3 pt-1">
              <div className="w-40">
                <TextInput
                  value={maxTicks}
                  onChange={(e) => setMaxTicks(e.target.value)}
                  placeholder="1200"
                  aria-label={t("lab.repair.maxTicksLabel")}
                />
                <span className="mt-1 block text-fg-muted text-xs">
                  {t("lab.repair.maxTicksLabel")}
                </span>
              </div>
              <div className="w-40">
                <TextInput
                  value={protectRadius}
                  onChange={(e) => setProtectRadius(e.target.value)}
                  placeholder="16"
                  aria-label={t("lab.repair.protectRadiusLabel")}
                />
                <span className="mt-1 block text-fg-muted text-xs">
                  {t("lab.repair.protectRadiusLabel")}
                </span>
              </div>
              <Button
                variant="secondary"
                size="sm"
                disabled={busy || wildernessStats.lowActivity === 0}
                onClick={() => void handlePruneWilderness()}
              >
                <Scissors className="size-4" aria-hidden />
                <span>{t("lab.repair.pruneBtn")}</span>
              </Button>
            </div>
          </section>
        </>
      )}
    </div>
  );
}
