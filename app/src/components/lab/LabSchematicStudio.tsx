import { Check, Copy, Download, FileUp, Layers, RefreshCw, Search } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { EmptyState } from "@/components/ui/EmptyState";
import { TextInput } from "@/components/ui/Field";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { SectionTitle } from "@/components/ui/SectionTitle";
import { Segmented } from "@/components/ui/Segmented";
import { Select } from "@/components/ui/Select";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import {
  commands,
  type InstanceSchematicEntry,
  type InstanceSummary,
  type PickedSchematicView,
  type WorldView,
} from "@/lib/bindings";
import { formatSize } from "@/lib/format";
import { reportError } from "@/lib/report";

export function LabSchematicStudio({ instance }: { instance: InstanceSummary }) {
  const { t } = useTranslation();
  const [entries, setEntries] = useState<InstanceSchematicEntry[]>([]);
  const [worlds, setWorlds] = useState<WorldView[]>([]);
  const [loading, setLoading] = useState(true);
  const [inspecting, setInspecting] = useState(false);
  const [importing, setImporting] = useState(false);
  const [copiedMode, setCopiedMode] = useState<"md" | "csv" | null>(null);

  const [picked, setPicked] = useState<PickedSchematicView | null>(null);
  const [targetWorld, setTargetWorld] = useState<string>("");
  const [materialQuery, setMaterialQuery] = useState("");
  const [materialUnit, setMaterialUnit] = useState<"items" | "stacks" | "shulkers">("items");

  const loadList = useCallback(async () => {
    setLoading(true);
    try {
      const [list, worldList] = await Promise.all([
        commands.labSchematicList(instance.id).then(unwrap),
        commands.worldsList(instance.id).then(unwrap),
      ]);
      setEntries(list);
      setWorlds(worldList.worlds);
    } catch (error) {
      reportError(error, t("lab.tools.schematic.title"));
    } finally {
      setLoading(false);
    }
  }, [instance.id, t]);

  useEffect(() => {
    setPicked(null);
    void loadList();
  }, [loadList]);

  const handleInspect = async (relPath: string | null) => {
    setInspecting(true);
    try {
      const view = unwrap(await commands.labSchematicInspect(instance.id, relPath));
      if (view) {
        setPicked(view);
      }
    } catch (error) {
      reportError(error, t("lab.schematic.pickBtn"));
    } finally {
      setInspecting(false);
    }
  };

  const handleImport = async () => {
    if (!picked) return;
    setImporting(true);
    try {
      const imported = unwrap(
        await commands.labSchematicImport(instance.id, picked.token, targetWorld || null),
      );
      toast.success(
        t("lab.schematic.importedToast", {
          file: imported.fileName,
          dest: imported.location,
        }),
      );
      await loadList();
    } catch (error) {
      reportError(error, t("lab.schematic.importBtn"));
    } finally {
      setImporting(false);
    }
  };

  const copyMaterials = async (format: "md" | "csv") => {
    if (!picked) return;
    const header =
      format === "md"
        ? "| Block | Count | Stacks | Shulker Boxes |\n| --- | ---: | ---: | ---: |\n"
        : "block_id,count,stacks,remainder,shulker_boxes\n";
    const rows = picked.summary.materials
      .map((m) =>
        format === "md"
          ? `| \`${m.blockId}\` | ${m.count} | ${m.stacks}×64 + ${m.remainder} | ${(m.shulkerBoxes ?? 0).toFixed(2)} |`
          : `${m.blockId},${m.count},${m.stacks},${m.remainder},${(m.shulkerBoxes ?? 0).toFixed(2)}`,
      )
      .join("\n");
    try {
      await navigator.clipboard.writeText(`${header}${rows}`);
      setCopiedMode(format);
      toast.success(t("lab.schematic.copiedToast"));
      window.setTimeout(() => setCopiedMode(null), 2000);
    } catch (error) {
      reportError(error, t("lab.schematic.copyBtn"));
    }
  };

  const filteredMaterials = useMemo(() => {
    if (!picked) return [];
    const q = materialQuery.trim().toLowerCase();
    if (!q) return picked.summary.materials;
    return picked.summary.materials.filter((m) => m.blockId.toLowerCase().includes(q));
  }, [materialQuery, picked]);

  const previewMeta = useMemo(() => {
    if (!picked || picked.summary.previewGrid.length === 0) return null;
    let maxX = 0;
    let maxZ = 0;
    let maxHeight = 1;
    const byKey = new Map<string, number>();
    for (const cell of picked.summary.previewGrid) {
      if (cell.x > maxX) maxX = cell.x;
      if (cell.z > maxZ) maxZ = cell.z;
      if (cell.height > maxHeight) maxHeight = cell.height;
      byKey.set(`${cell.x},${cell.z}`, cell.height);
    }
    const cols = Math.min(maxX + 1, 32);
    const rows = Math.min(maxZ + 1, 32);
    return { cols, rows, maxHeight, byKey };
  }, [picked]);

  return (
    <div className="flex flex-col gap-5">
      <section className="lumi-mat-card flex flex-wrap items-center justify-between gap-3 rounded-panel p-5">
        <p className="text-fg-muted text-xs">{t("lab.schematic.introHint")}</p>
        <div className="flex items-center gap-2">
          <Button variant="ghost" size="sm" disabled={loading} onClick={() => void loadList()}>
            <RefreshCw className="size-4" aria-hidden />
            <span>{t("lab.packs.rescanBtn")}</span>
          </Button>
          <Button
            variant="primary"
            size="sm"
            disabled={inspecting}
            onClick={() => void handleInspect(null)}
          >
            {inspecting ? (
              <LightSpinner className="size-4" />
            ) : (
              <FileUp className="size-4" aria-hidden />
            )}
            <span>{t("lab.schematic.pickBtn")}</span>
          </Button>
        </div>
      </section>

      {/* 实例现有蓝图 */}
      <section className="lumi-mat-card flex flex-col gap-3 rounded-panel p-5">
        <SectionTitle title={t("lab.schematic.instanceListTitle")} count={entries.length} />

        {loading ? (
          <div className="flex items-center justify-center gap-2 py-8 text-fg-muted text-sm">
            <LightSpinner className="size-4 text-accent-text" />
            <span>{t("common.loading")}</span>
          </div>
        ) : entries.length === 0 ? (
          <EmptyState
            icon={Layers}
            title={t("lab.schematic.emptyTitle")}
            hint={t("lab.schematic.emptyHint")}
          />
        ) : (
          <ul className="grid grid-cols-1 gap-2 md:grid-cols-2">
            {entries.map((item) => (
              <li
                key={item.relPath}
                className="lumi-mat-well flex items-center justify-between gap-3 rounded-panel p-3.5"
              >
                <div className="min-w-0">
                  <p className="truncate font-semibold text-sm text-fg">{item.fileName}</p>
                  <p className="mt-0.5 truncate text-fg-muted text-xs">
                    {item.location} · {formatSize(item.sizeBytes ?? 0)}
                  </p>
                </div>
                <Button
                  variant="outline"
                  size="sm"
                  disabled={inspecting}
                  onClick={() => void handleInspect(item.relPath)}
                >
                  {t("lab.schematic.inspectBtn")}
                </Button>
              </li>
            ))}
          </ul>
        )}
      </section>

      {/* 蓝图详情、2D 俯视网格、材料清单与导入 */}
      {picked && (
        <section className="lumi-mat-card flex flex-col gap-4 rounded-panel p-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex flex-wrap items-center gap-2">
              <SectionTitle title={picked.summary.name || picked.summary.fileName} />
              <Tag tone="accent">{picked.summary.format}</Tag>
              <Tag tone="neutral">
                {picked.summary.width} × {picked.summary.height} × {picked.summary.length}
              </Tag>
              <Tag tone="success">
                {t("lab.schematic.blocksTag", { count: picked.summary.totalBlocks })}
              </Tag>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <div className="w-48">
                <Select
                  label={t("lab.schematic.importTargetLabel")}
                  value={targetWorld}
                  onChange={setTargetWorld}
                  options={[
                    { value: "", label: "schematics/" },
                    ...worlds.map((w) => ({
                      value: w.folder,
                      label: `${w.name} (structures)`,
                    })),
                  ]}
                />
              </div>
              <Button
                variant="primary"
                size="sm"
                disabled={importing}
                onClick={() => void handleImport()}
              >
                {importing ? (
                  <LightSpinner className="size-4" />
                ) : (
                  <Download className="size-4" aria-hidden />
                )}
                <span>{t("lab.schematic.importBtn")}</span>
              </Button>
            </div>
          </div>

          {previewMeta && (
            <div className="lumi-mat-well flex flex-col gap-2 rounded-panel p-4">
              <span className="text-fg-muted text-xs">{t("lab.schematic.previewGridTitle")}</span>
              <div
                className="grid gap-0.5 self-start rounded-control bg-surface-hover p-2"
                style={{
                  gridTemplateColumns: `repeat(${previewMeta.cols}, minmax(6px, 10px))`,
                }}
              >
                {Array.from({ length: previewMeta.rows }, (_, z) =>
                  Array.from({ length: previewMeta.cols }, (_, x) => {
                    const h = previewMeta.byKey.get(`${x},${z}`);
                    const opacity =
                      h !== undefined ? Math.max(0.25, h / previewMeta.maxHeight) : 0.06;
                    return (
                      <div
                        key={`${x},${z}`}
                        className={`size-2 rounded-badge ${h !== undefined ? "bg-accent" : "bg-fg/10"}`}
                        style={{ opacity }}
                      />
                    );
                  }),
                )}
              </div>
            </div>
          )}

          {/* 材料清单 */}
          <div className="flex flex-wrap items-center justify-between gap-2">
            <SectionTitle
              title={t("lab.schematic.materialsTitle")}
              count={filteredMaterials.length}
            />
            <div className="flex flex-wrap items-center gap-2">
              <div className="relative w-52">
                <Search
                  className="pointer-events-none absolute inset-y-0 left-3 my-auto size-4 text-fg-muted"
                  aria-hidden
                />
                <TextInput
                  value={materialQuery}
                  onChange={(e) => setMaterialQuery(e.target.value)}
                  placeholder={t("lab.schematic.materialSearchPlaceholder")}
                  aria-label={t("lab.schematic.materialSearchPlaceholder")}
                  className="pl-9"
                />
              </div>
              <Segmented
                value={materialUnit}
                onChange={setMaterialUnit}
                label={t("lab.schematic.unitLabel")}
                size="sm"
                options={[
                  { value: "items" as const, label: t("lab.schematic.units.items") },
                  { value: "stacks" as const, label: t("lab.schematic.units.stacks") },
                  { value: "shulkers" as const, label: t("lab.schematic.units.shulkers") },
                ]}
              />
              <Button variant="ghost" size="sm" onClick={() => void copyMaterials("md")}>
                {copiedMode === "md" ? (
                  <Check className="size-4" aria-hidden />
                ) : (
                  <Copy className="size-4" aria-hidden />
                )}
                <span>Markdown</span>
              </Button>
              <Button variant="ghost" size="sm" onClick={() => void copyMaterials("csv")}>
                {copiedMode === "csv" ? (
                  <Check className="size-4" aria-hidden />
                ) : (
                  <Copy className="size-4" aria-hidden />
                )}
                <span>CSV</span>
              </Button>
            </div>
          </div>

          <ul className="max-h-80 overflow-y-auto flex flex-col gap-1.5">
            {filteredMaterials.map((mat) => (
              <li
                key={mat.blockId}
                className="lumi-mat-well flex flex-wrap items-center justify-between gap-2 rounded-panel px-3.5 py-2 text-xs tabular-nums"
              >
                <span className="font-medium text-fg">{mat.blockId}</span>
                <div className="flex items-center gap-3 text-fg-muted">
                  <span
                    className={
                      materialUnit === "items" ? "font-semibold text-accent-text" : "text-fg"
                    }
                  >
                    {mat.count}
                  </span>
                  <span
                    className={
                      materialUnit === "stacks" ? "font-semibold text-accent-text" : undefined
                    }
                  >
                    {mat.stacks}×64 + {mat.remainder}
                  </span>
                  <Tag tone={materialUnit === "shulkers" ? "accent" : "neutral"}>
                    {(mat.shulkerBoxes ?? 0).toFixed(2)} SB
                  </Tag>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}
    </div>
  );
}
