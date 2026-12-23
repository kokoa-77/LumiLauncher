import { openUrl } from "@tauri-apps/plugin-opener";
import { ExternalLink } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  dismissAnnouncementId,
  filterActiveAnnouncements,
  loadDismissedAnnouncementIds,
} from "@/lib/announcements";
import { type AnnouncementEntry, commands } from "@/lib/bindings";
import { scheduleIdle } from "@/lib/idle";
import { logError, reportError } from "@/lib/report";
import { useAppStore } from "@/stores/app";
import { Button } from "./ui/Button";
import { Notice } from "./ui/Notice";

let sessionCache: AnnouncementEntry[] | null = null;
let sessionPromise: Promise<AnnouncementEntry[]> | null = null;

function fetchSessionAnnouncements(): Promise<AnnouncementEntry[]> {
  if (sessionCache !== null) {
    return Promise.resolve(sessionCache);
  }
  if (!sessionPromise) {
    sessionPromise = commands
      .appAnnouncements()
      .then((res) => {
        const list = res.status === "ok" ? res.data : [];
        sessionCache = list;
        return list;
      })
      .catch((error: unknown) => {
        logError(error, "读取远程公告");
        sessionCache = [];
        return [];
      });
  }
  return sessionPromise;
}

/**
 * 远程公告条（克制展示、零广告）：
 * - 空闲时拉取一次并缓存于当前会话；
 * - 首页（immersive）仅允许 `danger` 级紧急通知浮出，避免打扰视觉主舞台；
 * - 非首页展示优先级最高的一条未关闭有效公告。
 */
export function AnnouncementBanner({
  immersive,
  stackedBelowWarning = false,
}: {
  immersive: boolean;
  stackedBelowWarning?: boolean;
}) {
  const { t, i18n } = useTranslation();
  const appVersion = useAppStore((s) => s.info?.version);
  const [entries, setEntries] = useState<AnnouncementEntry[]>(() => sessionCache ?? []);
  const [dismissedIds, setDismissedIds] = useState<ReadonlySet<string>>(() =>
    loadDismissedAnnouncementIds(),
  );

  useEffect(() => {
    if (sessionCache !== null) return;
    let alive = true;
    const cancel = scheduleIdle(() => {
      void fetchSessionAnnouncements().then((list) => {
        if (alive) setEntries(list);
      });
    }, 1500);
    return () => {
      alive = false;
      cancel();
    };
  }, []);

  const topEntry = useMemo(() => {
    const active = filterActiveAnnouncements(entries, {
      appVersion,
      dismissedIds,
    });
    const candidate = active[0] ?? null;
    if (!candidate) return null;
    if (immersive && candidate.severity !== "danger") return null;
    return candidate;
  }, [entries, appVersion, dismissedIds, immersive]);

  if (!topEntry) return null;

  const isZh = i18n.language.toLowerCase().startsWith("zh");
  const title = (
    isZh ? topEntry.titleZh || topEntry.titleEn : topEntry.titleEn || topEntry.titleZh
  ).trim();
  const body = (
    isZh ? topEntry.bodyZh || topEntry.bodyEn : topEntry.bodyEn || topEntry.bodyZh
  ).trim();
  const linkUrl = topEntry.linkUrl?.startsWith("https://") ? topEntry.linkUrl : null;
  const linkLabel = (
    isZh
      ? topEntry.linkLabelZh || topEntry.linkLabelEn
      : topEntry.linkLabelEn || topEntry.linkLabelZh
  )?.trim();

  const actions =
    linkUrl || topEntry.dismissible ? (
      <>
        {linkUrl && (
          <Button
            variant="outline"
            size="sm"
            onClick={() =>
              openUrl(linkUrl).catch((error: unknown) => reportError(error, "打开公告链接"))
            }
          >
            <ExternalLink className="size-3" aria-hidden />
            {linkLabel || t("announcements.learnMore")}
          </Button>
        )}
        {topEntry.dismissible && (
          <Button
            variant="ghost"
            size="sm"
            onClick={() => setDismissedIds(dismissAnnouncementId(topEntry.id))}
          >
            {t("announcements.dismiss")}
          </Button>
        )}
      </>
    ) : undefined;

  return (
    <div
      className={`pointer-events-auto relative z-30 mx-auto w-full max-w-3xl px-6 ${
        stackedBelowWarning ? "mt-2" : "mt-14"
      }`}
    >
      <Notice tone={topEntry.severity} title={title} action={actions} role="status">
        {body || undefined}
      </Notice>
    </div>
  );
}
