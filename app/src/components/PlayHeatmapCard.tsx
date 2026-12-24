import type { TFunction } from "i18next";
import { CalendarDays } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Segmented } from "@/components/ui/Segmented";
import { commands, type PlayHeatmapDay } from "@/lib/bindings";
import { getUiLanguage } from "@/lib/i18n";
import { logError } from "@/lib/report";

type HeatmapRange = "12w" | "1y";

const RANGE_DAYS: Record<HeatmapRange, number> = {
  "12w": 84,
  "1y": 365,
};

/** 5 档活动强度填充：全部经 Lumi 3.4 语义 CSS 变量与 color-mix 派生，零手写色值 */
const LEVEL_FILLS = [
  "var(--surface-chip)",
  "color-mix(in srgb, var(--accent) 26%, var(--surface-chip))",
  "color-mix(in srgb, var(--accent) 50%, var(--surface-chip))",
  "color-mix(in srgb, var(--accent) 75%, var(--surface-chip))",
  "var(--accent)",
] as const;

function formatHeatmapDuration(totalSeconds: number, t: TFunction): string {
  if (totalSeconds <= 0) return t("weekly.heatmap.noPlay");
  const mins = Math.max(1, Math.round(totalSeconds / 60));
  if (mins < 60) return t("weekly.minutes", { n: mins });
  const hours = Math.floor(mins / 60);
  const rem = mins % 60;
  return rem > 0 ? t("weekly.hoursMinutes", { h: hours, m: rem }) : t("weekly.hours", { h: hours });
}

function parseIsoParts(dateStr: string): {
  year: number;
  month: number;
  day: number;
  monIdx: number;
} {
  const [yStr, mStr, dStr] = dateStr.split("-");
  const year = Number(yStr) || 1970;
  const month = Number(mStr) || 1;
  const day = Number(dStr) || 1;
  // 0 = 周一 .. 6 = 周日（UTC 计算避免本地时区偏移导致跨日）
  const utcDay = new Date(Date.UTC(year, month - 1, day)).getUTCDay();
  const monIdx = (utcDay + 6) % 7;
  return { year, month, day, monIdx };
}

function formatMonthLabel(year: number, month: number): string {
  const lang = getUiLanguage();
  if (lang.toLowerCase().startsWith("zh")) return `${month}月`;
  return new Date(Date.UTC(year, month - 1, 1)).toLocaleString("en", {
    month: "short",
    timeZone: "UTC",
  });
}

function formatDateDisplay(dateStr: string): string {
  const { year, month, day } = parseIsoParts(dateStr);
  const lang = getUiLanguage();
  if (lang.toLowerCase().startsWith("zh")) {
    return `${year}年${month}月${day}日`;
  }
  return new Date(Date.UTC(year, month - 1, day)).toLocaleDateString("en", {
    year: "numeric",
    month: "short",
    day: "numeric",
    timeZone: "UTC",
  });
}

function intensityLevel(secs: number, maxSecs: number): 0 | 1 | 2 | 3 | 4 {
  if (secs <= 0) return 0;
  const scale = Math.max(maxSecs, 1800);
  const ratio = secs / scale;
  if (ratio <= 0.25) return 1;
  if (ratio <= 0.5) return 2;
  if (ratio <= 0.75) return 3;
  return 4;
}

interface HeatmapCell {
  day: PlayHeatmapDay;
  secs: number;
  level: 0 | 1 | 2 | 3 | 4;
  col: number;
  row: number;
}

/**
 * 纯本地游玩日历热力图卡片（零新依赖纯 SVG，按需懒加载于周报弹窗内）。
 * 支持「近 12 周 / 近一年」切换、小窗横向滚动、明暗双主题语义色阶及鼠标/键盘悬停聚焦详情栏。
 */
export function PlayHeatmapCard({ open }: { open: boolean }) {
  const { t } = useTranslation();
  const [range, setRange] = useState<HeatmapRange>("12w");
  const [days, setDays] = useState<PlayHeatmapDay[] | null>(null);
  const [activeDay, setActiveDay] = useState<PlayHeatmapDay | null>(null);
  const scrollRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setDays(null);
    setActiveDay(null);
    commands
      .statsPlayHeatmap(RANGE_DAYS[range], -new Date().getTimezoneOffset())
      .then((list) => {
        if (!cancelled) setDays(list);
      })
      .catch((error: unknown) => {
        logError(error, "读取游玩日历热力图");
        if (!cancelled) setDays([]);
      });
    return () => {
      cancelled = true;
    };
  }, [open, range]);

  const calendar = useMemo(() => {
    const list = days ?? [];
    let totalSecs = 0;
    let activeDays = 0;
    let maxSecs = 0;
    for (const item of list) {
      const secs = item.playSecs ?? 0;
      totalSecs += secs;
      if (secs > 0 || item.sessions > 0) activeDays += 1;
      if (secs > maxSecs) maxSecs = secs;
    }

    if (list.length === 0) {
      return {
        cells: [] as HeatmapCell[],
        weekCount: 0,
        monthLabels: [] as { col: number; label: string }[],
        totalSecs,
        activeDays,
      };
    }

    const first = parseIsoParts(list[0]?.date ?? "1970-01-01");
    const cells: HeatmapCell[] = [];
    const monthLabels: { col: number; label: string }[] = [];
    let lastMonthKey = "";
    let lastMonthCol = -4;

    list.forEach((day, idx) => {
      const offset = first.monIdx + idx;
      const col = Math.floor(offset / 7);
      const row = offset % 7;
      const secs = day.playSecs ?? 0;
      const parts = parseIsoParts(day.date);
      const monthKey = `${parts.year}-${parts.month}`;
      if (monthKey !== lastMonthKey && col - lastMonthCol >= 3) {
        monthLabels.push({ col, label: formatMonthLabel(parts.year, parts.month) });
        lastMonthKey = monthKey;
        lastMonthCol = col;
      } else if (monthKey !== lastMonthKey) {
        lastMonthKey = monthKey;
      }
      cells.push({
        day,
        secs,
        level: intensityLevel(secs, maxSecs),
        col,
        row,
      });
    });

    const weekCount = cells.length > 0 ? (cells[cells.length - 1]?.col ?? 0) + 1 : 0;
    return { cells, weekCount, monthLabels, totalSecs, activeDays };
  }, [days]);

  // 切换到「近一年」或新数据就绪后，默认滚动到最右侧（最近日期）
  useEffect(() => {
    const el = scrollRef.current;
    if (!el || days === null) return;
    el.scrollLeft = el.scrollWidth;
  }, [days, range]);

  const cellSize = range === "12w" ? 13 : 10;
  const gap = 3;
  const step = cellSize + gap;
  const labelLeft = 26;
  const labelTop = 16;
  const svgWidth = labelLeft + Math.max(1, calendar.weekCount) * step + 2;
  const svgHeight = labelTop + 7 * step + 2;

  const weekdayMarks = [
    { row: 0, label: t("weekly.heatmap.weekdayMon") },
    { row: 2, label: t("weekly.heatmap.weekdayWed") },
    { row: 4, label: t("weekly.heatmap.weekdayFri") },
  ];

  const activeSecs = activeDay ? (activeDay.playSecs ?? 0) : 0;

  return (
    <section className="flex flex-col gap-3 rounded-panel lumi-mat-card p-3.5">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <CalendarDays className="size-4 shrink-0 text-accent" aria-hidden />
          <h3 className="font-medium text-fg text-sm">{t("weekly.heatmap.title")}</h3>
        </div>
        <Segmented<HeatmapRange>
          label={t("weekly.heatmap.rangeLabel")}
          size="sm"
          value={range}
          onChange={setRange}
          options={[
            { value: "12w", label: t("weekly.heatmap.range12w") },
            { value: "1y", label: t("weekly.heatmap.range1y") },
          ]}
        />
      </div>

      {days === null ? (
        <div className="flex h-28 items-center justify-center">
          <LightSpinner className="size-5 text-accent" />
        </div>
      ) : calendar.activeDays === 0 ? (
        <div className="flex flex-col items-center justify-center gap-1 rounded-row lumi-mat-well px-4 py-6 text-center">
          <p className="font-medium text-fg text-xs">{t("weekly.heatmap.empty")}</p>
          <p className="text-fg-muted text-xs">{t("weekly.heatmap.emptyHint")}</p>
        </div>
      ) : (
        <>
          <div
            ref={scrollRef}
            className="overflow-x-auto pb-1"
            onMouseLeave={() => setActiveDay(null)}
          >
            <svg
              width={svgWidth}
              height={svgHeight}
              viewBox={`0 0 ${svgWidth} ${svgHeight}`}
              role="img"
              aria-label={t("weekly.heatmap.ariaLabel", {
                days: calendar.activeDays,
                duration: formatHeatmapDuration(calendar.totalSecs, t),
              })}
              className="block select-none"
            >
              {calendar.monthLabels.map((m) => (
                <text
                  key={`${m.col}-${m.label}`}
                  x={labelLeft + m.col * step}
                  y={11}
                  fill="var(--fg-muted)"
                  fontSize="10"
                >
                  {m.label}
                </text>
              ))}
              {weekdayMarks.map((w) => (
                <text
                  key={w.row}
                  x={0}
                  y={labelTop + w.row * step + cellSize - 2}
                  fill="var(--fg-muted)"
                  fontSize="10"
                >
                  {w.label}
                </text>
              ))}
              {calendar.cells.map((cell) => {
                const selected = activeDay?.date === cell.day.date;
                const x = labelLeft + cell.col * step;
                const y = labelTop + cell.row * step;
                const cellDesc = `${formatDateDisplay(cell.day.date)} · ${formatHeatmapDuration(cell.secs, t)}${
                  cell.day.sessions > 0
                    ? ` · ${t("weekly.sessions", { n: cell.day.sessions })}`
                    : ""
                }`;
                return (
                  <rect
                    key={cell.day.date}
                    x={x}
                    y={y}
                    width={cellSize}
                    height={cellSize}
                    rx={3}
                    ry={3}
                    tabIndex={0}
                    role="button"
                    aria-label={cellDesc}
                    fill={LEVEL_FILLS[cell.level]}
                    stroke={selected ? "var(--fg)" : "var(--line-hairline)"}
                    strokeWidth={selected ? 1.5 : 0.75}
                    className="cursor-pointer outline-none"
                    onMouseEnter={() => setActiveDay(cell.day)}
                    onFocus={() => setActiveDay(cell.day)}
                    onBlur={() => setActiveDay((cur) => (cur?.date === cell.day.date ? null : cur))}
                  />
                );
              })}
            </svg>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 border-line-hairline border-t pt-2 text-xs">
            <div className="min-w-0 truncate text-fg-muted tabular-nums">
              {activeDay ? (
                <span className="text-fg">
                  {formatDateDisplay(activeDay.date)}
                  {" · "}
                  {formatHeatmapDuration(activeSecs, t)}
                  {activeDay.sessions > 0
                    ? ` · ${t("weekly.sessions", { n: activeDay.sessions })}`
                    : ""}
                </span>
              ) : (
                <span>
                  {t("weekly.heatmap.summary", {
                    days: calendar.activeDays,
                    duration: formatHeatmapDuration(calendar.totalSecs, t),
                  })}
                </span>
              )}
            </div>
            <div className="flex shrink-0 items-center gap-1.5 text-2xs text-fg-muted">
              <span>{t("weekly.heatmap.less")}</span>
              <svg width={5 * 13 - 3} height={10} viewBox={`0 0 ${5 * 13 - 3} 10`} aria-hidden>
                {LEVEL_FILLS.map((fill, idx) => (
                  <rect
                    key={fill}
                    x={idx * 13}
                    y={0}
                    width={10}
                    height={10}
                    rx={2.5}
                    ry={2.5}
                    fill={fill}
                    stroke="var(--line-hairline)"
                    strokeWidth={0.75}
                  />
                ))}
              </svg>
              <span>{t("weekly.heatmap.more")}</span>
            </div>
          </div>
        </>
      )}
    </section>
  );
}
