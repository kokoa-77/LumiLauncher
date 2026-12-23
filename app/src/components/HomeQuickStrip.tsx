import { ArrowRight, ChevronDown, Globe2, Pin, Server } from "lucide-react";
import { AnimatePresence, m } from "motion/react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { useNavigate } from "react-router";
import { toast } from "sonner";
import type { InstanceSummary, RecentServer, RecentWorld } from "@/lib/bindings";
import { imageAt } from "@/lib/cover";
import { serverPinKey, worldPinKey } from "@/lib/homePins";
import { duration, ease, spring } from "@/lib/motion";
import { ChoiceCard } from "./ui/ChoiceCard";
import { IconButton } from "./ui/IconButton";
import { ToggleIconButton } from "./ui/ToggleIconButton";

/** 首页的主角：某个实例最近玩的单人世界，或某个实例的多人服务器 */
export type HomeTarget =
  | { kind: "world"; instanceId: string }
  | { kind: "server"; instanceId: string; address: string };

/** 归一化服务器地址（去首尾空白 + 转小写），保持去重、选中与高亮口径一致。 */
export function normalizeServerAddress(address: string): string {
  return address.trim().toLowerCase();
}

/** 按 (instanceId, 归一化地址) 去重服务器列表并保留首次出现顺序。 */
export function dedupeRecentServers(servers: RecentServer[]): RecentServer[] {
  const out: RecentServer[] = [];
  const seen = new Set<string>();
  for (const entry of servers) {
    const addr = normalizeServerAddress(entry.address);
    if (!addr) continue;
    const key = `${entry.instanceId}::${addr}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(entry);
  }
  return out;
}

/** 弹层离窗口边、离按钮、离顶部标题栏留的空 */
const EDGE = 16;
const GAP = 12;
const TITLEBAR_SAFE = 60;
const MAX_WIDTH = 580;
const MAX_LIST_HEIGHT = 340;
/** 底部「[ / ] 切换 · 全部 N 个」那一栏的高度 */
const FOOTER_HEIGHT = 40;

interface Placement {
  left: number;
  bottom: number;
  width: number;
  listMax: number;
}

/** 弹层贴着按钮往上长；窄窗时往左挪、不出界；上面空间不够时列表变矮，不钻到标题栏下面 */
function placeAbove(anchor: DOMRect): Placement {
  const viewW = window.innerWidth;
  const width = Math.min(MAX_WIDTH, viewW - EDGE * 2);
  const left = Math.max(EDGE, Math.min(anchor.left, viewW - width - EDGE));
  const room = anchor.top - GAP - TITLEBAR_SAFE - FOOTER_HEIGHT;
  return {
    left,
    bottom: window.innerHeight - anchor.top + GAP,
    width,
    listMax: Math.max(120, Math.min(MAX_LIST_HEIGHT, room)),
  };
}

interface SwitcherItem {
  key: string;
  pinKey: string;
  pinned: boolean;
  kind: "world" | "server";
  title: string;
  subtitle: string;
  imageUrl: string | null;
  pixelated: boolean;
  active: boolean;
  onSelect: () => void;
}

/**
 * 首页世界与服务器快速切换弹层（HomeWorldSwitcher）：
 * - 锚定于主标题旁 ▾ 按钮并向上展开至开阔天空区，彻底清除静息态底条遮挡，让底部地平线 100% 纯净；
 * - 弹层挂到外层（`--z-portal-menu`，压在标题栏之上），窄窗时往左挪不出界，上方空间不够时列表自动变矮；
 * - 严格去重服务器并自动用地址区分重名；支持 [ / ] 快捷键随时循环切换，底部提供「全部 N 个 →」直达实例库。
 */
export function HomeWorldSwitcher({
  current,
  worlds,
  servers,
  instances,
  open,
  onOpenChange,
  onPick,
  pins = [],
  onTogglePin,
}: {
  current: HomeTarget;
  worlds: RecentWorld[];
  servers: RecentServer[];
  instances: InstanceSummary[];
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onPick: (next: HomeTarget) => void;
  pins?: string[];
  onTogglePin?: (key: string) => boolean;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const rootRef = useRef<HTMLDivElement>(null);
  const popRef = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<Placement | null>(null);

  // 打开时按按钮的位置算弹层放哪；窗口大小变了重新算
  useLayoutEffect(() => {
    if (!open) return;
    const update = () => {
      const rect = rootRef.current?.getBoundingClientRect();
      if (rect) setPlace(placeAbove(rect));
    };
    update();
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, [open]);

  const { worldItems, serverItems, allItems } = useMemo(() => {
    const instanceName = (id: string) => instances.find((i) => i.id === id)?.name ?? id;
    const wList: SwitcherItem[] = [];

    for (const w of worlds.slice(0, 10)) {
      const active = current.kind === "world" && current.instanceId === w.instanceId;
      const pinKey = worldPinKey(w.instanceId, w.world.folder);
      wList.push({
        key: `w:${w.instanceId}:${w.world.folder}`,
        pinKey,
        pinned: pins.includes(pinKey),
        kind: "world",
        title: w.world.name,
        subtitle: instanceName(w.instanceId),
        imageUrl: w.world.imageUrl ?? null,
        pixelated: w.world.imageKind === "icon",
        active,
        onSelect: () => {
          onOpenChange(false);
          onPick({ kind: "world", instanceId: w.instanceId });
        },
      });
    }

    // 服务器按 (instanceId, 归一化 address) 严格去重，并统计重名以便自动用地址区分
    const dedupedServers = dedupeRecentServers(servers);
    const nameCounts = new Map<string, number>();
    for (const s of dedupedServers) {
      const label = (s.name || "").trim();
      if (label) nameCounts.set(label, (nameCounts.get(label) ?? 0) + 1);
    }

    const sList: SwitcherItem[] = [];
    for (const s of dedupedServers.slice(0, 30)) {
      const trimmed = (s.name || "").trim();
      const isGenericOrDup =
        !trimmed ||
        trimmed === "Minecraft Server" ||
        trimmed === "Minecraft服务器" ||
        (nameCounts.get(trimmed) ?? 0) > 1;
      const normalized = normalizeServerAddress(s.address);
      const active =
        current.kind === "server" &&
        current.instanceId === s.instanceId &&
        normalizeServerAddress(current.address) === normalized;
      const pinKey = serverPinKey(s.instanceId, s.address);
      sList.push({
        key: `s:${s.instanceId}:${normalized}`,
        pinKey,
        pinned: pins.includes(pinKey),
        kind: "server",
        title: isGenericOrDup ? s.address : trimmed,
        subtitle:
          isGenericOrDup && trimmed
            ? `${trimmed} · ${instanceName(s.instanceId)}`
            : `${s.address} · ${instanceName(s.instanceId)}`,
        imageUrl: null,
        pixelated: false,
        active,
        onSelect: () => {
          onOpenChange(false);
          onPick({ kind: "server", instanceId: s.instanceId, address: s.address });
        },
      });
    }

    return { worldItems: wList, serverItems: sList, allItems: [...wList, ...sList] };
  }, [current, worlds, servers, instances, onOpenChange, onPick, pins]);

  // 点击外部或按 Esc 关闭弹层
  useEffect(() => {
    if (!open) return;
    const onDown = (event: MouseEvent) => {
      const target = event.target as Node;
      // 弹层挂在外层（portal），不在按钮里面，两处都要排除
      if (!rootRef.current?.contains(target) && !popRef.current?.contains(target)) {
        onOpenChange(false);
      }
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onOpenChange(false);
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open, onOpenChange]);

  // 快捷键 [ / ] 在首页随时切换上一个 / 下一个世界或服务器
  useEffect(() => {
    if (allItems.length <= 1) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.ctrlKey || event.altKey || event.metaKey) return;
      if (document.querySelector('[role="dialog"]')) return;
      const tag = (event.target as HTMLElement | null)?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;
      if (event.key !== "[" && event.key !== "]") return;
      const idx = allItems.findIndex((i) => i.active);
      if (idx < 0) return;
      event.preventDefault();
      const delta = event.key === "]" ? 1 : -1;
      const next = allItems[(idx + delta + allItems.length) % allItems.length];
      next?.onSelect();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [allItems]);

  if (allItems.length <= 1) return null;

  const hasBoth = worldItems.length > 0 && serverItems.length > 0;

  return (
    <div ref={rootRef} className="relative">
      <IconButton
        label={t("home.world.pick")}
        variant="hero"
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => onOpenChange(!open)}
      >
        <ChevronDown
          className={`size-5 transition-transform duration-(--motion-toggle) ${open ? "rotate-180" : ""}`}
          aria-hidden
        />
      </IconButton>

      {typeof document !== "undefined" &&
        createPortal(
          <AnimatePresence>
            {open && place && (
              <m.div
                ref={popRef}
                role="listbox"
                style={{ left: place.left, bottom: place.bottom, width: place.width }}
                aria-label={t("home.world.pickTitle")}
                initial={{ opacity: 0, scale: 0.97, y: 8 }}
                animate={{ opacity: 1, scale: 1, y: 0, transition: spring.sheet }}
                exit={{
                  opacity: 0,
                  scale: 0.98,
                  y: 6,
                  transition: { duration: duration.press, ease: ease.in },
                  pointerEvents: "none",
                }}
                className="lumi-mat-float fixed z-(--z-portal-menu) origin-bottom-left overflow-hidden rounded-dialog text-on-hero"
              >
                <div className="space-y-3 overflow-y-auto p-3" style={{ maxHeight: place.listMax }}>
                  {worldItems.length > 0 && (
                    <div>
                      <p className="mb-1.5 px-1 font-medium text-2xs text-on-hero-muted">
                        {hasBoth ? t("home.world.sectionWorlds") : t("home.world.pickTitle")}
                      </p>
                      <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                        {worldItems.map((item, idx) => (
                          <m.div
                            key={item.key}
                            className="min-w-0"
                            initial={{ opacity: 0, y: 6 }}
                            animate={{
                              opacity: 1,
                              y: 0,
                              transition: { ...spring.snap, delay: Math.min(idx * 0.024, 0.14) },
                            }}
                          >
                            <SwitcherRow item={item} onTogglePin={onTogglePin} />
                          </m.div>
                        ))}
                      </div>
                    </div>
                  )}

                  {serverItems.length > 0 && (
                    <div>
                      <p className="mb-1.5 px-1 font-medium text-2xs text-on-hero-muted">
                        {t("home.world.sectionServers")}
                      </p>
                      <div className="grid grid-cols-1 gap-1.5 sm:grid-cols-2">
                        {serverItems.map((item, idx) => (
                          <m.div
                            key={item.key}
                            className="min-w-0"
                            initial={{ opacity: 0, y: 6 }}
                            animate={{
                              opacity: 1,
                              y: 0,
                              transition: {
                                ...spring.snap,
                                delay: Math.min((worldItems.length + idx) * 0.024, 0.14),
                              },
                            }}
                          >
                            <SwitcherRow item={item} onTogglePin={onTogglePin} />
                          </m.div>
                        ))}
                      </div>
                    </div>
                  )}
                </div>

                <div className="flex items-center justify-between border-hero-chip-line/45 border-t px-3.5 py-2 text-2xs text-on-hero-muted">
                  <span className="font-mono opacity-75">{t("home.quickStrip.keyHint")}</span>
                  {instances.length > 1 && (
                    <button
                      type="button"
                      onClick={() => {
                        onOpenChange(false);
                        navigate("/instances");
                      }}
                      className="group/all inline-flex cursor-pointer items-center gap-1 rounded-pill px-2 py-0.5 lumi-btn-ghost font-medium text-on-hero"
                    >
                      <span className="lumi-num">
                        {t("home.quickStrip.allCount", { count: instances.length })}
                      </span>
                      <ArrowRight
                        className="size-3 transition-transform duration-(--motion-press) group-hover/all:translate-x-0.5"
                        aria-hidden
                      />
                    </button>
                  )}
                </div>
              </m.div>
            )}
          </AnimatePresence>,
          document.body,
        )}
    </div>
  );
}

function SwitcherRow({
  item,
  onTogglePin,
}: {
  item: SwitcherItem;
  onTogglePin?: (key: string) => boolean;
}) {
  const { t } = useTranslation();
  return (
    <div className="group/row relative">
      <ChoiceCard
        kind="option"
        selected={item.active}
        shape="panel"
        onClick={item.onSelect}
        className="group flex w-full min-w-0 items-center gap-3 overflow-hidden p-2 pr-11"
      >
        <span className="relative flex h-12 w-20 shrink-0 items-center justify-center overflow-hidden rounded-row lumi-mat-well">
          {item.imageUrl ? (
            <img
              src={imageAt(item.imageUrl, item.pixelated ? 64 : 240)}
              alt=""
              loading="lazy"
              className={`size-full object-cover ${
                item.pixelated
                  ? "[image-rendering:pixelated]"
                  : "transition-transform duration-(--motion-enter) group-hover:scale-105"
              }`}
            />
          ) : item.kind === "server" ? (
            <Server className="size-5 text-accent" aria-hidden />
          ) : (
            <Globe2 className="size-5 text-accent" aria-hidden />
          )}
        </span>
        <span className="min-w-0 flex-1">
          <span className="block truncate font-medium text-sm">{item.title}</span>
          <span className="block truncate text-2xs text-fg-muted">{item.subtitle}</span>
        </span>
      </ChoiceCard>
      {onTogglePin && (
        <ToggleIconButton
          label={t(item.pinned ? "home.world.unpin" : "home.world.pin")}
          on={item.pinned}
          onChange={() => {
            const pinned = onTogglePin(item.pinKey);
            toast.success(t(pinned ? "home.world.pinnedToast" : "home.world.unpinnedToast"));
          }}
          className={`absolute bottom-1.5 right-1.5 z-10 ${
            item.pinned
              ? "opacity-100"
              : "opacity-0 focus-visible:opacity-100 group-hover/row:opacity-100"
          }`}
        >
          <Pin className={`size-4 ${item.pinned ? "fill-current" : ""}`} aria-hidden />
        </ToggleIconButton>
      )}
    </div>
  );
}
