import { Clock, GitCompare, History, Plus, RotateCcw, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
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
  type ChunkCoord,
  commands,
  type InstanceSummary,
  type SnapshotDiff,
  type SnapshotSummary,
  type WorldView,
} from "@/lib/bindings";
import { formatSize } from "@/lib/format";
import { reportError } from "@/lib/report";

const DIMENSION_OPTIONS = [
  { value: "minecraft:overworld", label: "Overworld (主世界)" },
  { value: "minecraft:the_nether", label: "The Nether (下界)" },
  { value: "minecraft:the_end", label: "The End (末地)" },
];

export function LabTimeMachine({ instance }: { instance: InstanceSummary }) {
  const { t } = useTranslation();
  const [worlds, setWorlds] = useState<WorldView[]>([]);
  const [worldFolder, setWorldFolder] = useState("");
  const [loadingWorlds, setLoadingWorlds] = useState(true);

  const [snapshots, setSnapshots] = useState<SnapshotSummary[]>([]);
  const [loadingSnapshots, setLoadingSnapshots] = useState(false);
  const [reason, setReason] = useState("");
  const [busyId, setBusyId] = useState<string | null>(null);
  const [diff, setDiff] = useState<SnapshotDiff | null>(null);
  const [confirmRestoreId, setConfirmRestoreId] = useState<string | null>(null);

  const [chunkDimension, setChunkDimension] = useState("minecraft:overworld");
  const [chunkX, setChunkX] = useState("0");
  const [chunkZ, setChunkZ] = useState("0");
  const [chunkSnapshotId, setChunkSnapshotId] = useState("");

  useEffect(() => {
    let cancelled = false;
    setLoadingWorlds(true);
    setDiff(null);
    setConfirmRestoreId(null);
    commands
      .worldsList(instance.id)
      .then(unwrap)
      .then((list) => {
        if (cancelled) return;
        setWorlds(list.worlds);
        setWorldFolder((prev) => {
          if (list.worlds.some((w) => w.folder === prev)) return prev;
          return list.worlds[0]?.folder ?? "";
        });
      })
      .catch((err) => {
        if (!cancelled) reportError(err, t("lab.tools.timemachine.title"));
      })
      .finally(() => {
        if (!cancelled) setLoadingWorlds(false);
      });
    return () => {
      cancelled = true;
    };
  }, [instance.id, t]);

  const loadSnapshots = useCallback(async () => {
    if (!worldFolder) {
      setSnapshots([]);
      return;
    }
    setLoadingSnapshots(true);
    try {
      const list = unwrap(await commands.labTmListSnapshots(instance.id, worldFolder));
      setSnapshots(list);
      setChunkSnapshotId((prev) =>
        list.some((s) => s.snapshotId === prev) ? prev : (list[0]?.snapshotId ?? ""),
      );
    } catch (error) {
      reportError(error, t("lab.tools.timemachine.title"));
    } finally {
      setLoadingSnapshots(false);
    }
  }, [instance.id, worldFolder, t]);

  useEffect(() => {
    void loadSnapshots();
  }, [loadSnapshots]);

  const handleCreate = async () => {
    if (!worldFolder) return;
    setBusyId("create");
    try {
      const created = unwrap(
        await commands.labTmCreateSnapshot(instance.id, worldFolder, reason.trim() || "Manual"),
      );
      toast.success(
        t("lab.tm.createdToast", {
          id: created.snapshotId,
          saved: formatSize(created.reusedBytes ?? 0),
        }),
      );
      setReason("");
      await loadSnapshots();
    } catch (error) {
      reportError(error, t("lab.tm.createBtn"));
    } finally {
      setBusyId(null);
    }
  };

  const handleDiff = async (snapshotId: string) => {
    if (!worldFolder) return;
    setBusyId(`diff:${snapshotId}`);
    try {
      const result = unwrap(await commands.labTmDiffSnapshot(instance.id, worldFolder, snapshotId));
      setDiff(result);
    } catch (error) {
      reportError(error, t("lab.tm.diffBtn"));
    } finally {
      setBusyId(null);
    }
  };

  const handleRestoreAll = async (snapshotId: string) => {
    if (!worldFolder) return;
    setBusyId(`restore:${snapshotId}`);
    try {
      const outcome = unwrap(
        await commands.labTmRestoreSnapshot(instance.id, worldFolder, snapshotId),
      );
      setConfirmRestoreId(null);
      toast.success(
        t("lab.tm.restoredToast", {
          files: outcome.restoredFiles,
          safety: outcome.safetySnapshotId,
        }),
      );
      await loadSnapshots();
    } catch (error) {
      reportError(error, t("lab.tm.restoreBtn"));
    } finally {
      setBusyId(null);
    }
  };

  const handleRestoreChunks = async () => {
    if (!worldFolder || !chunkSnapshotId) return;
    const x = Number.parseInt(chunkX.trim(), 10);
    const z = Number.parseInt(chunkZ.trim(), 10);
    if (!Number.isFinite(x) || !Number.isFinite(z)) {
      toast.error(t("lab.tm.invalidCoord"));
      return;
    }
    const coords: ChunkCoord[] = [{ x, z }];
    setBusyId("restore-chunk");
    try {
      const outcome = unwrap(
        await commands.labTmRestoreChunks(
          instance.id,
          worldFolder,
          chunkSnapshotId,
          chunkDimension,
          coords,
        ),
      );
      toast.success(
        t("lab.tm.chunkRestoredToast", {
          chunks: outcome.restoredChunks,
          safety: outcome.safetySnapshotId,
        }),
      );
      await loadSnapshots();
    } catch (error) {
      reportError(error, t("lab.tm.restoreChunkBtn"));
    } finally {
      setBusyId(null);
    }
  };

  const handleDelete = async (snapshotId: string) => {
    if (!worldFolder) return;
    setBusyId(`del:${snapshotId}`);
    try {
      unwrap(await commands.labTmDeleteSnapshot(instance.id, worldFolder, snapshotId));
      if (diff?.snapshotId === snapshotId) setDiff(null);
      toast.success(t("lab.tm.deletedToast"));
      await loadSnapshots();
    } catch (error) {
      reportError(error, t("lab.tm.deleteBtn"));
    } finally {
      setBusyId(null);
    }
  };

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
      <EmptyState
        icon={History}
        title={t("lab.tm.noWorldsTitle")}
        hint={t("lab.tm.noWorldsHint")}
      />
    );
  }

  return (
    <div className="flex flex-col gap-5">
      <Notice tone="info" title={t("lab.tm.safetyTitle")}>
        {t("lab.tm.safetyHint")}
      </Notice>

      {/* 选择存档与新建快照 */}
      <section className="lumi-mat-card flex flex-wrap items-end justify-between gap-3 rounded-panel p-5">
        <div className="flex flex-wrap items-end gap-3">
          <div className="w-56">
            <Select
              label={t("lab.tm.worldLabel")}
              value={worldFolder}
              onChange={(val) => {
                setWorldFolder(val);
                setDiff(null);
                setConfirmRestoreId(null);
              }}
              options={worlds.map((w) => ({ value: w.folder, label: w.name }))}
            />
          </div>
          <div className="w-64">
            <TextInput
              value={reason}
              onChange={(e) => setReason(e.target.value)}
              placeholder={t("lab.tm.reasonPlaceholder")}
              aria-label={t("lab.tm.reasonPlaceholder")}
            />
          </div>
        </div>

        <Button
          variant="primary"
          size="sm"
          disabled={busyId !== null || !worldFolder}
          onClick={() => void handleCreate()}
        >
          {busyId === "create" ? (
            <LightSpinner className="size-4" />
          ) : (
            <Plus className="size-4" aria-hidden />
          )}
          <span>{t("lab.tm.createBtn")}</span>
        </Button>
      </section>

      {/* 快照列表 */}
      <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-5">
        <SectionTitle title={t("lab.tm.listTitle")} count={snapshots.length} />

        {loadingSnapshots ? (
          <div className="flex items-center justify-center gap-2 py-8 text-fg-muted text-sm">
            <LightSpinner className="size-4 text-accent-text" />
            <span>{t("common.loading")}</span>
          </div>
        ) : snapshots.length === 0 ? (
          <EmptyState icon={Clock} title={t("lab.tm.emptyTitle")} hint={t("lab.tm.emptyHint")} />
        ) : (
          <ul className="flex flex-col gap-2.5">
            {snapshots.map((snap) => (
              <li
                key={snap.snapshotId}
                className="lumi-mat-well flex flex-col gap-3 rounded-panel p-4"
              >
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-semibold text-sm text-fg">{snap.reason}</span>
                      <Tag tone="neutral">{snap.snapshotId}</Tag>
                      <Tag tone="accent">
                        {t("lab.tm.dedupSaved", { size: formatSize(snap.reusedBytes ?? 0) })}
                      </Tag>
                    </div>
                    <p className="mt-1 text-fg-muted text-xs tabular-nums">
                      {new Date(snap.createdAtMs ?? 0).toLocaleString()} ·{" "}
                      {t("lab.tm.snapshotStats", {
                        files: snap.fileCount,
                        raw: formatSize(snap.rawBytes ?? 0),
                        stored: formatSize(snap.storedBytes ?? 0),
                      })}
                    </p>
                  </div>

                  <div className="flex flex-wrap items-center gap-2">
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={busyId !== null}
                      onClick={() => void handleDiff(snap.snapshotId)}
                    >
                      <GitCompare className="size-4" aria-hidden />
                      <span>{t("lab.tm.diffBtn")}</span>
                    </Button>
                    <Button
                      variant="outline"
                      size="sm"
                      disabled={busyId !== null}
                      onClick={() =>
                        setConfirmRestoreId((prev) =>
                          prev === snap.snapshotId ? null : snap.snapshotId,
                        )
                      }
                    >
                      <RotateCcw className="size-4" aria-hidden />
                      <span>{t("lab.tm.restoreBtn")}</span>
                    </Button>
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={busyId !== null}
                      aria-label={t("lab.tm.deleteBtn")}
                      onClick={() => void handleDelete(snap.snapshotId)}
                    >
                      <Trash2 className="size-4" aria-hidden />
                    </Button>
                  </div>
                </div>

                {confirmRestoreId === snap.snapshotId && (
                  <Notice
                    tone="warning"
                    title={t("lab.tm.confirmRestoreTitle")}
                    action={
                      <div className="flex items-center gap-2">
                        <Button
                          variant="danger"
                          size="sm"
                          disabled={busyId !== null}
                          onClick={() => void handleRestoreAll(snap.snapshotId)}
                        >
                          {t("lab.tm.confirmRestoreBtn")}
                        </Button>
                        <Button variant="ghost" size="sm" onClick={() => setConfirmRestoreId(null)}>
                          {t("common.cancel")}
                        </Button>
                      </div>
                    }
                  >
                    {t("lab.tm.confirmRestoreHint")}
                  </Notice>
                )}
              </li>
            ))}
          </ul>
        )}
      </section>

      {/* 差异视图 */}
      {diff && (
        <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <SectionTitle title={t("lab.tm.diffTitle", { id: diff.snapshotId })} />
            <div className="flex flex-wrap items-center gap-2">
              <Tag tone="success">+{diff.addedFiles}</Tag>
              <Tag tone="warning">~{diff.modifiedFiles}</Tag>
              <Tag tone="danger">-{diff.removedFiles}</Tag>
              <Tag tone="neutral">{formatSize(diff.changedBytes ?? 0)}</Tag>
            </div>
          </div>

          {diff.changedRegions.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-fg-muted text-xs">{t("lab.tm.changedRegions")}</span>
              {diff.changedRegions.slice(0, 24).map((reg) => (
                <Button
                  key={`${reg.x},${reg.z}`}
                  variant="ghost"
                  size="sm"
                  onClick={() => {
                    setChunkX(String(reg.x * 32));
                    setChunkZ(String(reg.z * 32));
                    setChunkSnapshotId(diff.snapshotId);
                  }}
                >
                  r.{reg.x}.{reg.z}.mca
                </Button>
              ))}
            </div>
          )}

          {diff.changedPaths.length > 0 && (
            <ul className="max-h-40 overflow-y-auto text-fg-muted text-xs tabular-nums">
              {diff.changedPaths.slice(0, 50).map((p) => (
                <li key={p} className="truncate py-0.5">
                  {p}
                </li>
              ))}
            </ul>
          )}
        </section>
      )}

      {/* 单区块 / 区域精准回溯 */}
      {snapshots.length > 0 && (
        <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-5">
          <SectionTitle title={t("lab.tm.chunkRestoreTitle")} />
          <p className="text-fg-muted text-xs">{t("lab.tm.chunkRestoreHint")}</p>
          <div className="flex flex-wrap items-end gap-3">
            <div className="w-48">
              <Select
                label={t("lab.tm.snapshotLabel")}
                value={chunkSnapshotId}
                onChange={setChunkSnapshotId}
                options={snapshots.map((s) => ({
                  value: s.snapshotId,
                  label: `${s.reason} (${s.snapshotId})`,
                }))}
              />
            </div>
            <div className="w-44">
              <Select
                label={t("lab.repair.dimensionLabel")}
                value={chunkDimension}
                onChange={setChunkDimension}
                options={DIMENSION_OPTIONS}
              />
            </div>
            <div className="w-28">
              <TextInput
                value={chunkX}
                onChange={(e) => setChunkX(e.target.value)}
                placeholder="Chunk X"
                aria-label="Chunk X"
              />
            </div>
            <div className="w-28">
              <TextInput
                value={chunkZ}
                onChange={(e) => setChunkZ(e.target.value)}
                placeholder="Chunk Z"
                aria-label="Chunk Z"
              />
            </div>
            <Button
              variant="secondary"
              size="sm"
              disabled={busyId !== null || !chunkSnapshotId}
              onClick={() => void handleRestoreChunks()}
            >
              {busyId === "restore-chunk" ? (
                <LightSpinner className="size-4" />
              ) : (
                <RotateCcw className="size-4" aria-hidden />
              )}
              <span>{t("lab.tm.restoreChunkBtn")}</span>
            </Button>
          </div>
        </section>
      )}
    </div>
  );
}
