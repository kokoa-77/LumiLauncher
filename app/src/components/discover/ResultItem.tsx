import { openUrl } from "@tauri-apps/plugin-opener";
import type { TFunction } from "i18next";
import {
  BookOpen,
  Check,
  Clock,
  Copy,
  Download,
  ExternalLink,
  Globe,
  ListPlus,
  Monitor,
  Server,
  Server as ServerIcon,
  UserRound,
} from "lucide-react";
import { memo, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { ServerStatusLine, useServerStatus } from "@/components/ServerStatus";
import { HoverHint, MoreTag, Truncated } from "@/components/ui/HoverCard";
import { Menu, type MenuItem } from "@/components/ui/Menu";
import { Tag } from "@/components/ui/Tag";
import { ToggleIconButton } from "@/components/ui/ToggleIconButton";
import { type Entry, formatCount, formatSince, mcmodSearchUrl, tagsOf } from "@/lib/discover";
import { reportError } from "@/lib/report";
import { CardCoverStage } from "./CardCoverStage";
import { FavoriteButton } from "./FavoriteButton";
import { InstallButton } from "./InstallButton";
import { ProjectName } from "./ProjectName";
import type { InstallKind, InstallState } from "./useInstall";

export const open = (url: string, what: string) => {
  openUrl(url).catch((error: unknown) => reportError(error, what));
};

const CARD_CONTAIN_STYLE = { contain: "layout style" } as const;

/** 构建「⋯」菜单项（可传作懒加载工厂，避免卡片首次挂载构建关闭态菜单） */
export function buildEntryMenu(entry: Entry, t: TFunction): MenuItem[] {
  const { hit, sources, pages } = entry;
  const firstPage = sources.map((s) => pages[s]).find(Boolean);
  return [
    ...sources.flatMap((source) => {
      const url = pages[source];
      return url
        ? [
            {
              key: source,
              label: t("discover.openOn", { source: t(`discover.sourceName.${source}`) }),
              icon: ExternalLink,
              onSelect: () => open(url, "打开项目页"),
            },
          ]
        : [];
    }),
    ...(hit.authorUrl
      ? [
          {
            key: "author",
            label: t("discover.openAuthor", { name: hit.author }),
            icon: UserRound,
            onSelect: () => hit.authorUrl && open(hit.authorUrl, "打开作者主页"),
          },
        ]
      : []),
    ...(firstPage
      ? [
          {
            key: "copy",
            label: t("discover.copyLink"),
            icon: Copy,
            onSelect: () => {
              navigator.clipboard
                .writeText(firstPage)
                .then(() => toast.success(t("discover.copied")))
                .catch((error: unknown) => reportError(error, "复制链接"));
            },
          },
        ]
      : []),
    ...(hit.server
      ? [
          {
            key: "address",
            label: t("discover.copyAddress"),
            icon: ServerIcon,
            onSelect: () => {
              const address = hit.server?.address ?? "";
              navigator.clipboard
                .writeText(address)
                .then(() => toast.success(t("discover.addressCopied", { address })))
                .catch((error: unknown) => reportError(error, "复制服务器地址"));
            },
          },
        ]
      : []),
    {
      key: "mcmod",
      label: t("discover.mcmod"),
      icon: BookOpen,
      onSelect: () => open(mcmodSearchUrl(hit.title), "打开 MC百科"),
    },
  ];
}

/** 「⋯」菜单：在各平台打开、打开作者主页、复制链接、在 MC百科 搜索 */
export function useEntryMenu(entry: Entry): MenuItem[] {
  const { t } = useTranslation();
  return buildEntryMenu(entry, t);
}

/** 作者名：有主页时可以点（用浏览器打开） */
export function AuthorLink({ entry, className = "" }: { entry: Entry; className?: string }) {
  const { t } = useTranslation();
  const { author, authorUrl } = entry.hit;
  if (!author) return null;
  if (!authorUrl) return <span className={`truncate ${className}`}>{author}</span>;
  return (
    <HoverHint
      hint={t("discover.openAuthor", { name: author })}
      className={`inline-flex min-w-0 max-w-full ${className}`}
    >
      <button
        type="button"
        onClick={(event) => {
          event.stopPropagation();
          open(authorUrl, "打开作者主页");
        }}
        className="truncate text-left transition-colors duration-(--motion-press) hover:text-accent hover:underline"
      >
        {author}
      </button>
    </HoverHint>
  );
}

/** 项目图标；没有图标时是名字的第一个字 */
export function ProjectIcon({ entry, className }: { entry: Entry; className: string }) {
  const { iconUrl, title } = entry.hit;
  return iconUrl ? (
    <img
      src={iconUrl}
      alt=""
      loading="lazy"
      decoding="async"
      className={`object-cover ${className}`}
    />
  ) : (
    <div
      className={`grid place-items-center bg-accent-soft font-semibold text-accent-text ${className}`}
    >
      {Array.from(title.trim())[0]?.toUpperCase() ?? "?"}
    </div>
  );
}

interface ResultItemProps {
  entry: Entry;
  kind: InstallKind;
  state: InstallState;
  /** 没有可以装进去的实例 */
  disabled: boolean;
  /** 进详情页（接收稳定引用以保持 memo 命中） */
  onOpen: (entry: Entry, kind: InstallKind) => void;
  onInstall: (entry: Entry, kind: InstallKind) => void;
  /** 是否已在待装清单中 */
  inCart?: boolean;
  /** 切换加入/移出待装清单（仅实例可装的内容类型传入） */
  onToggleCart?: (entry: Entry, kind: InstallKind) => void;
  /** 收藏夹里的项目：显示它是哪一类 */
  showKind?: boolean;
}

/** 服务器现在的样子：自己测的在线人数和延迟，连不上的写「连不上」 */
function ServerLive({ address }: { address: string }) {
  const status = useServerStatus(address);
  return <ServerStatusLine status={status} address={address} className="shrink-0" />;
}

/** 下载量和多久前更新。卡片里上下两行（底栏左边不空着），列表里排成一行 */
function Meta({ entry, stacked = false }: { entry: Entry; stacked?: boolean }) {
  const { t } = useTranslation();
  const since = formatSince(entry.hit.updated, t);
  return (
    <span
      className={`flex min-w-0 text-fg-muted text-xs ${stacked ? "flex-col gap-0.5" : "items-center gap-3"}`}
    >
      {entry.hit.server ? (
        <ServerLive address={entry.hit.server.address} />
      ) : (
        <HoverHint
          className="inline-flex shrink-0 items-center gap-1 tabular-nums"
          // 两个平台合成一条时显示的是加起来的总数，悬停看各自多少
          hint={
            entry.sources.length > 1
              ? t("discover.downloadsSplit", {
                  parts: entry.sources
                    .map(
                      (source) =>
                        `${t(`discover.sourceName.${source}`)} ${formatCount(entry.counts[source])}`,
                    )
                    .join(" + "),
                })
              : null
          }
        >
          <Download className="size-4" aria-hidden />
          {formatCount(entry.hit.downloads)}
        </HoverHint>
      )}
      {since && (
        <span className="inline-flex min-w-0 items-center gap-1 truncate">
          <Clock className="size-4 shrink-0" aria-hidden />
          {since}
        </span>
      )}
    </span>
  );
}

export const SIDE_ICON = { client: Monitor, server: Server, both: Globe, either: Globe } as const;

/**
 * 标签：全部同一种样式（不用颜色区分），只占一行，放不下的显示「+N」。
 * 装在哪一端用小图标区分：显示器 = 客户端，服务器 = 服务端，地球 = 两端。
 */
export function Tags({
  entry,
  kind,
  showKind,
  max = 2,
  tone = "neutral",
}: {
  entry: Entry;
  kind: InstallKind;
  showKind?: boolean;
  /** 分类标签最多显示几个 */
  max?: number;
  tone?: "neutral" | "hero";
}) {
  const { t } = useTranslation();
  const all = tagsOf(entry.hit, t, Number.POSITIVE_INFINITY);
  const shown = all.slice(0, max);
  const hidden = all.slice(max);
  const side = entry.hit.side;
  const SideIcon = side ? SIDE_ICON[side] : null;
  return (
    <div className="flex min-h-5 min-w-0 flex-nowrap items-center gap-1.5 overflow-hidden">
      {showKind && <Tag tone={tone}>{t(`kind.${kind}`)}</Tag>}
      {kind === "map" && entry.hit.manualOnly && (
        <Tag tone={tone} className="gap-1">
          <ExternalLink className="size-3 shrink-0" aria-hidden />
          {t("discover.manualTag")}
        </Tag>
      )}
      {entry.hit.server?.gameVersions?.[0] && (
        <Tag tone={tone}>{entry.hit.server.gameVersions?.[0]}</Tag>
      )}
      {side && SideIcon && (
        <HoverHint hint={t(`discover.side.${side}`)} className="inline-flex shrink-0">
          <Tag tone={tone} className="gap-1">
            <SideIcon className="size-3 shrink-0" aria-hidden />
            {t(`discover.sideShort.${side}`)}
          </Tag>
        </HoverHint>
      )}
      {shown.map((tag) => (
        <Tag key={tag} tone={tone}>
          {tag}
        </Tag>
      ))}
      <MoreTag items={hidden} tone={tone} />
    </div>
  );
}

/** 列表与紧凑卡使用的轻量无框平台来源微标 */
function Sources({ entry }: { entry: Entry }) {
  const { t } = useTranslation();
  return (
    <span className="flex shrink-0 items-center gap-1.5 text-2xs text-fg-muted/80">
      {entry.sources.map((s, index) => (
        <span key={s} className="inline-flex items-center gap-1.5">
          {index > 0 && <span aria-hidden>·</span>}
          <span>{t(`discover.sourceName.${s}`)}</span>
        </span>
      ))}
    </span>
  );
}

/**
 * 发现内容资源卡片：简洁外框与清晰主焦层次。
 * - 强视觉频道（整合包/光影/资源包/地图/服务器）：满出血双模 CardCoverStage，平台徽记落位封面右上，100% 释放标题宽度；
 * - 图标密集频道（模组/数据包）：默认紧凑编辑卡，免去多余空白 16:9 顶图，同行等高、扫描效率翻倍。
 */
export const ResultCard = memo(function ResultCard({
  entry,
  kind,
  state,
  disabled,
  onOpen,
  onInstall,
  inCart,
  onToggleCart,
  showKind,
  compact = false,
}: ResultItemProps & { compact?: boolean }) {
  const { t } = useTranslation();
  const { hit } = entry;
  const [iconStage, setIconStage] = useState(!hit.galleryUrl);
  const showCartToggle = Boolean(onToggleCart) && state.kind === "idle" && !disabled;
  const handleOpen = () => onOpen(entry, kind);
  const handleInstall = () => onInstall(entry, kind);
  const getMenu = () => buildEntryMenu(entry, t);
  const cartButton = showCartToggle && onToggleCart && (
    <div
      className="shrink-0"
      onClick={(event) => event.stopPropagation()}
      onKeyDown={(event) => event.stopPropagation()}
    >
      <ToggleIconButton
        size="md"
        on={Boolean(inCart)}
        label={inCart ? t("discover.cart.remove") : t("discover.cart.add")}
        onChange={() => onToggleCart(entry, kind)}
      >
        {inCart ? (
          <Check className="size-4" aria-hidden />
        ) : (
          <ListPlus className="size-4" aria-hidden />
        )}
      </ToggleIconButton>
    </div>
  );

  if (compact) {
    return (
      <article
        role="button"
        tabIndex={0}
        onClick={handleOpen}
        onKeyDown={(event) => {
          if (event.key === "Enter") handleOpen();
        }}
        style={CARD_CONTAIN_STYLE}
        className="group flex h-full cursor-pointer flex-col gap-3 rounded-panel lumi-mat-card p-4"
      >
        <div className="flex min-w-0 items-start gap-3">
          <ProjectIcon entry={entry} className="size-12 shrink-0 rounded-row" />
          <div className="min-w-0 flex-1">
            <ProjectName
              className="block truncate font-semibold text-base text-fg leading-snug"
              title={hit.title}
              titleZh={hit.titleZh}
            />
            <div className="mt-0.5 flex min-w-0 items-center gap-2 text-fg-muted text-xs">
              <AuthorLink entry={entry} className="min-w-0 truncate" />
              <span aria-hidden className="opacity-45">
                ·
              </span>
              <Sources entry={entry} />
            </div>
          </div>
          <div
            className="flex shrink-0 items-center gap-0.5 opacity-45 transition-opacity duration-(--motion-press) group-hover:opacity-100 focus-within:opacity-100"
            onClick={(event) => event.stopPropagation()}
            onKeyDown={(event) => event.stopPropagation()}
          >
            <FavoriteButton entry={entry} kind={kind} />
            <Menu label={t("discover.menu")} items={getMenu} />
          </div>
        </div>
        <Truncated
          as="p"
          className="line-clamp-2 h-10 text-fg-muted text-sm leading-5"
          text={hit.description}
        />
        <Tags entry={entry} kind={kind} showKind={showKind} max={3} />
        <div className="mt-auto flex items-center gap-2 pt-1">
          <Meta entry={entry} />
          <div className="ml-auto flex shrink-0 items-center gap-1.5">
            {cartButton}
            <InstallButton state={state} kind={kind} disabled={disabled} onClick={handleInstall} />
          </div>
        </div>
      </article>
    );
  }

  return (
    <article
      role="button"
      tabIndex={0}
      onClick={handleOpen}
      onKeyDown={(event) => {
        if (event.key === "Enter") handleOpen();
      }}
      style={CARD_CONTAIN_STYLE}
      className="group flex h-full cursor-pointer flex-col overflow-hidden rounded-panel lumi-mat-card"
    >
      <CardCoverStage
        entry={entry}
        onStageMode={setIconStage}
        actions={
          <>
            <span className="lumi-mat-card rounded-pill">
              <FavoriteButton entry={entry} kind={kind} />
            </span>
            <span className="lumi-mat-card rounded-pill">
              <Menu label={t("discover.menu")} items={getMenu} trigger="hero" />
            </span>
          </>
        }
      />
      <div className="flex flex-1 flex-col gap-2.5 p-3.5">
        <div className="flex min-w-0 items-center gap-2.5">
          {/* 当封面舞台处于模式 A（真实摄影）时显示小图标；模式 B 已居中陈列图标则不重复 */}
          {!iconStage && <ProjectIcon entry={entry} className="size-9 shrink-0 rounded-row" />}
          <div className="min-w-0 flex-1">
            <ProjectName
              className="block truncate font-semibold text-base text-fg leading-snug"
              title={hit.title}
              titleZh={hit.titleZh}
            />
            <AuthorLink entry={entry} className="block max-w-full text-fg-muted text-xs" />
          </div>
        </div>
        <Truncated
          as="p"
          className="line-clamp-2 h-10 text-fg-muted text-sm leading-5"
          text={hit.description}
        />
        <Tags entry={entry} kind={kind} showKind={showKind} max={2} />
        <div className="mt-auto flex items-center gap-2 pt-1.5">
          <Meta entry={entry} stacked />
          <div className="ml-auto flex shrink-0 items-center gap-1.5">
            {cartButton}
            <InstallButton state={state} kind={kind} disabled={disabled} onClick={handleInstall} />
          </div>
        </div>
      </div>
    </article>
  );
});

/** 列表模式（单行扫描）：去多余边框、清朗排版 */
export const ResultRow = memo(function ResultRow({
  entry,
  kind,
  state,
  disabled,
  onOpen,
  onInstall,
  inCart,
  onToggleCart,
  showKind,
}: ResultItemProps) {
  const { t } = useTranslation();
  const { hit } = entry;
  const showCartToggle = Boolean(onToggleCart) && state.kind === "idle" && !disabled;
  const handleOpen = () => onOpen(entry, kind);
  const handleInstall = () => onInstall(entry, kind);
  const getMenu = () => buildEntryMenu(entry, t);
  return (
    <article
      role="button"
      tabIndex={0}
      onClick={handleOpen}
      onKeyDown={(event) => {
        if (event.key === "Enter") handleOpen();
      }}
      style={CARD_CONTAIN_STYLE}
      className="group flex cursor-pointer items-center gap-4 rounded-panel lumi-mat-card p-3"
    >
      <ProjectIcon entry={entry} className="size-12 shrink-0 rounded-row" />
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="flex min-w-0 items-center gap-2">
          <ProjectName
            className="min-w-0 truncate font-semibold text-base text-fg"
            title={hit.title}
            titleZh={hit.titleZh}
          />
          <AuthorLink entry={entry} className="min-w-0 shrink text-fg-muted text-xs" />
          <span aria-hidden className="text-fg-muted/45 text-xs">
            ·
          </span>
          <Sources entry={entry} />
        </div>
        <Truncated as="p" className="line-clamp-1 text-fg-muted text-sm" text={hit.description} />
        <div className="flex min-w-0 items-center gap-4">
          <Tags entry={entry} kind={kind} showKind={showKind} max={3} />
          <span className="ml-auto shrink-0">
            <Meta entry={entry} />
          </span>
        </div>
      </div>
      <div
        className="flex shrink-0 items-center gap-1 opacity-55 transition-opacity duration-(--motion-press) group-hover:opacity-100 focus-within:opacity-100"
        onClick={(event) => event.stopPropagation()}
        onKeyDown={(event) => event.stopPropagation()}
      >
        <FavoriteButton entry={entry} kind={kind} />
        <Menu label={t("discover.menu")} items={getMenu} />
      </div>
      {showCartToggle && onToggleCart && (
        <div
          className="shrink-0"
          onClick={(event) => event.stopPropagation()}
          onKeyDown={(event) => event.stopPropagation()}
        >
          <ToggleIconButton
            size="md"
            on={Boolean(inCart)}
            label={inCart ? t("discover.cart.remove") : t("discover.cart.add")}
            onChange={() => onToggleCart(entry, kind)}
          >
            {inCart ? (
              <Check className="size-4" aria-hidden />
            ) : (
              <ListPlus className="size-4" aria-hidden />
            )}
          </ToggleIconButton>
        </div>
      )}
      <InstallButton state={state} kind={kind} disabled={disabled} onClick={handleInstall} />
    </article>
  );
});
