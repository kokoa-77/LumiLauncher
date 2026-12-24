import { FolderOpen, Pin, Trash2, Unlink } from "lucide-react";
import { m } from "motion/react";
import { memo, useMemo, useRef } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import type { InstanceSummary, WorldView } from "@/lib/bindings";
import {
  isLocalImageUrl,
  resolveCoverUrl,
  resolveInstanceAccent,
  useCoverAccent,
} from "@/lib/cover";
import { formatAgo, instanceSubtitle } from "@/lib/format";
import { useSpecularBorder } from "@/lib/interactions";
import { armCoverMorph, useIsCoverMorph } from "@/lib/routeMorph";
import { accentStyle } from "@/lib/themeEngine";
import { InstanceDefaultCover } from "./art/InstanceDefaultCover";
import { LoaderBadgeIcon } from "./art/LoaderBadgeIcon";
import { openInstanceFolder } from "./HomeHero";
import { instanceMenuItems } from "./instanceMenu";
import { PlayButton } from "./PlayButton";
import { HoverHint, Truncated } from "./ui/HoverCard";
import { Menu } from "./ui/Menu";
import { Tag } from "./ui/Tag";
import { WorldPicture } from "./WorldPicture";

/** 本地 `lumi-img://` 支持按宽度缩图，远程整合包官方图直接加载 */
export function resolveCoverSrc(url: string, width: number): string {
  return resolveCoverUrl(url, width);
}

/**
 * 实例的封面（4 级全幅高清链，告别「纯色单字」和「64×64 糊底邮票」）：
 * 1. 实例级自定义封面或整合包官方封面/图标（`instance.coverUrl`）→ 全幅铺满；
 * 2. 最近世界的高清截图、自动封面或世界自定义背景 → 全幅铺满；
 * 3. 无高清图时（含新实例与仅有 64×64 小图标的旧世界）→ 全幅微光矢量景深封面，
 *    若有世界 64×64 小图标且未手动指定预设，自动继承世界主色相（保留「随世界变色」）。
 */
const COVER_ACCENT_DEFER_MS = 280;
const COVER_CONTAIN_STYLE = { contain: "layout style paint" } as const;

export function InstanceCover({
  instance,
  world,
  width,
  className = "",
  bare = false,
  compact = false,
  shared = true,
}: {
  instance: InstanceSummary;
  world: WorldView | undefined;
  /** 进实例页时封面平滑变成横幅；同一个实例在页面上出现两次时（置顶一份、分组里一份）只给一份 */
  shared?: boolean;
  /** 只画背景：实例页横幅左侧有独立头像位，这里只铺全幅景深 */
  bare?: boolean;
  /** 列表小缩略图模式 */
  compact?: boolean;
  /** 要多宽的图（CSS 像素），后端按这个缩小 */
  width: number;
  /** 大小和定位（relative / absolute）由用的地方给 */
  className?: string;
}) {
  const hasHighResWorld = Boolean(world?.imageUrl && world.imageKind !== "icon");
  const iconAccent = useCoverAccent(
    !instance.coverUrl && !hasHighResWorld && world?.imageKind === "icon" ? world.imageUrl : null,
    !bare,
    bare ? 0 : COVER_ACCENT_DEFER_MS,
  );
  const isMorphTarget = useIsCoverMorph(instance.id);
  // 仅实例详情横幅（bare，单页唯一）或当前点击/返回的 1 张实例卡才启用共享 layoutId，其余列表卡用纯 div 零投影开销
  const useSharedMorph = bare || (shared && isMorphTarget);
  const content = instance.coverUrl ? (
    <img
      src={resolveCoverSrc(instance.coverUrl, width)}
      alt=""
      aria-hidden
      loading="lazy"
      decoding="async"
      className="absolute inset-0 size-full object-cover"
    />
  ) : hasHighResWorld && world?.imageUrl ? (
    <WorldPicture
      url={world.imageUrl}
      kind={world.imageKind}
      fit={world.imageFit}
      width={width}
      figure={!bare}
      idleSampling={!bare}
      isVideo={world.isVideo}
    />
  ) : (
    <InstanceDefaultCover
      instance={instance}
      bare={bare}
      compact={compact}
      worldHue={iconAccent?.hue}
    />
  );

  if (useSharedMorph) {
    return (
      <m.div
        layoutId={`cover-${instance.id}`}
        layoutDependency={instance.id}
        className={`overflow-hidden bg-accent-soft ${className}`}
      >
        {content}
      </m.div>
    );
  }

  return <div className={`overflow-hidden bg-accent-soft ${className}`}>{content}</div>;
}

export type InstanceViewMode = "grid" | "list";

/** 实例画廊卡片与对齐横向列表项。 */
export const InstanceTile = memo(function InstanceTile({
  instance,
  world,
  view,
  shared = true,
  virtualized = false,
  onDelete,
}: {
  instance: InstanceSummary;
  world: WorldView | undefined;
  view: InstanceViewMode;
  /** 见 `InstanceCover` 的 `shared` */
  shared?: boolean;
  /** 超 30 项虚拟化时关闭高开销逐帧追光边框 */
  virtualized?: boolean;
  /** 从实例库卡片直接删除实例或移除外部关联实例 */
  onDelete?: (instance: InstanceSummary) => void;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const isLocalCover = isLocalImageUrl(instance.coverUrl);
  // 未命中缓存的新封面延迟至 280ms 路由入场动画结束后分批空闲采样，命中缓存则首帧同步返回
  const sampled = useCoverAccent(
    isLocalCover ? instance.coverUrl : world?.imageUrl,
    true,
    COVER_ACCENT_DEFER_MS,
  );
  // 统一走 resolveInstanceAccent 与实例详情页同源取色
  const accent = resolveInstanceAccent(instance, sampled);
  const scopedStyle = useMemo(
    () => accentStyle(accent.hue, accent.chroma),
    [accent.hue, accent.chroma],
  );
  const cardRef = useRef<HTMLDivElement>(null);
  const specular = useSpecularBorder(cardRef);
  const armMorph = () => {
    if (shared) armCoverMorph(instance.id);
  };
  const open = () => {
    armMorph();
    navigate(`/instances/${encodeURIComponent(instance.id)}`);
  };
  const played = instance.lastPlayed
    ? t("instances.lastPlayed", { ago: formatAgo(instance.lastPlayed, t) })
    : t("instances.neverPlayed");
  const isCard = view !== "list";

  return (
    <div
      ref={cardRef}
      role="button"
      tabIndex={0}
      onPointerDown={(event) => {
        if (event.button === 0 && !(event.target as Element)?.closest("button")) armMorph();
      }}
      onFocus={armMorph}
      onClick={open}
      {...(!virtualized && isCard ? specular : {})}
      onKeyDown={(event) => {
        if (event.key === "Enter") open();
      }}
      style={scopedStyle}
      className={`accent-scope ${!virtualized && isCard ? "lumi-specular-card" : ""} group cursor-pointer overflow-hidden rounded-panel lumi-mat-card transition-[background-color,border-color,translate] duration-(--motion-toggle) ${
        isCard ? "flex h-full flex-col hover:-translate-y-0.5" : "flex items-center gap-3.5 p-2.5"
      }`}
    >
      <div
        style={COVER_CONTAIN_STYLE}
        className={`relative overflow-hidden ${
          isCard ? "aspect-video w-full" : "h-12 w-20 shrink-0 rounded-row"
        }`}
      >
        <div className="hover-zoom relative size-full transition-[scale] duration-(--motion-enter) ease-out group-hover:scale-[1.025]">
          <InstanceCover
            instance={instance}
            world={world}
            shared={shared}
            compact={!isCard}
            width={isCard ? 400 : 120}
            className="relative size-full"
          />
        </div>
      </div>
      <div className={`flex min-w-0 flex-1 items-center ${isCard ? "gap-3 px-3.5 py-3" : "gap-3"}`}>
        {isCard && (
          <HoverHint hint={instance.loader ?? t("create.vanilla")} className="shrink-0">
            <LoaderBadgeIcon loader={instance.loader} className="size-8 shrink-0" />
          </HoverHint>
        )}
        <div className="min-w-0 flex-1 space-y-0.5">
          <div className="flex min-w-0 items-center gap-1.5">
            {instance.pinnedAt !== null && (
              <Pin
                className="size-4 shrink-0 text-accent"
                aria-label={t("instances.pinnedBadge")}
              />
            )}
            <Truncated
              as="p"
              className="truncate font-semibold text-base text-fg leading-snug"
              text={instance.name}
            />
            {instance.linked && <Tag>{t(`launchers.${instance.linked}`)}</Tag>}
          </div>
          {!isCard ? (
            <p className="flex min-w-0 items-center gap-1.5 text-fg-muted text-xs leading-snug tabular-nums">
              <HoverHint
                hint={instance.loader ?? t("create.vanilla")}
                className="inline-flex shrink-0"
              >
                <LoaderBadgeIcon loader={instance.loader} className="size-4 shrink-0" />
              </HoverHint>
              <span className="truncate">{instanceSubtitle(instance)}</span>
              <span aria-hidden className="opacity-45">
                ·
              </span>
              <span className="truncate">{world ? `${world.name} · ${played}` : played}</span>
            </p>
          ) : (
            <>
              <p className="truncate text-fg-muted text-xs leading-snug tabular-nums">
                {instanceSubtitle(instance)}
              </p>
              <p className="truncate text-fg-muted/80 text-xs leading-snug">
                {world ? `${world.name} · ${played}` : played}
              </p>
            </>
          )}
        </div>
        {/* 菜单静息弱化至 opacity-45，聚焦/悬停点亮，突出右侧主启动按钮 */}
        <div
          className="shrink-0 opacity-45 transition-opacity duration-(--motion-press) group-hover:opacity-100 focus-within:opacity-100"
          onClick={(event) => event.stopPropagation()}
          onKeyDown={(event) => event.stopPropagation()}
        >
          <Menu
            label={t("instances.more", { name: instance.name })}
            items={[
              ...instanceMenuItems(instance, t),
              {
                key: "folder",
                label: t("detail.menu.openFolder"),
                icon: FolderOpen,
                onSelect: () => openInstanceFolder(instance.id),
              },
              ...(onDelete
                ? [
                    instance.linked
                      ? {
                          key: "delete",
                          label: t("detail.menu.unlink"),
                          icon: Unlink,
                          separated: true,
                          onSelect: () => onDelete(instance),
                        }
                      : {
                          key: "delete",
                          label: t("detail.menu.delete"),
                          icon: Trash2,
                          danger: true,
                          onSelect: () => onDelete(instance),
                        },
                  ]
                : []),
            ]}
          />
        </div>
        <PlayButton instanceId={instance.id} compact />
      </div>
    </div>
  );
});
