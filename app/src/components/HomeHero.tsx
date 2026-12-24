import {
  AppWindow,
  ArrowLeftRight,
  BarChart3,
  Boxes,
  FolderOpen,
  ListTodo,
  MonitorUp,
  MoreHorizontal,
  NotebookPen,
  Package,
  Pause,
  Pin,
  PinOff,
  Play,
  Share2,
  Shuffle,
  SkipForward,
} from "lucide-react";
import { lazy, Suspense, useCallback, useState } from "react";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { toast } from "sonner";
import { unwrap } from "@/lib/api";
import {
  commands,
  type InstanceSummary,
  type RecentServer,
  type RecentWorld,
} from "@/lib/bindings";
import { worldFacts } from "@/lib/format";
import { serverPinKey, worldPinKey } from "@/lib/homePins";
import { useCinemaParallax } from "@/lib/interactions";
import { HOME_STAGE, HOME_STAGE_CONTENT } from "@/lib/layout";
import { reportError } from "@/lib/report";
import { useAppStore } from "@/stores/app";
import { isActive, useGameStore } from "@/stores/game";
import { useBackgroundItems } from "./backgroundItems";
import type { HomeTarget } from "./HomeQuickStrip";
import { HomeWorldSwitcher } from "./HomeQuickStrip";
import { PortalLaunchBeam } from "./home/PortalLaunchBeam";
import { PlayButton } from "./PlayButton";
import { ServerIcon, ServerStatusLine, useServerStatus } from "./ServerStatus";
import { Stagger, StaggerItem } from "./Stagger";
import { ActionChip } from "./ui/ActionChip";
import { Truncated } from "./ui/HoverCard";
import { Menu, type MenuItem } from "./ui/Menu";

const HomeCharacterStage = lazy(async () => ({
  default: (await import("./HomeCharacterStage")).HomeCharacterStage,
}));
const LumiHomeDeck = lazy(async () => ({
  default: (await import("./home/LumiHomeDeck")).LumiHomeDeck,
}));

const NotesDialog = lazy(async () => ({
  default: (await import("./worlds/NotesDialog")).NotesDialog,
}));
const AutoCoverDialog = lazy(async () => ({
  default: (await import("./worlds/AutoCoverDialog")).AutoCoverDialog,
}));
const ShareCardDialog = lazy(async () => ({
  default: (await import("./worlds/ShareCardDialog")).ShareCardDialog,
}));

/** 在资源管理器里打开实例文件夹（路径由后端解析，界面只传 ID） */
export function openInstanceFolder(instanceId: string): void {
  commands
    .instancesOpenFolder(instanceId)
    .then(unwrap)
    .catch((error: unknown) => reportError(error, "打开实例文件夹"));
}

export type HomeHeroTarget =
  | { kind: "world"; entry: RecentWorld }
  | { kind: "server"; entry: RecentServer };

/**
 * 首页主舞台（HomeHero）：
 * - 100vw 全幅电影构图，彻底移除多余 HUD 模式切换与遮挡底条，底部地平线 100% 干净留白；
 * - 标题旁 ▾ 与「⋯」共用唯一液态玻璃世界切换弹层（+ [ / ] 快捷键）；
 * - 右上开放天际锚定自适应角色伴生舞台（登录态展示大头像档案，未登录呈现发光登录邀请卡）。
 */
export function HomeHero({
  instance,
  target,
  worlds,
  servers,
  instances,
  onPick,
  pins = [],
  onTogglePin,
  coverCount = 1,
  dynamicCover = true,
  onToggleDynamicCover,
  onNextCover,
  exiting = false,
}: {
  instance: InstanceSummary;
  target: HomeHeroTarget;
  worlds: RecentWorld[];
  servers: RecentServer[];
  instances: InstanceSummary[];
  onPick: (next: HomeTarget) => void;
  pins?: string[];
  onTogglePin?: (key: string) => boolean;
  coverCount?: number;
  dynamicCover?: boolean;
  onToggleDynamicCover?: () => void;
  onNextCover?: () => void;
  /** 首页正在退场（切往其他路由）：第 0 帧即冻结视差与角色动画，零退场抢帧 */
  exiting?: boolean;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const launch = useGameStore((s) => s.launch);
  const session = useGameStore((s) => s.sessions[instance.id]);
  const pendingLaunch = useGameStore((s) => s.pendingLaunches[instance.id] === true);
  const running = isActive(session);
  const launching =
    pendingLaunch || session?.state.kind === "starting" || session?.state.kind === "loading";

  const [directQuickPlay, setDirectQuickPlay] = useState(() => {
    try {
      const saved = localStorage.getItem("mcl.directQuickPlay");
      return saved === null ? true : saved === "1";
    } catch {
      return true;
    }
  });
  const toggleDirectQuickPlay = useCallback(() => {
    setDirectQuickPlay((prev) => {
      const next = !prev;
      try {
        localStorage.setItem("mcl.directQuickPlay", next ? "1" : "0");
      } catch {
        // 忽略受限存储环境
      }
      return next;
    });
  }, []);

  const [pickerOpen, setPickerOpen] = useState(false);
  const [notesOpen, setNotesOpen] = useState(false);
  const [notesLoaded, setNotesLoaded] = useState(false);
  const [autoCoverOpen, setAutoCoverOpen] = useState(false);
  const [autoCoverLoaded, setAutoCoverLoaded] = useState(false);
  const [shareOpen, setShareOpen] = useState(false);
  const [shareLoaded, setShareLoaded] = useState(false);

  useCinemaParallax(!launching && !pickerOpen && !exiting, exiting);

  const world = target.kind === "world" ? target.entry.world : null;
  const server = target.kind === "server" ? target.entry : null;
  const quickPlay = target.entry.quickPlay;
  const canPick = worlds.length + servers.length > 1;
  const serverStatus = useServerStatus(server?.address);

  const openNotes = useCallback(() => {
    setNotesLoaded(true);
    setNotesOpen(true);
  }, []);
  const openAutoCovers = useCallback(() => {
    setAutoCoverLoaded(true);
    setAutoCoverOpen(true);
  }, []);
  const openShareCard = useCallback(() => {
    setShareLoaded(true);
    setShareOpen(true);
  }, []);

  const background = useBackgroundItems(instance.id, world, world ? openAutoCovers : undefined);

  const currentTarget: HomeTarget =
    target.kind === "world"
      ? { kind: "world", instanceId: instance.id }
      : { kind: "server", instanceId: instance.id, address: target.entry.address };
  const currentPinKey = world
    ? worldPinKey(instance.id, world.folder)
    : server
      ? serverPinKey(instance.id, server.address)
      : null;
  const currentPinned = Boolean(currentPinKey && pins.includes(currentPinKey));

  const useQuickPlay = Boolean(quickPlay && directQuickPlay);

  const items: MenuItem[] = [
    ...(currentPinKey && onTogglePin
      ? [
          {
            key: "pin",
            label: t(currentPinned ? "home.world.unpin" : "home.world.pin"),
            icon: currentPinned ? PinOff : Pin,
            onSelect: () => {
              const pinned = onTogglePin(currentPinKey);
              toast.success(t(pinned ? "home.world.pinnedToast" : "home.world.unpinnedToast"));
            },
          },
        ]
      : []),
    ...(quickPlay && !running
      ? [
          {
            key: "title",
            label: t("home.world.titleScreen"),
            icon: AppWindow,
            onSelect: () => void launch(instance.id),
          },
          {
            key: "toggleDirectQuickPlay",
            label: directQuickPlay
              ? t("home.dock.switchToTitleMode")
              : t("home.dock.switchToDirectMode"),
            icon: ArrowLeftRight,
            onSelect: toggleDirectQuickPlay,
          },
        ]
      : []),
    {
      key: "manage",
      label: t("home.manage"),
      icon: Package,
      onSelect: () => navigate(`/instances/${encodeURIComponent(instance.id)}`),
    },
    ...(canPick
      ? [
          {
            key: "pick",
            label: t("home.world.pick"),
            icon: Shuffle,
            onSelect: () => setPickerOpen(true),
          },
        ]
      : []),
    ...(world
      ? [
          {
            key: "notes",
            label: t("notes.menu"),
            icon: NotebookPen,
            onSelect: openNotes,
          },
          {
            key: "shareCard",
            label: t("shareCard.menu"),
            icon: Share2,
            onSelect: openShareCard,
          },
          {
            key: "shortcut",
            label: t("shortcut.menu"),
            icon: MonitorUp,
            onSelect: () => void useGameStore.getState().createShortcut(instance.id, world.folder),
          },
          ...background,
          ...(coverCount >= 2 && onNextCover
            ? [
                {
                  key: "background-next-slide",
                  label: t("background.nextSlide"),
                  icon: SkipForward,
                  onSelect: onNextCover,
                },
              ]
            : []),
          ...(coverCount >= 2 && onToggleDynamicCover
            ? [
                {
                  key: "background-dynamic-toggle",
                  label: t(dynamicCover ? "background.dynamicPause" : "background.dynamicPlay"),
                  icon: dynamicCover ? Pause : Play,
                  onSelect: onToggleDynamicCover,
                },
              ]
            : []),
        ]
      : []),
    {
      key: "folder",
      label: t("home.world.openFolder"),
      icon: FolderOpen,
      onSelect: () => openInstanceFolder(instance.id),
    },
    {
      key: "all",
      label: t("home.world.allInstances"),
      icon: Boxes,
      onSelect: () => navigate("/instances"),
    },
    {
      key: "weeklyReport",
      label: t("weekly.menu"),
      icon: BarChart3,
      onSelect: () => useAppStore.getState().setWeeklyReportOpen(true),
    },
  ];

  const staggerKey = world
    ? `world:${instance.id}:${world.folder}`
    : `server:${instance.id}:${server?.address ?? ""}`;
  const targetTitle = world ? world.name : server?.name || server?.address || "";
  const launchStageText =
    session?.state.kind === "loading"
      ? t("home.portal.entering", { name: targetTitle })
      : t("home.portal.preparing", { name: targetTitle });

  return (
    <section className={`relative ${HOME_STAGE}`}>
      <Suspense fallback={null}>
        <HomeCharacterStage dimmed={launching} exiting={exiting} world={world} />
      </Suspense>

      <div className={HOME_STAGE_CONTENT}>
        <div className="lumi-hero-text min-w-0 flex-1 text-on-hero">
          <div
            className={`mb-4 hidden min-[680px]:block transition-opacity duration-(--motion-toggle) ${
              launching ? "pointer-events-none opacity-25" : "opacity-100"
            }`}
          >
            <Suspense fallback={null}>
              <LumiHomeDeck instance={instance} world={world} suspended={launching || running} />
            </Suspense>
          </div>
          <Stagger key={staggerKey} className="min-w-0">
            <StaggerItem className="flex items-center gap-3">
              {world && world.imageKind === "icon" && world.imageUrl && (
                <img
                  src={world.imageUrl}
                  alt=""
                  className="size-10 shrink-0 rounded-row lumi-image-lift [image-rendering:pixelated]"
                />
              )}
              {server && (
                <ServerIcon
                  status={serverStatus}
                  className="size-10 shrink-0 rounded-row lumi-image-lift"
                />
              )}
              <Truncated
                as="p"
                className="truncate font-medium text-on-hero-muted text-sm"
                text={
                  world
                    ? t("home.world.continue", { instance: instance.name })
                    : t("home.server.continue", { instance: instance.name })
                }
              />
            </StaggerItem>
            <StaggerItem className="mt-1.5 flex min-w-0 items-center gap-3">
              <Truncated
                as="h1"
                className="truncate font-semibold text-hero tracking-[-0.025em]"
                text={targetTitle}
              />
              {canPick && (
                <HomeWorldSwitcher
                  current={currentTarget}
                  worlds={worlds}
                  servers={servers}
                  instances={instances}
                  open={pickerOpen}
                  onOpenChange={setPickerOpen}
                  onPick={onPick}
                  pins={pins}
                  onTogglePin={onTogglePin}
                />
              )}
            </StaggerItem>
            {world?.note && (
              <StaggerItem className="mt-2.5 flex min-w-0">
                <ActionChip
                  floating
                  icon={
                    world.note.kind === "todo" ? (
                      <ListTodo className="size-4" aria-hidden />
                    ) : undefined
                  }
                  label={
                    world.note.kind === "todo"
                      ? t("notes.next", { text: world.note.text })
                      : world.note.text
                  }
                  onClick={openNotes}
                />
              </StaggerItem>
            )}
            {world && (
              <StaggerItem className="lumi-num mt-2.5 flex flex-wrap items-center gap-x-2.5 gap-y-1 text-on-hero-muted text-sm">
                {worldFacts(world, t).map((fact, idx) => (
                  <span key={fact} className="inline-flex items-center gap-2.5">
                    {idx > 0 && (
                      <span aria-hidden className="opacity-45">
                        ·
                      </span>
                    )}
                    <span>{fact}</span>
                  </span>
                ))}
              </StaggerItem>
            )}
            {server && (
              <StaggerItem className="mt-2.5 flex flex-wrap items-center gap-x-2.5 gap-y-1 text-on-hero-muted text-sm">
                <ServerStatusLine status={serverStatus} address={server.address} tone="hero" />
                <span aria-hidden className="opacity-45">
                  ·
                </span>
                <span className="lumi-num">{server.address}</span>
              </StaggerItem>
            )}
            {!quickPlay && (
              <StaggerItem>
                <p className="mt-2.5 text-on-hero-muted text-sm">
                  {t(world ? "home.world.noQuickPlay" : "home.server.noQuickPlay", {
                    version: instance.gameVersion,
                  })}
                </p>
              </StaggerItem>
            )}
          </Stagger>
        </div>

        <div className="flex shrink-0 items-center gap-2.5">
          {world ? (
            <PlayButton
              instanceId={instance.id}
              world={useQuickPlay ? world.folder : undefined}
              label={useQuickPlay ? t("home.world.resume") : undefined}
              sub={useQuickPlay ? t("home.world.resumeSub", { world: world.name }) : undefined}
              large
            />
          ) : server ? (
            <PlayButton
              instanceId={instance.id}
              server={useQuickPlay ? server.address : undefined}
              label={useQuickPlay ? t("home.server.join") : undefined}
              sub={
                useQuickPlay
                  ? t("home.server.joinSub", { server: server.name || server.address })
                  : undefined
              }
              large
            />
          ) : null}
          <Menu
            label={t("home.world.more")}
            items={items}
            up
            trigger="hero"
            size="lg"
            icon={MoreHorizontal}
          />
        </div>
      </div>

      <PortalLaunchBeam active={launching} stageText={launchStageText} />

      {world && notesLoaded && (
        <Suspense fallback={null}>
          <NotesDialog
            instanceId={instance.id}
            world={notesOpen ? { folder: world.folder, name: world.name, seed: world.seed } : null}
            onClose={() => setNotesOpen(false)}
          />
        </Suspense>
      )}
      {world && autoCoverLoaded && (
        <Suspense fallback={null}>
          <AutoCoverDialog
            instanceId={instance.id}
            world={autoCoverOpen ? { folder: world.folder, name: world.name } : null}
            onClose={() => setAutoCoverOpen(false)}
          />
        </Suspense>
      )}
      {world && shareLoaded && (
        <Suspense fallback={null}>
          <ShareCardDialog
            target={shareOpen ? { instance, world } : null}
            onClose={() => setShareOpen(false)}
          />
        </Suspense>
      )}
    </section>
  );
}
