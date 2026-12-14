import {
  ArrowLeftRight,
  Copy,
  Navigation,
  Plus,
  ShieldAlert,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { EmptyState } from "@/components/ui/EmptyState";
import { Field, TextInput } from "@/components/ui/Field";
import { Notice } from "@/components/ui/Notice";
import { SectionTitle } from "@/components/ui/SectionTitle";
import { Segmented } from "@/components/ui/Segmented";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import {
  commands,
  type PortalDimension,
  type PortalNetworkReport,
  type PortalPoint,
} from "@/lib/bindings";
import { logError, reportError } from "@/lib/report";

const PORTAL_STORAGE_KEY = "lumi.lab.portals.v1";

function loadPortalsForScope(scopeKey: string): PortalPoint[] {
  try {
    const raw = localStorage.getItem(PORTAL_STORAGE_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object") return [];
    const list = (parsed as Record<string, unknown>)[scopeKey];
    if (!Array.isArray(list)) return [];
    return list.filter(
      (item): item is PortalPoint =>
        typeof item === "object" &&
        item !== null &&
        typeof (item as PortalPoint).id === "string" &&
        typeof (item as PortalPoint).label === "string" &&
        ((item as PortalPoint).dimension === "overworld" ||
          (item as PortalPoint).dimension === "nether") &&
        typeof (item as PortalPoint).x === "number" &&
        typeof (item as PortalPoint).y === "number" &&
        typeof (item as PortalPoint).z === "number",
    );
  } catch (error: unknown) {
    logError(error, "读取传送门列表");
    return [];
  }
}

function savePortalsForScope(scopeKey: string, portals: PortalPoint[]): void {
  try {
    const raw = localStorage.getItem(PORTAL_STORAGE_KEY);
    const parsed: Record<string, PortalPoint[]> =
      raw && typeof JSON.parse(raw) === "object" && JSON.parse(raw) !== null
        ? (JSON.parse(raw) as Record<string, PortalPoint[]>)
        : {};
    parsed[scopeKey] = portals.slice(0, 60);
    localStorage.setItem(PORTAL_STORAGE_KEY, JSON.stringify(parsed));
  } catch (error: unknown) {
    logError(error, "保存传送门列表");
  }
}

function linkStatusTone(status: string): "success" | "danger" | "warning" | "neutral" {
  switch (status) {
    case "paired":
      return "success";
    case "cross_linked":
      return "danger";
    case "one_way":
      return "warning";
    default:
      return "neutral";
  }
}

export interface PortalPlannerProps {
  scopeKey: string;
  playerCoord?: { x: number; y: number; z: number; dimension?: string | null } | null;
}

export function PortalPlannerPanel({ scopeKey, playerCoord }: PortalPlannerProps) {
  const { t } = useTranslation();
  const [dimension, setDimension] = useState<PortalDimension>("overworld");
  const [label, setLabel] = useState("");
  const [coordX, setCoordX] = useState("0");
  const [coordY, setCoordY] = useState("64");
  const [coordZ, setCoordZ] = useState("0");
  const [portals, setPortals] = useState<PortalPoint[]>(() => loadPortalsForScope(scopeKey));
  const [report, setReport] = useState<PortalNetworkReport | null>(null);

  useEffect(() => {
    setPortals(loadPortalsForScope(scopeKey));
  }, [scopeKey]);

  const parsedCoord = useMemo(() => {
    const x = Number.parseInt(coordX.trim() || "0", 10);
    const y = Number.parseInt(coordY.trim() || "64", 10);
    const z = Number.parseInt(coordZ.trim() || "0", 10);
    return {
      x: Number.isFinite(x) ? x : 0,
      y: Number.isFinite(y) ? y : 64,
      z: Number.isFinite(z) ? z : 0,
    };
  }, [coordX, coordY, coordZ]);

  const candidatePoint: PortalPoint = useMemo(
    () => ({
      id: "candidate",
      label: label.trim() || t("lab.atlas.defaultPortalLabel"),
      dimension,
      x: parsedCoord.x,
      y: parsedCoord.y,
      z: parsedCoord.z,
    }),
    [dimension, label, parsedCoord.x, parsedCoord.y, parsedCoord.z, t],
  );

  useEffect(() => {
    let cancelled = false;
    commands
      .labAtlasCheckPortals(portals, candidatePoint)
      .then(unwrap)
      .then((res) => {
        if (!cancelled) setReport(res);
      })
      .catch((error: unknown) => {
        if (!cancelled) logError(error, t("lab.atlas.portalTab"));
      });
    return () => {
      cancelled = true;
    };
  }, [candidatePoint, portals, t]);

  const linkMap = useMemo(() => {
    const map = new Map<string, PortalNetworkReport["links"][number]>();
    for (const link of report?.links ?? []) {
      map.set(link.sourceId, link);
    }
    return map;
  }, [report]);

  const updatePortals = (next: PortalPoint[]) => {
    setPortals(next);
    savePortalsForScope(scopeKey, next);
  };

  const handleAddSingle = () => {
    const baseLabel =
      label.trim() ||
      t("lab.atlas.autoPortalName", {
        dim: t(`lab.atlas.dim.${dimension}`),
        n: portals.length + 1,
      });
    const nextItem: PortalPoint = {
      id: `portal-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
      label: baseLabel,
      dimension,
      x: parsedCoord.x,
      y: parsedCoord.y,
      z: parsedCoord.z,
    };
    updatePortals([...portals, nextItem]);
    setLabel("");
    toast.success(t("lab.atlas.portalAddedToast", { name: baseLabel }));
  };

  const handleAddExactPair = () => {
    const advice = report?.candidate;
    if (!advice) return;
    const baseName =
      label.trim() || t("lab.atlas.autoPairName", { n: Math.floor(portals.length / 2) + 1 });
    const [ox, oy, oz] = advice.recommendedOverworld;
    const [nx, ny, nz] = advice.recommendedNether;
    const stamp = Date.now();
    const owPoint: PortalPoint = {
      id: `ow-${stamp}-${Math.random().toString(36).slice(2, 5)}`,
      label: `${baseName} (${t("lab.atlas.dim.overworld")})`,
      dimension: "overworld",
      x: ox,
      y: oy,
      z: oz,
    };
    const nePoint: PortalPoint = {
      id: `ne-${stamp}-${Math.random().toString(36).slice(2, 5)}`,
      label: `${baseName} (${t("lab.atlas.dim.nether")})`,
      dimension: "nether",
      x: nx,
      y: ny,
      z: nz,
    };
    updatePortals([...portals, owPoint, nePoint]);
    setLabel("");
    toast.success(t("lab.atlas.portalPairAddedToast", { name: baseName }));
  };

  const handleUsePlayerPos = () => {
    if (!playerCoord) return;
    const isNether = (playerCoord.dimension ?? "").toLowerCase().includes("nether");
    setDimension(isNether ? "nether" : "overworld");
    setCoordX(String(Math.round(playerCoord.x)));
    setCoordY(String(Math.round(playerCoord.y)));
    setCoordZ(String(Math.round(playerCoord.z)));
  };

  const handleCopyTp = (x: number, y: number, z: number) => {
    navigator.clipboard
      .writeText(`/tp @s ${x} ${y} ${z}`)
      .then(() => toast.success(t("lab.atlas.tpCopiedToast")))
      .catch((error: unknown) => reportError(error, t("lab.atlas.copyTpBtn")));
  };

  const advice = report?.candidate ?? null;

  return (
    <div className="flex flex-col gap-5">
      <section className="lumi-mat-card flex flex-col gap-4 rounded-panel p-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2">
            <ArrowLeftRight className="size-4 text-accent" />
            <h2 className="font-semibold text-base text-fg">{t("lab.atlas.portalTitle")}</h2>
          </div>
          {playerCoord && (
            <Button variant="ghost" size="sm" onClick={handleUsePlayerPos}>
              <Navigation className="size-4" />
              {t("lab.atlas.fillPlayerPosBtn")}
            </Button>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-3">
          <Segmented
            value={dimension}
            onChange={setDimension}
            label={t("lab.atlas.portalDirLabel")}
            size="sm"
            options={[
              { value: "overworld", label: t("lab.atlas.fromOverworld") },
              { value: "nether", label: t("lab.atlas.fromNether") },
            ]}
          />
        </div>

        <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
          <Field label={t("lab.atlas.portalNameLabel")}>
            <TextInput
              value={label}
              onChange={(e) => setLabel(e.target.value)}
              placeholder={t("lab.atlas.portalNamePlaceholder")}
            />
          </Field>
          <Field label="X">
            <TextInput value={coordX} onChange={(e) => setCoordX(e.target.value)} />
          </Field>
          <Field label="Y">
            <TextInput value={coordY} onChange={(e) => setCoordY(e.target.value)} />
          </Field>
          <Field label="Z">
            <TextInput value={coordZ} onChange={(e) => setCoordZ(e.target.value)} />
          </Field>
        </div>

        {advice && (
          <div className="grid gap-3 sm:grid-cols-2">
            <div className="lumi-mat-well flex items-center justify-between gap-3 rounded-panel px-4 py-3">
              <div>
                <div className="text-fg-muted text-xs">{t("lab.atlas.overworldCoord")}</div>
                <div className="mt-0.5 font-mono font-semibold text-fg text-sm">
                  {advice.recommendedOverworld.join(", ")}
                </div>
              </div>
              <Button
                variant="ghost"
                size="sm"
                aria-label={t("lab.atlas.copyTpBtn")}
                onClick={() => handleCopyTp(...advice.recommendedOverworld)}
              >
                <Copy className="size-4" />
              </Button>
            </div>
            <div className="lumi-mat-well flex items-center justify-between gap-3 rounded-panel px-4 py-3">
              <div>
                <div className="text-fg-muted text-xs">{t("lab.atlas.netherCoord")}</div>
                <div className="mt-0.5 font-mono font-semibold text-fg text-sm">
                  {advice.recommendedNether.join(", ")}
                </div>
              </div>
              <Button
                variant="ghost"
                size="sm"
                aria-label={t("lab.atlas.copyTpBtn")}
                onClick={() => handleCopyTp(...advice.recommendedNether)}
              >
                <Copy className="size-4" />
              </Button>
            </div>
          </div>
        )}

        {advice && (
          <Notice
            tone={advice.safe ? "success" : "warning"}
            icon={advice.safe ? ShieldCheck : ShieldAlert}
            title={
              advice.safe
                ? t("lab.atlas.candidateSafeTitle")
                : t("lab.atlas.candidateConflictTitle")
            }
          >
            {advice.safe
              ? t("lab.atlas.candidateSafeBody", {
                  ox: advice.recommendedOverworld[0],
                  oy: advice.recommendedOverworld[1],
                  oz: advice.recommendedOverworld[2],
                  nx: advice.recommendedNether[0],
                  ny: advice.recommendedNether[1],
                  nz: advice.recommendedNether[2],
                })
              : t("lab.atlas.candidateConflictBody", {
                  conflicts: advice.horizontalConflicts.join(" / "),
                  nx: advice.recommendedNether[0],
                  ny: advice.recommendedNether[1],
                  nz: advice.recommendedNether[2],
                })}
          </Notice>
        )}

        <div className="flex flex-wrap items-center gap-2.5">
          <Button variant="secondary" size="sm" onClick={handleAddSingle}>
            <Plus className="size-4" />
            {t("lab.atlas.addPortalBtn")}
          </Button>
          <Button variant="primary" size="sm" onClick={handleAddExactPair} disabled={!advice}>
            <ShieldCheck className="size-4" />
            {t("lab.atlas.addExactPairBtn")}
          </Button>
        </div>
      </section>

      <section className="lumi-mat-card flex flex-col gap-3.5 rounded-panel p-5">
        <SectionTitle title={t("lab.atlas.networkTitle")} count={portals.length} />

        {report?.hasCrossLink && (
          <Notice tone="warning" icon={ShieldAlert} title={t("lab.atlas.crossLinkWarnTitle")}>
            {t("lab.atlas.crossLinkWarnBody")}
          </Notice>
        )}
        {report && !report.hasCrossLink && portals.length >= 2 && (
          <Notice tone="success" icon={ShieldCheck}>
            {t("lab.atlas.networkHealthyBody")}
          </Notice>
        )}

        {portals.length === 0 ? (
          <EmptyState
            icon={ArrowLeftRight}
            title={t("lab.atlas.portalsEmptyTitle")}
            hint={t("lab.atlas.portalsEmptyHint")}
          />
        ) : (
          <div className="flex flex-col gap-2">
            {portals.map((portal) => {
              const link = linkMap.get(portal.id);
              const status = link?.status ?? "unlinked";
              return (
                <div
                  key={portal.id}
                  className="lumi-mat-well flex flex-wrap items-center justify-between gap-3 rounded-row px-3.5 py-2.5"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-medium text-fg text-sm">{portal.label}</span>
                      <Tag tone="neutral">{t(`lab.atlas.dim.${portal.dimension}`)}</Tag>
                      <Tag tone={linkStatusTone(status)}>{t(`lab.atlas.linkStatus.${status}`)}</Tag>
                    </div>
                    <div className="mt-1 flex flex-wrap items-center gap-3 font-mono text-fg-muted text-xs">
                      <span>{`(${portal.x}, ${portal.y}, ${portal.z})`}</span>
                      {link && (
                        <span>
                          {link.targetLabel
                            ? t("lab.atlas.linkedToText", {
                                target: link.targetLabel,
                                dist: link.distanceBlocks ?? 0,
                              })
                            : t("lab.atlas.idealPairText", {
                                x: link.idealX,
                                y: link.idealY,
                                z: link.idealZ,
                              })}
                        </span>
                      )}
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-1.5">
                    <Button
                      variant="ghost"
                      size="sm"
                      aria-label={t("lab.atlas.copyTpBtn")}
                      onClick={() => handleCopyTp(portal.x, portal.y, portal.z)}
                    >
                      <Copy className="size-4" />
                    </Button>
                    <Button
                      variant="ghost"
                      size="sm"
                      aria-label={t("lab.atlas.deletePortalBtn")}
                      onClick={() => updatePortals(portals.filter((p) => p.id !== portal.id))}
                    >
                      <Trash2 className="size-4 text-danger" />
                    </Button>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>
    </div>
  );
}
