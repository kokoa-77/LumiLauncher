import {
  ArrowLeft,
  Compass,
  Crosshair,
  FlaskConical,
  GitCompareArrows,
  History,
  Keyboard,
  Layers,
  type LucideIcon,
  Search,
  Sparkles,
  Star,
  Terminal,
  TestTube2,
  Wrench,
} from "lucide-react";
import { lazy, Suspense, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useParams, useSearchParams } from "react-router";
import { Button } from "@/components/ui/Button";
import { EmptyState } from "@/components/ui/EmptyState";
import { TextInput } from "@/components/ui/Field";
import { IconTile } from "@/components/ui/IconTile";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Notice } from "@/components/ui/Notice";
import { SectionTitle } from "@/components/ui/SectionTitle";
import { Segmented } from "@/components/ui/Segmented";
import { Select } from "@/components/ui/Select";
import { Tag } from "@/components/ui/Tag";
import { Tooltip } from "@/components/ui/Tooltip";
import { PAGE } from "@/lib/layout";
import { playLumiSound } from "@/lib/sound";
import { useGameStore } from "@/stores/game";

const LabBisectStudio = lazy(async () => ({
  default: (await import("@/components/lab/LabBisectStudio")).LabBisectStudio,
}));
const LabServerDoctor = lazy(async () => ({
  default: (await import("@/components/lab/LabServerDoctor")).LabServerDoctor,
}));
const LabKeybindRadar = lazy(async () => ({
  default: (await import("@/components/lab/LabKeybindRadar")).LabKeybindRadar,
}));
const LabCoordAtlas = lazy(async () => ({
  default: (await import("@/components/lab/LabCoordAtlas")).LabCoordAtlas,
}));
const LabPackInspector = lazy(async () => ({
  default: (await import("@/components/lab/LabPackInspector")).LabPackInspector,
}));
const LabWorldRepair = lazy(async () => ({
  default: (await import("@/components/lab/LabWorldRepair")).LabWorldRepair,
}));
const LabTimeMachine = lazy(async () => ({
  default: (await import("@/components/lab/LabTimeMachine")).LabTimeMachine,
}));
const LabMigrationSandbox = lazy(async () => ({
  default: (await import("@/components/lab/LabMigrationSandbox")).LabMigrationSandbox,
}));
const LabSchematicStudio = lazy(async () => ({
  default: (await import("@/components/lab/LabSchematicStudio")).LabSchematicStudio,
}));
const LabCommandWorkshop = lazy(async () => ({
  default: (await import("@/components/lab/LabCommandWorkshop")).LabCommandWorkshop,
}));

type LabCategory = "all" | "diagnose" | "server" | "world" | "visual" | "starred";

interface LabToolDef {
  id: string;
  category: Exclude<LabCategory, "all" | "starred">;
  icon: LucideIcon;
  ready: boolean;
  requiresInstance: boolean;
}

const LAB_TOOLS: LabToolDef[] = [
  {
    id: "bisect",
    category: "diagnose",
    icon: Crosshair,
    ready: true,
    requiresInstance: true,
  },
  {
    id: "server-doctor",
    category: "server",
    icon: GitCompareArrows,
    ready: true,
    requiresInstance: true,
  },
  {
    id: "keybinds",
    category: "diagnose",
    icon: Keyboard,
    ready: true,
    requiresInstance: true,
  },
  {
    id: "atlas",
    category: "world",
    icon: Compass,
    ready: true,
    requiresInstance: false,
  },
  {
    id: "packs",
    category: "visual",
    icon: Sparkles,
    ready: true,
    requiresInstance: true,
  },
  {
    id: "world-repair",
    category: "world",
    icon: Wrench,
    ready: true,
    requiresInstance: true,
  },
  {
    id: "timemachine",
    category: "world",
    icon: History,
    ready: true,
    requiresInstance: true,
  },
  {
    id: "sandbox",
    category: "diagnose",
    icon: TestTube2,
    ready: true,
    requiresInstance: true,
  },
  {
    id: "schematic",
    category: "world",
    icon: Layers,
    ready: true,
    requiresInstance: true,
  },
  {
    id: "command-workshop",
    category: "world",
    icon: Terminal,
    ready: true,
    requiresInstance: false,
  },
];

const FAVORITES_KEY = "lumi.lab.favorites";
const INSTANCE_KEY = "lumi.lab.instanceId";
const RESCUE_TOOL_ORDER = ["bisect", "world-repair", "timemachine", "keybinds"] as const;
const ADVANCED_TOOL_ORDER = [
  "server-doctor",
  "packs",
  "atlas",
  "sandbox",
  "schematic",
  "command-workshop",
] as const;
const RESCUE_TOOL_SET = new Set<string>(RESCUE_TOOL_ORDER);

function orderIndex(list: readonly string[], id: string): number {
  const index = list.indexOf(id);
  return index === -1 ? list.length : index;
}

function readFavorites(): string[] {
  try {
    const raw = localStorage.getItem(FAVORITES_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}

function readSavedInstanceId(): string {
  try {
    return localStorage.getItem(INSTANCE_KEY) ?? "";
  } catch {
    return "";
  }
}

function LabToolCard({
  tool,
  featured,
  starred,
  onToggleFavorite,
  onOpen,
}: {
  tool: LabToolDef;
  featured: boolean;
  starred: boolean;
  onToggleFavorite: (id: string) => void;
  onOpen: (id: string) => void;
}) {
  const { t } = useTranslation();
  return (
    <li className="lumi-mat-card flex flex-col justify-between gap-4 rounded-panel p-5">
      <div className="flex items-start justify-between gap-3">
        <div className="flex min-w-0 items-start gap-3.5">
          <IconTile icon={tool.icon} size={48} />
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="font-semibold text-base text-fg">{t(`lab.tools.${tool.id}.title`)}</h3>
              {featured ? (
                <Tag tone="accent">{t("lab.groups.rescueBadge")}</Tag>
              ) : (
                <Tag tone="neutral">
                  {tool.ready ? t("lab.statusReady") : t("lab.statusUpcoming")}
                </Tag>
              )}
            </div>
            <p className="mt-1 text-fg-muted text-xs leading-relaxed">
              {t(`lab.tools.${tool.id}.desc`)}
            </p>
          </div>
        </div>

        <Tooltip label={starred ? t("lab.unstarTool") : t("lab.starTool")} side="top">
          <button
            type="button"
            aria-label={starred ? t("lab.unstarTool") : t("lab.starTool")}
            aria-pressed={starred}
            onClick={() => onToggleFavorite(tool.id)}
            className={`lumi-press grid size-8 shrink-0 place-items-center rounded-pill transition-colors duration-(--motion-press) ${
              starred ? "text-accent-text" : "text-fg-muted hover:text-fg"
            }`}
          >
            <Star className={`size-4 ${starred ? "fill-current" : ""}`} aria-hidden />
          </button>
        </Tooltip>
      </div>

      <div className="flex items-center justify-between gap-3 pt-1">
        <Tag tone="neutral">{t(`lab.categories.${tool.category}`)}</Tag>

        {tool.ready ? (
          <Button variant="outline" size="sm" onClick={() => onOpen(tool.id)}>
            {t("lab.enterTool")}
          </Button>
        ) : (
          <span className="text-fg-muted text-xs">{t("lab.upcomingMilestone")}</span>
        )}
      </div>
    </li>
  );
}

export function LabPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const { toolId } = useParams<{ toolId?: string }>();
  const [searchParams] = useSearchParams();
  const instances = useGameStore((s) => s.instances);
  // 支持从崩溃弹窗、日志页与世界卡片等入口携带 ?instance= 首帧直达目标实例
  const requestedInstanceId = searchParams.get("instance");
  const [selectedInstanceId, setSelectedInstanceId] = useState<string>(
    () => requestedInstanceId || readSavedInstanceId(),
  );
  const [category, setCategory] = useState<LabCategory>("all");
  const [query, setQuery] = useState("");
  const [favorites, setFavorites] = useState<string[]>(readFavorites);

  useEffect(() => {
    if (!requestedInstanceId) return;
    if (instances.some((item) => item.id === requestedInstanceId)) {
      setSelectedInstanceId(requestedInstanceId);
    }
  }, [instances, requestedInstanceId]);

  // 自动回退到可用实例
  useEffect(() => {
    if (instances.length === 0) return;
    const exists = instances.some((item) => item.id === selectedInstanceId);
    if (!exists && instances[0]) {
      setSelectedInstanceId(instances[0].id);
    }
  }, [instances, selectedInstanceId]);

  const handleSelectInstance = (id: string) => {
    setSelectedInstanceId(id);
    try {
      localStorage.setItem(INSTANCE_KEY, id);
    } catch {
      // 忽略私有模式存储错误
    }
  };

  const toggleFavorite = (id: string) => {
    playLumiSound("tick");
    setFavorites((prev) => {
      const next = prev.includes(id) ? prev.filter((item) => item !== id) : [...prev, id];
      try {
        localStorage.setItem(FAVORITES_KEY, JSON.stringify(next));
      } catch {
        // 忽略存储错误
      }
      return next;
    });
  };

  const openTool = (id: string) => {
    playLumiSound("tick");
    navigate(`/lab/${id}`);
  };

  const instanceOptions = useMemo(
    () =>
      instances.map((item) => ({
        value: item.id,
        label: `${item.name} (${item.gameVersion})`,
      })),
    [instances],
  );

  const activeTool = useMemo(
    () => (toolId ? (LAB_TOOLS.find((item) => item.id === toolId) ?? null) : null),
    [toolId],
  );

  const isGroupedDefaultView = category === "all" && query.trim().length === 0;

  const visibleTools = useMemo(() => {
    const q = query.trim().toLowerCase();
    const filtered = LAB_TOOLS.filter((tool) => {
      if (category === "starred" && !favorites.includes(tool.id)) return false;
      if (category !== "all" && category !== "starred" && tool.category !== category) return false;
      if (!q) return true;
      const title = t(`lab.tools.${tool.id}.title`).toLowerCase();
      const desc = t(`lab.tools.${tool.id}.desc`).toLowerCase();
      return title.includes(q) || desc.includes(q) || tool.id.includes(q);
    });
    // 收藏的工具优先排在前面，已上线工具优先于预告卡
    return [...filtered].sort((a, b) => {
      const fa = favorites.includes(a.id) ? 1 : 0;
      const fb = favorites.includes(b.id) ? 1 : 0;
      if (fa !== fb) return fb - fa;
      if (a.ready !== b.ready) return a.ready ? -1 : 1;
      return 0;
    });
  }, [category, favorites, query, t]);

  const rescueTools = useMemo(
    () =>
      LAB_TOOLS.filter((tool) => RESCUE_TOOL_SET.has(tool.id)).sort((a, b) => {
        const fa = favorites.includes(a.id) ? 1 : 0;
        const fb = favorites.includes(b.id) ? 1 : 0;
        if (fa !== fb) return fb - fa;
        return orderIndex(RESCUE_TOOL_ORDER, a.id) - orderIndex(RESCUE_TOOL_ORDER, b.id);
      }),
    [favorites],
  );

  const advancedTools = useMemo(
    () =>
      LAB_TOOLS.filter((tool) => !RESCUE_TOOL_SET.has(tool.id)).sort((a, b) => {
        const fa = favorites.includes(a.id) ? 1 : 0;
        const fb = favorites.includes(b.id) ? 1 : 0;
        if (fa !== fb) return fb - fa;
        return orderIndex(ADVANCED_TOOL_ORDER, a.id) - orderIndex(ADVANCED_TOOL_ORDER, b.id);
      }),
    [favorites],
  );

  const categoryOptions = useMemo(
    () => [
      { value: "all" as const, label: t("lab.categories.all") },
      { value: "diagnose" as const, label: t("lab.categories.diagnose") },
      { value: "server" as const, label: t("lab.categories.server") },
      { value: "world" as const, label: t("lab.categories.world") },
      { value: "visual" as const, label: t("lab.categories.visual") },
      { value: "starred" as const, label: t("lab.categories.starred") },
    ],
    [t],
  );

  const activeInstance = instances.find((item) => item.id === selectedInstanceId) ?? null;

  return (
    <div className={`${PAGE} flex flex-col gap-6`}>
      {/* 顶部全局上下文浮条 */}
      <header className="lumi-mat-float flex flex-wrap items-center justify-between gap-4 rounded-panel px-5 py-4">
        <div className="flex min-w-0 items-center gap-3">
          {activeTool ? (
            <Tooltip label={t("lab.backToHall")} side="bottom">
              <Button
                variant="ghost"
                size="sm"
                aria-label={t("lab.backToHall")}
                onClick={() => navigate("/lab")}
              >
                <ArrowLeft className="size-4" aria-hidden />
                <span>{t("lab.backToHall")}</span>
              </Button>
            </Tooltip>
          ) : (
            <IconTile icon={FlaskConical} size={40} />
          )}
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <h1 className="truncate font-semibold text-lg text-fg">
                {activeTool ? t(`lab.tools.${activeTool.id}.title`) : t("lab.title")}
              </h1>
              <Tag tone="accent">{t("lab.betaBadge")}</Tag>
            </div>
            <p className="mt-0.5 truncate text-fg-muted text-xs">
              {activeTool ? t(`lab.tools.${activeTool.id}.desc`) : t("lab.subtitle")}
            </p>
          </div>
        </div>

        <div className="flex items-center gap-2.5">
          <span className="text-fg-muted text-xs">{t("lab.contextInstance")}</span>
          <div className="w-56">
            <Select
              value={selectedInstanceId}
              options={instanceOptions}
              onChange={handleSelectInstance}
              label={t("lab.contextInstance")}
              placeholder={t("lab.noInstancesShort")}
              disabled={instanceOptions.length === 0}
            />
          </div>
        </div>
      </header>

      {activeTool ? (
        activeTool.ready ? (
          activeTool.requiresInstance && !activeInstance ? (
            <EmptyState
              icon={FlaskConical}
              title={t("lab.needInstanceTitle")}
              hint={t("lab.needInstanceHint")}
              action={
                <Button variant="primary" onClick={() => navigate("/instances")}>
                  {t("nav.instances")}
                </Button>
              }
            />
          ) : (
            <Suspense
              fallback={
                <div className="lumi-mat-card flex items-center justify-center gap-2.5 rounded-panel py-16 text-fg-muted text-sm">
                  <LightSpinner className="size-4 text-accent-text" />
                  <span>{t("common.loading")}</span>
                </div>
              }
            >
              {activeTool.id === "bisect" && activeInstance && (
                <LabBisectStudio instance={activeInstance} />
              )}
              {activeTool.id === "server-doctor" && activeInstance && (
                <LabServerDoctor instance={activeInstance} instances={instances} />
              )}
              {activeTool.id === "keybinds" && activeInstance && (
                <LabKeybindRadar instance={activeInstance} />
              )}
              {activeTool.id === "atlas" && <LabCoordAtlas instance={activeInstance} />}
              {activeTool.id === "packs" && activeInstance && (
                <LabPackInspector instance={activeInstance} />
              )}
              {activeTool.id === "world-repair" && activeInstance && (
                <LabWorldRepair instance={activeInstance} />
              )}
              {activeTool.id === "timemachine" && activeInstance && (
                <LabTimeMachine instance={activeInstance} />
              )}
              {activeTool.id === "sandbox" && activeInstance && (
                <LabMigrationSandbox instance={activeInstance} />
              )}
              {activeTool.id === "schematic" && activeInstance && (
                <LabSchematicStudio instance={activeInstance} />
              )}
              {activeTool.id === "command-workshop" && (
                <LabCommandWorkshop instance={activeInstance} />
              )}
            </Suspense>
          )
        ) : (
          <Notice tone="info" title={t("lab.comingSoonTitle")}>
            {t("lab.comingSoonHint")}
          </Notice>
        )
      ) : (
        <>
          <Notice tone="info" title={t("lab.betaNoticeTitle")}>
            {t("lab.betaNoticeBody")}
          </Notice>

          {/* 搜索与分类栏 */}
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="relative min-w-56 flex-1 max-w-sm">
              <Search
                className="pointer-events-none absolute inset-y-0 left-3.5 my-auto size-4 text-fg-muted"
                aria-hidden
              />
              <TextInput
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t("lab.searchPlaceholder")}
                aria-label={t("lab.searchPlaceholder")}
                className="pl-10"
              />
            </div>

            <Segmented
              value={category}
              options={categoryOptions}
              onChange={setCategory}
              label={t("lab.filterLabel")}
              size="sm"
            />
          </div>

          {isGroupedDefaultView ? (
            <div className="flex flex-col gap-6">
              <section className="flex flex-col gap-3">
                <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
                  <SectionTitle title={t("lab.groups.rescueTitle")} count={rescueTools.length} />
                  <p className="text-fg-muted text-xs">{t("lab.groups.rescueSubtitle")}</p>
                </div>
                <ul className="grid grid-cols-1 gap-4 md:grid-cols-2">
                  {rescueTools.map((tool) => (
                    <LabToolCard
                      key={tool.id}
                      tool={tool}
                      featured
                      starred={favorites.includes(tool.id)}
                      onToggleFavorite={toggleFavorite}
                      onOpen={openTool}
                    />
                  ))}
                </ul>
              </section>

              <section className="flex flex-col gap-3">
                <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
                  <SectionTitle
                    title={t("lab.groups.advancedTitle")}
                    count={advancedTools.length}
                  />
                  <p className="text-fg-muted text-xs">{t("lab.groups.advancedSubtitle")}</p>
                </div>
                <ul className="grid grid-cols-1 gap-4 md:grid-cols-2">
                  {advancedTools.map((tool) => (
                    <LabToolCard
                      key={tool.id}
                      tool={tool}
                      featured={false}
                      starred={favorites.includes(tool.id)}
                      onToggleFavorite={toggleFavorite}
                      onOpen={openTool}
                    />
                  ))}
                </ul>
              </section>
            </div>
          ) : (
            <section className="flex flex-col gap-3">
              <SectionTitle title={t("lab.hallTitle")} count={visibleTools.length} />

              {visibleTools.length === 0 ? (
                <EmptyState
                  icon={FlaskConical}
                  title={t("lab.emptySearchTitle")}
                  hint={t("lab.emptySearchHint")}
                />
              ) : (
                <ul className="grid grid-cols-1 gap-4 md:grid-cols-2">
                  {visibleTools.map((tool) => (
                    <LabToolCard
                      key={tool.id}
                      tool={tool}
                      featured={RESCUE_TOOL_SET.has(tool.id)}
                      starred={favorites.includes(tool.id)}
                      onToggleFavorite={toggleFavorite}
                      onOpen={openTool}
                    />
                  ))}
                </ul>
              )}
            </section>
          )}
        </>
      )}
    </div>
  );
}
