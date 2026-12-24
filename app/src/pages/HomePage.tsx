import { Plus } from "lucide-react";
import { useIsPresent, useReducedMotionConfig } from "motion/react";
import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { HomeHero, type HomeHeroTarget } from "@/components/HomeHero";
import {
  dedupeRecentServers,
  type HomeTarget,
  normalizeServerAddress,
} from "@/components/HomeQuickStrip";
import { PlayButton } from "@/components/PlayButton";
import { Stagger, StaggerItem } from "@/components/Stagger";
import { CtaButton } from "@/components/ui/CtaButton";
import { Truncated } from "@/components/ui/HoverCard";
import { commands, type InstanceSummary } from "@/lib/bindings";
import { useCoverAccent, useWorldAccent } from "@/lib/cover";
import { instanceSubtitle } from "@/lib/format";
import {
  loadHomePins,
  saveHomePins,
  serverPinKey,
  sortWithPinned,
  toggleHomePin,
  worldPinKey,
} from "@/lib/homePins";
import { scheduleIdle } from "@/lib/idle";
import { HOME_STAGE, HOME_STAGE_CONTENT } from "@/lib/layout";
import { logError } from "@/lib/report";
import { useAppStore, useEffectsLevel } from "@/stores/app";
import { isActive, useGameStore } from "@/stores/game";

const NewInstanceDialog = lazy(() =>
  import("@/components/NewInstanceDialog").then((m) => ({ default: m.NewInstanceDialog })),
);

const HOME_TARGET_KEY = "mcl.homeTarget";
const EXTRA_COVERS_TTL_MS = 60_000;
const EXTRA_COVERS_CACHE_MAX = 32;
const extraCoversCache = new Map<string, { urls: string[]; at: number }>();
let instancesChunkPreloaded = false;
let discoverChunkPreloaded = false;

function readCachedExtraCovers(key: string): string[] | null {
  const hit = extraCoversCache.get(key);
  if (!hit) return null;
  if (Date.now() - hit.at > EXTRA_COVERS_TTL_MS) {
    extraCoversCache.delete(key);
    return null;
  }
  return hit.urls;
}

function writeCachedExtraCovers(key: string, urls: string[]): void {
  if (extraCoversCache.has(key)) extraCoversCache.delete(key);
  else if (extraCoversCache.size >= EXTRA_COVERS_CACHE_MAX) {
    const oldest = extraCoversCache.keys().next().value;
    if (oldest !== undefined) extraCoversCache.delete(oldest);
  }
  extraCoversCache.set(key, { urls, at: Date.now() });
}

function readSavedTarget(): HomeTarget | null {
  try {
    const raw = localStorage.getItem(HOME_TARGET_KEY);
    if (!raw) return null;
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== "object") return null;
    const record = parsed as Record<string, unknown>;
    if (record.kind === "world" && typeof record.instanceId === "string") {
      return { kind: "world", instanceId: record.instanceId };
    }
    if (
      record.kind === "server" &&
      typeof record.instanceId === "string" &&
      typeof record.address === "string"
    ) {
      return { kind: "server", instanceId: record.instanceId, address: record.address };
    }
  } catch {
    // 忽略损坏的本地记忆
  }
  return null;
}

/** 只简化与版本信息完全匹配的自动名称，兼容旧实例的连字符和下划线。 */
function isAutomaticInstanceName({ name, gameVersion, loader, pack }: InstanceSummary): boolean {
  if (pack || !gameVersion) return false;
  if (name === gameVersion) return true;
  if (!loader) return false;

  const normalize = (value: string) => value.replace(/[\s_-]+/g, "-").toLowerCase();
  return normalize(name) === normalize(`${gameVersion}-${loader}`);
}

/** 首页优先接着玩最近的存档，也支持切换或直达多人服务器。没有世界与服务器时，仍沿用同一套首页布局。 */
export function HomePage() {
  const { t } = useTranslation();
  const instances = useGameStore((s) => s.instances);
  const loaded = useGameStore((s) => s.instancesLoaded);
  const recent = useGameStore((s) => s.recentWorlds);
  const recentServers = useGameStore((s) => s.recentServers);
  const setBackdrop = useAppStore((s) => s.setBackdrop);
  const [creating, setCreating] = useState(false);
  const [creatingLoaded, setCreatingLoaded] = useState(false);
  const [picked, setPicked] = useState<HomeTarget | null>(() => readSavedTarget());
  const [pins, setPins] = useState<string[]>(() => loadHomePins());

  const handleTogglePin = useCallback(
    (key: string) => {
      const { next, pinned } = toggleHomePin(pins, key);
      setPins(next);
      saveHomePins(next);
      return pinned;
    },
    [pins],
  );

  const handlePick = useCallback((next: HomeTarget) => {
    setPicked(next);
    try {
      localStorage.setItem(HOME_TARGET_KEY, JSON.stringify(next));
    } catch {
      // 忽略存储配额等异常
    }
  }, []);

  const instancesById = useMemo(
    () => new Map(instances.map((instance) => [instance.id, instance])),
    [instances],
  );
  const worlds = useMemo(
    () =>
      sortWithPinned(
        recent?.filter((world) => instancesById.has(world.instanceId)) ?? [],
        pins,
        (world) => worldPinKey(world.instanceId, world.world.folder),
      ),
    [recent, instancesById, pins],
  );
  const servers = useMemo(
    () =>
      sortWithPinned(
        dedupeRecentServers(
          recentServers?.filter((server) => instancesById.has(server.instanceId)) ?? [],
        ),
        pins,
        (server) => serverPinKey(server.instanceId, server.address),
      ),
    [recentServers, instancesById, pins],
  );

  const target: HomeHeroTarget | null = useMemo(() => {
    if (picked?.kind === "world") {
      const found = worlds.find((w) => w.instanceId === picked.instanceId);
      if (found) return { kind: "world", entry: found };
    } else if (picked?.kind === "server") {
      const pickedAddr = normalizeServerAddress(picked.address);
      const found = servers.find(
        (s) =>
          s.instanceId === picked.instanceId && normalizeServerAddress(s.address) === pickedAddr,
      );
      if (found) return { kind: "server", entry: found };
    }
    if (worlds[0]) return { kind: "world", entry: worlds[0] };
    if (servers[0]) return { kind: "server", entry: servers[0] };
    return null;
  }, [picked, worlds, servers]);

  const hero = target ? instancesById.get(target.entry.instanceId) : instances[0];
  // 选中多人服时，若该实例本身有单人世界封面则顺延作氛围背景，否则回落到 Lumi 默认插画。
  const backdropWorld =
    target?.kind === "world"
      ? target.entry.world
      : target?.kind === "server"
        ? worlds.find((w) => w.instanceId === target.entry.instanceId)?.world
        : undefined;
  const imageUrl = backdropWorld?.imageUrl ?? null;
  const imageKind = backdropWorld?.imageKind ?? null;
  const imageFit = backdropWorld?.imageFit ?? "cover";
  const isVideo = backdropWorld?.isVideo ?? false;

  const effects = useEffectsLevel();
  const reduceMotion = useReducedMotionConfig();
  const anyActiveGame = useGameStore((s) => Object.values(s.sessions).some(isActive));
  const [dynamicCover, setDynamicCover] = useState(() => {
    try {
      const saved = localStorage.getItem("mcl.dynamicCover");
      return saved === null ? true : saved === "1";
    } catch {
      return true;
    }
  });
  const toggleDynamicCover = useCallback(() => {
    setDynamicCover((prev) => {
      const next = !prev;
      try {
        localStorage.setItem("mcl.dynamicCover", next ? "1" : "0");
      } catch {
        // 忽略受限存储环境
      }
      return next;
    });
  }, []);

  const heroId = hero?.id ?? null;
  const backdropFolder = backdropWorld?.folder ?? null;
  const isPresent = useIsPresent();
  const extraCoversKey =
    heroId &&
    backdropFolder &&
    !isVideo &&
    imageKind !== "custom" &&
    imageUrl &&
    imageKind !== "icon"
      ? `${heroId}::${backdropFolder}::${imageUrl}`
      : null;
  const [extraCovers, setExtraCovers] = useState<string[]>(() =>
    extraCoversKey ? (readCachedExtraCovers(extraCoversKey) ?? []) : [],
  );
  const [slideIndex, setSlideIndex] = useState(0);

  // 首页稳定展示后在空闲时段依次预热实例库与发现内容 chunk，保证侧栏跳转首帧零懒加载停顿
  useEffect(() => {
    if (
      !loaded ||
      (instancesChunkPreloaded && discoverChunkPreloaded) ||
      import.meta.env.MODE === "test"
    ) {
      return;
    }
    let cancelIdle: (() => void) | null = null;
    let cancelDiscoverIdle: (() => void) | null = null;
    let disposed = false;
    const preloadDiscover = () => {
      if (disposed || discoverChunkPreloaded) return;
      cancelDiscoverIdle = scheduleIdle(() => {
        if (disposed || discoverChunkPreloaded) return;
        discoverChunkPreloaded = true;
        void import("@/pages/DiscoverPage").catch((error: unknown) =>
          logError(error, "空闲预加载发现内容"),
        );
      }, 2000);
    };
    const timer = window.setTimeout(() => {
      cancelIdle = scheduleIdle(() => {
        if (disposed) return;
        if (!instancesChunkPreloaded) {
          instancesChunkPreloaded = true;
          void import("@/pages/InstancesPage")
            .catch((error: unknown) => logError(error, "空闲预加载实例库"))
            .finally(preloadDiscover);
        } else {
          preloadDiscover();
        }
      }, 1500);
    }, 1200);
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      cancelIdle?.();
      cancelDiscoverIdle?.();
    };
  }, [loaded]);

  useEffect(() => {
    setSlideIndex(0);
    if (!extraCoversKey || !heroId || !backdropFolder) {
      setExtraCovers([]);
      return;
    }
    const cached = readCachedExtraCovers(extraCoversKey);
    if (cached) {
      setExtraCovers(cached);
      return;
    }
    let alive = true;
    const autoList =
      commands.worldsAutoCoversList?.(heroId, backdropFolder) ?? Promise.resolve(null);
    const albumList = commands.worldsAlbumList?.(heroId, backdropFolder) ?? Promise.resolve(null);
    Promise.allSettled([autoList, albumList]).then(([autoRes, albumRes]) => {
      if (!alive) return;
      const urls: string[] = [];
      if (autoRes.status === "fulfilled" && autoRes.value?.status === "ok") {
        for (const item of autoRes.value.data) {
          if (item?.url) urls.push(item.url);
        }
      }
      if (albumRes.status === "fulfilled" && albumRes.value?.status === "ok") {
        for (const item of albumRes.value.data) {
          if (item?.url) urls.push(item.url);
        }
      }
      writeCachedExtraCovers(extraCoversKey, urls);
      setExtraCovers(urls);
    });
    return () => {
      alive = false;
    };
  }, [extraCoversKey, heroId, backdropFolder]);

  const coverPool = useMemo(() => {
    if (!imageUrl || imageKind === "icon" || isVideo || imageKind === "custom") return [];
    const seen = new Set<string>([imageUrl]);
    const list = [imageUrl];
    for (const url of extraCovers) {
      if (!seen.has(url)) {
        seen.add(url);
        list.push(url);
        if (list.length >= 5) break;
      }
    }
    return list;
  }, [imageUrl, imageKind, isVideo, extraCovers]);

  useEffect(() => {
    if (
      !dynamicCover ||
      coverPool.length < 2 ||
      effects !== "rich" ||
      reduceMotion ||
      anyActiveGame
    ) {
      return;
    }
    const timer = window.setInterval(() => {
      if (!document.hidden) {
        setSlideIndex((i) => (i + 1) % coverPool.length);
      }
    }, 30_000);
    return () => window.clearInterval(timer);
  }, [dynamicCover, coverPool.length, effects, reduceMotion, anyActiveGame]);

  const nextCover = useCallback(() => {
    if (coverPool.length < 2) return;
    setSlideIndex((i) => (i + 1) % coverPool.length);
  }, [coverPool.length]);

  const activeImageUrl =
    coverPool.length >= 2 ? (coverPool[slideIndex % coverPool.length] ?? imageUrl) : imageUrl;

  const color = useCoverAccent(isVideo ? null : activeImageUrl);
  useWorldAccent(recent !== null && recentServers !== null ? color : undefined);

  useLayoutEffect(() => {
    setBackdrop(
      activeImageUrl ? { url: activeImageUrl, kind: imageKind, fit: imageFit, isVideo } : null,
    );
  }, [activeImageUrl, imageKind, imageFit, isVideo, setBackdrop]);

  // 存档与服务器扫描期间保留窗口底色，扫完后再选用实际的封面或默认插画。
  if (!loaded || (instances.length > 0 && (recent === null || recentServers === null))) {
    return <section aria-busy className={HOME_STAGE} />;
  }

  if (target && hero) {
    return (
      <HomeHero
        instance={hero}
        target={target}
        worlds={worlds}
        servers={servers}
        instances={instances}
        onPick={handlePick}
        pins={pins}
        onTogglePin={handleTogglePin}
        coverCount={coverPool.length}
        dynamicCover={dynamicCover}
        onToggleDynamicCover={toggleDynamicCover}
        onNextCover={nextCover}
        exiting={!isPresent}
      />
    );
  }

  const automaticName = hero && isAutomaticInstanceName(hero);
  const title = automaticName
    ? t("home.instance.title", { version: hero.gameVersion })
    : (hero?.name ?? t("home.emptyTitle"));
  const subtitle = hero && (automaticName ? hero.loader : instanceSubtitle(hero));

  return (
    <section className={HOME_STAGE}>
      <div className={HOME_STAGE_CONTENT}>
        <Stagger key={hero?.id ?? "empty"} className="min-w-0 flex-1 text-on-hero">
          {subtitle && (
            <StaggerItem>
              <p className="wrap-anywhere text-on-hero-muted text-sm">{subtitle}</p>
            </StaggerItem>
          )}
          <StaggerItem className="mt-1">
            <Truncated
              as="h1"
              className="line-clamp-2 wrap-anywhere font-semibold text-hero tracking-[-0.02em]"
              text={title}
            />
          </StaggerItem>
        </Stagger>
        <div className="shrink-0">
          {hero ? (
            <PlayButton instanceId={hero.id} large />
          ) : (
            <CtaButton
              icon={<Plus className="size-5" aria-hidden />}
              label={t("instances.create")}
              onClick={() => {
                setCreatingLoaded(true);
                setCreating(true);
              }}
            />
          )}
        </div>
      </div>
      {creatingLoaded && (
        <Suspense fallback={null}>
          <NewInstanceDialog open={creating} onClose={() => setCreating(false)} />
        </Suspense>
      )}
    </section>
  );
}
