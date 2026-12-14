import {
  CalendarDays,
  CircleAlert,
  CircleCheck,
  Clock,
  Download,
  ExternalLink,
  FileText,
  Globe,
  Heart,
  Images,
  Layers,
  Scale,
  Users,
} from "lucide-react";
import { lazy, type ReactNode, Suspense, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useLocation, useParams, useSearchParams } from "react-router";
import { FavoriteButton } from "@/components/discover/FavoriteButton";
import { InstallButton } from "@/components/discover/InstallButton";
import { ProjectTranslateBar } from "@/components/discover/ProjectTranslateBar";
import {
  AuthorLink,
  open,
  ProjectIcon,
  SIDE_ICON,
  Tags,
  useEntryMenu,
} from "@/components/discover/ResultItem";
import {
  type InstallKind,
  useInstall,
  useInstalledContent,
} from "@/components/discover/useInstall";
import { Lightbox } from "@/components/Lightbox";
import { ServerStatusLine, useServerStatus } from "@/components/ServerStatus";
import { EmptyState } from "@/components/ui/EmptyState";
import { MoreTag, Truncated } from "@/components/ui/HoverCard";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Menu } from "@/components/ui/Menu";
import { Tabs } from "@/components/ui/Tabs";
import { Tag } from "@/components/ui/Tag";
import { unwrap } from "@/lib/api";
import {
  type ContentSource,
  commands,
  type ProjectDetail,
  type TranslatedProjectContent,
} from "@/lib/bindings";
import { useSoftCover } from "@/lib/cover";
import {
  type Entry,
  findInstalled,
  formatCount,
  formatSince,
  groupVersions,
  isContentKind,
  pickTarget,
  supportOf,
  toEntry,
} from "@/lib/discover";
import { PAGE, PAGE_X } from "@/lib/layout";
import { parseLoaderLabel } from "@/lib/loaders";
import { reportError } from "@/lib/report";
import { trackFeature } from "@/lib/telemetry";
import { useAppStore } from "@/stores/app";
import { useGameStore } from "@/stores/game";

// 介绍渲染要 Markdown 解析和 HTML 清洗，第一次打开详情页才加载
const RichText = lazy(() => import("@/components/discover/RichText"));
const ProjectVersionsTab = lazy(async () => ({
  default: (await import("@/components/discover/ProjectVersionsTab")).ProjectVersionsTab,
}));

type Tab = "about" | "versions" | "gallery";

/** 判断压缩后的版本分组（如 "1.21.x" 或 "26.3"）是否命中目标实例的游戏版本 */
function matchesVersionGroup(groupLabel: string, gameVersion: string): boolean {
  if (groupLabel === gameVersion) return true;
  if (!groupLabel.endsWith(".x")) return false;
  const prefix = groupLabel.slice(0, -2);
  return gameVersion === prefix || gameVersion.startsWith(`${prefix}.`);
}

/** 信息栏分组容器：轻巧 1px 细脊光学面板，避免厚重双边框堆砌 */
function SpecSection({
  title,
  dense = false,
  children,
}: {
  title: string;
  dense?: boolean;
  children: ReactNode;
}) {
  return (
    <section
      className={`flex flex-col rounded-panel lumi-mat-card ${
        dense ? "gap-0.5 p-2.5" : "gap-3.5 p-4"
      }`}
    >
      <h3
        className={`font-semibold text-fg-muted text-xs tracking-wide ${
          dense ? "px-2 pt-1 pb-1" : ""
        }`}
      >
        {title}
      </h3>
      {children}
    </section>
  );
}

/** 兼容性里的一行：上方精炼小标，下方高对比度标签组 */
function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-2">
      <span className="text-fg-muted text-xs">{label}</span>
      <div className="flex flex-wrap gap-1.5">{children}</div>
    </div>
  );
}

/** 服务器现在的样子：在线人数、延迟，鼠标停上去看版本和简介 */
function ServerLiveFact({ address }: { address: string }) {
  const { t } = useTranslation();
  const status = useServerStatus(address);
  return (
    <div className="flex items-center gap-2.5 py-0.5 text-sm">
      <Users className="size-4 shrink-0 text-fg-muted" aria-hidden />
      <span className="shrink-0 text-fg-muted">{t("discover.project.online")}</span>
      <ServerStatusLine status={status} address={address} className="lumi-num ml-auto min-w-0" />
    </div>
  );
}

function Fact({ icon: Icon, label, value }: { icon: typeof Clock; label: string; value: string }) {
  return (
    <div className="flex items-center gap-2.5 py-0.5 text-sm">
      <Icon className="size-4 shrink-0 text-fg-muted" aria-hidden />
      <span className="shrink-0 text-fg-muted">{label}</span>
      <Truncated
        className="lumi-num ml-auto min-w-0 truncate text-right font-medium text-fg"
        text={value}
      />
    </div>
  );
}

/**
 * 项目详情页：
 * - 顶部采用满出血沉浸氛围横幅，自然融化进页面底面（告别方框边框墙），右侧为 `lumi-mat-float` 悬浮操作组；
 * - 主内容区无割裂通栏横线，仅由页签激活主色光轨清晰引导；
 * - 右侧规格栏高亮匹配当前目标实例的游戏版本与加载器，全站统一细脊光学卡片与等宽数字排版。
 */
export function ProjectPage() {
  const { t, i18n } = useTranslation();
  const showZh = i18n.language === "zh-CN";
  const location = useLocation();
  const [params] = useSearchParams();
  const { source, projectId = "" } = useParams<{ source: ContentSource; projectId: string }>();
  const instances = useGameStore((s) => s.instances);
  const passed = (location.state as { entry?: Entry } | null)?.entry;

  const [detail, setDetail] = useState<ProjectDetail | null>(null);
  const [failed, setFailed] = useState(false);
  const [tab, setTab] = useState<Tab>("about");
  const [viewing, setViewing] = useState<number | null>(null);
  const [translated, setTranslated] = useState<TranslatedProjectContent | null>(null);
  const [showTranslated, setShowTranslated] = useState(false);
  const [translating, setTranslating] = useState(false);
  const machineTranslateEnabled = useAppStore(
    (s) => s.settings?.language.machineTranslateEnabled ?? true,
  );

  const kindParam = params.get("kind");
  const kind: InstallKind =
    kindParam === "modpack" ||
    kindParam === "shader" ||
    kindParam === "resourcePack" ||
    kindParam === "map" ||
    kindParam === "datapack" ||
    kindParam === "server"
      ? kindParam
      : "mod";
  const instanceId = pickTarget(instances, params.get("instance"));
  const instance = instances.find((i) => i.id === instanceId);
  const installed = useInstalledContent(instanceId, isContentKind(kind) ? [kind] : []);
  const installer = useInstall(instanceId, instance?.name ?? "");

  useEffect(() => {
    if (source !== "modrinth" && source !== "curseForge") return;
    let cancelled = false;
    setFailed(false);
    setTranslated(null);
    setShowTranslated(false);
    setTranslating(false);
    commands
      .discoverProject(source, projectId)
      .then(unwrap)
      .then((d) => {
        if (!cancelled) setDetail(d);
      })
      .catch((error: unknown) => {
        if (cancelled) return;
        reportError(error, "读取项目详情");
        setFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, [source, projectId]);

  // 列表里带过来的信息（合并过两个平台）优先，详情里有更全的再补上
  const entry: Entry | null = useMemo(() => {
    if (passed) {
      if (!detail) return passed;
      return {
        ...passed,
        hit: {
          ...detail.hit,
          author: passed.hit.author || detail.hit.author,
          authorUrl: passed.hit.author ? passed.hit.authorUrl : detail.hit.authorUrl,
          server: passed.hit.server ?? null,
          titleZh: detail.hit.titleZh ?? passed.hit.titleZh ?? null,
        },
      };
    }
    return detail ? toEntry(detail.hit) : null;
  }, [passed, detail]);

  const menu = useEntryMenu(entry ?? toEntry(emptyHit(source, projectId)));
  const banner = detail?.gallery[0]?.url ?? entry?.hit.galleryUrl ?? null;
  // 标题栏「现在在哪」的最后一级显示项目名（直接打开、刷新后也有；仅中文界面显示中文译名）
  const setPageTitle = useAppStore((s) => s.setPageTitle);
  const title = entry ? (showZh && entry.hit.titleZh) || entry.hit.title : null;
  useEffect(() => {
    setPageTitle(title);
    return () => setPageTitle(null);
  }, [title, setPageTitle]);
  const soft = useSoftCover(entry?.hit.iconUrl, !banner);

  if (!entry) {
    return (
      <div className={`${PAGE} flex flex-col gap-6`}>
        {failed ? (
          <EmptyState
            icon={ExternalLink}
            title={t("discover.project.loadFailed")}
            hint={t("discover.project.loadFailedHint")}
          />
        ) : (
          <div className="grid h-64 place-items-center">
            <LightSpinner className="size-6 text-accent" />
          </div>
        )}
      </div>
    );
  }

  const { hit } = entry;
  const zhTitle = showZh ? hit.titleZh : null;
  const since = formatSince(hit.updated, t);
  const published = formatSince(detail?.published, t);
  const gallery = detail?.gallery ?? [];
  const versions = groupVersions(detail?.gameVersions ?? []);
  const supportsVersionsTab = isContentKind(kind);
  const installedItem =
    supportsVersionsTab && entry ? (findInstalled(entry, installed[kind] ?? []) ?? null) : null;
  const support =
    detail && instance && kind !== "modpack"
      ? supportOf(detail.gameVersions, detail.loaders, kind, instance)
      : null;
  const targetSupportsVersion = Boolean(
    detail && instance && detail.gameVersions.includes(instance.gameVersion),
  );
  const targetLoaderSlug = parseLoaderLabel(instance?.loader)?.kind ?? null;
  const SideIcon = hit.side ? SIDE_ICON[hit.side] : null;
  const usingTranslated = Boolean(translated && showTranslated);
  const displayDescription =
    usingTranslated && translated?.description ? translated.description : hit.description;
  const displayBody = usingTranslated && translated?.body ? translated.body : (detail?.body ?? "");

  const handleTranslate = async (force: boolean) => {
    if ((source !== "modrinth" && source !== "curseForge") || translating) return;
    const rawDesc = hit.description ?? "";
    const rawBody = detail?.body ?? "";
    if (!rawDesc.trim() && !rawBody.trim()) return;
    setTranslating(true);
    try {
      const result = unwrap(
        await commands.discoverTranslateProject(
          source,
          projectId,
          rawDesc,
          rawBody,
          detail?.bodyFormat ?? "markdown",
          force,
        ),
      );
      setTranslated(result);
      setShowTranslated(true);
      trackFeature("project_translate");
    } catch (error: unknown) {
      reportError(error, t("discover.project.translateAction"));
    } finally {
      setTranslating(false);
    }
  };

  return (
    <div className="flex flex-col pb-10">
      {/* 满出血沉浸氛围横幅：无方框硬边界，平滑溶入页面 surface-2 画布 */}
      <header className="relative isolate w-full overflow-hidden">
        {banner ? (
          <img
            src={banner}
            alt=""
            className="-z-10 absolute inset-0 size-full object-cover object-center opacity-85"
          />
        ) : soft ? (
          <img
            src={soft}
            alt=""
            className="-z-10 absolute inset-0 size-full object-cover opacity-75"
          />
        ) : (
          <div className="-z-10 absolute inset-0 bg-accent-soft/45" />
        )}
        {/* 多向光学溶边：左阅读区沉静清晰，右展示区透气显图，底沿无缝融合 surface-2 */}
        <div
          aria-hidden
          className="-z-10 absolute inset-0 bg-linear-to-r from-surface-2 via-surface-2/88 via-54% to-surface-2/30"
        />
        <div
          aria-hidden
          className="-z-10 absolute inset-0 bg-linear-to-t from-surface-2 via-surface-2/55 via-28% to-transparent"
        />
        <div
          aria-hidden
          className="-z-10 absolute inset-0 bg-linear-to-b from-surface-2/40 via-transparent to-transparent"
        />
        <div
          aria-hidden
          className="-z-10 pointer-events-none absolute -top-24 -left-16 size-80 rounded-pill opacity-70"
          style={{
            background:
              "radial-gradient(circle, color-mix(in oklch, var(--accent) 16%, transparent) 0%, transparent 70%)",
          }}
        />

        <div className={`${PAGE_X} flex flex-wrap items-start gap-5 pt-7 pb-7`}>
          <ProjectIcon
            entry={entry}
            className="size-20 shrink-0 rounded-panel bg-mat-card lumi-image-lift"
          />
          <div className="min-w-0 flex-1 select-text">
            <h1 className="truncate font-bold text-3xl text-fg tracking-tight leading-tight">
              {zhTitle ?? hit.title}
            </h1>
            <div className="mt-1.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-fg-muted text-sm">
              {zhTitle && (
                <Truncated
                  className="max-w-full truncate font-medium text-fg/80"
                  text={hit.title}
                />
              )}
              {zhTitle && hit.author && (
                <span aria-hidden className="opacity-45">
                  ·
                </span>
              )}
              <AuthorLink entry={entry} className="font-medium text-fg/85" />
            </div>
            <Truncated
              as="p"
              className="mt-2 line-clamp-2 max-w-2xl text-fg-muted text-sm leading-relaxed"
              text={displayDescription}
            />
            <div className="mt-3">
              <Tags entry={entry} kind={kind} max={6} />
            </div>
          </div>

          {/* 液态光学玻璃悬浮操作集群（收藏 + 更多 + 单页唯一实心主行动） */}
          <div className="lumi-mat-float flex shrink-0 items-center gap-1.5 rounded-pill p-1.5">
            <FavoriteButton entry={entry} kind={kind} />
            <Menu label={t("discover.menu")} items={menu} />
            <InstallButton
              state={installer.stateOf(entry, kind, installed)}
              kind={kind}
              prominent
              disabled={kind !== "modpack" && !instanceId}
              onClick={() => void installer.start(entry, kind)}
            />
          </div>
        </div>
      </header>

      <div className={`${PAGE_X} mt-1 grid gap-6 lg:grid-cols-[minmax(0,1fr)_288px]`}>
        <section className="flex min-w-0 flex-col gap-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <Tabs<Tab>
              label={t("discover.project.tabs")}
              value={tab}
              onChange={setTab}
              options={[
                { value: "about", label: t("discover.project.about"), icon: FileText },
                ...(supportsVersionsTab
                  ? [
                      {
                        value: "versions" as const,
                        label: t("discover.project.versionsTab"),
                        icon: Layers,
                      },
                    ]
                  : []),
                {
                  value: "gallery",
                  label: t("discover.project.gallery", { n: gallery.length }),
                  icon: Images,
                },
              ]}
            />
            {tab === "about" &&
              machineTranslateEnabled &&
              (source === "modrinth" || source === "curseForge") &&
              Boolean(detail?.body.trim() || hit.description.trim()) && (
                <ProjectTranslateBar
                  translated={translated}
                  showTranslated={showTranslated}
                  translating={translating}
                  onTranslate={(force) => void handleTranslate(force)}
                  onToggleMode={setShowTranslated}
                />
              )}
          </div>

          {tab === "about" ? (
            <div className="select-text rounded-panel lumi-mat-card p-6">
              {detail ? (
                detail.body.trim() ? (
                  <Suspense fallback={<LightSpinner className="size-5 text-accent" />}>
                    <RichText body={displayBody} format={detail.bodyFormat} />
                  </Suspense>
                ) : (
                  <p className="text-fg-muted text-sm">
                    {displayDescription || t("discover.project.noBody")}
                  </p>
                )
              ) : failed ? (
                <p className="text-fg-muted text-sm">{t("discover.project.loadFailedHint")}</p>
              ) : (
                <LightSpinner className="size-5 text-accent" />
              )}
            </div>
          ) : tab === "versions" &&
            supportsVersionsTab &&
            (source === "modrinth" || source === "curseForge") ? (
            <Suspense
              fallback={
                <div className="grid h-48 place-items-center rounded-panel lumi-mat-card">
                  <LightSpinner className="size-6 text-accent" />
                </div>
              }
            >
              <ProjectVersionsTab
                source={source}
                projectId={projectId}
                kind={kind}
                instance={instance}
                installedItem={installedItem}
                gameVersions={detail?.gameVersions ?? []}
                loaders={detail?.loaders ?? []}
              />
            </Suspense>
          ) : gallery.length === 0 ? (
            <EmptyState
              icon={Heart}
              title={t("discover.project.noGallery")}
              hint={t("discover.project.noGalleryHint")}
            />
          ) : (
            <div className="grid grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-3">
              {gallery.map((image, i) => (
                <button
                  key={image.url}
                  type="button"
                  onClick={() => setViewing(i)}
                  className="group relative aspect-video overflow-hidden rounded-panel-inner lumi-mat-well transition-[border-color,scale] duration-(--motion-press) hover:border-line-accent lumi-press-wide"
                >
                  <img
                    src={image.thumbUrl}
                    alt={image.title ?? ""}
                    loading="lazy"
                    decoding="async"
                    className="hover-zoom size-full object-cover transition-[scale] duration-(--motion-page) ease-out group-hover:scale-[1.04]"
                  />
                  {image.title && (
                    <span className="absolute inset-x-0 bottom-0 truncate bg-linear-to-t from-hero-scrim to-transparent px-3 pt-6 pb-2 text-left text-on-hero text-xs">
                      {image.title}
                    </span>
                  )}
                </button>
              ))}
            </div>
          )}
        </section>

        {/* 右侧规格边栏：高对比度版本/加载器芯片 + 精炼等宽数字指标 */}
        <aside className="flex flex-col gap-3.5 lg:sticky lg:top-6 lg:self-start">
          {detail && (detail.gameVersions.length > 0 || detail.loaders.length > 0 || hit.side) && (
            <SpecSection title={t("discover.project.compat")}>
              {support && instance && (
                <div
                  className={`flex items-start gap-2 rounded-row px-3 py-2 text-xs font-medium ring-1 ring-inset ${
                    // 能装进这个实例是「做完了」那类好消息（主色），不能装是提醒（警告色）；不是选中
                    {
                      yes: "bg-accent-soft text-accent-text ring-line-accent/50",
                      no: "bg-warning-soft text-warning ring-warning/35",
                    }[support === "yes" ? "yes" : "no"]
                  }`}
                >
                  {support === "yes" ? (
                    <CircleCheck className="mt-px size-4 shrink-0" aria-hidden />
                  ) : (
                    <CircleAlert className="mt-px size-4 shrink-0" aria-hidden />
                  )}
                  <span className="min-w-0 leading-snug">
                    {t(`discover.project.support.${support}`, {
                      name: instance.name,
                      version: instance.gameVersion,
                    })}
                  </span>
                </div>
              )}

              {versions.shown.length > 0 && (
                <Row label={t("discover.project.versions")}>
                  {versions.shown.map((v) => {
                    const matched =
                      targetSupportsVersion &&
                      instance != null &&
                      matchesVersionGroup(v, instance.gameVersion);
                    return (
                      <Tag
                        key={v}
                        tone={matched ? "accent" : "neutral"}
                        className={
                          matched ? "lumi-num ring-1 ring-line-accent/45 ring-inset" : "lumi-num"
                        }
                      >
                        {v}
                      </Tag>
                    );
                  })}
                  <MoreTag items={versions.hidden} />
                </Row>
              )}

              {detail.loaders.length > 0 && (
                <Row label={t("discover.project.loaders")}>
                  {detail.loaders.map((l) => {
                    const matched =
                      targetLoaderSlug !== null && l.toLowerCase() === targetLoaderSlug;
                    return (
                      <Tag
                        key={l}
                        tone={matched ? "accent" : "neutral"}
                        className={matched ? "ring-1 ring-line-accent/45 ring-inset" : ""}
                      >
                        {t(`discover.loader.${l}`, { defaultValue: l })}
                      </Tag>
                    );
                  })}
                </Row>
              )}

              {hit.side && SideIcon && (
                <Row label={t("discover.project.environment")}>
                  <Tag className="gap-1">
                    <SideIcon className="size-3 shrink-0" aria-hidden />
                    {t(`discover.side.${hit.side}`)}
                  </Tag>
                </Row>
              )}
            </SpecSection>
          )}

          {hit.server && (
            <SpecSection title={t("discover.project.serverInfo")}>
              <div className="flex flex-col gap-2">
                <Fact
                  icon={Globe}
                  label={t("discover.project.address")}
                  value={hit.server.address}
                />
                <ServerLiveFact address={hit.server.address} />
              </div>
              {(hit.server.gameVersions?.length ?? 0) > 0 && (
                <Row label={t("discover.project.versions")}>
                  {(hit.server.gameVersions ?? []).slice(0, 6).map((v) => {
                    const matched =
                      instance != null && matchesVersionGroup(v, instance.gameVersion);
                    return (
                      <Tag
                        key={v}
                        tone={matched ? "accent" : "neutral"}
                        className={
                          matched ? "lumi-num ring-1 ring-line-accent/45 ring-inset" : "lumi-num"
                        }
                      >
                        {v}
                      </Tag>
                    );
                  })}
                </Row>
              )}
              <p className="text-fg-muted text-xs leading-relaxed">
                {hit.server.modpackVersion
                  ? t("discover.project.serverNeedsPack")
                  : t("discover.project.serverVanilla")}
              </p>
            </SpecSection>
          )}

          <SpecSection title={t("discover.project.info")}>
            <div className="flex flex-col gap-2">
              <Fact
                icon={Download}
                label={t("discover.project.downloads")}
                value={formatCount(hit.downloads)}
              />
              {detail?.followers != null && (
                <Fact
                  icon={Heart}
                  label={t("discover.project.followers")}
                  value={formatCount(detail.followers)}
                />
              )}
              {since && <Fact icon={Clock} label={t("discover.project.updated")} value={since} />}
              {published && (
                <Fact
                  icon={CalendarDays}
                  label={t("discover.project.published")}
                  value={published}
                />
              )}
              {detail?.license && (
                <Fact
                  icon={Scale}
                  label={t("discover.project.license")}
                  value={
                    detail.license === "All Rights Reserved"
                      ? t("discover.project.arr")
                      : detail.license
                  }
                />
              )}
            </div>
            <div className="flex flex-wrap gap-1.5 border-line-hairline border-t pt-2.5">
              {entry.sources.map((s) => (
                <Tag key={s}>{t(`discover.sourceName.${s}`)}</Tag>
              ))}
            </div>
          </SpecSection>

          {detail && detail.members.length > 0 && (
            <SpecSection title={t("discover.project.team")} dense>
              {detail.members.slice(0, 8).map((member) => (
                <button
                  key={member.name}
                  type="button"
                  disabled={!member.url}
                  onClick={() => member.url && open(member.url, "打开作者主页")}
                  className="flex items-center gap-2.5 rounded-panel-inner px-2 py-1.5 text-left transition-[background-color,scale] duration-(--motion-press) hover:bg-surface-hover lumi-press-wide disabled:hover:bg-transparent"
                >
                  {member.avatarUrl ? (
                    <img
                      src={member.avatarUrl}
                      alt=""
                      loading="lazy"
                      className="size-8 shrink-0 rounded-pill bg-placeholder object-cover"
                    />
                  ) : (
                    <span className="grid size-8 shrink-0 place-items-center rounded-pill bg-accent-soft font-medium text-accent-text text-xs">
                      {Array.from(member.name)[0]?.toUpperCase() ?? "?"}
                    </span>
                  )}
                  <span className="min-w-0 flex-1">
                    <span className="block truncate font-medium text-fg text-sm">
                      {member.name}
                    </span>
                    <span className="block truncate text-fg-muted text-xs">
                      {member.role
                        ? t(`discover.project.role.${member.role}`, { defaultValue: member.role })
                        : t("discover.project.author")}
                    </span>
                  </span>
                  {member.url && (
                    <ExternalLink className="size-4 shrink-0 text-fg-muted" aria-hidden />
                  )}
                </button>
              ))}
            </SpecSection>
          )}

          {detail && detail.links.length > 0 && (
            <SpecSection title={t("discover.project.linksTitle")} dense>
              {detail.links.map((link) => (
                <button
                  key={link.url}
                  type="button"
                  onClick={() => open(link.url, "打开项目链接")}
                  className="flex items-center gap-2.5 rounded-panel-inner px-2 py-2 text-left text-fg text-sm transition-[background-color,scale] duration-(--motion-press) hover:bg-surface-hover lumi-press-wide"
                >
                  <ExternalLink className="size-4 shrink-0 text-fg-muted" aria-hidden />
                  <span className="truncate">{t(`discover.project.link.${link.kind}`)}</span>
                </button>
              ))}
            </SpecSection>
          )}
        </aside>
      </div>

      <Lightbox
        images={gallery}
        index={viewing}
        onIndex={setViewing}
        onClose={() => setViewing(null)}
      />
      {installer.dialogs}
    </div>
  );
}

/** 详情还没读到、也没从列表带信息过来时，菜单先用一个空的占位 */
function emptyHit(source: ContentSource | undefined, projectId: string) {
  return {
    projectId,
    slug: "",
    title: "",
    description: "",
    author: "",
    iconUrl: null,
    downloads: 0,
    displayCategories: [],
    source: source ?? "modrinth",
    side: null,
    pageUrl: null,
  };
}
