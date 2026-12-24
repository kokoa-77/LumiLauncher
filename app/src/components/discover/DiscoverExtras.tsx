import {
  ArrowUp,
  Boxes,
  Compass,
  Heart,
  Layers,
  LayoutGrid,
  List,
  Lock,
  LockOpen,
  Map as MapIcon,
  Package,
  Palette,
  RefreshCw,
  Search,
  Server,
  Sparkles,
} from "lucide-react";
import { AnimatePresence, m } from "motion/react";
import { startTransition, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { LoaderBadgeIcon } from "@/components/art/LoaderBadgeIcon";
import { FilterPanel, type FilterValue } from "@/components/discover/FilterPanel";
import { InstanceThumb, TargetPicker } from "@/components/discover/TargetPicker";
import { ActionChip } from "@/components/ui/ActionChip";
import { EmptyState } from "@/components/ui/EmptyState";
import { HoverHint } from "@/components/ui/HoverCard";
import { IconButton } from "@/components/ui/IconButton";
import { Segmented } from "@/components/ui/Segmented";
import { Select } from "@/components/ui/Select";
import { Tooltip } from "@/components/ui/Tooltip";
import { unwrap } from "@/lib/api";
import {
  type ContentKind,
  type ContentSource,
  commands,
  type InstanceSummary,
  type LoaderKind,
  type NameMatch,
  type SearchPage,
  type SearchSort,
  type WorldView,
} from "@/lib/bindings";
import { type Category, categoryFor } from "@/lib/categories";
import {
  type DiscoverKind,
  fixedSource,
  isContentKind,
  SOURCES,
  type SourceFilter,
} from "@/lib/discover";
import { instanceSubtitle } from "@/lib/format";
import { PAGE_CONTENT_MAX, PAGE_X } from "@/lib/layout";
import { LOADER_LABELS } from "@/lib/loaders";
import { duration, ease, spring } from "@/lib/motion";
import { logError } from "@/lib/report";

export type DiscoverView = "cards" | "list";

const VIEW_KEY = "mcl.discoverView";
const CARD_MIN = 290;
const GAP = 16;
const PAD = 32;
const SIDEBAR_WIDTH = 72;
const OVERSCAN_SETTLE_MS = 220;
/** 紧凑模组/数据包卡：p-4(32)+border(2)+头(48)+gap*3(36)+摘要(40)+标签(20)+底栏(40)+pb-4(16)=234 */
const COMPACT_CARD_ROW_HEIGHT = 234;
/** 封面卡片正文固定部分：p-3.5(28)+gap*3(30)+头(38)+摘要(40)+标签(20)+底栏(42)+border(2)+pb-4(16)=216 */
const COVER_CARD_CHROME_HEIGHT = 216;
/** 列表单行：p-3(24)+border(2)+内容(72)+pb-2(8)=106 */
export const DISCOVER_LIST_ROW_HEIGHT = 106;

export function savedDiscoverView(): DiscoverView | null {
  try {
    const raw = localStorage.getItem(VIEW_KEY);
    return raw === "cards" || raw === "list" ? raw : null;
  } catch {
    return null;
  }
}

function computeColumns(width: number): number {
  const inner = Math.min(width - 2 * PAD, PAGE_CONTENT_MAX);
  return Math.max(1, Math.min(4, Math.floor((inner + GAP) / (CARD_MIN + GAP))));
}

function estimateInitialColumns(): number {
  if (typeof window === "undefined" || window.innerWidth <= 0) return 3;
  return computeColumns(window.innerWidth - SIDEBAR_WIDTH);
}

/** 估算发现页滚动视口初始高度，供 VirtualList 首帧一次渲染可见行、跳过 useLayoutEffect 二次同步挂载 */
export function estimateDiscoverInitialRect(): { width: number; height: number } {
  const height =
    typeof window !== "undefined" && window.innerHeight > 0
      ? Math.max(360, window.innerHeight - 260)
      : 540;
  return { width: 0, height };
}

/** 按当前卡片模式与列数估算精确行高，消除首帧 measureElement 偏差引发的同步重排 */
export function estimateDiscoverCardHeight(columns: number, compact: boolean): number {
  if (compact) return COMPACT_CARD_ROW_HEIGHT;
  const approxWidth =
    typeof window !== "undefined" && window.innerWidth > 0 ? window.innerWidth - 88 : 1112;
  const inner = Math.min(approxWidth - 2 * PAD, PAGE_CONTENT_MAX);
  const colW = (inner - GAP * Math.max(0, columns - 1)) / Math.max(1, columns);
  return Math.round((colW * 9) / 16) + COVER_CARD_CHROME_HEIGHT;
}

/** 进场前 220ms 仅渲染视口可见行（overscan=0），动画落定后再经 startTransition 补齐屏外缓冲行 */
export function useDiscoverOverscan(target: number): number {
  const [settled, setSettled] = useState(false);
  useEffect(() => {
    const timer = window.setTimeout(() => {
      startTransition(() => setSettled(true));
    }, OVERSCAN_SETTLE_MS);
    return () => window.clearTimeout(timer);
  }, []);
  return settled ? target : 0;
}

export function useDiscoverColumns() {
  const ref = useRef<HTMLDivElement>(null);
  const [columns, setColumns] = useState<number>(estimateInitialColumns);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const observer = new ResizeObserver(([entry]) => {
      if (!entry) return;
      const width = entry.contentRect.width;
      if (width <= 0) return;
      const next = computeColumns(width);
      setColumns((prev) => (prev === next ? prev : next));
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  return { ref, columns };
}

const EMPTY_WORLDS: { folder: string; name: string }[] = [];

/** 数据包标签下按需读取当前实例的单人世界列表 */
export function useDiscoverInstanceWorlds(kind: DiscoverKind, instanceId: string) {
  const [worlds, setWorlds] = useState<{ folder: string; name: string }[]>(EMPTY_WORLDS);
  useEffect(() => {
    if (kind !== "datapack" || !instanceId) {
      setWorlds((prev) => (prev.length === 0 ? prev : EMPTY_WORLDS));
      return;
    }
    let cancelled = false;
    commands
      .worldsList(instanceId)
      .then(unwrap)
      .then((res) => {
        if (!cancelled) {
          setWorlds(res.worlds.map((w) => ({ folder: w.folder, name: w.name })));
        }
      })
      .catch((error: unknown) => {
        logError(error, "加载实例世界列表");
        if (!cancelled) setWorlds(EMPTY_WORLDS);
      });
    return () => {
      cancelled = true;
    };
  }, [kind, instanceId]);
  return worlds;
}

export const KIND_ICON: Record<DiscoverKind, typeof Boxes> = {
  mod: Boxes,
  resourcePack: Palette,
  shader: Sparkles,
  modpack: Package,
  map: MapIcon,
  datapack: Layers,
  server: Server,
  favorites: Heart,
};

const SKELETON_ITEMS = [0, 1, 2, 3, 4, 5];

/** 发现内容加载态骨架占位：按当前卡片 / 列表视图展示低对比占位，首帧即自适应列数避免跳变 */
export function DiscoverSkeleton({ view }: { view: DiscoverView }) {
  if (view === "list") {
    return (
      <div aria-busy className={`${PAGE_X} flex flex-col gap-2 pt-4 pb-6`}>
        {SKELETON_ITEMS.map((item) => (
          <div
            key={item}
            className="lumi-skeleton flex items-center gap-4 rounded-panel lumi-mat-card p-3"
          >
            <div className="size-12 shrink-0 rounded-row bg-surface-hover" />
            <div className="flex min-w-0 flex-1 flex-col gap-2">
              <div className="h-4 w-44 rounded-row bg-surface-hover" />
              <div className="h-3.5 w-3/4 rounded-row bg-surface-hover" />
            </div>
            <div className="h-9 w-28 shrink-0 rounded-pill bg-surface-hover" />
          </div>
        ))}
      </div>
    );
  }
  return (
    <div
      aria-busy
      className={`${PAGE_X} grid grid-cols-[repeat(auto-fill,minmax(290px,1fr))] gap-4 pt-4 pb-6`}
    >
      {SKELETON_ITEMS.map((item) => (
        <div key={item} className="lumi-skeleton flex flex-col rounded-panel lumi-mat-card p-1.5">
          <div className="aspect-[2/1] rounded-panel-inner bg-surface-hover" />
          <div className="flex flex-col gap-2.5 px-2.5 pt-3 pb-2">
            <div className="flex items-center gap-3">
              <div className="size-11 shrink-0 rounded-row bg-surface-hover" />
              <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                <div className="h-4 w-2/3 rounded-row bg-surface-hover" />
                <div className="h-3 w-1/3 rounded-row bg-surface-hover" />
              </div>
            </div>
            <div className="h-3.5 w-full rounded-row bg-surface-hover" />
            <div className="h-3.5 w-4/5 rounded-row bg-surface-hover" />
            <div className="flex items-center justify-between pt-2">
              <div className="h-3.5 w-20 rounded-row bg-surface-hover" />
              <div className="h-9 w-28 rounded-pill bg-surface-hover" />
            </div>
          </div>
        </div>
      ))}
    </div>
  );
}

/**
 * 中文搜索换成了哪个英文名：只有一个时说一句「已按 Create 搜索」；
 * 好几个时列出来点着换；最后一个是按原文搜（平台上有中文名字的项目）。
 */
export function NameChoices({
  matches,
  raw,
  current,
  onPick,
}: {
  matches: NameMatch[];
  raw: string;
  current: string;
  onPick: (en: string) => void;
}) {
  const { t } = useTranslation();
  return (
    <div
      role="radiogroup"
      aria-label={t("discover.zh.maybe")}
      className="flex min-w-0 flex-wrap items-center gap-2 text-sm"
    >
      <span className="text-fg-muted">
        {matches.length === 1
          ? t("discover.zh.searchedAs", { name: matches[0]?.en ?? "" })
          : t("discover.zh.maybe")}
      </span>
      {matches.length > 1 &&
        matches.map((m) => {
          const selected = m.en === current;
          return (
            <ActionChip
              key={`${m.modrinth ?? ""}:${m.curseforge ?? ""}:${m.en}`}
              radio
              selected={selected}
              label={m.zh}
              detail={m.en}
              onClick={() => onPick(m.en)}
            />
          );
        })}
      <ActionChip
        radio
        selected={current === raw}
        label={t("discover.zh.raw", { text: raw })}
        onClick={() => onPick(raw)}
      />
    </div>
  );
}

/** 发现页已激活筛选胶囊栏（实例锁定切换、分类/排序/版本/加载器/客户端/隐藏已装） */
export function DiscoverActiveChips({
  kind,
  instance,
  unlocked,
  category,
  sort,
  effectiveGameVersion,
  effectiveLoader,
  clientOnly,
  hideInstalled,
  canHide,
  hiddenCount,
  onSetParam,
}: {
  kind: DiscoverKind;
  instance: InstanceSummary | null | undefined;
  unlocked: boolean;
  category: Category | null | undefined;
  sort: SearchSort;
  effectiveGameVersion: string | null;
  effectiveLoader: LoaderKind | null;
  clientOnly: boolean;
  hideInstalled: boolean;
  canHide: boolean;
  hiddenCount: number;
  onSetParam: (key: string, value: string | null) => void;
}) {
  const { t } = useTranslation();

  const hasAny =
    ((isContentKind(kind) || kind === "map") && instance) ||
    sort !== "relevance" ||
    category ||
    hideInstalled ||
    effectiveGameVersion ||
    effectiveLoader ||
    clientOnly;

  if (!hasAny) return null;

  return (
    <div className="flex flex-wrap items-center gap-1.5 text-xs">
      {(isContentKind(kind) || kind === "map") && instance && (
        <button
          type="button"
          onClick={() => onSetParam("unlock", unlocked ? null : "1")}
          className="inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-pill lumi-mat-card px-3 text-fg-muted text-xs transition-[background-color,border-color,color,scale] duration-(--motion-press) hover:border-line-accent hover:text-fg lumi-press"
        >
          {unlocked ? (
            <LockOpen className="size-4 text-warning" aria-hidden />
          ) : (
            <Lock className="size-4 text-accent" aria-hidden />
          )}
          <span className="truncate">
            {unlocked
              ? t("discover.unlockedHint")
              : kind === "map"
                ? t("discover.filteredMap", { version: instance.gameVersion })
                : t("discover.filtered", {
                    version: instance.gameVersion,
                    loader: instance.loader ?? t("create.vanilla"),
                  })}
          </span>
          <span className="font-medium text-accent-text">
            {unlocked ? t("discover.relock") : t("discover.unlock")}
          </span>
        </button>
      )}
      {category && (
        <ActionChip
          label={t(`discover.category.${category.key}`, { defaultValue: category.key })}
          trailing="clear"
          onClick={() => onSetParam("cat", null)}
        />
      )}
      {sort !== "relevance" && (
        <ActionChip
          label={t(`discover.filter.sortName.${sort}`)}
          trailing="clear"
          onClick={() => onSetParam("sort", null)}
        />
      )}
      {effectiveGameVersion && (
        <ActionChip
          label={effectiveGameVersion}
          trailing="clear"
          onClick={() => onSetParam("gv", null)}
        />
      )}
      {effectiveLoader && (
        <ActionChip
          label={t(`discover.loader.${effectiveLoader}`, {
            defaultValue: LOADER_LABELS[effectiveLoader],
          })}
          trailing="clear"
          onClick={() => onSetParam("loader", null)}
        />
      )}
      {clientOnly && (
        <ActionChip
          label={t("discover.side.client")}
          trailing="clear"
          onClick={() => onSetParam("client", null)}
        />
      )}
      {hideInstalled && canHide && (
        <ActionChip
          label={
            hiddenCount > 0
              ? t(kind === "server" ? "discover.filter.hiddenJoined" : "discover.filter.hidden", {
                  n: hiddenCount,
                })
              : t("discover.filter.hideInstalled", { defaultValue: "Hide installed" })
          }
          trailing="clear"
          onClick={() => onSetParam("hide", null)}
        />
      )}
    </div>
  );
}

/** 发现页顶部标题栏（从实例进入模式 vs 侧栏独立浏览模式） */
export function DiscoverPageHeader({
  fromInstance,
  instance,
  kind,
  showTarget,
  instances,
  worldOf,
  instanceId,
  onToggleFavorites,
  onSelectInstance,
}: {
  fromInstance: boolean;
  instance: InstanceSummary | null | undefined;
  kind: DiscoverKind;
  showTarget: boolean;
  instances: InstanceSummary[];
  worldOf: Map<string, WorldView>;
  instanceId: string;
  onToggleFavorites: () => void;
  onSelectInstance: (id: string) => void;
}) {
  const { t } = useTranslation();

  if (fromInstance && instance) {
    return (
      <header className="flex items-center gap-4">
        <InstanceThumb
          instance={instance}
          world={worldOf.get(instance.id)}
          className="h-12 w-20 rounded-panel-inner"
        />
        <div className="min-w-0 flex-1">
          <p className="text-fg-muted text-xs">{t("discover.addTo")}</p>
          <h1 className="truncate font-semibold text-2xl tracking-tight">{instance.name}</h1>
          <p className="mt-0.5 flex min-w-0 items-center gap-1.5 text-fg-muted text-xs">
            <HoverHint
              hint={instance.loader ?? t("create.vanilla")}
              className="inline-flex shrink-0"
            >
              <LoaderBadgeIcon loader={instance.loader} className="size-4 shrink-0" />
            </HoverHint>
            <span className="truncate">{instanceSubtitle(instance)}</span>
          </p>
        </div>
      </header>
    );
  }

  return (
    <header className="flex h-9 items-center gap-3">
      <h1 className="mr-auto font-semibold text-2xl tracking-tight">{t("discover.title")}</h1>
      <button
        type="button"
        aria-pressed={kind === "favorites"}
        onClick={onToggleFavorites}
        className="lumi-toggle lumi-press inline-flex h-9 shrink-0 cursor-pointer items-center gap-1.5 rounded-pill px-3.5 text-sm aria-pressed:font-medium"
      >
        <Heart className={`size-4 ${kind === "favorites" ? "fill-current" : ""}`} aria-hidden />
        <span>{t("kind.favorites")}</span>
      </button>
      {showTarget && (
        <TargetPicker
          instances={instances}
          worldOf={worldOf}
          value={instanceId}
          onChange={onSelectInstance}
        />
      )}
    </header>
  );
}

/** 发现页空态视图（收藏为空 / 已全部隐藏 / 无搜索结果） */
export function DiscoverEmptyState({
  kind,
  hiddenCount,
  hasFilter,
}: {
  kind: DiscoverKind;
  hiddenCount: number;
  hasFilter: boolean;
}) {
  const { t } = useTranslation();

  return (
    <div className={`${PAGE_X} pt-4 pb-8`}>
      {kind === "favorites" ? (
        <EmptyState
          icon={Heart}
          title={t("discover.favoritesEmpty")}
          hint={t("discover.favoritesEmptyHint")}
        />
      ) : hiddenCount > 0 ? (
        <EmptyState
          icon={Compass}
          title={t("discover.filter.allHidden")}
          hint={t("discover.filter.allHiddenHint")}
        />
      ) : (
        <EmptyState
          icon={Compass}
          illustration="empty-search"
          title={t("discover.noResult")}
          hint={hasFilter ? t("discover.filter.noResultHint") : t("discover.noResultHint")}
        />
      )}
    </div>
  );
}

/** 发现页右下角「回到顶部」悬浮按钮 */
export function DiscoverBackToTop({ show, onClick }: { show: boolean; onClick: () => void }) {
  const { t } = useTranslation();

  return (
    <AnimatePresence>
      {show && (
        <m.div
          className="absolute right-8 bottom-6 z-(--z-dock)"
          initial={{ opacity: 0, scale: 0.9 }}
          animate={{ opacity: 1, scale: 1, transition: spring.snappy }}
          exit={{
            opacity: 0,
            scale: 0.9,
            transition: { duration: duration.press, ease: ease.in },
          }}
        >
          <Tooltip label={t("discover.backToTop")} side="top">
            <button
              type="button"
              aria-label={t("discover.backToTop")}
              onClick={onClick}
              className="group grid size-11 place-items-center rounded-pill lumi-mat-float text-fg transition-[color,scale] duration-(--motion-press) hover:text-accent lumi-press"
            >
              <ArrowUp
                className="size-5 transition-transform duration-(--motion-press) group-hover:-translate-y-0.5"
                aria-hidden
              />
            </button>
          </Tooltip>
        </m.div>
      )}
    </AnimatePresence>
  );
}

/** 发现页数据包目标世界选择条 */
export function DiscoverDatapackWorldBar({
  worlds,
  selectedWorld,
  onSelectWorld,
}: {
  worlds: { folder: string; name: string }[];
  selectedWorld: string;
  onSelectWorld: (folder: string) => void;
}) {
  const { t } = useTranslation();

  return (
    <div className="flex flex-wrap items-center gap-3 rounded-panel lumi-mat-card px-3 py-2 text-xs">
      <span className="shrink-0 text-fg-muted">{t("datapacks.targetWorld")}</span>
      {worlds.length > 0 ? (
        <div className="w-60">
          <Select
            label={t("datapacks.targetWorld")}
            value={selectedWorld}
            onChange={onSelectWorld}
            options={worlds.map((w) => ({
              value: w.folder,
              label: w.name,
            }))}
          />
        </div>
      ) : (
        <span className="text-warning">{t("datapacks.noWorldsInInstance")}</span>
      )}
    </div>
  );
}

export async function fetchDiscoverPage(params: {
  kind: DiscoverKind;
  source: ContentSource;
  offset: number;
  text: string;
  searchTarget: string;
  gameVersion: string | null;
  loader: LoaderKind | null;
  clientOnly: boolean;
  sort: SearchSort;
  category: Category | undefined;
}): Promise<SearchPage> {
  const {
    kind,
    source,
    offset,
    text,
    searchTarget,
    gameVersion,
    loader,
    clientOnly,
    sort,
    category,
  } = params;
  const cat = categoryFor(category, source) ?? null;
  if (kind === "modpack") {
    return unwrap(
      await commands.modpackSearch(text, source, gameVersion, loader, sort, cat, offset),
    );
  }
  if (kind === "map") {
    return unwrap(
      await commands.mapsSearch(text, searchTarget || null, gameVersion, sort, cat, offset),
    );
  }
  if (kind === "datapack") {
    return unwrap(
      await commands.datapacksSearch(text, searchTarget || null, gameVersion, sort, cat, offset),
    );
  }
  if (kind === "server") return unwrap(await commands.serversSearch(text, sort, cat, offset));
  const target = searchTarget || null;
  const contentKind = kind as ContentKind;
  return unwrap(
    source === "curseForge"
      ? await commands.curseforgeSearch(
          text,
          contentKind,
          target,
          gameVersion,
          loader,
          sort,
          cat,
          offset,
        )
      : await commands.modrinthSearch(
          text,
          contentKind,
          target,
          gameVersion,
          loader,
          clientOnly,
          sort,
          cat,
          offset,
        ),
  );
}

/** 发现页吸顶搜索与筛选工具条（来源切换 + 搜索框 + 筛选面板 + 轻量刷新 + 视图切换） */
export function DiscoverToolbar({
  kind,
  sourceFilter,
  text,
  placeholder,
  filterValue,
  canHide,
  lockedInstance,
  refreshTick,
  refreshing,
  view,
  onSourceChange,
  onTextChange,
  onUnlockInstance,
  onFilterChange,
  onRefresh,
  onViewChange,
  onPasteUrl,
}: {
  kind: DiscoverKind;
  sourceFilter: SourceFilter;
  text: string;
  placeholder: string;
  filterValue: FilterValue;
  canHide: boolean;
  lockedInstance: { gameVersion: string; loader: string | null } | null;
  refreshTick: number;
  refreshing: boolean;
  view: DiscoverView;
  onSourceChange: (next: SourceFilter) => void;
  onTextChange: (next: string) => void;
  onUnlockInstance: () => void;
  onFilterChange: (next: FilterValue) => void;
  onRefresh: () => void;
  onViewChange: (next: DiscoverView) => void;
  onPasteUrl?: (raw: string) => boolean;
}) {
  const { t } = useTranslation();

  return (
    <div className="flex min-h-9 flex-wrap items-center gap-2.5">
      {fixedSource(kind) === null && (
        <Segmented
          label={t("discover.source")}
          size="md"
          value={sourceFilter}
          onChange={onSourceChange}
          options={SOURCES.map((s) => ({ value: s, label: t(`discover.sourceName.${s}`) }))}
        />
      )}
      <div className="relative min-w-52 flex-1">
        <Search
          className="pointer-events-none absolute inset-y-0 left-3.5 my-auto size-4 text-fg-muted"
          aria-hidden
        />
        <input
          value={text}
          onChange={(event) => onTextChange(event.target.value)}
          onPaste={(event) => {
            const pasted = event.clipboardData.getData("text");
            if (pasted && onPasteUrl?.(pasted)) event.preventDefault();
          }}
          placeholder={placeholder}
          aria-label={placeholder}
          className="h-9 w-full rounded-pill lumi-mat-well pr-4 pl-10 text-fg text-sm outline-none transition-colors duration-(--motion-press) focus:border-accent"
        />
      </div>
      {kind !== "favorites" && (
        <FilterPanel
          kind={kind}
          source={sourceFilter}
          value={filterValue}
          canHide={canHide}
          lockedInstance={lockedInstance}
          refreshTick={refreshTick}
          onUnlockInstance={onUnlockInstance}
          onChange={onFilterChange}
        />
      )}
      <IconButton
        label={t("discover.refresh")}
        variant="secondary"
        size="md"
        disabled={refreshing || kind === "favorites"}
        onClick={onRefresh}
      >
        <RefreshCw className={`size-4 ${refreshing ? "animate-spin" : ""}`} aria-hidden />
      </IconButton>
      <Segmented<DiscoverView>
        label={t("discover.view")}
        size="md"
        iconOnly
        value={view}
        onChange={onViewChange}
        options={[
          {
            value: "cards",
            label: t("discover.cards"),
            icon: <LayoutGrid className="size-4" aria-hidden />,
          },
          {
            value: "list",
            label: t("discover.list"),
            icon: <List className="size-4" aria-hidden />,
          },
        ]}
      />
    </div>
  );
}
