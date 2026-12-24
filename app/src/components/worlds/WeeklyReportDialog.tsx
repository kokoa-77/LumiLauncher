import type { TFunction } from "i18next";
import { BarChart3, Clock, Download, Globe, Layers } from "lucide-react";
import { lazy, Suspense, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { Dialog } from "@/components/ui/Dialog";
import { EmptyState } from "@/components/ui/EmptyState";
import { HoverHint } from "@/components/ui/HoverCard";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Segmented } from "@/components/ui/Segmented";
import { unwrap } from "@/lib/api";
import { commands, type WeeklyReport } from "@/lib/bindings";
import { readCanvasColors } from "@/lib/canvasPalette";
import { reportError } from "@/lib/report";
import { useAppStore } from "@/stores/app";

const PlayHeatmapCard = lazy(async () => ({
  default: (await import("@/components/PlayHeatmapCard")).PlayHeatmapCard,
}));

type ReportTheme = "dark" | "light";

function formatDuration(totalSeconds: number, t: TFunction): string {
  const mins = Math.max(0, Math.round(totalSeconds / 60));
  if (mins < 60) return t("weekly.minutes", { n: mins });
  const hours = Math.floor(mins / 60);
  const rem = mins % 60;
  return rem > 0 ? t("weekly.hoursMinutes", { h: hours, m: rem }) : t("weekly.hours", { h: hours });
}

/**
 * 纯本地 7 日游玩周报弹窗（零网络请求）：
 * 展示最近 7 天游玩柱状图、Top 实例 / Top 世界与明暗卡片 PNG 导出。
 */
export function WeeklyReportDialog() {
  const { t } = useTranslation();
  const open = useAppStore((s) => s.weeklyReportOpen);
  const setOpen = useAppStore((s) => s.setWeeklyReportOpen);
  const [report, setReport] = useState<WeeklyReport | null>(null);
  const [theme, setTheme] = useState<ReportTheme>("dark");
  const [exporting, setExporting] = useState(false);

  useEffect(() => {
    if (!open) return;
    let cancelled = false;
    setReport(null);
    commands
      .statsWeeklyReport(-new Date().getTimezoneOffset())
      .then((data) => {
        if (!cancelled) setReport(data);
      })
      .catch((error: unknown) => {
        if (!cancelled)
          setReport({
            totalSeconds: 0,
            sessionCount: 0,
            longestSessionSecs: 0,
            daily: [],
            topInstances: [],
            topWorlds: [],
          });
        reportError(error, "读取本地游玩周报");
      });
    return () => {
      cancelled = true;
    };
  }, [open]);

  const maxDaySeconds = Math.max(1, ...(report?.daily.map((d) => d.seconds ?? 0) ?? [1]));

  const exportCard = async () => {
    if (!report || exporting) return;
    setExporting(true);
    try {
      const canvas = document.createElement("canvas");
      canvas.width = 1200;
      canvas.height = 675;
      const ctx = canvas.getContext("2d");
      if (!ctx) return;

      // 周报卡的配色在 tokens.css（--report-*），按卡片选的深浅算成画布能用的颜色
      const { bg, surface, line, fg, muted, accent } = readCanvasColors(theme, {
        bg: "var(--report-bg)",
        surface: "var(--report-surface)",
        line: "var(--report-line)",
        fg: "var(--report-fg)",
        muted: "var(--report-muted)",
        accent: "var(--accent)",
      });

      ctx.fillStyle = bg;
      ctx.fillRect(0, 0, canvas.width, canvas.height);

      const glow = ctx.createRadialGradient(180, 40, 20, 180, 40, 520);
      glow.addColorStop(0, accent);
      glow.addColorStop(1, "transparent");
      ctx.save();
      ctx.globalAlpha = theme === "dark" ? 0.14 : 0.08;
      ctx.fillStyle = glow;
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      ctx.restore();

      ctx.fillStyle = fg;
      ctx.font = '700 36px "Segoe UI Variable", "Microsoft YaHei UI", system-ui, sans-serif';
      ctx.fillText(t("weekly.cardHeader"), 56, 76);

      // 顶部 3 枚圆角 KPI 指标卡
      const kpis = [
        { label: t("weekly.total"), value: formatDuration(report.totalSeconds ?? 0, t) },
        {
          label: t("weekly.sessionTitle"),
          value: t("weekly.sessions", { n: report.sessionCount }),
        },
        {
          label: t("weekly.longest"),
          value: formatDuration(report.longestSessionSecs ?? 0, t),
        },
      ];
      kpis.forEach((kpi, idx) => {
        const kx = 56 + idx * 368;
        ctx.fillStyle = surface;
        ctx.beginPath();
        ctx.roundRect(kx, 102, 352, 82, 14);
        ctx.fill();
        ctx.strokeStyle = line;
        ctx.lineWidth = 1;
        ctx.stroke();

        ctx.fillStyle = muted;
        ctx.font = '500 15px "Segoe UI Variable", "Microsoft YaHei UI", system-ui, sans-serif';
        ctx.fillText(kpi.label, kx + 20, 132);
        ctx.fillStyle = fg;
        ctx.font = '700 24px "Segoe UI Variable", "Microsoft YaHei UI", system-ui, sans-serif';
        ctx.fillText(kpi.value, kx + 20, 167, 312);
      });

      // 7 日圆角柱状图面板
      ctx.fillStyle = surface;
      ctx.beginPath();
      ctx.roundRect(56, 206, 1088, 256, 16);
      ctx.fill();
      ctx.strokeStyle = line;
      ctx.stroke();

      const barAreaW = 1000;
      const colW = barAreaW / Math.max(1, report.daily.length);
      report.daily.forEach((day, i) => {
        const val = day.seconds ?? 0;
        const barH = val > 0 ? Math.max(12, Math.round((val / maxDaySeconds) * 158)) : 6;
        const x = 100 + i * colW + (colW - 44) / 2;
        const y = 402 - barH;
        ctx.fillStyle = val > 0 ? accent : line;
        ctx.beginPath();
        ctx.roundRect(x, y, 44, barH, [8, 8, 2, 2]);
        ctx.fill();
        ctx.fillStyle = muted;
        ctx.font = '500 15px "Segoe UI Variable", system-ui, sans-serif';
        ctx.fillText(day.dateLabel, x + 2, 434);
      });

      const topInst = report.topInstances[0]?.name ?? "-";
      const topWorld = report.topWorlds[0]?.name ?? "-";
      const summaries = [
        { label: t("weekly.topInstance"), value: topInst },
        { label: t("weekly.topWorld"), value: topWorld },
      ];
      summaries.forEach((item, idx) => {
        const sx = 56 + idx * 554;
        ctx.fillStyle = surface;
        ctx.beginPath();
        ctx.roundRect(sx, 484, 534, 96, 14);
        ctx.fill();
        ctx.strokeStyle = line;
        ctx.stroke();

        ctx.fillStyle = muted;
        ctx.font = '500 15px "Segoe UI Variable", "Microsoft YaHei UI", system-ui, sans-serif';
        ctx.fillText(item.label, sx + 22, 518);
        ctx.fillStyle = fg;
        ctx.font = '600 22px "Segoe UI Variable", "Microsoft YaHei UI", system-ui, sans-serif';
        ctx.fillText(item.value, sx + 22, 554, 490);
      });

      ctx.fillStyle = muted;
      ctx.font = '500 15px "Segoe UI Variable", system-ui, sans-serif';
      ctx.fillText("Lumi Launcher · Local Stats", 56, 628);

      const dataUrl = canvas.toDataURL("image/png");
      const saved = unwrap(await commands.worldsSaveShareCard("lumi-weekly-report.png", dataUrl));
      if (saved) toast.success(t("weekly.exported"));
    } catch (error) {
      reportError(error, "导出游玩周报卡片");
    } finally {
      setExporting(false);
    }
  };

  return (
    <Dialog
      open={open}
      onClose={() => setOpen(false)}
      title={t("weekly.title")}
      wide
      footer={
        <>
          {report && report.sessionCount > 0 && (
            <div className="mr-auto flex items-center gap-2">
              <Segmented<ReportTheme>
                label={t("weekly.cardTheme")}
                size="sm"
                value={theme}
                onChange={setTheme}
                options={[
                  { value: "dark", label: t("shareCard.themeDark") },
                  { value: "light", label: t("shareCard.themeLight") },
                ]}
              />
            </div>
          )}
          {report && report.sessionCount > 0 && (
            <Button variant="secondary" disabled={exporting} onClick={() => void exportCard()}>
              <Download className="size-4" aria-hidden />
              {t("weekly.export")}
            </Button>
          )}
          <Button variant="primary" onClick={() => setOpen(false)}>
            {t("common.close")}
          </Button>
        </>
      }
    >
      {report === null ? (
        <div className="flex h-48 items-center justify-center">
          <LightSpinner className="size-6 text-accent" />
        </div>
      ) : (
        <div className="flex flex-col gap-4">
          {report.sessionCount === 0 ? (
            <EmptyState icon={BarChart3} title={t("weekly.empty")} hint={t("weekly.emptyHint")} />
          ) : (
            <>
              <div className="grid grid-cols-3 gap-3">
                <div className="rounded-panel lumi-mat-well p-3">
                  <p className="flex items-center gap-1.5 text-fg-muted text-xs">
                    <Clock className="size-4" aria-hidden />
                    {t("weekly.total")}
                  </p>
                  <p className="mt-1 font-semibold text-lg tabular-nums">
                    {formatDuration(report.totalSeconds ?? 0, t)}
                  </p>
                </div>
                <div className="rounded-panel lumi-mat-well p-3">
                  <p className="flex items-center gap-1.5 text-fg-muted text-xs">
                    <Layers className="size-4" aria-hidden />
                    {t("weekly.sessionTitle")}
                  </p>
                  <p className="mt-1 font-semibold text-lg tabular-nums">
                    {t("weekly.sessions", { n: report.sessionCount })}
                  </p>
                </div>
                <div className="rounded-panel lumi-mat-well p-3">
                  <p className="flex items-center gap-1.5 text-fg-muted text-xs">
                    <Globe className="size-4" aria-hidden />
                    {t("weekly.longest")}
                  </p>
                  <p className="mt-1 font-semibold text-lg tabular-nums">
                    {formatDuration(report.longestSessionSecs ?? 0, t)}
                  </p>
                </div>
              </div>

              <div className="rounded-panel lumi-mat-well p-4">
                <div className="grid h-36 grid-cols-7 items-end gap-2">
                  {report.daily.map((day) => {
                    const secs = day.seconds ?? 0;
                    const pct =
                      secs > 0 ? Math.max(8, Math.round((secs / maxDaySeconds) * 100)) : 4;
                    return (
                      <div
                        key={day.dateLabel}
                        className="flex h-full flex-col items-center justify-end gap-1.5"
                      >
                        <div className="flex w-full flex-1 items-end justify-center">
                          <HoverHint
                            hint={formatDuration(secs, t)}
                            className="flex h-full items-end"
                          >
                            <div
                              style={{ height: `${pct}%` }}
                              aria-label={`${day.dateLabel}: ${formatDuration(secs, t)}`}
                              className={`w-6 rounded-t-badge ${secs > 0 ? "bg-accent" : "bg-line"}`}
                            />
                          </HoverHint>
                        </div>
                        <span className="text-2xs text-fg-muted tabular-nums">{day.dateLabel}</span>
                      </div>
                    );
                  })}
                </div>
              </div>

              <div className="grid grid-cols-2 gap-3 text-sm">
                <div className="rounded-panel lumi-mat-card p-3">
                  <p className="mb-2 font-medium text-fg-muted text-xs">
                    {t("weekly.topInstance")}
                  </p>
                  {report.topInstances.length === 0 ? (
                    <p className="text-fg-muted text-xs">-</p>
                  ) : (
                    <ul className="space-y-1">
                      {report.topInstances.map((item) => (
                        <li
                          key={item.name}
                          className="flex items-center justify-between gap-2 text-xs"
                        >
                          <span className="truncate font-medium">{item.name}</span>
                          <span className="shrink-0 text-fg-muted tabular-nums">
                            {formatDuration(item.seconds ?? 0, t)}
                          </span>
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
                <div className="rounded-panel lumi-mat-card p-3">
                  <p className="mb-2 font-medium text-fg-muted text-xs">{t("weekly.topWorld")}</p>
                  {report.topWorlds.length === 0 ? (
                    <p className="text-fg-muted text-xs">-</p>
                  ) : (
                    <ul className="space-y-1">
                      {report.topWorlds.map((item) => (
                        <li
                          key={item.name}
                          className="flex items-center justify-between gap-2 text-xs"
                        >
                          <span className="truncate font-medium">{item.name}</span>
                          <span className="shrink-0 text-fg-muted tabular-nums">
                            {formatDuration(item.seconds ?? 0, t)}
                          </span>
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              </div>
            </>
          )}
          <Suspense fallback={null}>
            <PlayHeatmapCard open={open} />
          </Suspense>
          <p className="text-center text-fg-muted text-xs">{t("weekly.localNote")}</p>
        </div>
      )}
    </Dialog>
  );
}
