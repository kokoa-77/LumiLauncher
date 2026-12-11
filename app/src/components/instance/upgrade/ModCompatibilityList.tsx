import { useVirtualizer } from "@tanstack/react-virtual";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  ArrowUpCircle,
  CircleAlert,
  CircleCheck,
  ExternalLink,
  Lock,
  Package,
  PauseCircle,
  ShieldAlert,
} from "lucide-react";
import { useRef } from "react";
import { useTranslation } from "react-i18next";
import type { LoaderRef, ModUpgradeAction, ModUpgradeItem, ModUpgradeStatus } from "@/lib/bindings";
import { LOADER_LABELS, parseLoaderLabel } from "@/lib/loaders";
import { HoverHint, Truncated } from "../../ui/HoverCard";

export function parseCurrentLoader(label: string | null): LoaderRef | null {
  return parseLoaderLabel(label);
}

export function formatLoader(loader: LoaderRef | null, vanillaLabel: string): string {
  return loader ? `${LOADER_LABELS[loader.kind]} ${loader.version}` : vanillaLabel;
}

export function defaultActionFor(
  item: ModUpgradeItem,
  updateMods: boolean,
  disableIncompatible: boolean,
): ModUpgradeAction {
  if (item.status === "upgradable") return updateMods ? "upgrade" : "keep";
  if (item.status === "incompatible") return disableIncompatible ? "disable" : "keep";
  return "keep";
}

function StatusBadge({ status }: { status: ModUpgradeStatus }) {
  const { t } = useTranslation();
  const tone =
    status === "incompatible"
      ? "text-danger"
      : status === "upgradable" || status === "compatible"
        ? "text-accent-text"
        : "text-fg-muted";
  const Icon =
    status === "incompatible"
      ? CircleAlert
      : status === "upgradable"
        ? ArrowUpCircle
        : status === "compatible"
          ? CircleCheck
          : status === "locked"
            ? Lock
            : status === "disabled"
              ? PauseCircle
              : ShieldAlert;

  return (
    <span className={`inline-flex shrink-0 items-center gap-1 text-xs ${tone}`}>
      <Icon className="size-4" aria-hidden />
      {t(`upgrade.status.${status}`)}
    </span>
  );
}

function ActionButton({
  item,
  action,
  overridden,
  onChange,
}: {
  item: ModUpgradeItem;
  action: ModUpgradeAction;
  overridden: boolean;
  onChange: (next: ModUpgradeAction) => void;
}) {
  const { t } = useTranslation();
  if (item.status === "disabled") return null;

  const options: ModUpgradeAction[] =
    item.status === "upgradable" ? ["upgrade", "keep", "disable"] : ["keep", "disable"];

  const nextAction = () => {
    const idx = options.indexOf(action);
    const next = options[(idx + 1) % options.length] ?? "keep";
    onChange(next);
  };

  /** 这个模组要做的事（不是选中）：升级是好消息（主色），停用是危险（红），保留是灰色信息 */
  const tone = {
    upgrade: "border-line-accent bg-accent-soft text-accent-text",
    disable: "border-danger/40 bg-danger/10 text-danger",
    keep: "border-line bg-bg text-fg-muted",
  }[action];

  return (
    <HoverHint hint={t("upgrade.action.cycleHint")}>
      <button
        type="button"
        onClick={nextAction}
        className={`inline-flex h-6 shrink-0 items-center gap-1 rounded-pill border px-2 text-xs transition-colors duration-(--motion-press) hover:brightness-110 ${tone} ${
          overridden ? "font-medium" : ""
        }`}
      >
        {t(`upgrade.action.${action}`)}
      </button>
    </HoverHint>
  );
}

/** 虚拟滚动的模组兼容列表（支持百级以上模组流畅浏览、图标与中文名展示、单条动作覆写） */
export function ModCompatibilityList({
  mods,
  updateMods,
  disableIncompatible,
  modActions,
  onAction,
}: {
  mods: ModUpgradeItem[];
  updateMods: boolean;
  disableIncompatible: boolean;
  modActions: Record<string, ModUpgradeAction>;
  onAction: (fileName: string, action: ModUpgradeAction) => void;
}) {
  const { t, i18n } = useTranslation();
  const isZh = i18n.language === "zh-CN";
  const scrollRef = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    count: mods.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 54,
    overscan: 6,
  });

  if (mods.length === 0) {
    return (
      <div className="rounded-panel lumi-mat-card px-4 py-6 text-center text-fg-muted text-sm">
        {t("upgrade.filter.empty")}
      </div>
    );
  }

  return (
    <div ref={scrollRef} className="max-h-60 overflow-y-auto rounded-panel lumi-mat-card">
      <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
        {virtualizer.getVirtualItems().map((row) => {
          const item = mods[row.index];
          if (!item) return null;
          const primaryTitle = isZh && item.titleZh ? item.titleZh : item.title;
          const secondaryTitle =
            isZh && item.titleZh && item.titleZh !== item.title ? item.title : null;
          const defAction = defaultActionFor(item, updateMods, disableIncompatible);
          const effective = modActions[item.fileName] ?? defAction;
          const overridden =
            modActions[item.fileName] !== undefined && modActions[item.fileName] !== defAction;
          return (
            <div
              key={item.fileName}
              style={{
                position: "absolute",
                top: 0,
                left: 0,
                width: "100%",
                height: row.size,
                transform: `translateY(${row.start}px)`,
              }}
              className="flex items-center justify-between gap-2.5 border-line/60 border-b px-3 text-sm last:border-b-0"
            >
              <div className="flex min-w-0 flex-1 items-center gap-2.5">
                {item.iconUrl ? (
                  <img
                    src={item.iconUrl}
                    alt=""
                    loading="lazy"
                    className="size-7 shrink-0 rounded-pill object-cover"
                  />
                ) : (
                  <span className="grid size-7 shrink-0 place-items-center rounded-pill bg-bg text-fg-muted">
                    <Package className="size-4" aria-hidden />
                  </span>
                )}
                <div className="min-w-0 flex-1">
                  <div className="flex items-baseline gap-1.5">
                    <Truncated className="block truncate font-medium" text={primaryTitle} />
                    {secondaryTitle && (
                      <span className="hidden truncate text-fg-muted text-xs sm:inline">
                        {secondaryTitle}
                      </span>
                    )}
                  </div>
                  <div className="flex items-center gap-2 text-fg-muted text-xs tabular-nums">
                    {(item.currentVersion || item.targetVersion) && (
                      <span className="truncate">
                        {item.currentVersion ?? "—"}
                        {item.targetVersion ? ` → ${item.targetVersion}` : ""}
                      </span>
                    )}
                    {item.delivery === "manual" && (
                      <span className="shrink-0 text-accent-text">{t("upgrade.manualBadge")}</span>
                    )}
                  </div>
                </div>
              </div>

              <div className="flex shrink-0 items-center gap-2">
                <StatusBadge status={item.status} />
                {item.delivery === "manual" && item.pageUrl && (
                  <HoverHint hint={t("upgrade.openDownloadPage")}>
                    <button
                      type="button"
                      aria-label={t("upgrade.openDownloadPage")}
                      onClick={() => {
                        if (item.pageUrl) void openUrl(item.pageUrl);
                      }}
                      className="grid size-6 place-items-center rounded-pill border border-line text-fg-muted transition-colors duration-(--motion-press) hover:text-fg"
                    >
                      <ExternalLink className="size-3" aria-hidden />
                    </button>
                  </HoverHint>
                )}
                <ActionButton
                  item={item}
                  action={effective}
                  overridden={overridden}
                  onChange={(next) => onAction(item.fileName, next)}
                />
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
