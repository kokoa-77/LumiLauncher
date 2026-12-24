import { openUrl } from "@tauri-apps/plugin-opener";
import { lazy, Suspense, startTransition, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import type { PackSourceRef } from "@/components/ImportPackDialog";
import { unwrap } from "@/lib/api";
import {
  type BatchResolveFailure,
  type ContentItem,
  type ContentKind,
  commands,
  type JobSnapshot,
  type PlanItem,
} from "@/lib/bindings";
import { type Entry, findInstalled, type InstallKind, sourceKey } from "@/lib/discover";
import { logError, reportError } from "@/lib/report";
import { useAppStore } from "@/stores/app";
import { useGameStore } from "@/stores/game";
import {
  type CartEntry,
  cartEntryKey,
  EMPTY_CART,
  MAX_CART_ITEMS,
  useInstallCart,
} from "@/stores/installCart";

export type { InstallKind } from "@/lib/discover";

const ImportPackDialog = lazy(async () => ({
  default: (await import("@/components/ImportPackDialog")).ImportPackDialog,
}));
const InstallDialog = lazy(async () => ({
  default: (await import("@/components/InstallDialog")).InstallDialog,
}));

const SESSION_CACHE_TTL_MS = 15_000;
const ENTER_SETTLE_MS = 180;
const EMPTY_INSTALLED: Partial<Record<ContentKind, ContentItem[]>> = {};
const EMPTY_SERVERS: Set<string> = new Set();

interface InstalledCacheEntry {
  items: ContentItem[];
  versionKey: string;
  at: number;
}

const installedKindCache = new Map<string, InstalledCacheEntry>();
const joinedServersCache = new Map<string, { addresses: Set<string>; at: number }>();

function readCachedInstalled(
  instanceId: string,
  kinds: readonly ContentKind[],
  versionKey: string,
): Partial<Record<ContentKind, ContentItem[]>> | null {
  if (!instanceId || kinds.length === 0) return {};
  const now = Date.now();
  const result: Partial<Record<ContentKind, ContentItem[]>> = {};
  for (const kind of kinds) {
    const hit = installedKindCache.get(`${instanceId}:${kind}`);
    if (!hit || hit.versionKey !== versionKey || now - hit.at > SESSION_CACHE_TTL_MS) {
      return null;
    }
    result[kind] = hit.items;
  }
  return result;
}

function readCachedJoinedServers(instanceId: string): Set<string> | null {
  if (!instanceId) return new Set();
  const hit = joinedServersCache.get(instanceId);
  if (!hit || Date.now() - hit.at > SESSION_CACHE_TTL_MS) return null;
  return new Set(hit.addresses);
}

/** 安装按钮的状态：能装 → 正在解析 → 正在装（带进度）→ 装好了；服务器已经加进来时是「进入」 */
export type InstallState =
  | { kind: "idle" }
  | { kind: "busy" }
  | { kind: "running"; progress: number | null; jobId?: string }
  | { kind: "done" }
  | { kind: "joined" }
  /** 作者不许第三方启动器下载的地图：按钮变成「去下载」，点了打开平台页面 */
  | { kind: "manual" };

const STATE_IDLE: InstallState = Object.freeze({ kind: "idle" });
const STATE_BUSY: InstallState = Object.freeze({ kind: "busy" });
const STATE_DONE: InstallState = Object.freeze({ kind: "done" });
const STATE_JOINED: InstallState = Object.freeze({ kind: "joined" });
const STATE_MANUAL: InstallState = Object.freeze({ kind: "manual" });

/** 这个项目最近的一个安装任务（任务键和后端一致） */
function latestJob(
  jobs: Record<string, JobSnapshot>,
  entry: Entry,
  kind: InstallKind,
  instanceId: string,
) {
  const keys = new Set(
    Object.entries(entry.ids).map(([source, id]) => {
      if (kind === "modpack") {
        return `modpack-import:${sourceKey(source as Entry["hit"]["source"])}:${id}`;
      }
      // 要整合包的服务器：装的是它的整合包（大多是服务器自己，也可能是别人发的）
      if (kind === "server") {
        return `modpack-import:modrinth:${entry.hit.server?.modpackProject ?? id}`;
      }
      if (kind === "map") return `map-install:${instanceId}:${id}`;
      if (kind === "datapack") return `datapack-install:${instanceId}:`;
      return `content:${instanceId}:${id}`;
    }),
  );
  return Object.values(jobs)
    .filter((j) =>
      kind === "datapack"
        ? Object.values(entry.ids).some(
            (id) => j.key.startsWith(`datapack-install:${instanceId}:`) && j.key.endsWith(`:${id}`),
          )
        : keys.has(j.key),
    )
    .sort((a, b) => (b.startedAt ?? 0) - (a.startedAt ?? 0))[0];
}

/**
 * 实例里已经装的内容（「已安装」标记用）。这个实例有内容安装任务装完或内容版本变化时重新读一次。
 * 附带轻量会话短缓存，未命中时错开进场前 180ms 动画窗口并以 startTransition 提交，避免首帧读盘卡顿。
 * `kinds` 为空时不读。
 */
export function useInstalledContent(instanceId: string, kinds: ContentKind[]) {
  const doneCount = useGameStore(
    (s) =>
      Object.values(s.jobs).filter(
        (j) => j.state === "succeeded" && j.key.startsWith(`content:${instanceId}:`),
      ).length,
  );
  const contentVersion = useGameStore((s) => s.contentVersion);
  const kindsKey = kinds.join(",");
  const versionKey = `${doneCount}:${contentVersion}`;
  const cacheKey = `${instanceId}|${kindsKey}|${versionKey}`;
  const [initial] = useState(() => {
    const hit =
      !instanceId || kindsKey === ""
        ? EMPTY_INSTALLED
        : readCachedInstalled(instanceId, kinds, versionKey);
    return {
      items: hit ?? EMPTY_INSTALLED,
      syncedKey: hit !== null ? cacheKey : null,
      syncedInstanceId: hit !== null ? instanceId : "",
    };
  });
  const [items, setItems] = useState<Partial<Record<ContentKind, ContentItem[]>>>(initial.items);
  const syncedKeyRef = useRef<string | null>(initial.syncedKey);
  const syncedInstRef = useRef<string>(initial.syncedInstanceId);
  const settleUntil = useRef(Date.now() + ENTER_SETTLE_MS);
  // doneCount / contentVersion 是内容变化的信号，变了就重读
  useEffect(() => {
    if (!instanceId || kindsKey === "") {
      if (syncedKeyRef.current !== cacheKey) {
        syncedKeyRef.current = cacheKey;
        syncedInstRef.current = instanceId;
        setItems(EMPTY_INSTALLED);
      }
      return;
    }
    if (syncedKeyRef.current === cacheKey) return;
    const wanted = kindsKey.split(",") as ContentKind[];
    const cached = readCachedInstalled(instanceId, wanted, versionKey);
    if (cached) {
      syncedKeyRef.current = cacheKey;
      syncedInstRef.current = instanceId;
      startTransition(() => setItems(cached));
      return;
    }
    // 切换目标实例且未命中缓存时立即清空旧实例状态，防止串实例误显「已安装」
    if (syncedInstRef.current !== instanceId) {
      syncedInstRef.current = instanceId;
      syncedKeyRef.current = null;
      setItems(EMPTY_INSTALLED);
    }
    let cancelled = false;
    const load = () => {
      void Promise.all(
        wanted.map(
          async (kind) => [kind, unwrap(await commands.contentList(instanceId, kind))] as const,
        ),
      )
        .then((pairs) => {
          if (cancelled) return;
          const now = Date.now();
          for (const [kind, list] of pairs) {
            installedKindCache.set(`${instanceId}:${kind}`, {
              items: list,
              versionKey,
              at: now,
            });
          }
          syncedKeyRef.current = cacheKey;
          syncedInstRef.current = instanceId;
          const next = Object.fromEntries(pairs);
          startTransition(() => setItems(next));
        })
        .catch((error: unknown) => {
          if (!cancelled) reportError(error, "读取实例里已装的内容");
        });
    };
    const delay = Math.max(0, settleUntil.current - Date.now());
    if (delay > 0) {
      const timer = window.setTimeout(load, delay);
      return () => {
        cancelled = true;
        window.clearTimeout(timer);
      };
    }
    load();
    return () => {
      cancelled = true;
    };
  }, [instanceId, kindsKey, versionKey, cacheKey]);
  return items;
}

const sameAddress = (address: string) => address.trim().toLowerCase();

/**
 * 资源中心的安装流程（列表和详情页共用）：
 * - 整合包：弹出导入窗口，装成新实例
 * - 模组、资源包、光影包：先解析（带上前置）；只有它自己、能直接下载时一点就装，
 *   要顺带装前置、光影加载器或者要手动下载时，先列出来让你确认
 * - 地图：下载解压进实例的存档（后台任务）
 * - 服务器：已经在这个实例的多人游戏列表里就直接进；要整合包的先装整合包（新实例，装好自动加服务器）；
 *   其余的加进这个实例的多人游戏列表
 */
export function useInstall(
  instanceId: string,
  instanceName: string,
  worldFolder: string | null = null,
) {
  const { t } = useTranslation();
  // 只订阅任务状态签名（不订阅 10Hz progress），避免下载时整个发现页全列表重渲染
  const jobStateKey = useGameStore((s) => {
    let sig = "";
    for (const job of Object.values(s.jobs)) {
      sig += `${job.id}:${job.state};`;
    }
    return sig;
  });
  // 显式保留依赖，使任务状态（新增/完成/失败）变化时重新计算 stateOf
  void jobStateKey;
  const launch = useGameStore((s) => s.launch);
  // 设置决定确认弹窗中前置的初始勾选。
  const autoDependencies = useAppStore((s) => s.settings?.download.autoDependencies ?? true);
  // 连续点击多项安装时按队列逐个弹出确认，后来的不顶掉前面的
  const [plans, setPlans] = useState<
    {
      items: PlanItem[];
      selectDependencies: boolean;
      instanceId: string;
      instanceName: string;
      failedItems?: BatchResolveFailure[];
      cartKeys?: string[];
    }[]
  >([]);
  const plan = plans[0] ?? null;
  const hasPlan = (hit: Entry["hit"]) =>
    plans.some(
      (plan) =>
        plan.instanceId === instanceId &&
        plan.items.some(
          (item) =>
            item.reason === "requested" &&
            item.projectId === hit.projectId &&
            (item.source ?? "modrinth") === hit.source,
        ),
    );
  /** 正在解析的项目（可以好几个一起） */
  const [resolving, setResolving] = useState<ReadonlySet<string>>(() => new Set());
  const [batchResolving, setBatchResolving] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [packSource, setPackSource] = useState<PackSourceRef | null>();
  const [initialServers] = useState(() => {
    const hit = !instanceId ? EMPTY_SERVERS : readCachedJoinedServers(instanceId);
    return {
      joined: hit ?? EMPTY_SERVERS,
      syncedInst: hit !== null ? instanceId : null,
    };
  });
  /** 这个实例多人游戏列表里已有的服务器地址（小写） */
  const [joined, setJoined] = useState<Set<string>>(initialServers.joined);
  const syncedServersInstRef = useRef<string | null>(initialServers.syncedInst);
  const serversEpochRef = useRef(0);
  const serversSettleUntil = useRef(Date.now() + ENTER_SETTLE_MS);

  useEffect(() => {
    if (!instanceId) {
      if (syncedServersInstRef.current !== "") {
        syncedServersInstRef.current = "";
        setJoined(EMPTY_SERVERS);
      }
      return;
    }
    if (syncedServersInstRef.current === instanceId) return;
    const cached = readCachedJoinedServers(instanceId);
    if (cached) {
      syncedServersInstRef.current = instanceId;
      startTransition(() => setJoined(cached));
      return;
    }
    // 切换目标实例且未命中缓存时立即清空旧实例的服务器集合，避免串实例残留
    if (syncedServersInstRef.current !== null) {
      syncedServersInstRef.current = null;
      setJoined(EMPTY_SERVERS);
    }
    let cancelled = false;
    const epoch = ++serversEpochRef.current;
    const load = () => {
      commands
        .serversList(instanceId)
        .then(unwrap)
        .then((list) => {
          if (cancelled || epoch !== serversEpochRef.current) return;
          const next = new Set(list.map((s) => sameAddress(s.address)));
          joinedServersCache.set(instanceId, { addresses: new Set(next), at: Date.now() });
          syncedServersInstRef.current = instanceId;
          startTransition(() => setJoined(next));
        })
        .catch((error: unknown) => {
          if (!cancelled) logError(error, "读取实例的服务器列表");
        });
    };
    const delay = Math.max(0, serversSettleUntil.current - Date.now());
    if (delay > 0) {
      const timer = window.setTimeout(load, delay);
      return () => {
        cancelled = true;
        window.clearTimeout(timer);
      };
    }
    load();
    return () => {
      cancelled = true;
    };
  }, [instanceId]);

  const markResolving = (key: string, on: boolean) =>
    setResolving((prev) => {
      const next = new Set(prev);
      if (on) next.add(key);
      else next.delete(key);
      return next;
    });

  /** 确认窗里的这一个处理完了（装了或者不装），弹下一个 */
  const nextPlan = () => setPlans((prev) => prev.slice(1));

  /** 开始装；成功返回 true */
  const install = async (targetId: string, items: PlanItem[], cartKeys?: string[]) => {
    setInstalling(true);
    try {
      unwrap(await commands.contentInstall(targetId, items));
      if (cartKeys && cartKeys.length > 0) {
        useInstallCart.getState().removeMany(targetId, cartKeys);
      }
      const requestedCount = items.filter((item) => item.reason === "requested").length;
      if (requestedCount > 1) {
        toast.success(t("install.batchStarted", { n: requestedCount }));
      } else {
        toast.success(t("install.started", { name: items[0]?.title ?? "" }));
      }
      return true;
    } catch (error) {
      reportError(error, "安装资源");
      return false;
    } finally {
      setInstalling(false);
    }
  };

  const joinServer = async (entry: Entry) => {
    const { hit } = entry;
    const server = hit.server;
    if (!server) return;
    if (instanceId && joined.has(sameAddress(server.address))) {
      await launch(instanceId, undefined, server.address);
      return;
    }
    if (server.modpackVersion) {
      unwrap(
        await commands.modpackInstall(
          server.modpackProject ?? hit.projectId,
          server.modpackVersion,
          hit.title,
          null,
          "modrinth",
          { name: hit.title, address: server.address },
        ),
      );
      toast.success(t("discover.serverPackStarted", { name: hit.title }));
      return;
    }
    if (!instanceId) return;
    unwrap(await commands.serversAdd(instanceId, hit.title, server.address));
    const addedAddr = sameAddress(server.address);
    serversEpochRef.current++;
    syncedServersInstRef.current = instanceId;
    setJoined((prev) => {
      const next = new Set(prev).add(addedAddr);
      joinedServersCache.set(instanceId, { addresses: new Set(next), at: Date.now() });
      return next;
    });
    toast.success(t("discover.serverAdded", { name: instanceName }));
  };

  const start = async (entry: Entry, kind: InstallKind) => {
    const { hit } = entry;
    if (kind === "modpack") {
      setPackSource({
        kind: "remote",
        source: hit.source,
        projectId: hit.projectId,
        title: hit.title,
      });
      return;
    }
    const key = `${hit.source}:${hit.projectId}`;
    if (kind === "map" && hit.manualOnly) {
      if (hit.pageUrl) {
        openUrl(hit.pageUrl).catch((error: unknown) => reportError(error, "打开地图页面"));
      }
      toast.info(t("discover.mapManualOpened", { name: hit.title }));
      return;
    }
    if (kind === "server") {
      if (resolving.has(key)) return;
      markResolving(key, true);
      try {
        await joinServer(entry);
      } catch (error) {
        reportError(error, "加入服务器");
      } finally {
        markResolving(key, false);
      }
      return;
    }
    if (!instanceId) return;
    // 正在解析、或者已经在等你确认的，再点一下不重复
    if (resolving.has(key) || hasPlan(hit)) return;
    markResolving(key, true);
    try {
      if (kind === "map") {
        unwrap(await commands.mapsInstall(instanceId, hit.projectId, hit.title));
        toast.success(t("discover.mapStarted", { name: hit.title }));
        return;
      }
      if (kind === "datapack") {
        if (!worldFolder) {
          toast.info(t("datapacks.pickWorldFirst"));
          return;
        }
        unwrap(await commands.datapacksInstall(instanceId, worldFolder, hit.projectId, hit.title));
        toast.success(t("discover.datapackStarted", { name: hit.title }));
        return;
      }
      const all = unwrap(
        await commands.contentResolve(instanceId, hit.projectId, kind, hit.source),
      );
      const simple =
        all.length === 1 && all[0]?.reason === "requested" && all[0].delivery !== "manual";
      if (simple) await install(instanceId, all);
      else {
        setPlans((prev) => [
          ...prev,
          { items: all, selectDependencies: autoDependencies, instanceId, instanceName },
        ]);
      }
    } catch (error) {
      reportError(error, kind === "map" ? "安装地图" : "解析安装内容");
    } finally {
      markResolving(key, false);
    }
  };

  const startBatch = async (entries: readonly CartEntry[]) => {
    if (!instanceId || entries.length === 0 || batchResolving) return;
    setBatchResolving(true);
    try {
      const result = unwrap(
        await commands.contentResolveBatch(
          instanceId,
          entries.map((item) => ({
            source: item.source,
            projectId: item.projectId,
            kind: item.kind,
            title: item.title,
          })),
        ),
      );
      const failedKeys = new Set(
        result.failed.map((item) => cartEntryKey(item.source, item.projectId)),
      );
      const resolvedKeys = entries
        .map((item) => cartEntryKey(item.source, item.projectId))
        .filter((key) => !failedKeys.has(key));
      if (result.items.length === 0) {
        if (resolvedKeys.length > 0) {
          useInstallCart.getState().removeMany(instanceId, resolvedKeys);
        }
        if (result.failed.length > 0) {
          toast.error(t("install.batchSkippedTitle", { n: result.failed.length }));
        } else {
          toast.info(t("install.batchAllInstalled"));
        }
        return;
      }
      setPlans((prev) => [
        ...prev,
        {
          items: result.items,
          selectDependencies: autoDependencies,
          instanceId,
          instanceName,
          failedItems: result.failed.length > 0 ? result.failed : undefined,
          cartKeys: resolvedKeys,
        },
      ]);
    } catch (error) {
      reportError(error, "批量解析安装内容");
    } finally {
      setBatchResolving(false);
    }
  };

  /** 按钮现在该是什么样（无状态变体复用单例引用，保证 memo(ResultCard) 命中） */
  const stateOf = (
    entry: Entry,
    kind: InstallKind,
    installed: Partial<Record<ContentKind, ContentItem[]>>,
  ): InstallState => {
    if (resolving.has(`${entry.hit.source}:${entry.hit.projectId}`)) return STATE_BUSY;
    // 已经解析好、排着等你确认的也算「正在弄」
    if (hasPlan(entry.hit)) return STATE_BUSY;
    if (
      kind === "server" &&
      entry.hit.server &&
      joined.has(sameAddress(entry.hit.server.address))
    ) {
      return STATE_JOINED;
    }
    const job = latestJob(useGameStore.getState().jobs, entry, kind, instanceId);
    if (job?.state === "running") {
      const { done, total } = job.progress;
      return { kind: "running", progress: total ? (done ?? 0) / total : null, jobId: job.id };
    }
    if (kind === "mod" || kind === "shader" || kind === "resourcePack") {
      const list = installed[kind];
      if (list && findInstalled(entry, list)) return STATE_DONE;
    }
    if (job?.state === "succeeded") return STATE_DONE;
    if (kind === "map" && entry.hit.manualOnly) return STATE_MANUAL;
    return STATE_IDLE;
  };

  const dialogs = (
    <>
      {plan !== null && (
        <Suspense fallback={null}>
          <InstallDialog
            plan={plan.items}
            failedItems={plan.failedItems}
            selectDependencies={plan.selectDependencies}
            instanceName={plan.instanceName}
            busy={installing}
            onConfirm={(items) => {
              void install(plan.instanceId, items, plan.cartKeys).then((ok) => ok && nextPlan());
            }}
            onClose={nextPlan}
          />
        </Suspense>
      )}
      {packSource !== undefined && (
        <Suspense fallback={null}>
          <ImportPackDialog source={packSource} onClose={() => setPackSource(null)} />
        </Suspense>
      )}
    </>
  );

  return { start, startBatch, batchResolving, stateOf, dialogs };
}

/** 资源中心卡片与列表行复用的待装清单绑定辅助 hook。 */
export function useDiscoverCart(instanceId: string) {
  const { t } = useTranslation();
  const entries = useInstallCart((s) =>
    instanceId ? (s.itemsByInstance[instanceId] ?? EMPTY_CART) : EMPTY_CART,
  );
  const toggleCart = useInstallCart((s) => s.toggle);
  const keySet = useMemo(
    () => new Set(entries.map((item) => cartEntryKey(item.source, item.projectId))),
    [entries],
  );

  const canCartKind = (kind: InstallKind) =>
    Boolean(instanceId) && (kind === "mod" || kind === "shader" || kind === "resourcePack");

  const isInCart = (entry: Entry, kind: InstallKind) =>
    canCartKind(kind) && keySet.has(cartEntryKey(entry.hit.source, entry.hit.projectId));

  const toggleCartEntry = (entry: Entry, kind: InstallKind) => {
    if (!instanceId || !canCartKind(kind)) return;
    const inCart = keySet.has(cartEntryKey(entry.hit.source, entry.hit.projectId));
    const addedOrKept = toggleCart(instanceId, {
      source: entry.hit.source,
      projectId: entry.hit.projectId,
      kind: kind as "mod" | "shader" | "resourcePack",
      title: entry.hit.title,
      iconUrl: entry.hit.iconUrl,
    });
    if (!inCart && !addedOrKept) {
      toast.info(t("discover.cart.full", { max: MAX_CART_ITEMS }));
    }
  };

  return { canCartKind, isInCart, toggleCartEntry };
}
