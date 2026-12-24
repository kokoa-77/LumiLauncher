import { Crosshair, ScrollText } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { unwrap } from "@/lib/api";
import { type CrashDiagnosis, commands, type RollbackOffer } from "@/lib/bindings";
import {
  hasActionableCrashDiagnosis,
  resolveCrashDiagnosisHeadline,
  resolveCrashDiagnosisHint,
} from "@/lib/crashDiagnosis";
import { formatDateTime } from "@/lib/format";
import { logError, reportError } from "@/lib/report";
import { playLumiSound } from "@/lib/sound";
import { router } from "@/router";
import { useAppStore } from "@/stores/app";
import { useGameStore } from "@/stores/game";
import { SpotArt } from "./art/SpotArt";
import { Button } from "./ui/Button";
import { Dialog } from "./ui/Dialog";
import { HoverHint } from "./ui/HoverCard";
import { Notice } from "./ui/Notice";
import { Tag } from "./ui/Tag";

/** 弹窗里最多列几项改动，多的折成「还有 N 项」（不做长列表） */
const MAX_SHOWN = 8;

interface Pending {
  instanceId: string;
  recordId: string | null;
  offer: RollbackOffer;
}

/**
 * 「永不玩坏」三阶梯崩溃急救弹窗：
 * 1) 按需拉取本次崩溃的说人话诊断与嫌犯模组（加载失败或无诊断时静默降级，不挡回滚）；
 * 2) 展示改动清单并提供「一键回到上次能玩的状态」与时间线入口；
 * 3) 提供「查看崩溃日志与导出」与「一键启动二分抓凶」直达入口。
 */
export function CrashRollbackDialog() {
  const { t, i18n } = useTranslation();
  const sessions = useGameStore((s) => s.sessions);
  const instances = useGameStore((s) => s.instances);
  const launch = useGameStore((s) => s.launch);
  const bumpContent = useGameStore((s) => s.bumpContent);
  const [pending, setPending] = useState<Pending | null>(null);
  const [diagnosis, setDiagnosis] = useState<CrashDiagnosis | null>(null);
  const [busy, setBusy] = useState(false);
  // 每次崩溃只问一次（按实例 + 那次启动的开始时间区分）
  const asked = useRef<Record<string, number | null>>({});

  const pendingInstanceId = pending?.instanceId ?? null;
  const recordsVersion = useGameStore((s) =>
    pendingInstanceId ? (s.recordsVersion[pendingInstanceId] ?? 0) : 0,
  );
  const activeRecordId =
    pending?.recordId ??
    (pendingInstanceId ? (sessions[pendingInstanceId]?.recordId ?? null) : null);

  useEffect(() => {
    for (const session of Object.values(sessions)) {
      if (session.state.kind !== "crashed") continue;
      if (asked.current[session.instanceId] === session.startedAt) continue;
      asked.current[session.instanceId] = session.startedAt;
      const instanceId = session.instanceId;
      const recordId = session.recordId ?? null;
      void (async () => {
        const autoOpenLog = useAppStore.getState().settings?.game.autoOpenCrashLog ?? true;
        try {
          const offer = unwrap(await commands.contentCrashOffer(instanceId));
          if (offer) {
            setDiagnosis(null);
            setPending({ instanceId, recordId, offer });
          } else if (autoOpenLog) {
            void useGameStore.getState().openLog(instanceId);
          }
        } catch (error) {
          // 查不出来不打扰用户：崩溃提示照常显示，只是没有「回到改动前」
          logError(error, "检查崩溃前的改动");
          if (autoOpenLog) {
            void useGameStore.getState().openLog(instanceId);
          }
        }
      })();
    }
  }, [sessions]);

  // 弹窗打开后按需拉取当前崩溃会话记录的诊断结论；launchRecordSaved 刷新 recordsVersion 时同步更新
  useEffect(() => {
    void recordsVersion;
    if (!pendingInstanceId || !activeRecordId) {
      setDiagnosis(null);
      return;
    }
    let cancelled = false;
    commands
      .launchRecordDiagnosis(pendingInstanceId, activeRecordId)
      .then(unwrap)
      .then((result) => {
        if (!cancelled) setDiagnosis(result);
      })
      .catch((error: unknown) => {
        // 诊断失败时静默降级，不阻断回滚主流程
        logError(error, "读取崩溃急救诊断");
        if (!cancelled) setDiagnosis(null);
      });
    return () => {
      cancelled = true;
    };
  }, [pendingInstanceId, activeRecordId, recordsVersion]);

  const close = () => {
    if (!busy) {
      setPending(null);
      setDiagnosis(null);
    }
  };

  const restore = async () => {
    if (!pending) return;
    const { instanceId } = pending;
    setBusy(true);
    try {
      const count = unwrap(await commands.contentRestoreSnapshot(instanceId));
      bumpContent();
      setPending(null);
      setDiagnosis(null);
      playLumiSound("rollback");
      toast.success(t("safety.restored", { n: count }), {
        action: { label: t("safety.play"), onClick: () => void launch(instanceId) },
      });
    } catch (error) {
      reportError(error, "回到改动前");
    } finally {
      setBusy(false);
    }
  };

  const openTimeline = () => {
    if (!pending) return;
    const targetId = pending.instanceId;
    setPending(null);
    setDiagnosis(null);
    void router.navigate(`/instances/${encodeURIComponent(targetId)}?tab=content&timeline=1`);
  };

  const openCrashLog = () => {
    if (!pending) return;
    const targetId = pending.instanceId;
    const targetRecordId = activeRecordId;
    setPending(null);
    setDiagnosis(null);
    void router.navigate(
      targetRecordId
        ? `/instances/${encodeURIComponent(targetId)}?tab=log&record=${encodeURIComponent(targetRecordId)}`
        : `/instances/${encodeURIComponent(targetId)}?tab=log`,
    );
  };

  const openBisect = () => {
    if (!pending) return;
    const targetId = pending.instanceId;
    setPending(null);
    setDiagnosis(null);
    void router.navigate(`/lab/bisect?instance=${encodeURIComponent(targetId)}`);
  };

  const offer = pending?.offer;
  const instance = instances.find((i) => i.id === pending?.instanceId);
  const name = instance?.name ?? pending?.instanceId;
  const shown = offer?.changes.slice(0, MAX_SHOWN) ?? [];
  const hidden = offer?.changes.slice(MAX_SHOWN) ?? [];
  const showDiagnosis = hasActionableCrashDiagnosis(diagnosis);
  const diagnosisHeadline =
    showDiagnosis && diagnosis ? resolveCrashDiagnosisHeadline(diagnosis, i18n.language, t) : null;
  const diagnosisHint =
    showDiagnosis && diagnosis
      ? resolveCrashDiagnosisHint(diagnosis, i18n.language, !instance?.linked, t)
      : null;

  return (
    <Dialog
      open={!!pending}
      onClose={close}
      wide
      title={t(offer?.verified ? "safety.titleVerified" : "safety.title")}
      footer={
        <>
          {pending && (
            <Button variant="ghost" disabled={busy} className="mr-auto" onClick={openTimeline}>
              {t("safety.openTimeline")}
            </Button>
          )}
          <Button variant="ghost" disabled={busy} onClick={close}>
            {t("safety.later")}
          </Button>
          <Button variant="primary" disabled={busy} onClick={() => void restore()}>
            {t(offer?.verified ? "safety.restoreVerified" : "safety.restore")}
          </Button>
        </>
      }
    >
      {offer && (
        <div className="flex flex-col gap-3">
          {showDiagnosis && diagnosis && diagnosisHeadline && (
            <Notice
              tone="danger"
              role="status"
              title={diagnosisHeadline}
              footer={
                diagnosis.suspects.length > 0 ? (
                  <>
                    <span className="self-center text-fg-muted text-xs">
                      {t("safety.suspectsLabel")}
                    </span>
                    {diagnosis.suspects.map((suspect) => (
                      <Tag key={suspect}>{suspect}</Tag>
                    ))}
                  </>
                ) : undefined
              }
            >
              {diagnosisHint && <p className="select-text">{diagnosisHint}</p>}
              {diagnosis.evidence && (
                <p className="mt-1 line-clamp-2 select-text break-all font-mono text-fg-muted text-xs">
                  {diagnosis.evidence}
                </p>
              )}
            </Notice>
          )}
          <SpotArt
            kind="rollback"
            className={showDiagnosis ? "size-20 self-center" : "size-24 self-center"}
          />
          <p className="text-fg-muted text-sm">
            {t(offer.verified ? "safety.introVerified" : "safety.intro", {
              name,
              time: formatDateTime(offer.at ?? 0),
            })}
          </p>
          <ul className="flex flex-col divide-y divide-line rounded-panel border border-line">
            {shown.map((change) => (
              <li
                key={`${change.kind}-${change.change}-${change.title}`}
                className="flex items-center gap-3 px-3 py-2"
              >
                <Tag>{t(`safety.change.${change.change}`)}</Tag>
                <p className="min-w-0 flex-1 truncate text-sm">
                  {change.title}
                  {change.kind !== "mod" && (
                    <span className="text-fg-muted"> · {t(`kind.${change.kind}`)}</span>
                  )}
                </p>
                <span className="shrink-0 text-fg-muted text-xs">
                  {change.fromVersion && change.toVersion
                    ? `${change.fromVersion} → ${change.toVersion}`
                    : (change.toVersion ?? change.fromVersion ?? "")}
                </span>
              </li>
            ))}
            {hidden.length > 0 && (
              <li className="px-3 py-2 text-fg-muted text-xs">
                <HoverHint hint={hidden.map((change) => change.title).join("、")}>
                  {t("safety.more", { n: hidden.length })}
                </HoverHint>
              </li>
            )}
          </ul>
          <p className="text-fg-muted text-xs">{t("safety.note")}</p>
          <div className="lumi-mat-card flex flex-wrap items-center justify-between gap-3 rounded-panel p-3.5">
            <div className="min-w-44 flex-1">
              <p className="font-medium text-fg text-sm">{t("safety.stillCrashingTitle")}</p>
              <p className="mt-0.5 text-fg-muted text-xs">{t("safety.stillCrashingHint")}</p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Button variant="secondary" size="sm" disabled={busy} onClick={openCrashLog}>
                <ScrollText className="size-4" aria-hidden />
                {t("safety.openCrashLog")}
              </Button>
              <Button variant="outline" size="sm" disabled={busy} onClick={openBisect}>
                <Crosshair className="size-4" aria-hidden />
                {t("safety.startBisect")}
              </Button>
            </div>
          </div>
        </div>
      )}
    </Dialog>
  );
}
