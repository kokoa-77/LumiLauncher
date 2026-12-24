import {
  ArrowLeftRight,
  ArrowUpCircle,
  BookOpen,
  Copy,
  ExternalLink,
  FolderSearch,
  Heart,
  Layers,
  Link2,
  Lock,
  LockOpen,
  PackageOpen,
  Trash2,
  UserRound,
} from "lucide-react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { toast } from "sonner";
import { ProjectName } from "@/components/discover/ProjectName";
import { open } from "@/components/discover/ResultItem";
import type { ModTitleInfo } from "@/components/instance/ModImpactDialog";
import { Button } from "@/components/ui/Button";
import { Checkbox } from "@/components/ui/Checkbox";
import { HoverHint, Truncated } from "@/components/ui/HoverCard";
import { IconButton } from "@/components/ui/IconButton";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Menu, type MenuItem } from "@/components/ui/Menu";
import { Switch } from "@/components/ui/Switch";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import {
  type ContentItem,
  type ContentSource,
  commands,
  type ModDepInfo,
  type ProjectHit,
  type UpdateInfo,
} from "@/lib/bindings";
import { mcmodSearchUrl, toEntry } from "@/lib/discover";
import { logError, reportError } from "@/lib/report";
import { useFavorites, useIsFavorite } from "@/stores/favorites";

/** 另一个平台（判断「已收藏」时两边都要比） */
const otherSource = (source: ContentSource): ContentSource =>
  source === "modrinth" ? "curseForge" : "modrinth";

/** 支持按需探测依赖与 Jar-in-Jar 嵌套关系的模组包（含 `.disabled`） */
function isModArchive(item: ContentItem): boolean {
  return (
    item.kind === "mod" && !item.isFolder && /\.(jar|litemod)(\.disabled)?$/i.test(item.fileName)
  );
}

/** 这一项是怎么认出来的（第二行小字） */
function sourceKey(item: ContentItem) {
  if (item.source) return item.source;
  return item.isFolder ? "folder" : "unknown";
}

/** Modrinth、CurseForge 上认出来的才有详情页、能收藏 */
export function platformOf(item: ContentItem): ContentSource | null {
  return item.projectId && (item.source === "modrinth" || item.source === "curseForge")
    ? item.source
    : null;
}

/** 用内容列表里的信息拼一份搜索结果：点进详情页时先画出页头；收藏时读不到详情也用它 */
export function hitOf(item: ContentItem, source: ContentSource): ProjectHit {
  return {
    projectId: item.projectId ?? "",
    slug: item.projectId ?? "",
    title: item.title,
    description: "",
    author: item.author ?? "",
    iconUrl: item.iconUrl,
    downloads: null,
    displayCategories: [],
    source,
    side: null,
    pageUrl: item.pageUrl,
    authorUrl: item.authorUrl,
    titleZh: item.titleZh,
    twinId: item.twinId,
  };
}

/** 没有平台的那一行也要调 `useIsFavorite`（钩子不能有条件），给它一个谁都对不上的 */
const NO_HIT = hitOf({ projectId: null, title: "" } as ContentItem, "modrinth");

/** 已收藏：主色实心的心（和资源中心的收藏按钮一个样子） */
function FilledHeart({ className }: { className?: string }) {
  return <Heart className={`${className ?? ""} fill-current text-accent`} aria-hidden />;
}

/** 每一行「⋮」里的东西：切换版本、锁定版本、在文件夹中显示、在平台打开、复制链接、收藏、作者主页、MC百科 */
function useRowMenu(
  instanceId: string,
  item: ContentItem,
  running: boolean,
  onToggleLock: () => void,
  onSwitchVersion: () => void,
  onInspectDeps?: () => void,
): MenuItem[] {
  const { t } = useTranslation();
  const { pageUrl, authorUrl, author, source } = item;
  const platform = platformOf(item);
  const hit = platform ? hitOf(item, platform) : NO_HIT;
  const favorite = useIsFavorite(
    hit,
    item.twinId ? { [otherSource(hit.source)]: item.twinId } : {},
  );
  const toggleFavorite = useFavorites((s) => s.toggle);
  const name = item.titleZh ?? item.title;
  const favoriteItem = async () => {
    // 收藏是「切换」：先确定收藏夹读过了，按读到的判断，别把收藏过的又取消掉
    const store = useFavorites.getState();
    if (store.items === null) await store.load();
    const twin = item.twinId;
    const saved = useFavorites
      .getState()
      .items?.find(
        (f) =>
          (f.hit.source === hit.source && f.hit.projectId === hit.projectId) ||
          (twin !== null && f.hit.source === otherSource(hit.source) && f.hit.projectId === twin),
      );
    if (saved) {
      // 可能是在另一个平台上收藏的：按收藏夹里存的那一份取消
      await toggleFavorite(saved.kind, saved.hit);
      toast.success(t("content.unfavorited", { name }));
      return;
    }
    // 收藏夹里要显示简介、下载量：先读一下详情，读不到就用列表里有的
    let full = hit;
    try {
      const detail = unwrap(await commands.discoverProject(hit.source, hit.projectId)).hit;
      // 平台和编号照列表里的存，「已收藏」才对得上
      full = { ...detail, source: hit.source, projectId: hit.projectId };
    } catch (error) {
      logError(error, "收藏前读取项目详情");
    }
    await toggleFavorite(item.kind, full);
    toast.success(t("content.favorited", { name }));
  };
  return [
    ...(platform && !item.isFolder && !running
      ? [
          {
            key: "switchVersion",
            label: t("content.switchVersion"),
            icon: ArrowLeftRight,
            onSelect: onSwitchVersion,
          },
        ]
      : []),
    ...(!item.isFolder && !running
      ? [
          {
            key: "lock",
            label: item.locked ? t("content.unlockVersion") : t("content.lockVersion"),
            icon: item.locked ? LockOpen : Lock,
            onSelect: onToggleLock,
          },
        ]
      : []),
    ...(onInspectDeps
      ? [
          {
            key: "deps",
            label: t("content.relations.viewEntry"),
            icon: Layers,
            onSelect: onInspectDeps,
          },
        ]
      : []),
    {
      key: "reveal",
      label: t("content.reveal"),
      icon: FolderSearch,
      onSelect: () => {
        commands
          .contentReveal(instanceId, item.kind, item.fileName)
          .then(unwrap)
          .catch((error: unknown) => reportError(error, "在文件夹中显示"));
      },
    },
    ...(pageUrl && (source === "modrinth" || source === "curseForge")
      ? [
          {
            key: "page",
            label: t("discover.openOn", { source: t(`discover.sourceName.${source}`) }),
            icon: ExternalLink,
            onSelect: () => open(pageUrl, "打开项目页"),
          },
          {
            key: "copy",
            label: t("discover.copyLink"),
            icon: Copy,
            onSelect: () => {
              navigator.clipboard
                .writeText(pageUrl)
                .then(() => toast.success(t("discover.copied")))
                .catch((error: unknown) => reportError(error, "复制链接"));
            },
          },
        ]
      : []),
    ...(platform
      ? [
          {
            key: "favorite",
            label: favorite ? t("content.unfavorite") : t("content.favorite"),
            icon: favorite ? FilledHeart : Heart,
            onSelect: () => void favoriteItem(),
          },
        ]
      : []),
    ...(authorUrl
      ? [
          {
            key: "author",
            label: t("discover.openAuthor", { name: author }),
            icon: UserRound,
            onSelect: () => open(authorUrl, "打开作者主页"),
          },
        ]
      : []),
    {
      key: "copyName",
      label: t("content.copyName"),
      icon: Copy,
      onSelect: () => {
        navigator.clipboard
          .writeText(item.title)
          .then(() => toast.success(t("content.copiedName", { name: item.title })))
          .catch((error: unknown) => reportError(error, "复制名称"));
      },
    },
    {
      key: "mcmod",
      label: t("discover.mcmod"),
      icon: BookOpen,
      onSelect: () => open(mcmodSearchUrl(item.title), "打开 MC百科"),
    },
  ];
}

interface RowProps {
  instanceId: string;
  item: ContentItem;
  depInfo?: ModDepInfo;
  titleByFile: Record<string, ModTitleInfo>;
  update?: UpdateInfo;
  updating: boolean;
  selected: boolean;
  selecting: boolean;
  /** 游戏开着：开关、删除、更新、勾选都锁住（游戏锁着文件，改了也不生效） */
  locked: boolean;
  onSelect: (shift: boolean) => void;
  onToggle: (enabled: boolean) => void;
  onToggleLock: () => void;
  onSwitchVersion: () => void;
  onInspectDeps: () => void;
  onUpdate: () => void;
  onRemove: () => void;
}

export function ContentRow({
  instanceId,
  item,
  depInfo,
  titleByFile,
  update,
  updating,
  selected,
  selecting,
  locked,
  onSelect,
  onToggle,
  onToggleLock,
  onSwitchVersion,
  onInspectDeps,
  onUpdate,
  onRemove,
}: RowProps) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const canInspectRelations = isModArchive(item);
  const embeddedCount = depInfo?.embeddedCount ?? 0;
  const menu = useRowMenu(
    instanceId,
    item,
    locked,
    onToggleLock,
    onSwitchVersion,
    canInspectRelations ? onInspectDeps : undefined,
  );
  const depTitle = (d: { fileName: string; title: string }) =>
    titleByFile[d.fileName]?.display ?? d.title;
  const { author, authorUrl } = item;
  const platform = platformOf(item);
  const nameClass = `truncate text-sm ${
    // 选中的行（lumi-option）自己把字换成选中色，这里不再写
    selected ? "" : item.enabled ? "text-fg" : "text-fg-muted"
  }`;
  // 点名字进资源详情页（从实例进来的那种：标出「已安装」，返回回到这个实例）
  const openDetail = () => {
    if (!platform || !item.projectId) return;
    const params = new URLSearchParams({ kind: item.kind, instance: instanceId, from: "content" });
    navigate(`/discover/${platform}/${encodeURIComponent(item.projectId)}?${params.toString()}`, {
      state: { entry: toEntry(hitOf(item, platform)) },
    });
  };
  return (
    // 多选时点整行就是选它（里面的按钮自己拦住点击；勾选框本身能用键盘）
    <div
      onClick={selecting ? (event) => onSelect(event.shiftKey) : undefined}
      data-selected={selected || undefined}
      className={`lumi-option group flex items-center gap-3 rounded-panel-inner px-2 py-2 ${
        selecting ? "cursor-pointer" : ""
      }`}
    >
      {/* 勾选框单独一列、一直在：不压住图标，选不选都不会挤动别的东西 */}
      <Checkbox
        checked={selected}
        disabled={locked}
        onChange={(_, shift) => onSelect(shift)}
        label={t("content.select", { name: item.title })}
      />
      {item.iconUrl ? (
        <img
          src={item.iconUrl}
          alt=""
          className="size-9 shrink-0 rounded-row object-cover"
          loading="lazy"
        />
      ) : (
        <div className="grid size-9 shrink-0 place-items-center rounded-row bg-placeholder text-fg-muted">
          <PackageOpen className="size-4" aria-hidden />
        </div>
      )}
      <div className="min-w-0 flex-1 select-text">
        {platform ? (
          <button
            type="button"
            onClick={(event) => {
              // 多选时点名字也是选这一行；拖选复制文字时不跳转详情页
              if (selecting) return;
              if (window.getSelection()?.toString()) return;
              event.stopPropagation();
              openDetail();
            }}
            className="block max-w-full select-text text-left transition-colors duration-(--motion-press) hover:text-accent hover:underline"
          >
            <ProjectName
              as="span"
              className={`block ${nameClass}`}
              title={item.title}
              titleZh={item.titleZh}
            />
          </button>
        ) : (
          <ProjectName as="p" className={nameClass} title={item.title} titleZh={item.titleZh} />
        )}
        <p className="flex min-w-0 items-center gap-1.5 text-fg-muted text-xs">
          {author &&
            (authorUrl ? (
              <HoverHint
                hint={t("discover.openAuthor", { name: author })}
                className="inline-flex max-w-40 shrink-0"
              >
                <button
                  type="button"
                  onClick={(event) => {
                    event.stopPropagation();
                    open(authorUrl, "打开作者主页");
                  }}
                  className="truncate transition-colors duration-(--motion-press) hover:text-accent hover:underline"
                >
                  {author}
                </button>
              </HoverHint>
            ) : (
              <span className="max-w-40 shrink-0 truncate">{author}</span>
            ))}
          {author && <span aria-hidden>·</span>}
          <span className="inline-flex min-w-0 max-w-44 items-center rounded-badge bg-surface-chip px-1.5 py-0.5 font-mono text-2xs text-fg-muted">
            <Truncated
              className="truncate"
              text={
                item.versionNumber ??
                (item.modDir ? (item.fileName.split("/").pop() ?? item.fileName) : item.fileName)
              }
            />
          </span>
          {item.modDir && (
            <span className="inline-flex shrink-0 items-center rounded-badge bg-surface-chip px-1.5 py-0.5 font-mono text-2xs text-fg-muted">
              {`mods/${item.modDir}`}
            </span>
          )}
          {item.locked && (
            <HoverHint
              hint={locked ? t("content.lockedHint") : t("content.lockedBadgeClickHint")}
              className="inline-flex shrink-0 items-center"
            >
              {locked ? (
                <Tag tone="accent" className="gap-1">
                  <Lock className="size-3 shrink-0" aria-hidden />
                  {t("content.lockedBadge")}
                </Tag>
              ) : (
                <button
                  type="button"
                  onClick={(event) => {
                    event.stopPropagation();
                    onToggleLock();
                  }}
                  aria-label={t("content.unlockVersion")}
                  className="inline-flex cursor-pointer items-center transition-opacity duration-(--motion-press) hover:opacity-85"
                >
                  <Tag tone="accent" className="gap-1">
                    <Lock className="size-3 shrink-0" aria-hidden />
                    {t("content.lockedBadge")}
                  </Tag>
                </button>
              )}
            </HoverHint>
          )}
          {item.fromPack && <Tag>{t("content.fromPack")}</Tag>}
          <span aria-hidden>·</span>
          <span className="shrink-0">{t(`content.source.${sourceKey(item)}`)}</span>
          {embeddedCount > 0 && (
            <HoverHint
              hint={t("content.relations.embeddedBadgeHint", { n: embeddedCount })}
              className="inline-flex shrink-0 items-center"
            >
              <button
                type="button"
                onClick={(event) => {
                  event.stopPropagation();
                  onInspectDeps();
                }}
                className="inline-flex items-center gap-1 rounded-badge bg-accent-soft px-1.5 py-0.5 font-medium text-2xs text-accent-text transition-opacity duration-(--motion-press) hover:opacity-85"
              >
                <Layers className="size-3 shrink-0" aria-hidden />
                {t("content.relations.embeddedBadge", { n: embeddedCount })}
              </button>
            </HoverHint>
          )}
          {depInfo && depInfo.requiredBy.length > 0 && (
            <HoverHint
              hint={[
                t("content.deps.requiredByHint"),
                ...depInfo.requiredBy
                  .slice(0, 8)
                  .map(
                    (d) =>
                      `• ${depTitle(d)}${d.enabled ? "" : ` (${t("content.deps.disabledTag")})`}`,
                  ),
                ...(depInfo.requiredBy.length > 8
                  ? [t("content.deps.moreClickToView", { n: depInfo.requiredBy.length - 8 })]
                  : [t("content.deps.clickToViewAll")]),
              ].join("\n")}
              className="inline-flex shrink-0 items-center"
            >
              <button
                type="button"
                onClick={(event) => {
                  event.stopPropagation();
                  onInspectDeps();
                }}
                className="inline-flex items-center gap-1 rounded-badge bg-surface-chip px-1.5 py-0.5 text-2xs text-fg-muted transition-colors hover:bg-accent-soft hover:text-accent"
              >
                <Link2 className="size-3 shrink-0" aria-hidden />
                {depInfo.requiredBy.length === 1
                  ? t("content.deps.requiredByOne", {
                      name: depInfo.requiredBy[0] ? depTitle(depInfo.requiredBy[0]) : "",
                    })
                  : t("content.deps.requiredByMany", {
                      name: depInfo.requiredBy[0] ? depTitle(depInfo.requiredBy[0]) : "",
                      n: depInfo.requiredBy.length,
                    })}
              </button>
            </HoverHint>
          )}
          {depInfo && depInfo.requiredBy.length === 0 && depInfo.autoDependency && (
            <HoverHint
              hint={t("content.deps.orphanBadgeHint")}
              className="inline-flex shrink-0 items-center"
            >
              <span className="inline-flex items-center rounded-badge bg-warning-soft px-1.5 py-0.5 text-2xs text-warning">
                {t("content.deps.orphanBadge")}
              </span>
            </HoverHint>
          )}
          {update && !item.locked && (
            <span className="inline-flex shrink-0 items-center gap-1 rounded-badge bg-accent-soft px-1.5 py-0.5 font-medium text-2xs text-accent-text">
              <span
                className="size-1.5 rounded-pill bg-accent lumi-skeleton motion-reduce:animate-none"
                aria-hidden
              />
              {t("content.updateTo", { version: update.versionNumber })}
            </span>
          )}
        </p>
      </div>
      {update && !item.locked && (
        <Button
          variant="outline"
          size="sm"
          disabled={updating || locked}
          onClick={(event) => {
            event.stopPropagation();
            onUpdate();
          }}
        >
          {updating ? (
            <LightSpinner className="size-4" />
          ) : (
            <ArrowUpCircle className="size-4" aria-hidden />
          )}
          {t("content.update")}
        </Button>
      )}
      {canInspectRelations && (
        <IconButton
          label={t("content.relations.viewEntry")}
          size="sm"
          onClick={(event) => {
            event.stopPropagation();
            onInspectDeps();
          }}
          className="opacity-0 focus-visible:opacity-100 group-hover:opacity-100"
        >
          <Layers className="size-4" aria-hidden />
        </IconButton>
      )}
      {!item.isFolder && !locked && (
        <IconButton
          label={item.locked ? t("content.unlockVersion") : t("content.lockVersion")}
          size="sm"
          onClick={(event) => {
            event.stopPropagation();
            onToggleLock();
          }}
          className={
            item.locked ? "" : "opacity-0 focus-visible:opacity-100 group-hover:opacity-100"
          }
        >
          {item.locked ? (
            <Lock className="size-4 text-accent" aria-hidden />
          ) : (
            <LockOpen className="size-4" aria-hidden />
          )}
        </IconButton>
      )}
      {!item.isFolder && !locked && (
        <IconButton
          label={t("content.remove", { name: item.title })}
          size="sm"
          danger
          onClick={(event) => {
            event.stopPropagation();
            onRemove();
          }}
          className="opacity-0 focus-visible:opacity-100 group-hover:opacity-100"
        >
          <Trash2 className="size-4" aria-hidden />
        </IconButton>
      )}
      <Menu label={t("content.more", { name: item.title })} items={menu} />
      {/* 拦住点击：多选时点开关不会顺带选中这一行 */}
      <div onClick={(event) => event.stopPropagation()}>
        <Switch
          checked={item.enabled}
          disabled={locked}
          onChange={onToggle}
          label={t(item.kind === "shader" ? "content.useShader" : "content.enable", {
            name: item.title,
          })}
        />
      </div>
    </div>
  );
}
