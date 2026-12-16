import { Check, ChevronUp, Trash2, X } from "lucide-react";
import { AnimatePresence, m } from "motion/react";
import { useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/Button";
import { CtaButton } from "@/components/ui/CtaButton";
import { IconButton } from "@/components/ui/IconButton";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { Tag } from "@/components/ui/Tag";
import { jobTitle } from "@/lib/jobLabels";
import { duration, ease, spring } from "@/lib/motion";
import { isActive, useGameStore } from "@/stores/game";
import { type CartEntry, cartEntryKey, EMPTY_CART, useInstallCart } from "@/stores/installCart";

/**
 * 资源中心底部胶囊：
 * - 有待装清单时展示「待装 N 项 · 一键安装 N 项」，展开可管理或清空单项；
 * - 无待装清单时展示当前实例内容安装进度或完成结果与「进世界试试 / 开始游戏」。
 */
export function InstallTray({
  instanceId,
  instanceName,
  batchResolving = false,
  onInstallBatch,
}: {
  instanceId: string;
  instanceName?: string;
  batchResolving?: boolean;
  onInstallBatch?: (entries: readonly CartEntry[]) => void;
}) {
  const { t } = useTranslation();
  const jobs = useGameStore((s) => s.jobs);
  const launch = useGameStore((s) => s.launch);
  const running = useGameStore((s) => isActive(s.sessions[instanceId]));
  const recent = useGameStore((s) => s.recentWorlds?.find((r) => r.instanceId === instanceId));
  const cartItems = useInstallCart((s) => s.itemsByInstance[instanceId] ?? EMPTY_CART);
  const removeFromCart = useInstallCart((s) => s.remove);
  const clearCart = useInstallCart((s) => s.clear);
  const [since] = useState(() => Date.now());
  const [expanded, setExpanded] = useState(false);

  const { mine, done, busy } = useMemo(() => {
    const list = Object.values(jobs).filter(
      (j) => j.key.startsWith(`content:${instanceId}:`) && (j.startedAt ?? 0) >= since,
    );
    return {
      mine: list,
      done: list.filter((j) => j.state === "succeeded").length,
      busy: list.filter((j) => j.state === "running").length,
    };
  }, [jobs, instanceId, since]);

  const hasQueued = cartItems.length > 0;
  const show = (hasQueued || done > 0 || busy > 0) && !running;
  const world = recent?.quickPlay ? recent.world : undefined;

  return (
    <AnimatePresence>
      {show && (
        <m.div
          className="-translate-x-1/2 fixed bottom-6 left-[calc(50%+36px)] z-(--z-dock) flex flex-col items-center gap-2"
          initial={{ opacity: 0, y: 16 }}
          animate={{ opacity: 1, y: 0, transition: spring.float }}
          exit={{
            opacity: 0,
            y: 16,
            transition: { duration: duration.overlay, ease: ease.in },
            pointerEvents: "none",
          }}
        >
          <AnimatePresence>
            {expanded && (hasQueued || mine.length > 0) && (
              <m.div
                initial={{ opacity: 0, y: 8, scale: 0.98 }}
                animate={{ opacity: 1, y: 0, scale: 1, transition: spring.sheet }}
                exit={{
                  opacity: 0,
                  y: 8,
                  transition: { duration: duration.press, ease: ease.in },
                  pointerEvents: "none",
                }}
                className="w-96 max-h-72 space-y-2 overflow-y-auto rounded-panel lumi-mat-float p-2.5 text-fg"
              >
                {hasQueued && (
                  <div>
                    <div className="mb-1 flex items-center justify-between px-2">
                      <span className="font-medium text-fg-muted text-xs">
                        {t("discover.cart.sectionTitle", { n: cartItems.length })}
                      </span>
                      <Button size="sm" variant="ghost" onClick={() => clearCart(instanceId)}>
                        <Trash2 className="size-4" aria-hidden />
                        {t("discover.cart.clear")}
                      </Button>
                    </div>
                    <ul className="space-y-1">
                      {cartItems.map((entry) => {
                        const key = cartEntryKey(entry.source, entry.projectId);
                        return (
                          <li
                            key={key}
                            className="flex items-center gap-2 rounded-row px-2 py-1 text-xs"
                          >
                            {entry.iconUrl ? (
                              <img
                                src={entry.iconUrl}
                                alt=""
                                className="size-5 shrink-0 rounded-row object-cover"
                              />
                            ) : (
                              <span
                                className="size-5 shrink-0 rounded-row bg-surface-soft"
                                aria-hidden
                              />
                            )}
                            <span className="min-w-0 flex-1 truncate">{entry.title}</span>
                            <Tag>{t(`kind.${entry.kind}`)}</Tag>
                            <IconButton
                              size="sm"
                              variant="ghost"
                              danger
                              label={t("discover.cart.remove")}
                              onClick={() =>
                                removeFromCart(instanceId, entry.source, entry.projectId)
                              }
                            >
                              <X className="size-4" aria-hidden />
                            </IconButton>
                          </li>
                        );
                      })}
                    </ul>
                  </div>
                )}
                {mine.length > 0 && (
                  <ul className={hasQueued ? "space-y-1 border-t border-line pt-2" : "space-y-1"}>
                    {mine.map((job) => (
                      <li
                        key={job.id}
                        className="flex items-center gap-2 rounded-row px-2 py-1.5 text-xs"
                      >
                        {job.state === "running" ? (
                          <LightSpinner className="size-4 shrink-0 text-accent" />
                        ) : (
                          <Check className="size-4 shrink-0 text-success" aria-hidden />
                        )}
                        <span className="min-w-0 flex-1 truncate">{jobTitle(job, t)}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </m.div>
            )}
          </AnimatePresence>
          <div className="flex items-center gap-3 rounded-pill lumi-mat-float py-1.5 pr-1.5 pl-4">
            {instanceName && <Tag className="max-w-32 truncate">{instanceName}</Tag>}
            <button
              type="button"
              onClick={() => setExpanded((prev) => !prev)}
              aria-expanded={expanded}
              className="flex cursor-pointer items-center gap-1.5 whitespace-nowrap rounded-pill px-1.5 py-1 text-sm transition-colors duration-(--motion-press) hover:bg-surface-hover"
            >
              {busy > 0 && <LightSpinner className="size-4 text-accent" />}
              <span className="lumi-num">
                {hasQueued
                  ? busy > 0
                    ? t("discover.tray.queuedBusy", { queued: cartItems.length, busy })
                    : t("discover.tray.queued", { n: cartItems.length })
                  : busy > 0
                    ? t("discover.tray.busy", { n: busy, done })
                    : t("discover.tray.done", { n: done })}
              </span>
              <ChevronUp
                className={`size-4 text-fg-muted transition-transform duration-(--motion-toggle) ${
                  expanded ? "rotate-180" : ""
                }`}
                aria-hidden
              />
            </button>
            {hasQueued ? (
              <CtaButton
                size="md"
                label={
                  batchResolving
                    ? t("discover.tray.resolving")
                    : t("discover.tray.installQueued", { n: cartItems.length })
                }
                disabled={batchResolving || !onInstallBatch}
                onClick={() => onInstallBatch?.(cartItems)}
              />
            ) : (
              <CtaButton
                size="md"
                label={world ? t("discover.tray.play") : t("play.start")}
                sub={world ? t("home.world.resumeSub", { world: world.name }) : undefined}
                disabled={busy > 0}
                onClick={() => void launch(instanceId, world?.folder)}
              />
            )}
          </div>
        </m.div>
      )}
    </AnimatePresence>
  );
}
