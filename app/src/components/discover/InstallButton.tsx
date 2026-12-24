import { Check, Download, ExternalLink, Plus } from "lucide-react";
import { AnimatePresence, m } from "motion/react";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { duration, ease, spring } from "@/lib/motion";
import { useGameStore } from "@/stores/game";
import { LumiIcon } from "../art/LumiIcon";
import type { InstallKind, InstallState } from "./useInstall";

/** 没装时按钮上写什么 */
function idleLabel(kind: InstallKind, t: (key: string) => string) {
  if (kind === "modpack") return t("discover.installPack");
  if (kind === "server") return t("discover.join");
  return t("discover.install");
}

/**
 * 安装按钮（三态 + 解析中）：安装 → 安装中（按钮底下有进度在走）→ 已安装。
 * 服务器：加入 → 已加入后变成「进入」（还能点，一点直接进服务器）。
 * 作者不许第三方下载的地图：「去下载」，点了打开 CurseForge 页面。
 * 状态切换时图标和字交叉淡入（上下各挪一点）；按钮宽度固定，不会把旁边的东西挤动。
 * 流畅模式下 MotionConfig 会关掉位移，只剩淡入淡出。
 */
export function InstallButton({
  state,
  kind,
  disabled = false,
  prominent = false,
  onClick,
}: {
  state: InstallState;
  kind: InstallKind;
  disabled?: boolean;
  /** 详情页主操作按钮：按设计规范第 5 节，单页唯一主操作使用实心主色 */
  prominent?: boolean;
  onClick: () => void;
}) {
  const { t } = useTranslation();
  const [seenKind, setSeenKind] = useState(state.kind);
  const [animated, setAnimated] = useState(false);
  if (seenKind !== state.kind) {
    setSeenKind(state.kind);
    setAnimated(true);
  }
  const liveProgress = useGameStore((s) => {
    if (state.kind !== "running" || !state.jobId) return undefined;
    const progress = s.jobs[state.jobId]?.progress;
    return progress?.total ? (progress.done ?? 0) / progress.total : null;
  });
  const runningProgress =
    state.kind === "running" ? (liveProgress !== undefined ? liveProgress : state.progress) : null;
  // 「去下载」和「安装」长得一样（都是能点的、反复出现的操作），只是字和图标不同
  const idle = state.kind === "idle" || state.kind === "manual";
  const clickable = idle || state.kind === "joined";
  const label =
    state.kind === "done"
      ? t("discover.installed")
      : state.kind === "joined"
        ? t("discover.enter")
        : state.kind === "manual"
          ? t("discover.manualDownload")
          : state.kind === "running"
            ? t("discover.installing")
            : state.kind === "busy"
              ? t("discover.resolving")
              : idleLabel(kind, t);
  const icon =
    state.kind === "done" ? (
      <Check className="size-4" aria-hidden />
    ) : state.kind === "joined" ? (
      <LumiIcon name="play" />
    ) : state.kind === "manual" ? (
      <ExternalLink className="size-4" aria-hidden />
    ) : state.kind === "idle" ? (
      kind === "modpack" || kind === "server" ? (
        <Plus className="size-4" aria-hidden />
      ) : (
        <Download className="size-4" aria-hidden />
      )
    ) : (
      <LightSpinner className="size-4" />
    );

  return (
    <button
      type="button"
      disabled={!clickable || disabled}
      aria-live="polite"
      onClick={(event) => {
        event.stopPropagation();
        onClick();
      }}
      // 颜色角色（docs/DESIGN.md 第 5 节）：每张卡上的「安装」是反复出现的操作——主色描边 + 主色字，悬停才铺浅底；
      // 「已安装」是好消息——主色浅底 + 主色字 + 勾，再加一道主色发丝边（深色里像黑曜石胶囊那样有一圈细亮边），
      // 两种一眼分得开。整页只有一个的「安装」（prominent）才是实心主色。
      className={`relative inline-flex h-9 w-28 shrink-0 cursor-pointer items-center justify-center overflow-hidden rounded-pill border font-medium text-sm lumi-press transition-[background-color,color,border-color,opacity,scale] duration-(--motion-toggle) disabled:cursor-default ${
        idle
          ? prominent
            ? "lumi-btn-solid border-transparent bg-accent text-on-accent hover:bg-accent-hover disabled:bg-hover disabled:text-fg-muted disabled:opacity-60"
            : "border-line-accent bg-transparent text-accent-text hover:bg-accent-soft disabled:border-line disabled:text-fg-muted disabled:opacity-55"
          : state.kind === "joined"
            ? /* ui-allow: hand-selection 「已加入」是做完了的好消息，不是选中 */ "border-line-accent bg-accent-soft text-accent-text hover:bg-accent hover:text-on-accent"
            : /* ui-allow: hand-selection 「已安装」是做完了的好消息，不是选中 */ "border-line-accent/70 bg-accent-soft text-accent-text"
      }`}
    >
      {runningProgress !== null && (
        <span
          aria-hidden
          className="lumi-install-fill absolute inset-0 origin-left bg-linear-to-r from-accent/15 to-accent/40"
          style={{ transform: `scaleX(${runningProgress})` }}
        />
      )}
      {animated ? (
        <AnimatePresence mode="popLayout">
          <m.span
            key={state.kind}
            className="relative inline-flex items-center gap-1.5"
            initial={{ opacity: 0, y: 8, scale: state.kind === "done" ? 0.85 : 1 }}
            animate={{
              opacity: 1,
              y: 0,
              scale: 1,
              transition: state.kind === "done" ? spring.ritual : spring.snap,
            }}
            exit={{ opacity: 0, y: -8, transition: { duration: duration.press, ease: ease.in } }}
          >
            {icon}
            {label}
          </m.span>
        </AnimatePresence>
      ) : (
        <span className="relative inline-flex items-center gap-1.5">
          {icon}
          {label}
        </span>
      )}
    </button>
  );
}
