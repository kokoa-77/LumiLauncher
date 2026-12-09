import { X } from "lucide-react";
import { AnimatePresence, m } from "motion/react";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useLocation, useNavigate } from "react-router";
import { LumiIcon } from "@/components/art/LumiIcon";
import { Button } from "@/components/ui/Button";
import { IconButton } from "@/components/ui/IconButton";
import { IconTile } from "@/components/ui/IconTile";
import { LightSpinner } from "@/components/ui/LightSpinner";
import { CommandError, unwrap } from "@/lib/api";
import { commands } from "@/lib/bindings";
import { lanOfferKey } from "@/lib/linkHost";
import { duration, ease, spring } from "@/lib/motion";
import { logError, reportError } from "@/lib/report";
import { showLaunchAuthIssue, useGameStore } from "@/stores/game";
import { useLinkStore } from "@/stores/link";

function isDocumentVisible(): boolean {
  return typeof document === "undefined" || document.visibilityState === "visible";
}

/** 全局局域网开放浮动提示条：窗口处于后台/托盘时暂缓弹出，切回前台时即刻显现。 */
export function LinkLanOfferBar() {
  const { t } = useTranslation();
  const snapshot = useLinkStore((s) => s.snapshot);
  const dismissedOfferKey = useLinkStore((s) => s.dismissedOfferKey);
  const applySnapshot = useLinkStore((s) => s.applySnapshot);
  const dismissLanOffer = useLinkStore((s) => s.dismissLanOffer);
  const refreshLink = useLinkStore((s) => s.refresh);
  const instances = useGameStore((s) => s.instances);
  const location = useLocation();
  const navigate = useNavigate();

  const [visible, setVisible] = useState<boolean>(isDocumentVisible);
  const [opening, setOpening] = useState(false);

  useEffect(() => {
    const syncVisibility = () => setVisible(isDocumentVisible());
    syncVisibility();
    document.addEventListener("visibilitychange", syncVisibility);
    window.addEventListener("focus", syncVisibility);
    return () => {
      document.removeEventListener("visibilitychange", syncVisibility);
      window.removeEventListener("focus", syncVisibility);
    };
  }, []);

  const offer = snapshot?.role === "idle" ? snapshot.lanOffer : null;
  const offerKey = offer ? lanOfferKey(offer) : null;
  const onLinkPage = location.pathname === "/link";
  const shown = Boolean(
    visible && offer && offerKey && !onLinkPage && dismissedOfferKey !== offerKey,
  );
  const onHome = location.pathname === "/";
  const componentReady = snapshot?.component?.state === "installed";

  const instanceName = useMemo(() => {
    if (!offer) return "";
    return instances.find((item) => item.id === offer.instanceId)?.name ?? offer.instanceId;
  }, [instances, offer]);

  const handleOpenRoom = async () => {
    if (!offer || opening) return;
    setOpening(true);
    try {
      const next = unwrap(await commands.linkHostOpen(offer.instanceId, null));
      applySnapshot(next);
      navigate("/link");
    } catch (error: unknown) {
      if (error instanceof CommandError) {
        if (
          error.code.startsWith("auth.") &&
          showLaunchAuthIssue(error, () => void handleOpenRoom())
        ) {
          return;
        }
        if (error.code.startsWith("link.")) {
          logError(error, "通过局域网提示条开启房间");
          void refreshLink().catch((refreshErr: unknown) => logError(refreshErr, "刷新联机状态"));
          navigate("/link");
          return;
        }
      }
      reportError(error, "开启联机房间");
    } finally {
      setOpening(false);
    }
  };

  return (
    <AnimatePresence>
      {shown && offer && offerKey && (
        <m.div
          key={offerKey}
          className={`-translate-x-1/2 fixed top-13 z-(--z-dock) w-[min(540px,calc(100%-6rem))] ${
            onHome ? "left-1/2" : "left-[calc(50%+24px)]"
          }`}
          initial={{ opacity: 0, y: -14, scale: 0.96 }}
          animate={{ opacity: 1, y: 0, scale: 1, transition: spring.float }}
          exit={{
            opacity: 0,
            y: -10,
            scale: 0.98,
            pointerEvents: "none",
            transition: { duration: duration.overlay, ease: ease.in },
          }}
        >
          <div className="lumi-mat-float flex items-center gap-3 rounded-panel px-4 py-2.5">
            <IconTile icon={<LumiIcon name="link" size={16} active />} size={32} />

            <div className="min-w-0 flex-1">
              <p className="truncate font-medium text-fg text-sm">
                <span>{t("link.lanBanner.titlePrefix")} </span>
                <span className="font-mono font-semibold lumi-num">{offer.port}</span>
                <span>{t("link.lanBanner.titleSuffix")}</span>
              </p>
              <p className="truncate text-fg-muted text-xs">
                {t("link.lanBanner.subtitle", { instance: instanceName })}
              </p>
            </div>

            {componentReady ? (
              <Button
                variant="primary"
                size="sm"
                disabled={opening}
                onClick={() => void handleOpenRoom()}
              >
                {opening && <LightSpinner className="size-4" />}
                {t("link.lanBanner.openRoomBtn")}
              </Button>
            ) : (
              <Button variant="outline" size="sm" onClick={() => navigate("/link")}>
                {t("link.lanBanner.goLinkBtn")}
              </Button>
            )}

            <IconButton
              size="sm"
              label={t("link.lanBanner.dismiss")}
              onClick={() => dismissLanOffer(offerKey)}
            >
              <X className="size-4" aria-hidden />
            </IconButton>
          </div>
        </m.div>
      )}
    </AnimatePresence>
  );
}
