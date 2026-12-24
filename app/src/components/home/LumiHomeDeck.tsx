import { openUrl } from "@tauri-apps/plugin-opener";
import type { TFunction } from "i18next";
import { BarChart3, ChevronDown, ChevronUp, Newspaper } from "lucide-react";
import { AnimatePresence, LayoutGroup, m } from "motion/react";
import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { AmbientPing } from "@/components/ui/AmbientPing";
import { HoverHint, Truncated } from "@/components/ui/HoverCard";
import { Tabs } from "@/components/ui/Tabs";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import {
  commands,
  type InstanceSummary,
  type NewsEntry,
  type WeeklyReport,
  type WorldView,
} from "@/lib/bindings";
import { formatDuration } from "@/lib/format";
import { getUiLanguage } from "@/lib/i18n";
import { duration, ease, spring } from "@/lib/motion";
import { newsKind, unreadCount } from "@/lib/news";
import { reportError } from "@/lib/report";
import { useAppStore } from "@/stores/app";
import { useGameStore } from "@/stores/game";

type DeckTab = "news" | "spark";

const COLLAPSE_STORAGE_KEY = "mcl.homeDeckCollapsed";
/** 看过的最新一条资讯（算「有几条新的」） */
const SEEN_STORAGE_KEY = "mcl.homeDeckNewsSeen";
/** 胶囊和面板共用一个 layoutId：点开时胶囊原地长成面板（Motion 只动 transform） */
const DECK_LAYOUT_ID = "lumi-home-deck";
/** 变形时 Motion 要知道圆角才能纠正拉伸（与 tokens.css 的 --radius-panel、胶囊半高一致） */
/** 退场：第一帧就不再接鼠标，很快淡掉，让位给长出来的那一个 */
const DECK_EXIT = {
  opacity: 0,
  pointerEvents: "none" as const,
  transition: { duration: 0.12, ease: [0.4, 0, 1, 1] as const },
};
const PANEL_RADIUS = 26;
const CAPSULE_RADIUS = 16;

const CHALLENGE_COUNT = 12;
const NEWS_ROTATE_MS = 5000;
const NEWS_CACHE_TTL_MS = 5 * 60_000;
let cachedNewsFeed: { items: NewsEntry[]; at: number } | null = null;
const EMPTY_WEEKLY_REPORT: WeeklyReport = {
  totalSeconds: 0,
  sessionCount: 0,
  longestSessionSecs: 0,
  daily: [],
  topInstances: [],
  topWorlds: [],
};

const TABS: readonly { id: DeckTab; labelKey: string }[] = [
  { id: "news", labelKey: "home.deck.tabs.news" },
  { id: "spark", labelKey: "home.deck.tabs.spark" },
];

/** 没有配图的资讯：浮层材质底上叠一层主色光，当作封面 */
const COSMIC_BG_STYLE = {
  background:
    "radial-gradient(120% 100% at 20% 15%, color-mix(in oklch, var(--accent) 34%, transparent), transparent 65%), linear-gradient(135deg, color-mix(in oklch, var(--mat-float-bg) 90%, var(--accent) 10%), color-mix(in oklch, var(--hero-chip) 80%, transparent))",
} as const;

const SCRIM_BG_STYLE = {
  background: "linear-gradient(to top, var(--hero-scrim) 0%, transparent 65%)",
} as const;

/** 默认收起；用户自己展开过就记住 */
function readCollapsedState(): boolean {
  try {
    const saved = localStorage.getItem(COLLAPSE_STORAGE_KEY);
    return saved === null || saved === "1" || saved === "true";
  } catch {
    return true;
  }
}

function readSeen(): string | null {
  try {
    return localStorage.getItem(SEEN_STORAGE_KEY);
  } catch {
    return null;
  }
}

function dayOfYear(date: Date): number {
  const start = new Date(date.getFullYear(), 0, 0);
  return Math.floor((date.getTime() - start.getTime()) / 86_400_000);
}

function formatShortDate(raw: string): string {
  const match = /^(\d{4})-(\d{2})-(\d{2})/.exec(raw);
  return match ? `${match[2]}/${match[3]}` : raw;
}

function formatWeeklyTotal(totalSeconds: number, t: TFunction): string {
  if (totalSeconds < 60) {
    return t("weekly.minutes", { n: Math.max(0, Math.round(totalSeconds / 60)) });
  }
  return formatDuration(totalSeconds, t);
}

/**
 * 首页左下角 · 「资讯与灵感」（LumiHomeDeck）：
 * 默认收成一颗胶囊（有新资讯时亮小点和条数），点开后胶囊原地长成浮在截图上的面板（往上长，不挤世界名）；
 * Esc 或点面板外面收起，开关状态会记住；启动中、游戏运行时自动收起。
 * 面板里两个页签：资讯（只留 Java 版，带中文分类，标题保留原文，悬停看摘要）、灵感（7 日游玩微图与每日小目标）。
 */
export function LumiHomeDeck({
  instance,
  world,
  suspended = false,
}: {
  instance: InstanceSummary;
  world: WorldView | null;
  /** 启动中或游戏运行中：只显示收起的胶囊 */
  suspended?: boolean;
}) {
  const { t } = useTranslation();
  const refreshRecentWorlds = useGameStore((s) => s.refreshRecentWorlds);
  const rootRef = useRef<HTMLDivElement>(null);

  const [collapsedPref, setCollapsed] = useState<boolean>(readCollapsedState);
  const collapsed = collapsedPref || suspended;
  const [seenId, setSeenId] = useState<string | null>(readSeen);
  const [tab, setTab] = useState<DeckTab>("news");
  const [hovered, setHovered] = useState(false);

  const [news, setNews] = useState<NewsEntry[]>(() => {
    if (cachedNewsFeed && Date.now() - cachedNewsFeed.at < NEWS_CACHE_TTL_MS) {
      return cachedNewsFeed.items;
    }
    return [];
  });
  const [newsLoading, setNewsLoading] = useState(
    () => !(cachedNewsFeed && Date.now() - cachedNewsFeed.at < NEWS_CACHE_TTL_MS),
  );
  const [newsIndex, setNewsIndex] = useState(0);

  const [weekly, setWeekly] = useState<WeeklyReport | null>(null);
  const [addingTodo, setAddingTodo] = useState(false);
  const [failedImages, setFailedImages] = useState<Record<string, true>>({});

  const toggleCollapsed = useCallback((next: boolean) => {
    setCollapsed(next);
    try {
      localStorage.setItem(COLLAPSE_STORAGE_KEY, next ? "1" : "0");
    } catch {
      // 忽略受限存储环境
    }
  }, []);

  const markImageFailed = useCallback((url: string) => {
    setFailedImages((prev) => (prev[url] ? prev : { ...prev, [url]: true }));
  }, []);

  useEffect(() => {
    if (cachedNewsFeed && Date.now() - cachedNewsFeed.at < NEWS_CACHE_TTL_MS) {
      setNews(cachedNewsFeed.items);
      setNewsLoading(false);
      return;
    }
    let alive = true;
    const req = commands.newsFeed?.();
    if (!req) {
      setNewsLoading(false);
      return;
    }
    req
      .then(unwrap)
      .then((items) => {
        const list = Array.isArray(items) ? items : [];
        cachedNewsFeed = { items: list, at: Date.now() };
        if (alive) setNews(list);
      })
      .catch(() => {
        if (alive) setNews([]);
      })
      .finally(() => {
        if (alive) setNewsLoading(false);
      });
    return () => {
      alive = false;
    };
  }, []);

  const headlines = news.slice(0, 5);
  const visibleNews = news.slice(0, 12);
  const unread = unreadCount(news, seenId);

  useEffect(() => {
    if (!collapsed) setHovered(false);
  }, [collapsed]);

  // 打开「资讯」就算看过了
  const newestId = news[0]?.id ?? null;
  useEffect(() => {
    if (collapsed || tab !== "news" || !newestId || newestId === seenId) return;
    setSeenId(newestId);
    try {
      localStorage.setItem(SEEN_STORAGE_KEY, newestId);
    } catch {
      // 受限存储环境：只是下次还会显示有新资讯
    }
  }, [collapsed, tab, newestId, seenId]);

  // Esc、点面板外面收起（有弹窗开着时 Esc 留给弹窗）
  useEffect(() => {
    if (collapsed) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || document.querySelector('[role="dialog"]')) return;
      toggleCollapsed(true);
    };
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (target && rootRef.current && !rootRef.current.contains(target)) toggleCollapsed(true);
    };
    document.addEventListener("keydown", onKey);
    document.addEventListener("pointerdown", onPointerDown);
    return () => {
      document.removeEventListener("keydown", onKey);
      document.removeEventListener("pointerdown", onPointerDown);
    };
  }, [collapsed, toggleCollapsed]);
  const activeSlideIndex = headlines.length > 0 ? newsIndex % headlines.length : 0;
  const activeNews = headlines[activeSlideIndex] ?? null;
  const activeNewsLink = activeNews?.link?.startsWith("https://") ? activeNews.link : null;
  const coverVisual =
    activeNews?.imageUrl && !failedImages[activeNews.imageUrl] ? (
      <>
        <img
          src={activeNews.imageUrl}
          alt=""
          onError={() => {
            if (activeNews.imageUrl) markImageFailed(activeNews.imageUrl);
          }}
          className="size-full object-cover transition-transform duration-(--motion-press) group-hover:scale-[1.03]"
        />
        <div aria-hidden className="pointer-events-none absolute inset-0" style={SCRIM_BG_STYLE} />
      </>
    ) : (
      <div className="grid size-full place-items-center" style={COSMIC_BG_STYLE}>
        <div className="grid size-10 place-items-center rounded-row lumi-mat-card">
          <Newspaper className="size-5 text-accent" aria-hidden />
        </div>
      </div>
    );

  useEffect(() => {
    if (collapsed || tab !== "news" || headlines.length < 2 || hovered) return;
    const timer = window.setInterval(() => {
      if (!document.hidden && document.documentElement.dataset.lumiPaused !== "true") {
        setNewsIndex((prev) => (prev + 1) % headlines.length);
      }
    }, NEWS_ROTATE_MS);
    return () => window.clearInterval(timer);
  }, [collapsed, tab, headlines.length, hovered]);

  useEffect(() => {
    if (collapsed || tab !== "spark" || weekly !== null) return;
    let alive = true;
    const req = commands.statsWeeklyReport?.(-new Date().getTimezoneOffset());
    if (!req) {
      setWeekly(EMPTY_WEEKLY_REPORT);
      return;
    }
    req
      .then((data) => {
        if (alive) setWeekly(data ?? EMPTY_WEEKLY_REPORT);
      })
      .catch(() => {
        if (alive) setWeekly(EMPTY_WEEKLY_REPORT);
      });
    return () => {
      alive = false;
    };
  }, [collapsed, tab, weekly]);

  const now = new Date();
  const todayLabel = new Intl.DateTimeFormat(getUiLanguage(), {
    month: "numeric",
    day: "numeric",
  }).format(now);
  const challengeIdx = dayOfYear(now) % CHALLENGE_COUNT;
  const challengeText = t(`home.deck.challenges.${challengeIdx}`);
  const instanceInsight = `${instance.gameVersion}${instance.loader ? ` · ${instance.loader}` : ""}`;

  const rawDaily = weekly?.daily.slice(-7) ?? [];
  const dailyBars =
    rawDaily.length >= 7
      ? rawDaily
      : [
          ...Array.from({ length: 7 - rawDaily.length }, (_, idx) => ({
            dateLabel: `pad-${idx}`,
            seconds: 0,
          })),
          ...rawDaily,
        ];
  const maxDaySeconds = Math.max(1, ...dailyBars.map((day) => day.seconds ?? 0));

  const handleAddTodo = useCallback(async () => {
    if (!world || addingTodo) return;
    setAddingTodo(true);
    try {
      const notes = unwrap(await commands.worldsNotesGet(instance.id, world.folder));
      const nextTodos = [...(notes.todos ?? []), { text: challengeText, done: false }];
      unwrap(
        await commands.worldsNotesSet(instance.id, world.folder, {
          ...notes,
          todos: nextTodos,
        }),
      );
      await refreshRecentWorlds();
      toast.success(t("home.deck.todoAdded"));
    } catch (error) {
      reportError(error, "添加世界待办");
    } finally {
      setAddingTodo(false);
    }
  }, [world, addingTodo, instance.id, challengeText, refreshRecentWorlds, t]);

  return (
    <LayoutGroup inherit={false}>
      <div ref={rootRef} className="relative h-7">
        <AnimatePresence initial={false}>
          {collapsed ? (
            <m.button
              key="capsule"
              layoutId={DECK_LAYOUT_ID}
              layoutDependency={collapsed}
              transition={spring.silky}
              exit={DECK_EXIT}
              style={{ borderRadius: CAPSULE_RADIUS }}
              type="button"
              aria-expanded={false}
              aria-label={
                unread > 0
                  ? `${t("home.deck.expand")} · ${t("home.deck.unread", { n: unread })}`
                  : t("home.deck.expand")
              }
              onClick={() => toggleCollapsed(false)}
              className="lumi-mat-float absolute bottom-0 left-0 inline-flex h-7 cursor-pointer items-center gap-2 rounded-pill px-3 font-medium text-on-hero text-xs lumi-press"
            >
              <m.span
                className="inline-flex items-center gap-2"
                initial={{ opacity: 0 }}
                animate={{ opacity: 1, transition: { delay: 0.08, duration: 0.18 } }}
              >
                <span aria-hidden className="relative flex size-1.5">
                  {unread > 0 && <AmbientPing className="bg-accent" baseOpacity={0.6} />}
                  <span
                    className={`relative size-1.5 rounded-pill ${
                      unread > 0 ? "bg-accent shadow-[0_0_8px_var(--accent)]" : "bg-on-hero/40"
                    }`}
                  />
                </span>
                <span>{t("home.deck.expand")}</span>
                {unread > 0 && (
                  <span aria-hidden className="lumi-num text-accent-text">
                    {unread}
                  </span>
                )}
                <ChevronUp className="size-4 text-on-hero-muted" aria-hidden />
              </m.span>
            </m.button>
          ) : (
            <m.aside
              key="panel"
              layoutId={DECK_LAYOUT_ID}
              layoutDependency={collapsed}
              transition={spring.silky}
              exit={DECK_EXIT}
              style={{ borderRadius: PANEL_RADIUS }}
              aria-label={t("home.deck.label")}
              className="lumi-mat-float absolute bottom-0 left-0 z-(--z-hud) flex h-[128px] w-[min(440px,100%)] overflow-hidden rounded-panel text-on-hero"
            >
              <DeckPanelBody>
                {/* 左侧视觉区 */}
                <div
                  onMouseEnter={() => setHovered(true)}
                  onMouseLeave={() => setHovered(false)}
                  className="relative w-[144px] shrink-0 overflow-hidden bg-mat-well"
                >
                  {tab === "news" && (
                    <>
                      <AnimatePresence mode="wait" initial={false}>
                        <m.div
                          key={activeNews?.id ?? "empty"}
                          initial={{ opacity: 0, x: 10 }}
                          animate={{ opacity: 1, x: 0 }}
                          exit={{ opacity: 0, x: -10 }}
                          transition={{ duration: duration.enter, ease: ease.out }}
                          className="size-full"
                        >
                          {activeNewsLink ? (
                            <button
                              type="button"
                              aria-label={activeNews?.title ?? t("home.deck.tabs.news")}
                              onClick={() => void openUrl(activeNewsLink)}
                              className="group relative block size-full cursor-pointer text-left"
                            >
                              {coverVisual}
                            </button>
                          ) : (
                            coverVisual
                          )}
                        </m.div>
                      </AnimatePresence>
                      {headlines.length >= 2 && (
                        <div className="absolute inset-x-0 bottom-2 z-10 flex items-center justify-center gap-1.5">
                          {headlines.map((entry, idx) => {
                            const active = idx === activeSlideIndex;
                            return (
                              // 宽度变化交给 Motion 的 layout（只动 transform，不重排）
                              <m.button
                                key={entry.id}
                                layout
                                layoutDependency={activeSlideIndex}
                                transition={spring.snap}
                                type="button"
                                aria-label={t("home.deck.newsSlide", { n: idx + 1 })}
                                onClick={() => setNewsIndex(idx)}
                                style={{ borderRadius: 999 }}
                                className={`h-1.5 cursor-pointer transition-colors duration-(--motion-press) ${
                                  active
                                    ? "w-4 bg-accent"
                                    : "w-1.5 bg-on-hero/45 hover:bg-on-hero/75"
                                }`}
                              />
                            );
                          })}
                        </div>
                      )}
                    </>
                  )}

                  {tab === "spark" && (
                    <HoverHint hint={t("weekly.menu")} className="block size-full">
                      <button
                        type="button"
                        aria-label={t("weekly.menu")}
                        onClick={() => useAppStore.getState().setWeeklyReportOpen(true)}
                        className="flex size-full cursor-pointer flex-col justify-between p-2.5 text-left transition-colors duration-(--motion-press) hover:bg-hero-chip-hover/60"
                      >
                        <div className="flex items-center justify-between gap-1">
                          <span className="lumi-num font-semibold text-on-hero text-xs">
                            {todayLabel}
                          </span>
                          <BarChart3 className="size-4 text-accent" aria-hidden />
                        </div>
                        <div className="flex h-8 items-end gap-1">
                          {dailyBars.map((day) => {
                            const secs = day.seconds ?? 0;
                            const pct =
                              secs > 0
                                ? Math.max(22, Math.round((secs / maxDaySeconds) * 100))
                                : 14;
                            return (
                              <div key={day.dateLabel} className="flex h-full flex-1 items-end">
                                <m.span
                                  layout
                                  layoutDependency={pct}
                                  transition={{ duration: duration.enter, ease: ease.out }}
                                  style={{ height: `${pct}%` }}
                                  className={`w-full rounded-t-badge ${
                                    secs > 0 ? "bg-accent" : "bg-hero-chip-line/70"
                                  }`}
                                />
                              </div>
                            );
                          })}
                        </div>
                        <span className="lumi-num truncate font-medium text-2xs text-on-hero-muted">
                          {formatWeeklyTotal(weekly?.totalSeconds ?? 0, t)}
                        </span>
                      </button>
                    </HoverHint>
                  )}
                </div>

                {/* 右侧内容区 */}
                <div className="flex min-w-0 flex-1 flex-col px-3.5 py-2">
                  <div className="flex items-center justify-between gap-2 border-line-subtle border-b">
                    <Tabs
                      size="sm"
                      label={t("home.deck.label")}
                      value={tab}
                      onChange={setTab}
                      options={TABS.map((item) => ({ value: item.id, label: t(item.labelKey) }))}
                    />
                    <HoverHint hint={t("home.deck.collapse")}>
                      <button
                        type="button"
                        aria-label={t("home.deck.collapse")}
                        aria-expanded={true}
                        onClick={() => toggleCollapsed(true)}
                        className="mb-1 grid size-5 shrink-0 cursor-pointer place-items-center rounded-pill text-on-hero-muted transition-[background-color,color,scale] duration-(--motion-press) hover:bg-hero-chip-hover hover:text-on-hero lumi-press"
                      >
                        <ChevronDown className="size-4" aria-hidden />
                      </button>
                    </HoverHint>
                  </div>

                  <div className="mt-1.5 flex min-h-0 flex-1 flex-col overflow-hidden">
                    {tab === "news" && (
                      <>
                        {newsLoading && headlines.length === 0 ? (
                          <div className="flex flex-col gap-1.5 py-0.5">
                            <span className="h-4 w-full lumi-skeleton rounded-badge bg-placeholder" />
                            <span className="h-4 w-5/6 lumi-skeleton rounded-badge bg-placeholder" />
                            <span className="h-4 w-2/3 lumi-skeleton rounded-badge bg-placeholder" />
                          </div>
                        ) : visibleNews.length === 0 ? (
                          <p className="my-auto text-on-hero-muted text-xs">
                            {t("home.deck.newsEmpty")}
                          </p>
                        ) : (
                          <div
                            onMouseEnter={() => setHovered(true)}
                            onMouseLeave={() => setHovered(false)}
                            className="flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto pr-0.5"
                          >
                            {visibleNews.map((entry, idx) => {
                              const active = idx < headlines.length && idx === activeSlideIndex;
                              const safeLink = entry.link?.startsWith("https://")
                                ? entry.link
                                : null;
                              return (
                                <button
                                  key={entry.id}
                                  type="button"
                                  disabled={!safeLink}
                                  onMouseEnter={() => {
                                    if (idx < headlines.length) setNewsIndex(idx);
                                  }}
                                  onClick={() => {
                                    if (safeLink) void openUrl(safeLink);
                                  }}
                                  className={`flex w-full shrink-0 items-center justify-between gap-2 rounded-badge px-1.5 py-0.5 text-left transition-colors duration-(--motion-press) ${
                                    safeLink
                                      ? "cursor-pointer hover:bg-surface-hover"
                                      : "cursor-default"
                                  } ${active ? "bg-surface-hover" : ""}`}
                                >
                                  <Tag className="px-1.5">
                                    {t(`home.deck.kinds.${newsKind(entry.category)}`)}
                                  </Tag>
                                  <HoverHint
                                    hint={
                                      entry.summary
                                        ? `${entry.title}\n\n${entry.summary}`
                                        : entry.title
                                    }
                                    className="min-w-0 flex-1 truncate font-medium text-on-hero text-xs"
                                  >
                                    {entry.title}
                                  </HoverHint>
                                  <span className="lumi-num shrink-0 text-2xs text-on-hero-muted">
                                    {formatShortDate(entry.date)}
                                  </span>
                                </button>
                              );
                            })}
                          </div>
                        )}
                      </>
                    )}

                    {tab === "spark" && (
                      <div className="flex min-h-0 flex-1 flex-col justify-between">
                        <Truncated
                          as="p"
                          text={challengeText}
                          className="line-clamp-2 font-medium text-on-hero text-xs leading-snug"
                        />
                        <div className="flex items-center justify-between gap-2">
                          <span className="lumi-num min-w-0 truncate text-2xs text-on-hero-muted">
                            {instanceInsight}
                          </span>
                          {world && (
                            <button
                              type="button"
                              disabled={addingTodo}
                              onClick={() => void handleAddTodo()}
                              className="inline-flex h-6 shrink-0 cursor-pointer items-center rounded-badge border border-line-accent/60 bg-accent-soft px-2 font-medium text-2xs text-on-hero lumi-press transition-[background-color,scale,opacity] duration-(--motion-press) hover:bg-accent/35 disabled:pointer-events-none disabled:opacity-50"
                            >
                              {t("home.deck.addTodo")}
                            </button>
                          )}
                        </div>
                      </div>
                    )}
                  </div>
                </div>
              </DeckPanelBody>
            </m.aside>
          )}
        </AnimatePresence>
      </div>
    </LayoutGroup>
  );
}

/** 面板里的内容在变形快结束时再淡入（变形途中被拉伸的字不好看） */
function DeckPanelBody({ children }: { children: ReactNode }) {
  return (
    <m.div
      className="flex min-w-0 flex-1"
      initial={{ opacity: 0 }}
      animate={{ opacity: 1, transition: { delay: 0.12, duration: 0.2 } }}
    >
      {children}
    </m.div>
  );
}
