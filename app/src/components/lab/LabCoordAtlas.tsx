import { openUrl } from "@tauri-apps/plugin-opener";
import { ArrowLeftRight, Compass, Copy, Crosshair, ExternalLink, Grid3x3 } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useSearchParams } from "react-router";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { TextInput } from "@/components/ui/Field";
import { Notice } from "@/components/ui/Notice";
import { SectionTitle } from "@/components/ui/SectionTitle";
import { Segmented } from "@/components/ui/Segmented";
import { Select } from "@/components/ui/Select";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import {
  commands,
  type InstanceSummary,
  type SlimeGridResult,
  type StrongholdResult,
  type WorldAtlasInfo,
  type WorldView,
} from "@/lib/bindings";
import { logError, reportError } from "@/lib/report";
import { buildSeedMapUrl } from "@/lib/seedMapUrl";
import { PortalPlannerPanel } from "./PortalPlannerPanel";

type AtlasTab = "slime" | "stronghold" | "portal";

export function LabCoordAtlas({ instance }: { instance: InstanceSummary | null }) {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  const requestedWorld = searchParams.get("world");
  const [tab, setTab] = useState<AtlasTab>("slime");

  // 存档自动载入
  const [worlds, setWorlds] = useState<WorldView[]>([]);
  const [selectedWorld, setSelectedWorld] = useState("");
  const [atlasInfo, setAtlasInfo] = useState<WorldAtlasInfo | null>(null);

  // 史莱姆区块网格状态
  const [seedInput, setSeedInput] = useState("0");
  const [centerX, setCenterX] = useState("0");
  const [centerZ, setCenterZ] = useState("0");
  const [slimeGrid, setSlimeGrid] = useState<SlimeGridResult | null>(null);

  // 要塞三角定位状态
  const [x1, setX1] = useState("0");
  const [z1, setZ1] = useState("0");
  const [yaw1, setYaw1] = useState("-45");
  const [x2, setX2] = useState("400");
  const [z2, setZ2] = useState("0");
  const [yaw2, setYaw2] = useState("45");
  const [stronghold, setStronghold] = useState<StrongholdResult | null>(null);

  useEffect(() => {
    setWorlds([]);
    setSelectedWorld("");
    setAtlasInfo(null);
    if (!instance) return;
    let cancelled = false;
    void commands
      .worldsList(instance.id)
      .then(unwrap)
      .then((list) => {
        if (cancelled) return;
        setWorlds(list.worlds);
        const matched =
          requestedWorld && list.worlds.find((w) => w.folder === requestedWorld)?.folder;
        const targetFolder = matched || list.worlds[0]?.folder || "";
        if (targetFolder) {
          setSelectedWorld(targetFolder);
          if (matched) {
            void commands
              .labAtlasInspect(instance.id, matched)
              .then(unwrap)
              .then((info) => {
                if (cancelled) return;
                setAtlasInfo(info);
                if (info.seed) setSeedInput(info.seed);
                const px = info.playerX ?? info.spawnX ?? 0;
                const pz = info.playerZ ?? info.spawnZ ?? 0;
                setCenterX(String(Math.floor(px / 16)));
                setCenterZ(String(Math.floor(pz / 16)));
              })
              .catch((err: unknown) => logError(err, t("lab.atlas.loadWorldBtn")));
          }
        }
      })
      .catch((err: unknown) => logError(err, t("lab.atlas.pickWorldLabel")));
    return () => {
      cancelled = true;
    };
  }, [instance, requestedWorld, t]);

  const handleLoadWorld = async () => {
    if (!instance || !selectedWorld) return;
    try {
      const info = unwrap(await commands.labAtlasInspect(instance.id, selectedWorld));
      setAtlasInfo(info);
      if (info.seed) setSeedInput(info.seed);
      const px = info.playerX ?? info.spawnX ?? 0;
      const pz = info.playerZ ?? info.spawnZ ?? 0;
      setCenterX(String(Math.floor(px / 16)));
      setCenterZ(String(Math.floor(pz / 16)));
      toast.success(t("lab.atlas.worldLoadedToast"));
    } catch (error) {
      reportError(error, t("lab.atlas.loadWorldBtn"));
    }
  };

  const handleComputeSlime = async () => {
    try {
      const cx = Number.parseInt(centerX, 10) || 0;
      const cz = Number.parseInt(centerZ, 10) || 0;
      const res = unwrap(await commands.labAtlasSlimeGrid(seedInput, cx, cz, 8));
      setSlimeGrid(res);
    } catch (error) {
      reportError(error, t("lab.atlas.computeSlimeBtn"));
    }
  };

  const handleTriangulate = async () => {
    try {
      const a = {
        x: Number.parseFloat(x1),
        z: Number.parseFloat(z1),
        yawDeg: Number.parseFloat(yaw1),
      };
      const b = {
        x: Number.parseFloat(x2),
        z: Number.parseFloat(z2),
        yawDeg: Number.parseFloat(yaw2),
      };
      const res = unwrap(await commands.labAtlasTriangulate(a, b));
      setStronghold(res);
    } catch (error) {
      reportError(error, t("lab.atlas.triangulateBtn"));
    }
  };

  const activeSeed = atlasInfo?.seed ?? seedInput.trim();
  const activeVersion = atlasInfo?.versionName ?? instance?.gameVersion ?? null;

  const handleCopySeed = () => {
    if (!activeSeed) return;
    navigator.clipboard
      .writeText(activeSeed)
      .then(() => toast.success(t("lab.atlas.seedCopiedToast")))
      .catch((error: unknown) => reportError(error, t("lab.atlas.copySeedBtn")));
  };

  const handleOpenSeedMap = () => {
    if (!activeSeed) return;
    const x = atlasInfo?.playerX ?? atlasInfo?.spawnX ?? 0;
    const z = atlasInfo?.playerZ ?? atlasInfo?.spawnZ ?? 0;
    const url = buildSeedMapUrl({
      seed: activeSeed,
      gameVersion: activeVersion,
      x,
      z,
      dimension: atlasInfo?.playerDimension,
    });
    openUrl(url).catch((error: unknown) => reportError(error, t("lab.atlas.openSeedMapBtn")));
  };

  const worldOptions = useMemo(
    () => worlds.map((w) => ({ value: w.folder, label: w.name })),
    [worlds],
  );

  const gridSide = slimeGrid ? slimeGrid.radius * 2 + 1 : 0;

  return (
    <div className="flex flex-col gap-5">
      {/* 从绑定实例单人存档一键读取种子与坐标 */}
      {instance && worldOptions.length > 0 && (
        <div className="lumi-mat-card flex flex-wrap items-center justify-between gap-3 rounded-panel p-4">
          <div className="flex flex-wrap items-center gap-3">
            <span className="text-fg-muted text-xs">{t("lab.atlas.pickWorldLabel")}</span>
            <div className="w-56">
              <Select
                value={selectedWorld}
                options={worldOptions}
                onChange={setSelectedWorld}
                label={t("lab.atlas.pickWorldLabel")}
              />
            </div>
            <Button variant="outline" size="sm" onClick={() => void handleLoadWorld()}>
              <Compass className="size-4" aria-hidden />
              <span>{t("lab.atlas.loadWorldBtn")}</span>
            </Button>
          </div>

          {atlasInfo && (
            <div className="flex flex-wrap items-center gap-2">
              {atlasInfo.worldName && <Tag tone="neutral">{atlasInfo.worldName}</Tag>}
              {activeVersion && (
                <Tag tone="neutral">{t("lab.atlas.versionTag", { version: activeVersion })}</Tag>
              )}
              {atlasInfo.seed && (
                <Tag tone="accent">{t("lab.atlas.seedTag", { seed: atlasInfo.seed })}</Tag>
              )}
              {atlasInfo.spawnX !== null && atlasInfo.spawnZ !== null && (
                <Tag tone="neutral">
                  {t("lab.atlas.spawnTag", { x: atlasInfo.spawnX, z: atlasInfo.spawnZ })}
                </Tag>
              )}
            </div>
          )}

          {activeSeed && (
            <div className="flex flex-wrap items-center gap-2">
              <Button variant="ghost" size="sm" onClick={handleCopySeed}>
                <Copy className="size-4" aria-hidden />
                {t("lab.atlas.copySeedBtn")}
              </Button>
              <Button variant="outline" size="sm" onClick={handleOpenSeedMap}>
                <ExternalLink className="size-4" aria-hidden />
                {t("lab.atlas.openSeedMapBtn")}
              </Button>
            </div>
          )}
        </div>
      )}

      {(!instance || worldOptions.length === 0) && activeSeed && (
        <div className="lumi-mat-card flex flex-wrap items-center justify-between gap-3 rounded-panel p-4">
          <div className="flex flex-wrap items-center gap-2">
            {activeVersion && (
              <Tag tone="neutral">{t("lab.atlas.versionTag", { version: activeVersion })}</Tag>
            )}
            <Tag tone="accent">{t("lab.atlas.seedTag", { seed: activeSeed })}</Tag>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <Button variant="ghost" size="sm" onClick={handleCopySeed}>
              <Copy className="size-4" aria-hidden />
              {t("lab.atlas.copySeedBtn")}
            </Button>
            <Button variant="outline" size="sm" onClick={handleOpenSeedMap}>
              <ExternalLink className="size-4" aria-hidden />
              {t("lab.atlas.openSeedMapBtn")}
            </Button>
          </div>
        </div>
      )}

      <Notice tone="info" title={t("lab.atlas.seedMapNoticeTitle")}>
        {t("lab.atlas.seedMapNoticeBody")}
      </Notice>

      <div className="flex flex-wrap items-center justify-between gap-3">
        <Segmented
          value={tab}
          onChange={setTab}
          label={t("lab.tools.atlas.title")}
          options={[
            {
              value: "slime",
              label: t("lab.atlas.slimeTab"),
              icon: <Grid3x3 className="size-4" aria-hidden />,
            },
            {
              value: "stronghold",
              label: t("lab.atlas.strongholdTab"),
              icon: <Crosshair className="size-4" aria-hidden />,
            },
            {
              value: "portal",
              label: t("lab.atlas.portalTab"),
              icon: <ArrowLeftRight className="size-4" aria-hidden />,
            },
          ]}
        />
      </div>

      {tab === "slime" && (
        <section className="lumi-mat-card flex flex-col gap-4 rounded-panel p-5">
          <div className="grid grid-cols-1 gap-3 md:grid-cols-12">
            <div className="flex flex-col gap-1 md:col-span-5">
              <span className="text-fg-muted text-xs">{t("lab.atlas.seedInputLabel")}</span>
              <TextInput
                value={seedInput}
                onChange={(e) => setSeedInput(e.target.value)}
                placeholder="1234567890"
              />
            </div>
            <div className="flex flex-col gap-1 md:col-span-2">
              <span className="text-fg-muted text-xs">{t("lab.atlas.chunkXLabel")}</span>
              <TextInput value={centerX} onChange={(e) => setCenterX(e.target.value)} />
            </div>
            <div className="flex flex-col gap-1 md:col-span-2">
              <span className="text-fg-muted text-xs">{t("lab.atlas.chunkZLabel")}</span>
              <TextInput value={centerZ} onChange={(e) => setCenterZ(e.target.value)} />
            </div>
            <div className="flex items-end md:col-span-3">
              <Button
                variant="primary"
                className="w-full"
                onClick={() => void handleComputeSlime()}
              >
                {t("lab.atlas.computeSlimeBtn")}
              </Button>
            </div>
          </div>

          {slimeGrid && (
            <div className="flex flex-col gap-3">
              <div className="flex flex-wrap items-center gap-2">
                <Tag tone="success">
                  {t("lab.atlas.slimeFoundStat", {
                    count: slimeGrid.slimeCount,
                    total: slimeGrid.cells.length,
                  })}
                </Tag>
                <Tag tone="neutral">{t("lab.atlas.seedTag", { seed: slimeGrid.seed })}</Tag>
              </div>

              <div
                className="lumi-mat-well grid gap-1 rounded-panel-inner p-3"
                style={{ gridTemplateColumns: `repeat(${gridSide}, minmax(0, 1fr))` }}
              >
                {slimeGrid.cells.map((cell) => {
                  const isCenter =
                    cell.chunkX === slimeGrid.centerChunkX &&
                    cell.chunkZ === slimeGrid.centerChunkZ;
                  return (
                    <div
                      key={`${cell.chunkX}:${cell.chunkZ}`}
                      data-selected={isCenter || undefined}
                      className={`lumi-choice flex aspect-square items-center justify-center rounded-pixel text-2xs font-mono ${
                        cell.isSlime
                          ? "bg-success-soft text-success font-semibold"
                          : "bg-surface-chip text-fg-muted/45"
                      }`}
                    >
                      {isCenter ? "+" : cell.isSlime ? "•" : ""}
                    </div>
                  );
                })}
              </div>
              <p className="text-fg-muted text-xs">{t("lab.atlas.slimeLegend")}</p>
            </div>
          )}
        </section>
      )}

      {tab === "stronghold" && (
        <section className="lumi-mat-card flex flex-col gap-4 rounded-panel p-5">
          <Notice tone="info" title={t("lab.atlas.strongholdGuideTitle")}>
            {t("lab.atlas.strongholdGuideBody")}
          </Notice>

          <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
            <div className="lumi-mat-well flex flex-col gap-2.5 rounded-panel-inner p-4">
              <SectionTitle title={t("lab.atlas.rayA")} />
              <div className="grid grid-cols-3 gap-2">
                <TextInput value={x1} onChange={(e) => setX1(e.target.value)} placeholder="X1" />
                <TextInput value={z1} onChange={(e) => setZ1(e.target.value)} placeholder="Z1" />
                <TextInput
                  value={yaw1}
                  onChange={(e) => setYaw1(e.target.value)}
                  placeholder="Yaw°"
                />
              </div>
            </div>

            <div className="lumi-mat-well flex flex-col gap-2.5 rounded-panel-inner p-4">
              <SectionTitle title={t("lab.atlas.rayB")} />
              <div className="grid grid-cols-3 gap-2">
                <TextInput value={x2} onChange={(e) => setX2(e.target.value)} placeholder="X2" />
                <TextInput value={z2} onChange={(e) => setZ2(e.target.value)} placeholder="Z2" />
                <TextInput
                  value={yaw2}
                  onChange={(e) => setYaw2(e.target.value)}
                  placeholder="Yaw°"
                />
              </div>
            </div>
          </div>

          <div>
            <Button variant="primary" onClick={() => void handleTriangulate()}>
              <Crosshair className="size-4" aria-hidden />
              <span>{t("lab.atlas.triangulateBtn")}</span>
            </Button>
          </div>

          {stronghold && (
            <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
              <div className="lumi-mat-well rounded-panel-inner p-4">
                <div className="text-fg-muted text-xs">{t("lab.atlas.overworldCoord")}</div>
                <div className="mt-1 font-mono font-semibold text-base text-fg">
                  X: {stronghold.overworldX}, Z: {stronghold.overworldZ}
                </div>
              </div>
              <div className="lumi-mat-well rounded-panel-inner p-4">
                <div className="text-fg-muted text-xs">{t("lab.atlas.netherCoord")}</div>
                <div className="mt-1 font-mono font-semibold text-base text-fg">
                  X: {stronghold.netherX}, Z: {stronghold.netherZ}
                </div>
              </div>
              <div className="lumi-mat-well rounded-panel-inner p-4">
                <div className="text-fg-muted text-xs">{t("lab.atlas.angleConfidence")}</div>
                <div className="mt-1 flex items-center gap-2">
                  <span className="font-mono font-semibold text-base text-fg">
                    {stronghold.angleDeg}°
                  </span>
                  <Tag
                    tone={
                      stronghold.confidence === "high"
                        ? "success"
                        : stronghold.confidence === "medium"
                          ? "warning"
                          : "danger"
                    }
                  >
                    {t(`lab.atlas.confidence.${stronghold.confidence}`)}
                  </Tag>
                </div>
              </div>
            </div>
          )}
        </section>
      )}

      {tab === "portal" && (
        <PortalPlannerPanel
          scopeKey={`${instance?.id ?? "manual"}:${selectedWorld || "manual"}`}
          playerCoord={
            atlasInfo
              ? {
                  x: atlasInfo.playerX ?? atlasInfo.spawnX ?? 0,
                  y: atlasInfo.playerY ?? atlasInfo.spawnY ?? 64,
                  z: atlasInfo.playerZ ?? atlasInfo.spawnZ ?? 0,
                  dimension: atlasInfo.playerDimension,
                }
              : null
          }
        />
      )}
    </div>
  );
}
