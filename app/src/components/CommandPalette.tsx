import {
  BarChart3,
  CornerDownLeft,
  Heart,
  History,
  type LucideIcon,
  Monitor,
  Package,
  Search,
  Sparkles,
} from "lucide-react";
import { AnimatePresence, m } from "motion/react";
import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { toast } from "sonner";
import { LumiIcon, type LumiIconName } from "@/components/art/LumiIcon";
import { InstanceThumb } from "@/components/discover/TargetPicker";
import { PlayerHead } from "@/components/PlayerHead";
import type { AccountView, InstanceSummary, ThemeMode, WorldView } from "@/lib/bindings";
import { instanceSubtitle } from "@/lib/format";
import { useEscapeLayer, useOverlayBlurLock } from "@/lib/layerStack";
import { duration, ease, spring } from "@/lib/motion";
import { reportError } from "@/lib/report";
import { accentStyle, applyAccent } from "@/lib/themeEngine";
import { useAccountStore, useCurrentAccount } from "@/stores/accounts";
import { type SettingsSection, useAppStore } from "@/stores/app";
import { useGameStore } from "@/stores/game";
import { Segmented } from "./ui/Segmented";
import { Tag } from "./ui/Tag";

type Group = "worlds" | "instances" | "accounts" | "pages" | "actions" | "search";
type ScopeFilter = "all" | "worlds" | "instances" | "pages" | "actions";
const GROUPS: Group[] = ["worlds", "instances", "accounts", "pages", "actions", "search"];
const SCOPES: ScopeFilter[] = ["all", "worlds", "instances", "pages", "actions"];

interface Command {
  id: string;
  group: Group;
  title: string;
  subtitle?: string;
  badge?: ReactNode;
  keywords?: string;
  icon: ReactNode;
  preview?:
    | { kind: "instance"; instance: InstanceSummary; world: WorldView | undefined }
    | { kind: "account"; account: AccountView; skin: string | null; active: boolean }
    | { kind: "swatch"; hue: number; chroma: number; label: string };
  run: () => void;
}

const PER_GROUP = 6;
const iconOf = (Icon: LucideIcon | LumiIconName) =>
  typeof Icon === "string" ? <LumiIcon name={Icon} /> : <Icon className="size-4" aria-hidden />;

/**
 * 命令面板（680px 双栏：左作用域筛选与列表 + 右实时预览，Ctrl + K 或标题栏搜索胶囊触发）。
 * 保持输入占位符包含「搜实例」等契约文字并兼容全程键盘 ↑↓ / Enter / Esc。
 */
export function CommandPalette() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const open = useAppStore((s) => s.paletteOpen);
  const setOpen = useAppStore((s) => s.setPaletteOpen);
  const openSettings = useAppStore((s) => s.openSettings);
  const settings = useAppStore((s) => s.settings);
  const updateSettings = useAppStore((s) => s.updateSettings);
  const instances = useGameStore((s) => s.instances);
  const recent = useGameStore((s) => s.recentWorlds);
  const launch = useGameStore((s) => s.launch);
  const accounts = useAccountStore((s) => s.accounts);
  const currentAccount = useCurrentAccount();
  const selectAccount = useAccountStore((s) => s.select);
  const skins = useAccountStore((s) => s.skins);
  const loadSkin = useAccountStore((s) => s.loadSkin);
  const [query, setQuery] = useState("");
  const [scope, setScope] = useState<ScopeFilter>("all");
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (open) {
      setQuery("");
      setScope("all");
      setActive(0);
      requestAnimationFrame(() => inputRef.current?.focus());
    }
  }, [open]);

  useEffect(() => {
    if (!open) return;
    for (const account of accounts) {
      if (account.skinHash) loadSkin(account);
    }
  }, [open, accounts, loadSkin]);

  const close = () => setOpen(false);

  const commands: Command[] = useMemo(() => {
    const worldOf = new Map((recent ?? []).map((r) => [r.instanceId, r.world]));
    const go = (path: string) => () => navigate(path);
    const goSettings = (section: SettingsSection) => () => openSettings(section);
    const setTheme = (theme: ThemeMode) => () => {
      void updateSettings((s) => ({ ...s, appearance: { ...s.appearance, theme } }));
    };
    const setAccent = (hue: number, chroma: number) => () => {
      applyAccent(hue, chroma);
      void updateSettings((s) => ({
        ...s,
        appearance: { ...s.appearance, accentHue: hue, accentChroma: chroma },
      }));
    };

    const q = query.trim();
    const orderedAccounts = [
      ...accounts.filter((account) => account.id !== currentAccount?.id),
      ...accounts.filter((account) => account.id === currentAccount?.id),
    ];
    const list: Command[] = [
      ...(recent ?? [])
        .filter((r) => r.quickPlay)
        .map((r) => {
          const instance = instances.find((i) => i.id === r.instanceId);
          return {
            id: `world:${r.instanceId}`,
            group: "worlds" as const,
            title: t("palette.resume", { world: r.world.name }),
            subtitle: instance?.name,
            keywords: `${r.world.name} ${instance?.name ?? ""}`,
            icon: iconOf("play"),
            preview: instance ? { kind: "instance" as const, instance, world: r.world } : undefined,
            run: () => void launch(r.instanceId, r.world.folder),
          };
        }),
      ...instances.map((instance) => ({
        id: `instance:${instance.id}`,
        group: "instances" as const,
        title: instance.name,
        subtitle: instanceSubtitle(instance),
        keywords: instance.pack ?? "",
        icon: (
          <InstanceThumb
            instance={instance}
            world={worldOf.get(instance.id)}
            className="h-6 w-9 rounded-row"
          />
        ),
        preview: { kind: "instance" as const, instance, world: worldOf.get(instance.id) },
        run: go(`/instances/${encodeURIComponent(instance.id)}`),
      })),
      ...orderedAccounts.map((account) => {
        const isCurrent = currentAccount?.id === account.id;
        const skinUrl = account.skinHash ? skins[account.skinHash] || null : null;
        return {
          id: `account:${account.id}`,
          group: "accounts" as const,
          title: account.name,
          subtitle: isCurrent ? undefined : t("palette.switchAccountSubtitle"),
          badge: isCurrent ? <Tag tone="accent">{t("palette.accountActiveBadge")}</Tag> : undefined,
          keywords: `account switch user player zhanghao qiehuan qiezhanghao 账号 账户 切换 切账号 ${account.name}`,
          icon: <PlayerHead name={account.name} skin={skinUrl} className="size-6" />,
          preview: {
            kind: "account" as const,
            account,
            skin: skinUrl,
            active: isCurrent,
          },
          run: () => {
            if (isCurrent) return;
            void selectAccount(account.id)
              .then(() => {
                if (useAccountStore.getState().selected === account.id) {
                  toast.success(t("account.switchedToast", { name: account.name }));
                }
              })
              .catch((error: unknown) => reportError(error, "切换账户"));
          },
        };
      }),
      {
        id: "page:home",
        group: "pages",
        title: t("nav.home"),
        keywords: "home shouye",
        icon: <LumiIcon name="home" />,
        run: go("/"),
      },
      {
        id: "page:instances",
        group: "pages",
        title: t("nav.instances"),
        keywords: "instances shili",
        icon: <LumiIcon name="library" />,
        run: go("/instances"),
      },
      {
        id: "page:discover",
        group: "pages",
        title: t("discover.title"),
        keywords: "discover ziyuan mod",
        icon: <LumiIcon name="discover" />,
        run: go("/discover"),
      },
      {
        id: "page:lab",
        group: "pages",
        title: t("nav.lab"),
        keywords: "lab shiyanshi bisect keybind atlas shader pack diff",
        icon: <LumiIcon name="lab" />,
        run: go("/lab"),
      },
      {
        id: "page:link",
        group: "pages",
        title: t("nav.link"),
        keywords: "link lianji multiplayer host join room lan",
        icon: <LumiIcon name="link" />,
        run: go("/link"),
      },
      {
        id: "page:favorites",
        group: "pages",
        title: t("kind.favorites"),
        keywords: "favorites shoucang",
        icon: iconOf(Heart),
        run: go("/discover?kind=favorites"),
      },
      {
        id: "settings:appearance",
        group: "pages",
        title: t("palette.settings", { section: t("settings.appearance") }),
        keywords:
          "settings theme shezhi waiguan 深色 浅色 主题 主色 自动封面 流畅 精美 动效 音效 sound language 语言",
        icon: iconOf("palette"),
        run: goSettings("appearance"),
      },
      {
        id: "settings:game",
        group: "pages",
        title: t("palette.settings", { section: t("settings.game") }),
        keywords:
          "settings memory ram gpu maximized shezhi youxi 内存 整理内存 内存优化 显卡 窗口 最大化 游戏语言 最小化 释放界面 聚焦 关联目录 高级 钩子 启动前 退出后 标题 discord",
        icon: iconOf("game"),
        run: goSettings("game"),
      },
      {
        id: "settings:sync",
        group: "pages",
        title: t("palette.settings", { section: t("settings.sync") }),
        keywords:
          "settings sync instance options servers packs command hotbar shezhi tongbu 实例同步 跨实例 同步 按键 服务器 通用资源包 光影 命令记录 创造 物品栏",
        icon: iconOf("sync"),
        run: goSettings("sync"),
      },
      {
        id: "settings:java",
        group: "pages",
        title: t("palette.settings", { section: t("settings.java") }),
        keywords: "settings java jvm gc args shezhi 运行时 参数 垃圾回收 环境变量",
        icon: iconOf("coffee"),
        run: goSettings("java"),
      },
      {
        id: "settings:worlds",
        group: "pages",
        title: t("palette.settings", { section: t("settings.worlds") }),
        keywords:
          "settings worlds storage backup cache shezhi shijie cunchu 存储 存档 自动备份 备份 清理 缓存 游戏目录 闲置版本 导出设置 导入设置",
        icon: iconOf("storage"),
        run: goSettings("worlds"),
      },
      {
        id: "settings:download",
        group: "pages",
        title: t("palette.settings", { section: t("settings.download") }),
        keywords:
          "settings download doh proxy shezhi xiazai 下载 代理 并发 连通性 网络诊断 补件 前置 平台",
        icon: iconOf("download"),
        run: goSettings("download"),
      },
      {
        id: "settings:link",
        group: "pages",
        title: t("palette.settings", { section: t("settings.link") }),
        keywords:
          "settings link lianji multiplayer privacy direct nodes relay shezhi 联机 隐私 只直连 节点 人数",
        icon: iconOf("link"),
        run: goSettings("link"),
      },
      {
        id: "page:downloads",
        group: "pages",
        title: t("downloads.title"),
        keywords: "download history xiazai lishi renwu 任务中心 下载历史",
        icon: iconOf(History),
        run: () => useGameStore.getState().setHistoryOpen(true),
      },
      {
        id: "settings:about",
        group: "pages",
        title: t("palette.settings", { section: t("settings.about") }),
        keywords:
          "about version update onboarding license privacy credits thirdparty kokoa kokoa77 author developer guanyu 更新 检查更新 引导 版本 开源 许可 隐私 致谢 第三方 开发者 作者",
        icon: iconOf("about"),
        run: goSettings("about"),
      },
      {
        id: "action:new",
        group: "actions",
        title: t("nav.newInstance"),
        keywords: "new create xinjian",
        icon: iconOf("add"),
        run: go("/instances?new=1"),
      },
      {
        id: "action:weekly-report",
        group: "actions",
        title: t("weekly.menu"),
        keywords: "weekly report stats play time zhoubao tongji 周报 游玩统计",
        icon: iconOf(BarChart3),
        run: () => useAppStore.getState().setWeeklyReportOpen(true),
      },
      {
        id: "action:whats-new",
        group: "actions",
        title: t("whatsNew.title"),
        keywords: t("whatsNew.paletteKeywords"),
        icon: iconOf(Sparkles),
        run: () => useAppStore.getState().setWhatsNewOpen(true),
      },
      {
        id: "action:theme-light",
        group: "actions",
        title: t("palette.themeLight"),
        keywords: "theme light day baitian qianse 浅色 亮色 主题",
        icon: iconOf("sun"),
        run: setTheme("light"),
      },
      {
        id: "action:theme-dark",
        group: "actions",
        title: t("palette.themeDark"),
        keywords: "theme dark night heiye shense 深色 暗色 主题",
        icon: iconOf("moon"),
        run: setTheme("dark"),
      },
      {
        id: "action:theme-system",
        group: "actions",
        title: t("palette.themeSystem"),
        keywords: "theme system auto xitong 跟随系统 主题",
        icon: iconOf(Monitor),
        run: setTheme("system"),
      },
      {
        id: "action:accent-sky",
        group: "actions",
        title: t("palette.accentTo", { name: t("accent.swatch.sky") }),
        keywords: "accent color sky blue zhuse 主色 天青",
        icon: iconOf("palette"),
        preview: { kind: "swatch", hue: 245, chroma: 0.15, label: t("accent.swatch.sky") },
        run: setAccent(245, 0.15),
      },
      {
        id: "action:accent-sakura",
        group: "actions",
        title: t("palette.accentTo", { name: t("accent.swatch.sakura") }),
        keywords: "accent color sakura pink zhuse 主色 樱绯",
        icon: iconOf("palette"),
        preview: { kind: "swatch", hue: 355, chroma: 0.13, label: t("accent.swatch.sakura") },
        run: setAccent(355, 0.13),
      },
      ...(q
        ? [
            {
              id: "search:mod",
              group: "search" as const,
              title: t("palette.searchIn", { q, kind: t("kind.mod") }),
              icon: iconOf("search"),
              run: go(`/discover?kind=mod&q=${encodeURIComponent(q)}`),
            },
            {
              id: "search:modpack",
              group: "search" as const,
              title: t("palette.searchIn", { q, kind: t("kind.modpack") }),
              icon: iconOf(Package),
              run: go(`/discover?kind=modpack&q=${encodeURIComponent(q)}`),
            },
          ]
        : []),
    ];

    const scoped =
      scope === "all"
        ? list
        : scope === "actions"
          ? list.filter((c) => c.group === "actions" || c.group === "accounts")
          : list.filter((c) => c.group === scope);
    const needle = q.toLowerCase();
    const matched = needle
      ? scoped.filter(
          (c) =>
            c.group === "search" ||
            `${c.title} ${c.subtitle ?? ""} ${c.keywords ?? ""}`.toLowerCase().includes(needle),
        )
      : scoped;
    return GROUPS.flatMap((g) => matched.filter((c) => c.group === g).slice(0, PER_GROUP));
  }, [
    query,
    scope,
    instances,
    recent,
    accounts,
    currentAccount,
    selectAccount,
    skins,
    t,
    navigate,
    openSettings,
    launch,
    settings,
    updateSettings,
  ]);

  useEffect(() => {
    setActive((i) => Math.min(i, Math.max(0, commands.length - 1)));
  }, [commands.length]);

  useEffect(() => {
    listRef.current
      ?.querySelector(`[data-index="${active}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const runAt = (index: number) => {
    const command = commands[index];
    if (!command) return;
    close();
    command.run();
  };

  const releaseBlur = useOverlayBlurLock(open);
  useEscapeLayer(open, close);

  const onKeyDown = (event: React.KeyboardEvent) => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActive((i) => (commands.length === 0 ? 0 : (i + 1) % commands.length));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setActive((i) => (commands.length === 0 ? 0 : (i - 1 + commands.length) % commands.length));
    } else if (event.key === "Enter") {
      event.preventDefault();
      runAt(active);
    }
  };

  const currentCmd = commands[active] ?? null;
  let lastGroup: Group | null = null;

  return createPortal(
    <AnimatePresence onExitComplete={releaseBlur}>
      {open && (
        <m.div
          className="fixed inset-0 z-(--z-dialog) flex justify-center bg-scrim pt-[13vh] lumi-window-clip"
          initial={{ opacity: 0 }}
          animate={{ opacity: 1, transition: { duration: duration.overlay, ease: ease.out } }}
          exit={{
            opacity: 0,
            transition: { duration: duration.press, ease: ease.in },
            pointerEvents: "none",
          }}
          onMouseDown={(event) => {
            if (event.target === event.currentTarget) close();
          }}
        >
          <m.div
            role="dialog"
            aria-modal="true"
            aria-label={t("palette.title")}
            className="lumi-mat-float flex h-fit max-h-[72vh] w-[680px] max-w-[calc(100vw-48px)] flex-col overflow-hidden rounded-dialog"
            initial={{ opacity: 0, scale: 0.98, y: -8 }}
            animate={{ opacity: 1, scale: 1, y: 0, transition: spring.sheet }}
            exit={{
              opacity: 0,
              scale: 0.99,
              transition: { duration: duration.press, ease: ease.in },
            }}
            onKeyDown={onKeyDown}
          >
            <div className="flex items-center gap-3 border-line-subtle border-b px-5 py-3.5">
              <Search className="size-5 shrink-0 text-fg-muted" aria-hidden />
              <input
                ref={inputRef}
                value={query}
                onChange={(event) => {
                  setQuery(event.target.value);
                  setActive(0);
                }}
                placeholder={t("palette.placeholder")}
                aria-label={t("palette.placeholder")}
                className="lumi-bare-input min-w-0 flex-1 bg-transparent text-base text-fg leading-normal outline-none placeholder:text-fg-muted/75 focus-visible:shadow-none focus-visible:outline-none"
              />
            </div>
            <div className="flex items-center gap-1.5 border-line-subtle border-b px-5 pt-2.5 pb-2">
              <Segmented
                label={t("palette.placeholder")}
                size="sm"
                value={scope}
                onChange={(next) => {
                  setScope(next);
                  setActive(0);
                }}
                options={SCOPES.map((s) => ({ value: s, label: t(`palette.scope.${s}`) }))}
              />
            </div>
            <div className="flex min-h-0 flex-1 overflow-hidden">
              <div ref={listRef} role="listbox" className="min-h-0 flex-1 overflow-y-auto p-2">
                {commands.length === 0 && (
                  <p className="px-3 py-8 text-center text-fg-muted text-sm">
                    {t("palette.empty")}
                  </p>
                )}
                {commands.map((command, index) => {
                  const header = command.group !== lastGroup;
                  lastGroup = command.group;
                  const isActive = index === active;
                  return (
                    <div key={command.id}>
                      {header && (
                        <p className="px-3 pt-2 pb-1 text-fg-muted text-xs">
                          {t(`palette.group.${command.group}`)}
                        </p>
                      )}
                      <button
                        type="button"
                        role="option"
                        aria-selected={isActive}
                        data-index={index}
                        onMouseMove={() => setActive(index)}
                        onClick={() => runAt(index)}
                        className={`lumi-press-wide relative flex w-full cursor-pointer items-center gap-3 rounded-panel-inner py-2 pr-3 pl-3.5 text-left text-fg text-sm transition-[background-color,scale] duration-(--motion-press) ${
                          isActive ? "bg-hover" : ""
                        }`}
                      >
                        {isActive && (
                          <m.span
                            layoutId="palette-active-bar"
                            transition={spring.snap}
                            className="absolute top-2 bottom-2 left-1.5 w-[3px] rounded-pill bg-accent"
                            aria-hidden
                          />
                        )}
                        <span
                          className={`grid w-9 shrink-0 place-items-center ${isActive ? "text-accent-text" : "text-fg-muted"}`}
                        >
                          {command.icon}
                        </span>
                        <span className="min-w-0 flex-1 truncate">{command.title}</span>
                        {command.badge}
                        {command.subtitle && (
                          <span className="max-w-[35%] shrink-0 truncate text-fg-muted text-xs">
                            {command.subtitle}
                          </span>
                        )}
                        {isActive && (
                          <CornerDownLeft
                            className="size-4 shrink-0 text-accent-text"
                            aria-hidden
                          />
                        )}
                      </button>
                    </div>
                  );
                })}
              </div>
              <aside className="hidden w-56 shrink-0 flex-col justify-between border-line-subtle border-l bg-mat-well p-4 sm:flex">
                {currentCmd ? (
                  <div className="flex flex-col gap-3">
                    {currentCmd.preview?.kind === "instance" ? (
                      <InstanceThumb
                        instance={currentCmd.preview.instance}
                        world={currentCmd.preview.world}
                        className="aspect-video w-full rounded-row lumi-image-lift"
                      />
                    ) : currentCmd.preview?.kind === "account" ? (
                      <div className="grid h-20 w-full place-items-center rounded-row lumi-mat-card">
                        <PlayerHead
                          name={currentCmd.preview.account.name}
                          skin={currentCmd.preview.skin}
                          className="size-12"
                        />
                      </div>
                    ) : currentCmd.preview?.kind === "swatch" ? (
                      <div
                        className="accent-scope h-20 w-full rounded-row bg-accent lumi-image-lift"
                        style={accentStyle(currentCmd.preview.hue, currentCmd.preview.chroma)}
                      />
                    ) : (
                      <div className="grid h-20 w-full place-items-center rounded-row lumi-mat-card text-accent-text">
                        {currentCmd.icon}
                      </div>
                    )}
                    <div className="space-y-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="inline-block rounded-badge bg-accent-soft px-1.5 py-0.5 font-medium text-2xs text-accent-text">
                          {t(`palette.group.${currentCmd.group}`)}
                        </span>
                        {currentCmd.preview?.kind === "account" && currentCmd.preview.active && (
                          <Tag tone="accent">{t("palette.accountActiveBadge")}</Tag>
                        )}
                      </div>
                      <p className="font-medium text-fg text-sm leading-snug">{currentCmd.title}</p>
                      {currentCmd.preview?.kind === "account" ? (
                        <p className="text-fg-muted text-xs leading-relaxed">
                          {currentCmd.preview.active
                            ? t("palette.accountCurrentHint")
                            : t("palette.accountSwitchPreviewHint")}
                        </p>
                      ) : (
                        currentCmd.subtitle && (
                          <p className="text-fg-muted text-xs leading-relaxed">
                            {currentCmd.subtitle}
                          </p>
                        )
                      )}
                    </div>
                  </div>
                ) : null}
                <p className="text-2xs text-fg-muted">{t("palette.previewHint")}</p>
              </aside>
            </div>
            <div className="flex gap-4 border-line-subtle border-t px-5 py-2.5 text-fg-muted text-xs">
              <span>{t("palette.hint.move")}</span>
              <span>{t("palette.hint.run")}</span>
              <span>{t("palette.hint.close")}</span>
            </div>
          </m.div>
        </m.div>
      )}
    </AnimatePresence>,
    document.body,
  );
}
