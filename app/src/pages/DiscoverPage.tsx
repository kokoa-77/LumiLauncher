import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useSearchParams } from "react-router";
import {
  DiscoverActiveChips,
  DiscoverBackToTop,
  DiscoverDatapackWorldBar,
  DiscoverEmptyState,
  DiscoverPageHeader,
  DiscoverSkeleton,
  DiscoverToolbar,
  KIND_ICON,
  NameChoices,
  savedDiscoverView as savedView,
  useDiscoverColumns as useColumns,
  type DiscoverView as View,
} from "@/components/discover/DiscoverExtras";
import { DiscoverQuickExtras, useResourceUrlJump } from "@/components/discover/DiscoverUrlBanner";
import { availableOn, DEFAULT_FILTER, type FilterValue } from "@/components/discover/FilterPanel";
import { InstallTray } from "@/components/discover/InstallTray";
import { ResultCard, ResultRow } from "@/components/discover/ResultItem";
import {
  type InstallKind,
  useDiscoverCart,
  useInstall,
  useInstalledContent,
} from "@/components/discover/useInstall";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Notice } from "@/components/ui/Notice";
import { Tabs } from "@/components/ui/Tabs";
import { VirtualList } from "@/components/VirtualList";
import { CommandError, unwrap } from "@/lib/api";
import {
  type ContentKind,
  type ContentSource,
  commands,
  type LoaderKind,
  type NameMatch,
  type ProjectHit,
  type SearchPage,
} from "@/lib/bindings";
import { getPlatformTags, invalidateCatalogCache } from "@/lib/catalogCache";
import { categoryFor, findCategory, isSort } from "@/lib/categories";
import {
  addPages,
  cachedResults,
  clearDiscoverCache,
  type DiscoverKind,
  type Entry,
  entryKey,
  fixedSource,
  freshCursors,
  hasMoreIn,
  isContentKind,
  KINDS,
  pickTarget,
  rememberResults,
  rememberScroll,
  resultsKey,
  SOURCES,
  type SourceFilter,
  sameKey,
  toEntry,
  wantedSources,
} from "@/lib/discover";
import { PAGE_X } from "@/lib/layout";
import { LOADER_LABELS } from "@/lib/loaders";
import { logError, reportError, userMessage } from "@/lib/report";
import { classifyDiscoverSearchFeatures, trackFeature } from "@/lib/telemetry";
import { useAppStore, useEffectsLevel } from "@/stores/app";
import { useFavorites } from "@/stores/favorites";
import { useGameStore } from "@/stores/game";

/** 打字停下多久后再搜索（毫秒）；切分类、切平台不等 */
const SEARCH_DELAY = 250;
/** 往下滚过这么多（像素）才出现「回到顶部」 */
const TOP_BUTTON_AFTER = 900;
/** 「隐藏已安装」后剩下的太少时自动多加载几页，但最多连着加载这么多页 */
const MAX_AUTO_PAGES = 5;
const ENOUGH_ROWS = 12;
const VIEW_KEY = "mcl.discoverView";
const HAN = /\p{Script=Han}/u;

/** 一条结果 + 它是哪一类（收藏夹里每条的类型不一样） */
interface Row {
  entry: Entry;
  kind: InstallKind;
}

/**
 * 资源中心：一个页面，两种进法。
 * - 从实例「添加内容」进来（`?from=instance&instance=…`）：页头是这个实例，游戏版本和加载器锁定（可以解锁），
 *   装过的显示「已安装」，装完底下出「进世界试试」
 * - 从侧栏进来：右上角选「装到」哪个实例，默认是首页那个世界所在的实例
 *
 * 同时搜 Modrinth 和 CurseForge（也可以只搜一个），同名的合成一条；输入就搜，滚到底自动加载下一页。
 * 精美模式默认大图卡片，流畅模式默认列表，可以手动换。
 */
export function DiscoverPage() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [params, setParams] = useSearchParams();
  const instances = useGameStore((s) => s.instances);
  const recent = useGameStore((s) => s.recentWorlds);
  const effects = useEffectsLevel();
  const favorites = useFavorites((s) => s.items);
  const loadFavorites = useFavorites((s) => s.load);

  const kindParam = params.get("kind") as DiscoverKind | null;
  const kind: DiscoverKind = kindParam && KINDS.includes(kindParam) ? kindParam : "mod";
  const sourceParam = params.get("source") as SourceFilter | null;
  const sourceFilter: SourceFilter =
    sourceParam && SOURCES.includes(sourceParam) ? sourceParam : "all";
  const fromInstance = params.get("from") === "instance";
  const unlocked = params.get("unlock") === "1";
  // 筛选：都记在地址里，从详情页回来还在
  const sortParam = params.get("sort");
  const sort = isSort(sortParam) ? sortParam : "relevance";
  const foundCategory = findCategory(kind, params.get("cat"));
  const category =
    foundCategory && availableOn(foundCategory, kind, sourceFilter) ? foundCategory : undefined;
  const hideInstalled = params.get("hide") === "1";
  const gvParam = params.get("gv");
  const customGameVersion = gvParam?.trim() ? gvParam.trim() : null;
  const includeSnapshots = params.get("snap") === "1";
  const loaderParam = params.get("loader");
  const customLoader: LoaderKind | null =
    loaderParam && loaderParam in LOADER_LABELS ? (loaderParam as LoaderKind) : null;
  const clientOnly =
    params.get("client") === "1" && kind === "mod" && sourceFilter !== "curseForge";
  const instanceId = pickTarget(instances, params.get("instance"));
  const instance = instances.find((i) => i.id === instanceId);
  const worldParam = params.get("world") ?? "";
  const [instanceWorlds, setInstanceWorlds] = useState<{ folder: string; name: string }[]>([]);
  useEffect(() => {
    if (kind !== "datapack" || !instanceId) {
      setInstanceWorlds([]);
      return;
    }
    let cancelled = false;
    commands
      .worldsList(instanceId)
      .then(unwrap)
      .then((res) => {
        if (!cancelled) {
          setInstanceWorlds(res.worlds.map((w) => ({ folder: w.folder, name: w.name })));
        }
      })
      .catch((error: unknown) => {
        logError(error, "加载实例世界列表");
        if (!cancelled) setInstanceWorlds([]);
      });
    return () => {
      cancelled = true;
    };
  }, [kind, instanceId]);
  const selectedWorld = instanceWorlds.some((w) => w.folder === worldParam)
    ? worldParam
    : (instanceWorlds[0]?.folder ?? "");
  const worldOf = useMemo(
    () => new Map((recent ?? []).map((r) => [r.instanceId, r.world])),
    [recent],
  );

  const [text, setText] = useState(() => params.get("q") ?? "");
  const [query, setQuery] = useState(text);
  const typing = useRef(false);
  const [view, setView] = useState<View>(
    () => savedView() ?? (effects === "rich" ? "cards" : "list"),
  );

  // 中文搜索：模组、整合包、资源包、光影包的关键词里有汉字时先查中文名表，拿第一个的英文名去平台搜；
  // 结果上方列出其他可能的，点一下换成它，也能按原文搜
  const wantsNames =
    (kind === "mod" || kind === "modpack" || kind === "resourcePack" || kind === "shader") &&
    HAN.test(query);
  const [names, setNames] = useState<{ query: string; matches: NameMatch[] } | null>(null);
  const [picked, setPicked] = useState<string | null>(null);
  useEffect(() => {
    if (!wantsNames || names?.query === query) return;
    let live = true;
    commands
      .namesMatch(query)
      .then((matches) => {
        if (!live) return;
        setNames({ query, matches });
        setPicked(null);
      })
      .catch((error: unknown) => {
        logError(error, "查中文名表");
        if (live) setNames({ query, matches: [] });
      });
    return () => {
      live = false;
    };
  }, [wantsNames, query]);
  const namesReady = !wantsNames || names?.query === query;
  const matches = wantsNames && names?.query === query ? names.matches : [];
  const searchText = matches.length > 0 ? (picked ?? matches[0]?.en ?? query) : query;

  // 按实例筛：只有模组、资源包、光影包、地图、数据包看实例；解锁后改为可选手动版本/加载器
  const searchTarget =
    (isContentKind(kind) || kind === "map" || kind === "datapack") && !unlocked ? instanceId : "";
  const effectiveGameVersion = searchTarget ? null : customGameVersion;
  const effectiveLoader =
    searchTarget || (kind !== "modpack" && kind !== "mod") ? null : customLoader;
  // 首选平台：两个平台都有的项目显示、安装哪边的；「全部来源」时也先排它
  const preferred = useAppStore((s) => s.settings?.download.preferredPlatform ?? "modrinth");
  const filterExtra = `${effectiveGameVersion ?? ""}:${effectiveLoader ?? ""}:${clientOnly ? "1" : "0"}`;
  const key = `${resultsKey(kind, sourceFilter, searchTarget, searchText, sort, category?.key ?? null, filterExtra)}|${preferred}`;
  // 要搜的平台：只有一个平台有的分类或开启「仅客户端」时，只搜对应平台
  const only = fixedSource(kind) ?? (clientOnly ? "modrinth" : null);
  const activeSources: ContentSource[] = (
    only
      ? [only]
      : sourceFilter === "all"
        ? preferred === "curseForge"
          ? (["curseForge", "modrinth"] as const)
          : (["modrinth", "curseForge"] as const)
        : [sourceFilter]
  ).filter((s) => categoryFor(category, s) !== undefined);
  const cached = kind === "favorites" ? undefined : cachedResults(key);

  const [entries, setEntries] = useState<Entry[] | null>(cached?.entries ?? null);
  const [hasMore, setHasMore] = useState(cached?.hasMore ?? false);
  const [loading, setLoading] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [refreshTick, setRefreshTick] = useState(0);
  const [cfNotice, setCfNotice] = useState<string | null>(cached?.cfNotice ?? null);
  const requestId = useRef(0);
  const cursors = useRef(cached?.cursors ?? freshCursors());
  const scrollTop = useRef(cached?.scrollTop ?? 0);
  const scroller = useRef<HTMLDivElement | null>(null);
  const [showTop, setShowTop] = useState((cached?.scrollTop ?? 0) > TOP_BUTTON_AFTER);
  const [scrolled, setScrolled] = useState((cached?.scrollTop ?? 0) > 8);

  const installedKinds: ContentKind[] = isContentKind(kind)
    ? [kind]
    : kind === "favorites"
      ? ["mod", "resourcePack", "shader"]
      : [];
  const installed = useInstalledContent(instanceId, installedKinds);
  const installer = useInstall(
    instanceId,
    instance?.name ?? "",
    kind === "datapack" ? selectedWorld || null : null,
  );
  const { cartOf } = useDiscoverCart(instanceId);
  const urlJump = useResourceUrlJump(instanceId, () => setText(""));

  useEffect(() => {
    if (favorites === null) void loadFavorites();
  }, [favorites, loadFavorites]);

  const setParam = (name: string, value: string | null) => setParamsOf({ [name]: value });
  const setParamsOf = (changes: Record<string, string | null>) => {
    const next = new URLSearchParams(params);
    for (const [name, value] of Object.entries(changes)) {
      if (value === null) next.delete(name);
      else next.set(name, value);
    }
    setParams(next, { replace: true });
  };
  const changeFilter = (next: FilterValue) =>
    setParamsOf({
      sort: next.sort === "relevance" ? null : next.sort,
      cat: next.category,
      hide: next.hideInstalled ? "1" : null,
      gv: next.gameVersion,
      snap: next.includeSnapshots ? "1" : null,
      loader: next.loader,
      client: next.clientOnly ? "1" : null,
    });

  // 地址里的关键词从外面变了（已经在资源中心时又用命令面板搜了一次）：跟着换
  const qParam = params.get("q") ?? "";
  useEffect(() => {
    if (qParam === query) return;
    setText(qParam);
    setQuery(qParam);
    // 只跟着地址走；打字时地址是在搜之后才改的，那时 query 已经一样了
  }, [qParam]);

  // 打字：停一会儿再搜；关键词也记进地址，从详情页回来还在
  useEffect(() => {
    if (text === query) return;
    const timer = setTimeout(() => {
      typing.current = true;
      setQuery(text);
      setParam("q", text.trim() ? text : null);
    }, SEARCH_DELAY);
    return () => clearTimeout(timer);
    // 只跟着输入走
  }, [text]);

  const fetchPage = async (source: ContentSource, offset: number): Promise<SearchPage> => {
    const cat = categoryFor(category, source) ?? null;
    const text = searchText;
    if (kind === "modpack")
      return unwrap(
        await commands.modpackSearch(
          text,
          source,
          effectiveGameVersion,
          effectiveLoader,
          sort,
          cat,
          offset,
        ),
      );
    if (kind === "map")
      return unwrap(
        await commands.mapsSearch(
          text,
          searchTarget || null,
          effectiveGameVersion,
          sort,
          cat,
          offset,
        ),
      );
    if (kind === "datapack")
      return unwrap(
        await commands.datapacksSearch(
          text,
          searchTarget || null,
          effectiveGameVersion,
          sort,
          cat,
          offset,
        ),
      );
    if (kind === "server") return unwrap(await commands.serversSearch(text, sort, cat, offset));
    const target = searchTarget || null;
    const contentKind = kind as ContentKind;
    return unwrap(
      source === "curseForge"
        ? await commands.curseforgeSearch(
            text,
            contentKind,
            target,
            effectiveGameVersion,
            effectiveLoader,
            sort,
            cat,
            offset,
          )
        : await commands.modrinthSearch(
            text,
            contentKind,
            target,
            effectiveGameVersion,
            effectiveLoader,
            clientOnly,
            sort,
            cat,
            offset,
          ),
    );
  };

  const search = async (reset: boolean) => {
    if (kind === "favorites") return;
    const id = ++requestId.current;
    if (reset) {
      cursors.current = freshCursors();
      scrollTop.current = 0;
      setShowTop(false);
      setScrolled(false);
    }
    const sources = activeSources;
    const wanted = wantedSources(cursors.current, sources, sort);
    if (wanted.length === 0) return;
    setLoading(true);
    const results = await Promise.all(
      wanted.map(async (source) => {
        try {
          return { source, page: await fetchPage(source, cursors.current[source].offset) };
        } catch (error) {
          return { source, error };
        }
      }),
    );
    if (id !== requestId.current) return;
    const pages: Partial<Record<ContentSource, ProjectHit[]>> = {};
    let succeeded = false;
    let notice = reset ? null : cfNotice;
    for (const result of results) {
      const cursor = cursors.current[result.source];
      if ("page" in result && result.page) {
        succeeded = true;
        cursor.offset += result.page.hits.length;
        cursor.total = result.page.hits.length === 0 ? cursor.offset : result.page.total;
        pages[result.source] = result.page.hits;
        continue;
      }
      cursor.total = cursor.offset;
      if (result.source === "curseForge") {
        // CurseForge 搜不了不挡 Modrinth：在列表上方说明原因
        logError(result.error, "搜索 CurseForge");
        const denied =
          result.error instanceof CommandError && result.error.code === "curseforge.denied";
        notice = denied
          ? t("discover.cfDenied")
          : t("discover.cfFailed", { message: userMessage(result.error) });
      } else {
        reportError(result.error, "搜索资源");
      }
    }
    const next = addPages(
      reset ? [] : (entries ?? []),
      cursors.current,
      pages,
      sources,
      sort,
      preferred,
    );
    if (reset && succeeded && query.trim().length > 0) {
      for (const featureKey of classifyDiscoverSearchFeatures({
        query,
        dictHit: matches.length > 0,
        resultCount: next.length,
      })) {
        trackFeature(featureKey);
      }
    }
    const more = hasMoreIn(cursors.current, sources);
    setEntries(next);
    setHasMore(more);
    setCfNotice(notice);
    setLoading(false);
    rememberResults(key, {
      entries: next,
      cursors: structuredClone(cursors.current),
      hasMore: more,
      cfNotice: notice,
      scrollTop: scrollTop.current,
    });
  };

  const refreshAll = async () => {
    if (refreshing || kind === "favorites") return;
    setRefreshing(true);
    try {
      unwrap(await commands.catalogRefresh());
      invalidateCatalogCache();
      clearDiscoverCache();
      await getPlatformTags(true);
      setRefreshTick((n) => n + 1);
      await search(true);
    } catch (error) {
      reportError(error, "刷新列表与版本目录");
    } finally {
      setRefreshing(false);
    }
  };

  // 分类、平台、实例、关键词变了：有缓存就直接显示，没有就搜
  // key 已经包含了所有搜索条件
  useEffect(() => {
    typing.current = false;
    if (kind === "favorites") {
      setLoading(false);
      setScrolled(false);
      setShowTop(false);
      return;
    }
    // 中文名表还没查完：先别拿中文原文去搜
    if (!namesReady) {
      setEntries(null);
      setScrolled(false);
      setShowTop(false);
      return;
    }
    const hit = cachedResults(key);
    if (hit) {
      requestId.current++;
      cursors.current = structuredClone(hit.cursors);
      scrollTop.current = hit.scrollTop;
      setScrolled(hit.scrollTop > 8);
      setShowTop(hit.scrollTop > TOP_BUTTON_AFTER);
      setEntries(hit.entries);
      setHasMore(hit.hasMore);
      setCfNotice(hit.cfNotice);
      setLoading(false);
      return;
    }
    setEntries(null);
    setScrolled(false);
    setShowTop(false);
    void search(true);
  }, [key, namesReady]);

  // 「隐藏已安装」：装了的（服务器是已加入的）不显示；在这一页里刚点了安装的留着，不会一点就消失
  const canHide = Boolean(instanceId) && (isContentKind(kind) || kind === "server");
  const keepVisible = useRef(new Set<string>());
  const isInstalled = (entry: Entry, itemKind: InstallKind) => {
    if (keepVisible.current.has(entryKey(entry))) return false;
    const state = installer.stateOf(entry, itemKind, installed).kind;
    return state === "done" || state === "joined";
  };

  // 收藏夹：本地筛，不联网
  const rows: Row[] = useMemo(() => {
    if (kind === "favorites") {
      const q = sameKey(query);
      return (favorites ?? [])
        .filter((f) => sourceFilter === "all" || f.hit.source === sourceFilter)
        .filter((f) => !q || sameKey(f.hit.title).includes(q))
        .map((f) => ({ entry: toEntry(f.hit), kind: f.kind }));
    }
    const all = (entries ?? []).map((entry) => ({ entry, kind: kind as InstallKind }));
    return hideInstalled && canHide ? all.filter((r) => !isInstalled(r.entry, r.kind)) : all;
    // isInstalled 跟着已安装列表变；列表变了要重新筛
  }, [kind, favorites, entries, query, sourceFilter, hideInstalled, canHide, installed]);
  const hiddenCount = kind === "favorites" ? 0 : (entries?.length ?? 0) - rows.length;

  // 隐藏已安装后剩下的太少：自动再加载几页（最多 MAX_AUTO_PAGES 页，免得全装过时一直翻）
  const autoPages = useRef(0);
  useEffect(() => {
    autoPages.current = 0;
  }, [key, hideInstalled]);
  useEffect(() => {
    if (!hideInstalled || hiddenCount === 0 || loading || !hasMore || entries === null) return;
    if (rows.length >= ENOUGH_ROWS || autoPages.current >= MAX_AUTO_PAGES) return;
    autoPages.current++;
    void search(false);
  }, [hideInstalled, hiddenCount, loading, hasMore, rows.length, entries]);

  const { ref: listBox, columns } = useColumns();
  const cols = columns ?? 1;
  const grid = useMemo(() => {
    const out: Row[][] = [];
    for (let i = 0; i < rows.length; i += cols) out.push(rows.slice(i, i + cols));
    return out;
  }, [rows, cols]);

  const changeView = (next: View) => {
    setView(next);
    try {
      localStorage.setItem(VIEW_KEY, next);
    } catch {
      // 记不住就按画面效果选，不影响使用
    }
  };

  const openDetail = ({ entry, kind: itemKind }: Row) => {
    const next = new URLSearchParams(params);
    next.set("kind", itemKind);
    if (kind === "favorites") next.set("fromKind", "favorites");
    navigate(
      `/discover/${entry.hit.source}/${encodeURIComponent(entry.hit.projectId)}?${next.toString()}`,
      { state: { entry } },
    );
  };

  const itemProps = (row: Row) => ({
    entry: row.entry,
    kind: row.kind,
    state: installer.stateOf(row.entry, row.kind, installed),
    disabled:
      (row.kind !== "modpack" &&
        !(row.kind === "server" && row.entry.hit.server?.modpackVersion) &&
        !instanceId) ||
      (row.kind === "datapack" && !selectedWorld),
    onOpen: () => openDetail(row),
    onInstall: () => {
      keepVisible.current.add(entryKey(row.entry));
      void installer.start(row.entry, row.kind);
    },
    ...cartOf(row.entry, row.kind),
    showKind: kind === "favorites",
  });

  const placeholder = t(`discover.placeholder.${kind}`);
  const showTarget = !fromInstance && kind !== "modpack";
  const empty =
    kind === "favorites"
      ? rows.length === 0 && favorites !== null
      : entries !== null && rows.length === 0 && !loading && !(hiddenCount > 0 && hasMore);
  const filterValue: FilterValue = {
    ...DEFAULT_FILTER,
    sort,
    category: category?.key ?? null,
    hideInstalled,
    gameVersion: effectiveGameVersion,
    includeSnapshots,
    loader: effectiveLoader,
    clientOnly,
  };

  const footer = (
    <div className="flex h-16 items-center justify-center text-fg-muted text-sm">
      {loading && entries !== null && <LightSpinner className="size-5 text-accent" />}
      {!loading && !hasMore && rows.length > 0 && kind !== "favorites" && t("discover.end")}
    </div>
  );

  return (
    <div className="relative flex h-full flex-col">
      <div
        className={`sticky top-0 z-(--z-sticky) border-b bg-mat-panel pt-7 pb-3 transition-colors duration-(--motion-press) ${
          scrolled ? "border-line-hairline" : "border-transparent"
        }`}
      >
        <div className={`${PAGE_X} flex flex-col gap-3`}>
          <DiscoverPageHeader
            fromInstance={fromInstance}
            instance={instance}
            kind={kind}
            showTarget={showTarget}
            instances={instances}
            worldOf={worldOf}
            instanceId={instanceId}
            onToggleFavorites={() =>
              setParamsOf({
                kind: kind === "favorites" ? "modpack" : "favorites",
                cat: null,
              })
            }
            onSelectInstance={(id) => setParam("instance", id)}
          />

          <div className="relative -mx-1 px-1 [mask-image:linear-gradient(to_right,transparent_0,black_8px,black_calc(100%-16px),transparent_100%)]">
            <Tabs
              label={t("discover.kind")}
              value={kind === "favorites" ? ("__fav__" as DiscoverKind) : kind}
              onChange={(value) => setParamsOf({ kind: value, cat: null })}
              options={KINDS.filter(
                (k) => k !== "favorites" && (!fromInstance || k !== "modpack"),
              ).map((k) => ({
                value: k,
                label: t(`kind.${k}`),
                icon: KIND_ICON[k],
              }))}
            />
          </div>

          <DiscoverToolbar
            kind={kind}
            sourceFilter={sourceFilter}
            text={text}
            placeholder={placeholder}
            filterValue={filterValue}
            canHide={canHide}
            lockedInstance={
              searchTarget && instance
                ? { gameVersion: instance.gameVersion, loader: instance.loader }
                : null
            }
            refreshTick={refreshTick}
            refreshing={refreshing}
            view={view}
            onSourceChange={(value) => setParam("source", value)}
            onTextChange={setText}
            onUnlockInstance={() => setParam("unlock", "1")}
            onFilterChange={changeFilter}
            onRefresh={() => void refreshAll()}
            onViewChange={changeView}
            onPasteUrl={urlJump.handlePaste}
          />

          <DiscoverActiveChips
            kind={kind}
            instance={instance}
            unlocked={unlocked}
            category={category}
            sort={sort}
            effectiveGameVersion={effectiveGameVersion}
            effectiveLoader={effectiveLoader}
            clientOnly={clientOnly}
            hideInstalled={hideInstalled}
            canHide={canHide}
            hiddenCount={hiddenCount}
            onSetParam={setParam}
          />
          <DiscoverQuickExtras
            kind={kind}
            text={text}
            query={query}
            instance={instance}
            installed={installed}
            onOpenUrl={urlJump.open}
          />

          {cfNotice && kind !== "favorites" && <Notice tone="warning">{cfNotice}</Notice>}
          {kind === "datapack" && instance && (
            <DiscoverDatapackWorldBar
              worlds={instanceWorlds}
              selectedWorld={selectedWorld}
              onSelectWorld={(nextWorld) => setParam("world", nextWorld)}
            />
          )}
          {matches.length > 0 && (
            <NameChoices
              matches={matches}
              raw={query.trim()}
              current={searchText}
              onPick={setPicked}
            />
          )}
        </div>
      </div>

      <div ref={listBox} className="flex min-h-0 flex-1 flex-col">
        {empty ? (
          <DiscoverEmptyState
            kind={kind}
            hiddenCount={hiddenCount}
            hasFilter={Boolean(category || sort !== "relevance")}
          />
        ) : entries === null && kind !== "favorites" ? (
          <DiscoverSkeleton view={view} />
        ) : view === "cards" && columns !== null ? (
          <VirtualList
            key={`${key}|cards`}
            className="min-h-0 flex-1 pt-4"
            items={grid}
            estimate={kind === "mod" || kind === "datapack" ? 214 : 368}
            overscan={2}
            getKey={(row) => row.map((r) => entryKey(r.entry)).join("|")}
            initialOffset={scrollTop.current}
            scrollRef={(el) => {
              scroller.current = el;
            }}
            onScrollOffset={(top) => {
              scrollTop.current = top;
              setScrolled(top > 8);
              setShowTop(top > TOP_BUTTON_AFTER);
              rememberScroll(key, top);
            }}
            onEndReached={() => hasMore && !loading && void search(false)}
            footer={footer}
            render={(row) => (
              <div
                className={`${PAGE_X} grid gap-4 pb-4`}
                style={{ gridTemplateColumns: `repeat(${cols}, minmax(0, 1fr))` }}
              >
                {row.map((r) => (
                  <ResultCard
                    key={entryKey(r.entry)}
                    {...itemProps(r)}
                    compact={kind === "mod" || kind === "datapack"}
                  />
                ))}
              </div>
            )}
          />
        ) : view === "list" ? (
          <VirtualList
            key={`${key}|list`}
            className="min-h-0 flex-1 pt-4"
            items={rows}
            estimate={96}
            overscan={4}
            getKey={(r) => entryKey(r.entry)}
            initialOffset={scrollTop.current}
            scrollRef={(el) => {
              scroller.current = el;
            }}
            onScrollOffset={(top) => {
              scrollTop.current = top;
              setScrolled(top > 8);
              setShowTop(top > TOP_BUTTON_AFTER);
              rememberScroll(key, top);
            }}
            onEndReached={() => hasMore && !loading && void search(false)}
            footer={footer}
            itemClassName="pb-2"
            // 行是绝对定位、铺满宽度的，里面再套一层页面容器才能居中
            render={(r) => (
              <div className={PAGE_X}>
                <ResultRow {...itemProps(r)} />
              </div>
            )}
          />
        ) : null}
      </div>

      <DiscoverBackToTop
        show={showTop}
        onClick={() => {
          const root = document.documentElement.dataset;
          const instant = root.fx === "lite" || root.reduceMotion === "true";
          scroller.current?.scrollTo({ top: 0, behavior: instant ? "auto" : "smooth" });
        }}
      />
      {instance && (
        <InstallTray
          instanceId={instance.id}
          instanceName={instance.name}
          batchResolving={installer.batchResolving}
          onInstallBatch={installer.startBatch}
        />
      )}
      {installer.dialogs}
    </div>
  );
}
