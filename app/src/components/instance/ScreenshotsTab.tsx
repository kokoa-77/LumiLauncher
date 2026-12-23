import {
  CheckSquare,
  Copy,
  FolderOpen,
  Image as ImageIcon,
  ImagePlus,
  Sparkles,
  Trash2,
} from "lucide-react";
import { lazy, Suspense, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Lightbox } from "@/components/Lightbox";
import { Button } from "@/components/ui/Button";
import { CheckboxMark } from "@/components/ui/Checkbox";
import { Dialog } from "@/components/ui/Dialog";
import { EmptyState } from "@/components/ui/EmptyState";
import { SectionTitle } from "@/components/ui/SectionTitle";
import { VirtualGrid } from "@/components/VirtualGrid";
import { unwrap } from "@/lib/api";
import {
  commands,
  type InstanceSummary,
  type ScreenshotView,
  type WorldView,
} from "@/lib/bindings";
import { imageAt } from "@/lib/cover";
import { formatAgo, formatSize } from "@/lib/format";
import { getUiLanguage } from "@/lib/i18n";
import { logError, reportError } from "@/lib/report";
import { useGameStore } from "@/stores/game";

const ScreenshotShareBridge = lazy(async () => ({
  default: (await import("./ScreenshotShareBridge")).ScreenshotShareBridge,
}));

function formatDimensions(shot: ScreenshotView): string | null {
  return shot.width && shot.height ? `${shot.width}×${shot.height}` : null;
}

function loadFullImage(url: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.crossOrigin = "anonymous";
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error("image load failed"));
    img.src = url;
  });
}

/**
 * 「截图」页签：
 * - 网格虚拟滚动 + 分辨率/体积元信息；
 * - 4 合 1 轻增强：复制原图、设为实例/世界封面、单张与批量移入回收站、Lumi 玻璃风明信片分享卡。
 */
export function ScreenshotsTab({ instance }: { instance: InstanceSummary }) {
  const { t } = useTranslation();
  const recentWorlds = useGameStore((s) => s.recentWorlds);
  const refreshInstances = useGameStore((s) => s.refreshInstances);
  const refreshRecentWorlds = useGameStore((s) => s.refreshRecentWorlds);
  const isLinkedReadonly = instance.linked !== null;

  const [shots, setShots] = useState<ScreenshotView[] | null>(null);
  const [viewing, setViewing] = useState<number | null>(null);
  const [selecting, setSelecting] = useState(false);
  const [selected, setSelected] = useState<Set<string>>(() => new Set());
  const [coverTarget, setCoverTarget] = useState<ScreenshotView | null>(null);
  const [worlds, setWorlds] = useState<WorldView[]>([]);
  const [worldsLoading, setWorldsLoading] = useState(false);
  const [trashTarget, setTrashTarget] = useState<string[] | null>(null);
  const [postcardShot, setPostcardShot] = useState<ScreenshotView | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    void recentWorlds;
    let cancelled = false;
    commands
      .instancesScreenshots(instance.id)
      .then(unwrap)
      .then((list) => {
        if (cancelled) return;
        setShots(list);
        setSelected((prev) => {
          const alive = new Set(list.map((s) => s.name));
          const next = new Set([...prev].filter((name) => alive.has(name)));
          return next.size === prev.size ? prev : next;
        });
      })
      .catch((error: unknown) => {
        if (cancelled) return;
        setShots([]);
        reportError(error, "读取截图");
      });
    return () => {
      cancelled = true;
    };
  }, [instance.id, recentWorlds]);

  useEffect(() => {
    if (!coverTarget) return;
    let cancelled = false;
    setWorldsLoading(true);
    commands
      .worldsList(instance.id)
      .then(unwrap)
      .then((res) => {
        if (!cancelled) setWorlds(res.worlds);
      })
      .catch((error: unknown) => {
        logError(error, "读取实例存档列表");
        if (!cancelled) setWorlds([]);
      })
      .finally(() => {
        if (!cancelled) setWorldsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [coverTarget, instance.id]);

  const big = useMemo(
    () =>
      (shots ?? []).map((shot) => {
        const parts = [shot.name];
        const dims = formatDimensions(shot);
        if (dims) parts.push(dims);
        if (shot.size && shot.size > 0) parts.push(formatSize(shot.size));
        if (shot.takenAt) parts.push(new Date(shot.takenAt).toLocaleString(getUiLanguage()));
        return {
          url: imageAt(shot.url, 1280),
          thumbUrl: imageAt(shot.url, 128),
          title: parts.join(" · "),
        };
      }),
    [shots],
  );

  const openFolder = () => {
    commands
      .instancesOpenScreenshots(instance.id)
      .then(unwrap)
      .catch((error: unknown) => reportError(error, "打开截图文件夹"));
  };

  const toggleSelect = (name: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  };

  const copyOriginal = async (shot: ScreenshotView) => {
    try {
      const img = await loadFullImage(shot.url);
      const canvas = document.createElement("canvas");
      canvas.width = img.naturalWidth;
      canvas.height = img.naturalHeight;
      const ctx = canvas.getContext("2d");
      if (!ctx) throw new Error("2d context unavailable");
      ctx.drawImage(img, 0, 0);
      const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/png"));
      if (!blob || typeof ClipboardItem === "undefined" || !navigator.clipboard?.write) {
        toast.info(t("detail.screenshots.copyUnsupported"));
        return;
      }
      await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
      toast.success(t("detail.screenshots.copied"));
    } catch (error) {
      logError(error, "复制原截图");
      toast.info(t("detail.screenshots.copyFailed"));
    }
  };

  const applyCover = async (worldFolder: string | null) => {
    if (!coverTarget || busy) return;
    setBusy(true);
    try {
      unwrap(
        await commands.instancesScreenshotSetCover(instance.id, coverTarget.name, worldFolder),
      );
      await Promise.all([refreshInstances(), refreshRecentWorlds()]);
      toast.success(
        worldFolder
          ? t("detail.screenshots.coverWorldSet")
          : t("detail.screenshots.coverInstanceSet"),
      );
      setCoverTarget(null);
    } catch (error) {
      reportError(error, "设置截图封面");
    } finally {
      setBusy(false);
    }
  };

  const confirmTrash = async () => {
    if (!trashTarget || trashTarget.length === 0 || busy) return;
    setBusy(true);
    try {
      const count = unwrap(await commands.instancesScreenshotsTrash(instance.id, trashTarget));
      const dropped = new Set(trashTarget);
      setShots((prev) => (prev ? prev.filter((shot) => !dropped.has(shot.name)) : prev));
      setSelected((prev) => new Set([...prev].filter((name) => !dropped.has(name))));
      setViewing(null);
      setTrashTarget(null);
      if (count > 0) {
        toast.success(t("detail.screenshots.trashed", { n: count }));
      }
    } catch (error) {
      reportError(error, "移入回收站");
    } finally {
      setBusy(false);
    }
  };

  if (shots === null) return null;

  const allSelected = shots.length > 0 && selected.size === shots.length;

  return (
    <div className="flex h-full min-h-0 flex-col gap-3">
      <div className="flex h-9 shrink-0 flex-wrap items-center gap-2">
        <SectionTitle title={t("detail.screenshots.title")} count={shots.length} />
        <div className="ml-auto flex items-center gap-2">
          {selecting ? (
            <>
              <Button
                variant="ghost"
                size="sm"
                onClick={() =>
                  setSelected(allSelected ? new Set() : new Set(shots.map((s) => s.name)))
                }
              >
                {allSelected
                  ? t("detail.screenshots.clearSelection")
                  : t("detail.screenshots.selectAll")}
              </Button>
              <Button
                variant="danger"
                size="sm"
                disabled={selected.size === 0 || busy}
                onClick={() => setTrashTarget([...selected])}
              >
                <Trash2 className="size-4" aria-hidden />
                {t("detail.screenshots.trashSelected", { n: selected.size })}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  setSelecting(false);
                  setSelected(new Set());
                }}
              >
                {t("common.cancel")}
              </Button>
            </>
          ) : (
            <>
              {shots.length > 0 && !isLinkedReadonly && (
                <Button variant="secondary" size="sm" onClick={() => setSelecting(true)}>
                  <CheckSquare className="size-4" aria-hidden />
                  {t("detail.screenshots.selectMode")}
                </Button>
              )}
              <Button variant="secondary" size="sm" onClick={openFolder}>
                <FolderOpen className="size-4" aria-hidden />
                {t("detail.screenshots.openFolder")}
              </Button>
            </>
          )}
        </div>
      </div>

      {shots.length === 0 ? (
        <EmptyState
          icon={ImageIcon}
          illustration="empty-worlds"
          title={t("detail.screenshots.empty")}
          hint={t("detail.screenshots.emptyHint")}
        />
      ) : (
        <VirtualGrid
          className="flex-1"
          items={shots}
          minWidth={200}
          estimate={(width) => (width * 9) / 16}
          getKey={(shot) => shot.name}
          render={(shot, index) => {
            const isChecked = selected.has(shot.name);
            const metaParts = [shot.takenAt ? formatAgo(shot.takenAt, t) : shot.name];
            const dims = formatDimensions(shot);
            if (dims) metaParts.push(dims);
            if (shot.size && shot.size > 0) metaParts.push(formatSize(shot.size));
            return (
              <button
                type="button"
                onClick={() => (selecting ? toggleSelect(shot.name) : setViewing(index))}
                aria-label={t("detail.screenshots.view", { name: shot.name })}
                aria-pressed={selecting ? isChecked : undefined}
                className={`group relative block aspect-video w-full cursor-pointer overflow-hidden rounded-panel-inner lumi-mat-well transition-colors duration-(--motion-press) ${
                  isChecked ? "border border-accent" : "hover:border-line-accent"
                }`}
              >
                <img
                  src={imageAt(shot.url, 320)}
                  alt=""
                  loading="lazy"
                  decoding="async"
                  className="hover-zoom size-full object-cover transition-[scale] duration-(--motion-page) ease-out group-hover:scale-[1.04]"
                />
                {selecting && (
                  <span className="pointer-events-none absolute top-2 left-2">
                    <CheckboxMark checked={isChecked} />
                  </span>
                )}
                <span className="pointer-events-none absolute inset-x-0 bottom-0 truncate bg-linear-to-t from-hero-scrim/85 to-transparent px-2.5 pt-5 pb-1.5 text-left text-2xs text-on-hero opacity-0 transition-opacity duration-(--motion-press) group-hover:opacity-100">
                  {metaParts.join(" · ")}
                </span>
              </button>
            );
          }}
        />
      )}

      <Lightbox
        images={big}
        index={viewing}
        onIndex={setViewing}
        onClose={() => setViewing(null)}
        actions={(idx) => {
          const shot = shots[idx];
          if (!shot) return null;
          return (
            <>
              <Button variant="secondary" size="sm" onClick={() => void copyOriginal(shot)}>
                <Copy className="size-4" aria-hidden />
                {t("detail.screenshots.copyOriginal")}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  setViewing(null);
                  setCoverTarget(shot);
                }}
              >
                <ImagePlus className="size-4" aria-hidden />
                {t("detail.screenshots.setCover")}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  setViewing(null);
                  setPostcardShot(shot);
                }}
              >
                <Sparkles className="size-4" aria-hidden />
                {t("detail.screenshots.postcard")}
              </Button>
              {!isLinkedReadonly && (
                <Button
                  variant="danger"
                  size="sm"
                  onClick={() => {
                    setViewing(null);
                    setTrashTarget([shot.name]);
                  }}
                >
                  <Trash2 className="size-4" aria-hidden />
                  {t("detail.screenshots.trash")}
                </Button>
              )}
            </>
          );
        }}
      />

      <Dialog
        open={coverTarget !== null}
        onClose={() => setCoverTarget(null)}
        title={t("detail.screenshots.coverDialogTitle")}
      >
        <div className="flex flex-col gap-2">
          <p className="mb-1 text-fg-muted text-xs">{t("detail.screenshots.coverDialogHint")}</p>
          <Button
            variant="secondary"
            disabled={busy}
            className="justify-start"
            onClick={() => void applyCover(null)}
          >
            <ImagePlus className="size-4" aria-hidden />
            {t("detail.screenshots.coverInstanceOption")}
          </Button>
          {worldsLoading ? (
            <p className="px-2 py-2 text-fg-muted text-xs">{t("common.loading")}</p>
          ) : (
            worlds.map((world) => (
              <Button
                key={world.folder}
                variant="ghost"
                disabled={busy}
                className="justify-start"
                onClick={() => void applyCover(world.folder)}
              >
                <ImageIcon className="size-4" aria-hidden />
                <span className="truncate">{world.name}</span>
              </Button>
            ))
          )}
        </div>
      </Dialog>

      <Dialog
        open={trashTarget !== null}
        onClose={() => setTrashTarget(null)}
        title={t("detail.screenshots.trashConfirmTitle", { n: trashTarget?.length ?? 0 })}
        footer={
          <>
            <Button variant="ghost" onClick={() => setTrashTarget(null)}>
              {t("common.cancel")}
            </Button>
            <Button variant="danger" disabled={busy} onClick={() => void confirmTrash()}>
              <Trash2 className="size-4" aria-hidden />
              {t("detail.screenshots.trash")}
            </Button>
          </>
        }
      >
        <p className="text-fg-muted text-sm">
          {t("detail.screenshots.trashConfirmHint", { n: trashTarget?.length ?? 0 })}
        </p>
      </Dialog>

      {postcardShot && (
        <Suspense fallback={null}>
          <ScreenshotShareBridge
            instance={instance}
            shot={postcardShot}
            onClose={() => setPostcardShot(null)}
          />
        </Suspense>
      )}
    </div>
  );
}
