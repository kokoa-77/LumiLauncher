import {
  ArrowUpCircle,
  History,
  Lock,
  PackageOpen,
  Plus,
  RefreshCw,
  Search,
  SearchX,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate, useSearchParams } from "react-router";
import { toast } from "sonner";
import { BisectActiveBanner } from "@/components/instance/content/BisectActiveBanner";
import { ContentActionModals } from "@/components/instance/content/ContentActionModals";
import {
  applyManyContentLocked,
  ContentListHeader,
} from "@/components/instance/content/ContentListHeader";
import type { ModRelationTarget } from "@/components/instance/content/ModRelationDialog";
import type { ModTitleInfo, PendingModImpact } from "@/components/instance/ModImpactDialog";
import { Button } from "@/components/ui/Button";
import { EmptyState } from "@/components/ui/EmptyState";
import { HoverHint } from "@/components/ui/HoverCard";
import { Segmented } from "@/components/ui/Segmented";
import { Select } from "@/components/ui/Select";
import { VirtualList } from "@/components/VirtualList";
import { unwrap } from "@/lib/api";
import {
  type ContentItem,
  type ContentKind,
  commands,
  type InstanceSummary,
  type ModDepInfo,
  type UpdateInfo,
} from "@/lib/bindings";
import {
  CONTENT_SORTS,
  type ContentFilter,
  type ContentOrigin,
  type ContentSort,
  contentFilterOptions,
  loadSort,
  originsIn,
  orphanFilesOf,
  saveSort,
  toggleSelection,
  viewContent,
} from "@/lib/contentView";
import { logError, reportError } from "@/lib/report";
import { updateCacheKey, updatesMapOf, useContentUpdatesStore } from "@/stores/contentUpdates";
import { useFavorites } from "@/stores/favorites";
import { isActive, useGameStore } from "@/stores/game";
import { ContentRow } from "./content/ContentRow";

/**
 * 「内容」页签：模组 / 光影包 / 资源包的列表。
 * - 第一排：类型、检查更新、改动历史、添加内容
 * - 第二排：在已装的里搜索、筛选（全部 / 已启用 / 已停用 / 有更新）、排序（记住上次选的）
 * - 列表的表头：全选 + 共几项；选了东西时换成批量操作（启用、停用、更新、删除——都能一次撤销）
 * - 每一行：勾选框（单独一列）、图标、作者（能点）、版本、来源、更新、删除、「⋮」、开关
 */
export function ContentTab({
  instance,
  kind,
  onKind,
}: {
  instance: InstanceSummary;
  kind: ContentKind;
  onKind: (kind: ContentKind) => void;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const id = instance.id;
  // 「⋮」里的收藏要知道哪些已经收藏了：没读过收藏夹就读一次（不然会把收藏过的当成没收藏）
  const favoritesLoaded = useFavorites((s) => s.items !== null);
  const loadFavorites = useFavorites((s) => s.load);
  useEffect(() => {
    if (!favoritesLoaded) void loadFavorites();
  }, [favoritesLoaded, loadFavorites]);
  const contentVersion = useGameStore((s) => s.contentVersion);
  const jobs = useGameStore((s) => s.jobs);
  const bumpContent = useGameStore((s) => s.bumpContent);
  const cacheKey = updateCacheKey(id, kind);
  const updateEntry = useContentUpdatesStore((s) => s.entries[cacheKey]);
  const checkingUpdates = useContentUpdatesStore((s) => !!s.checking[cacheKey]);
  const runCheckUpdates = useContentUpdatesStore((s) => s.check);
  const invalidateUpdates = useContentUpdatesStore((s) => s.invalidate);

  const [items, setItems] = useState<ContentItem[] | null>(null);
  const [modDeps, setModDeps] = useState<Record<string, ModDepInfo>>({});
  const [inspectingDeps, setInspectingDeps] = useState<ModRelationTarget | null>(null);
  const [pendingImpact, setPendingImpact] = useState<PendingModImpact | null>(null);
  const [impactBusy, setImpactBusy] = useState(false);
  const [refreshingLocal, setRefreshingLocal] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);

  // 从崩溃弹窗「查看时间线」跳转过来时自动打开时间线并清理地址参数
  useEffect(() => {
    if (searchParams.get("timeline") !== "1") return;
    setHistoryOpen(true);
    const next = new URLSearchParams(searchParams);
    next.delete("timeline");
    setSearchParams(next, { replace: true });
  }, [searchParams, setSearchParams]);
  const [switchingItem, setSwitchingItem] = useState<ContentItem | null>(null);
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<ContentFilter>("all");
  const [origin, setOrigin] = useState<ContentOrigin | "all">("all");
  const [sort, setSort] = useState<ContentSort>(loadSort);
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [batchBusy, setBatchBusy] = useState(false);
  const anchor = useRef<string | null>(null);
  const loadId = useRef(0);
  const depsLoadId = useRef(0);

  const titleByFile = useMemo(
    () =>
      Object.fromEntries(
        (items ?? []).map((item) => [
          item.fileName,
          { display: item.titleZh ?? item.title, raw: item.title },
        ]),
      ) as Record<string, ModTitleInfo>,
    [items],
  );
  const orphanSet = useMemo(() => orphanFilesOf(kind, modDeps), [kind, modDeps]);

  const refreshDeps = useCallback(async () => {
    if (kind !== "mod") {
      setModDeps({});
      return;
    }
    const current = ++depsLoadId.current;
    try {
      const graph = unwrap(await commands.contentModDeps(id));
      if (current !== depsLoadId.current) return;
      const map: Record<string, ModDepInfo> = {};
      for (const [key, val] of Object.entries(graph.items)) {
        if (val) map[key] = val;
      }
      setModDeps(map);
    } catch (error) {
      logError(error, "分析模组反向依赖");
    }
  }, [id, kind]);

  const updates = useMemo(() => {
    if (!updateEntry || updateEntry.contentVersion !== contentVersion) return {};
    const lockedNames = new Set((items ?? []).filter((i) => i.locked).map((i) => i.fileName));
    const map = updatesMapOf(updateEntry);
    if (lockedNames.size === 0) return map;
    return Object.fromEntries(Object.entries(map).filter(([name]) => !lockedNames.has(name)));
  }, [updateEntry, contentVersion, items]);
  const checking = checkingUpdates || refreshingLocal;

  // 先用缓存秒出列表，再在后台认出还不认识的文件、补作者；随后刷新离线依赖图
  const load = useCallback(
    async (force = false) => {
      const current = ++loadId.current;
      try {
        const quick = unwrap(await commands.contentList(id, kind));
        if (current !== loadId.current) return quick;
        setItems(quick);
        const refreshed = unwrap(await commands.contentRefresh(id, kind, force));
        if (current === loadId.current) {
          setItems(refreshed);
          void refreshDeps();
        }
        return refreshed;
      } catch (error) {
        if (current !== loadId.current) return null;
        setItems((old) => old ?? []);
        reportError(error, "读取实例内容");
        return null;
      }
    },
    [id, kind, refreshDeps],
  );

  useEffect(() => {
    void load(false);
  }, [load, contentVersion]);

  // 进入实例内容页或切换类型后自动静默检查更新（与首页共享会话缓存；纯原版模组页或空列表静默跳过）
  const hasItems = (items?.length ?? 0) > 0;
  const canAutoCheck = hasItems && (kind !== "mod" || instance.loader !== null);
  useEffect(() => {
    if (!canAutoCheck) return;
    void runCheckUpdates(id, kind).catch(() => {
      // 自动检查静默失败，避免离线时每次进实例都弹红框打扰
    });
  }, [canAutoCheck, id, kind, contentVersion, runCheckUpdates]);

  // 换了类型：条件和选择都清掉
  useEffect(() => {
    void kind;
    setItems(null);
    setQuery("");
    setFilter("all");
    setOrigin("all");
    setSelected(new Set());
    anchor.current = null;
  }, [kind]);

  // 已经没有的文件从选择里去掉
  useEffect(() => {
    if (!items) return;
    const present = new Set(items.map((i) => i.fileName));
    setSelected((prev) => {
      const next = new Set([...prev].filter((k) => present.has(k)));
      return next.size === prev.size ? prev : next;
    });
  }, [items]);

  const filterItems = contentFilterOptions({
    updateCount: Object.keys(updates).length,
    orphanCount: kind === "mod" ? orphanSet.size : 0,
    lockedCount: items?.filter((i) => i.locked).length ?? 0,
  });
  const hasFilter = filterItems.some((o) => o.value === filter);
  useEffect(() => {
    if (!hasFilter) setFilter("all");
  }, [hasFilter]);

  // 「来源」筛选：列表里有两种以上来源时才出现
  const origins = useMemo(() => originsIn(items ?? []), [items]);
  const activeOrigin = origins.includes(origin as ContentOrigin) ? origin : "all";
  const visible = useMemo(() => {
    const options = { query, filter, sort, updates, orphans: orphanSet, origin: activeOrigin };
    return viewContent(items ?? [], options);
  }, [items, query, filter, sort, updates, orphanSet, activeOrigin]);
  const visibleKeys = useMemo(() => visible.map((i) => i.fileName), [visible]);
  const running = useGameStore((s) => isActive(s.sessions[id]));
  const selecting = selected.size > 0 && !running;

  // Esc 取消选择
  useEffect(() => {
    if (!selecting) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setSelected(new Set());
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selecting]);

  const updateJob = Object.values(jobs).find(
    (j) => j.key === `content:${id}:update` && j.state === "running",
  );

  const select = (key: string, shift: boolean) => {
    setSelected((prev) => toggleSelection(prev, visibleKeys, key, anchor.current, shift));
    anchor.current = key;
  };

  useEffect(() => {
    void contentVersion;
    void refreshDeps();
  }, [contentVersion, refreshDeps]);

  const toggleDirect = async (item: ContentItem, enabled: boolean) => {
    // 乐观更新：光影同一时间只能用一个
    setItems(
      (list) =>
        list?.map((i) =>
          i.fileName === item.fileName
            ? { ...i, enabled }
            : kind === "shader" && enabled
              ? { ...i, enabled: false }
              : i,
        ) ?? null,
    );
    try {
      unwrap(await commands.contentSetEnabled(id, kind, item.fileName, enabled));
      if (kind === "mod") void refreshDeps();
    } catch (error) {
      reportError(error, "切换内容开关");
      void load();
    }
  };

  const toggle = async (item: ContentItem, enabled: boolean) => {
    if (kind === "mod" && !enabled) {
      const cached = modDeps[item.fileName];
      // 已拿到依赖图且无任何已启用模组依赖它时，0ms 直接切换，省去一次后端往返
      const needsImpactCheck = !cached || cached.requiredBy.some((d) => d.enabled);
      if (needsImpactCheck) {
        try {
          const report = unwrap(await commands.contentModImpact(id, [item.fileName], "disable"));
          if (report.dependentWarnings.length > 0) {
            setPendingImpact({
              action: "disable",
              targets: [{ fileName: item.fileName, title: item.title }],
              report,
            });
            return;
          }
        } catch (error) {
          logError(error, "检查停用依赖影响");
        }
      }
    }
    await toggleDirect(item, enabled);
  };

  /** 手动点「刷新」：重新扫描本地文件夹 + 强制绕过缓存重查远端身份与更新 */
  const refreshAll = async () => {
    setRefreshingLocal(true);
    try {
      const refreshed = await load(true);
      if (!refreshed || refreshed.length === 0) return;
      if (kind === "mod" && instance.loader === null) return;
      const result = await runCheckUpdates(id, kind, { force: true });
      if (!result) return;
      const counts = { checked: result.checked, unchecked: result.unchecked };
      if (result.lookupFailed) {
        toast.error(t("content.updateCheckFailed", counts));
      } else if (result.updates.length > 0) {
        toast.success(t("content.updateCheckFound", { updates: result.updates.length }));
      } else {
        toast.success(t("content.updateCheckUpToDate"));
      }
    } catch (error) {
      reportError(error, "刷新内容并检查更新");
    } finally {
      setRefreshingLocal(false);
    }
  };

  const toggleLock = async (item: ContentItem) => {
    const nextLocked = !item.locked;
    setItems(
      (list) =>
        list?.map((i) => (i.fileName === item.fileName ? { ...i, locked: nextLocked } : i)) ?? null,
    );
    try {
      unwrap(await commands.contentSetLocked(id, kind, item.fileName, nextLocked));
      invalidateUpdates(id);
      bumpContent();
      const name = item.titleZh ?? item.title;
      toast.success(t(nextLocked ? "content.lockedToast" : "content.unlockedToast", { name }));
    } catch (error) {
      reportError(error, "切换版本锁定");
      void load();
    }
  };

  const runUpdate = async (list: UpdateInfo[]) => {
    try {
      unwrap(await commands.contentUpdate(id, list));
      toast.success(t("content.updateStarted", { n: list.length }));
    } catch (error) {
      reportError(error, "更新内容");
    }
  };

  /** 删完弹提示，带「撤销」（撤的是刚记下的那条改动历史） */
  const toastRemoved = async (message: string) => {
    const latest = unwrap(await commands.contentHistory(id))[0];
    bumpContent();
    toast.success(message, {
      action: latest && {
        label: t("history.undo"),
        onClick: () => {
          void commands
            .contentRollback(id, latest.id)
            .then(unwrap)
            .then(bumpContent)
            .catch((error: unknown) => reportError(error, "撤销删除"));
        },
      },
    });
  };

  const removeDirect = async (item: ContentItem) => {
    try {
      unwrap(await commands.contentRemove(id, kind, item.fileName));
      await toastRemoved(t("content.removed", { name: item.title }));
    } catch (error) {
      reportError(error, "删除内容");
    }
  };

  const remove = async (item: ContentItem) => {
    if (kind === "mod") {
      try {
        const report = unwrap(await commands.contentModImpact(id, [item.fileName], "remove"));
        if (report.dependentWarnings.length > 0 || report.orphans.length > 0) {
          setPendingImpact({
            action: "remove",
            targets: [{ fileName: item.fileName, title: item.title }],
            report,
          });
          return;
        }
      } catch (error) {
        logError(error, "检查删除依赖影响");
      }
    }
    await removeDirect(item);
  };

  const chosen = (items ?? []).filter((i) => selected.has(i.fileName));
  const chosenUpdates = chosen.flatMap((i) => (updates[i.fileName] ? [updates[i.fileName]!] : []));
  const removable = chosen.filter((i) => !i.isFolder);

  /** 把这些文件一起设成开或关（后端一次做完，出错就一个都不改），返回真的改了的文件名 */
  const applyEnabled = async (fileNames: string[], enabled: boolean) => {
    try {
      return unwrap(await commands.contentSetManyEnabled(id, kind, fileNames, enabled));
    } catch (error) {
      reportError(error, enabled ? "批量启用" : "批量停用");
      return [];
    }
  };

  const applyManyEnabledAndToast = async (targets: string[], enabled: boolean) => {
    setBatchBusy(true);
    const changed = await applyEnabled(targets, enabled);
    setBatchBusy(false);
    void load();
    void refreshDeps();
    if (changed.length === 0) return;
    setSelected(new Set());
    toast.success(
      t(enabled ? "content.batch.enabled" : "content.batch.disabled", { n: changed.length }),
      {
        action: {
          label: t("history.undo"),
          onClick: () => {
            void applyEnabled(changed, !enabled).then((back) => {
              void load();
              void refreshDeps();
              if (back.length > 0) toast.success(t("content.batch.undone", { n: back.length }));
            });
          },
        },
      },
    );
  };

  const setManyLocked = async (nextLocked: boolean) => {
    const targets = chosen.filter((i) => !i.isFolder && i.locked !== nextLocked);
    if (targets.length === 0) return;
    setBatchBusy(true);
    const updated = await applyManyContentLocked(id, kind, targets, nextLocked);
    setBatchBusy(false);
    if (updated.size === 0) return;
    setItems(
      (list) =>
        list?.map((i) => (updated.has(i.fileName) ? { ...i, locked: nextLocked } : i)) ?? null,
    );
    invalidateUpdates(id);
    bumpContent();
    setSelected(new Set());
    toast.success(
      t(nextLocked ? "content.batch.locked" : "content.batch.unlocked", { n: updated.size }),
    );
  };

  // 批量启用 / 停用：停用模组前检查是否仍被其他已启用模组依赖
  const setManyEnabled = async (enabled: boolean) => {
    const targetItems = chosen.filter((i) => i.enabled !== enabled);
    const targets = targetItems.map((i) => i.fileName);
    if (targets.length === 0) return;
    if (kind === "mod" && !enabled) {
      try {
        const report = unwrap(await commands.contentModImpact(id, targets, "disable"));
        if (report.dependentWarnings.length > 0) {
          setPendingImpact({
            action: "disable",
            targets: targetItems.map((i) => ({ fileName: i.fileName, title: i.title })),
            report,
          });
          return;
        }
      } catch (error) {
        logError(error, "检查批量停用依赖影响");
      }
    }
    await applyManyEnabledAndToast(targets, enabled);
  };

  const executeRemoveFiles = async (fileNames: string[], singleTitle?: string) => {
    setBatchBusy(true);
    try {
      if (fileNames.length === 1 && singleTitle) {
        unwrap(await commands.contentRemove(id, kind, fileNames[0] ?? ""));
        setSelected(new Set());
        await toastRemoved(t("content.removed", { name: singleTitle }));
      } else {
        const n = unwrap(await commands.contentRemoveMany(id, kind, fileNames));
        setSelected(new Set());
        await toastRemoved(t("content.batch.removed", { n }));
      }
    } catch (error) {
      reportError(error, "删除内容");
      void load();
    } finally {
      setBatchBusy(false);
    }
  };

  const removeMany = async () => {
    const targets = removable.map((i) => i.fileName);
    if (targets.length === 0) return;
    if (kind === "mod") {
      try {
        const report = unwrap(await commands.contentModImpact(id, targets, "remove"));
        if (report.dependentWarnings.length > 0 || report.orphans.length > 0) {
          setPendingImpact({
            action: "remove",
            targets: removable.map((i) => ({ fileName: i.fileName, title: i.title })),
            report,
          });
          return;
        }
      } catch (error) {
        logError(error, "检查批量删除依赖影响");
      }
    }
    await executeRemoveFiles(targets);
  };

  const confirmImpact = async (extraOrphanFiles: string[]) => {
    if (!pendingImpact) return;
    setImpactBusy(true);
    try {
      const { action, targets } = pendingImpact;
      if (action === "disable") {
        if (targets.length === 1 && targets[0]) {
          const item = (items ?? []).find((i) => i.fileName === targets[0]?.fileName);
          setPendingImpact(null);
          if (item) await toggleDirect(item, false);
        } else {
          setPendingImpact(null);
          await applyManyEnabledAndToast(
            targets.map((x) => x.fileName),
            false,
          );
        }
      } else {
        const allFiles = Array.from(
          new Set([...targets.map((x) => x.fileName), ...extraOrphanFiles]),
        );
        const singleTitle =
          allFiles.length === 1 && targets.length === 1 ? targets[0]?.title : undefined;
        setPendingImpact(null);
        await executeRemoveFiles(allFiles, singleTitle);
      }
    } finally {
      setImpactBusy(false);
    }
  };

  const pending = Object.values(updates);
  const narrowed = query.trim() !== "" || filter !== "all" || activeOrigin !== "all";
  const allVisibleChosen = visible.length > 0 && visible.every((i) => selected.has(i.fileName));

  const filterOptions = filterItems.map(({ value, count }) => ({
    value,
    label: t(`content.filter.${value}`, { n: count }),
  }));

  return (
    <div className="flex h-full min-h-0 flex-col gap-3">
      <div className="flex shrink-0 flex-wrap items-center gap-2">
        <Segmented
          label={t("detail.contentKind")}
          value={kind}
          onChange={onKind}
          options={[
            { value: "mod", label: t("kind.mod") },
            { value: "shader", label: t("kind.shader") },
            { value: "resourcePack", label: t("kind.resourcePack") },
          ]}
        />
        <div className="ml-auto flex flex-wrap items-center gap-2">
          {pending.length > 0 && (
            <Button
              variant="outline"
              disabled={!!updateJob}
              onClick={() => void runUpdate(pending)}
            >
              <ArrowUpCircle className="size-4" aria-hidden />
              {t("content.updateAll", { n: pending.length })}
            </Button>
          )}
          <HoverHint hint={t("content.refreshHint")}>
            <Button variant="secondary" disabled={checking} onClick={() => void refreshAll()}>
              <RefreshCw className={`size-4 ${checking ? "animate-spin" : ""}`} aria-hidden />
              {t("content.refresh")}
            </Button>
          </HoverHint>
          <Button variant="secondary" onClick={() => setHistoryOpen(true)}>
            <History className="size-4" aria-hidden />
            {t("history.open")}
          </Button>
          <Button
            variant="secondary"
            onClick={() =>
              navigate(`/discover?from=instance&instance=${encodeURIComponent(id)}&kind=${kind}`)
            }
          >
            <Plus className="size-4" aria-hidden />
            {t("detail.add")}
          </Button>
        </div>
      </div>

      {running && (
        <p className="flex shrink-0 items-center gap-2 text-fg-muted text-xs">
          <Lock className="size-4 shrink-0" aria-hidden />
          {t("content.lockedWhileRunning")}
        </p>
      )}
      {kind === "mod" && (
        <BisectActiveBanner
          instanceId={id}
          contentVersion={contentVersion}
          running={running}
          onRestored={() => {
            bumpContent();
            void load();
          }}
        />
      )}
      {items !== null && items.length > 0 && (
        <div className="flex min-h-9 shrink-0 flex-wrap items-center gap-2">
          <div className="relative min-w-44 max-w-72 flex-1">
            <Search
              className="pointer-events-none absolute inset-y-0 left-3.5 my-auto size-4 text-fg-muted"
              aria-hidden
            />
            <input
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={t("content.search")}
              aria-label={t("content.search")}
              className="h-9 w-full rounded-pill lumi-mat-well pr-4 pl-10 text-fg text-sm outline-none transition-colors duration-(--motion-press) focus:border-accent"
            />
          </div>
          <Segmented
            label={t("content.filter.label")}
            value={filter}
            onChange={setFilter}
            options={filterOptions}
          />
          {origins.length > 1 && (
            <div className="w-36 shrink-0">
              <Select
                label={t("content.filter.source")}
                value={activeOrigin}
                onChange={(value) => setOrigin(value as ContentOrigin | "all")}
                options={[
                  { value: "all", label: t("content.filter.sourceAll") },
                  ...origins.map((o) => ({
                    value: o,
                    label: t(`content.filter.sourceName.${o}`),
                  })),
                ]}
              />
            </div>
          )}
          <div className="w-36 shrink-0">
            <Select
              label={t("content.sort.label")}
              value={sort}
              onChange={(value) => {
                const next = value as ContentSort;
                setSort(next);
                saveSort(next);
              }}
              options={CONTENT_SORTS.map((s) => ({ value: s, label: t(`content.sort.${s}`) }))}
            />
          </div>
        </div>
      )}

      <section className="min-h-0 flex-1">
        {items === null ? null : items.length === 0 ? (
          <EmptyState
            icon={PackageOpen}
            title={t(`detail.empty.${kind}`)}
            hint={t("detail.emptyHint")}
          />
        ) : visible.length === 0 ? (
          <EmptyState
            icon={SearchX}
            title={t("content.noMatch")}
            hint={t("content.noMatchHint")}
            action={
              <Button
                variant="secondary"
                onClick={() => {
                  setQuery("");
                  setFilter("all");
                  setOrigin("all");
                }}
              >
                {t("content.clearFilter")}
              </Button>
            }
          />
        ) : (
          <div className="flex h-full flex-col overflow-hidden rounded-panel lumi-mat-card">
            <ContentListHeader
              kind={kind}
              running={running}
              allVisibleChosen={allVisibleChosen}
              selecting={selecting}
              selectedCount={selected.size}
              batchBusy={batchBusy}
              chosen={chosen}
              chosenUpdates={chosenUpdates}
              removableCount={removable.length}
              updating={!!updateJob}
              narrowed={narrowed}
              visibleCount={visible.length}
              totalCount={items.length}
              onToggleSelectAll={() =>
                setSelected(allVisibleChosen ? new Set() : new Set(visibleKeys))
              }
              onBatchEnable={() => void setManyEnabled(true)}
              onBatchDisable={() => void setManyEnabled(false)}
              onBatchSetLocked={(nextLocked) => void setManyLocked(nextLocked)}
              onBatchUpdate={() => {
                void runUpdate(chosenUpdates);
                setSelected(new Set());
              }}
              onBatchRemove={() => void removeMany()}
              onClearSelection={() => setSelected(new Set())}
            />
            <VirtualList
              className="min-h-0 flex-1 pt-1.5"
              itemClassName="px-1.5"
              items={visible}
              estimate={56}
              overscan={4}
              getKey={(item) => item.fileName}
              footer={<div className="h-1.5" />}
              render={(item) => (
                <ContentRow
                  instanceId={id}
                  item={item}
                  depInfo={kind === "mod" ? modDeps[item.fileName] : undefined}
                  titleByFile={titleByFile}
                  update={updates[item.fileName]}
                  updating={!!updateJob}
                  selected={selected.has(item.fileName)}
                  selecting={selecting}
                  locked={running}
                  onSelect={(shift) => select(item.fileName, shift)}
                  onToggle={(enabled) => void toggle(item, enabled)}
                  onToggleLock={() => void toggleLock(item)}
                  onSwitchVersion={() => setSwitchingItem(item)}
                  onInspectDeps={() =>
                    setInspectingDeps({
                      fileName: item.fileName,
                      title: item.titleZh ?? item.title,
                    })
                  }
                  onUpdate={() => {
                    const update = updates[item.fileName];
                    if (update) void runUpdate([update]);
                  }}
                  onRemove={() => void remove(item)}
                />
              )}
            />
          </div>
        )}
      </section>
      <ContentActionModals
        instance={instance}
        historyOpen={historyOpen}
        onCloseHistory={() => setHistoryOpen(false)}
        inspectingDeps={inspectingDeps}
        onCloseDeps={() => setInspectingDeps(null)}
        onLocateMod={(name) => {
          setFilter("all");
          setOrigin("all");
          setQuery(name);
        }}
        pendingImpact={pendingImpact}
        impactBusy={impactBusy}
        onCancelImpact={() => setPendingImpact(null)}
        onConfirmImpact={(orphans) => void confirmImpact(orphans)}
        switchingItem={switchingItem}
        onCloseSwitch={() => setSwitchingItem(null)}
        titleByFile={titleByFile}
      />
    </div>
  );
}
