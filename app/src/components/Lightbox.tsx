import { ChevronLeft, ChevronRight, X } from "lucide-react";
import { AnimatePresence, m } from "motion/react";
import { type ReactNode, useEffect } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { useEscapeLayer, useOverlayBlurLock } from "@/lib/layerStack";
import { duration, ease, spring } from "@/lib/motion";
import { IconButton } from "./ui/IconButton";

/** 大图：地址、可选低分辨率缩略图地址和图下面的一行字（可以没有） */
export interface LightboxImage {
  url: string;
  thumbUrl?: string;
  title?: string | null;
}

/** 底部缩略图条单侧窗口半径（最多挂载 2*6+1=13 张小图，避免 24 张超清原图解码爆内存） */
const THUMB_WINDOW_RADIUS = 6;

/** 点开一张图：铺满窗口看大图，左右切换，Esc 或点空白处关掉。挂到 body 上，不会被开着模糊的内容板困住 */
export function Lightbox({
  images,
  index,
  onIndex,
  onClose,
  actions,
}: {
  images: LightboxImage[];
  index: number | null;
  onIndex: (i: number) => void;
  onClose: () => void;
  actions?: (index: number) => ReactNode;
}) {
  const { t } = useTranslation();
  const isOpen = index !== null && images[index] !== undefined;
  const releaseBlur = useOverlayBlurLock(isOpen);
  useEscapeLayer(isOpen, onClose);

  useEffect(() => {
    if (index === null) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "ArrowRight") onIndex((index + 1) % images.length);
      if (event.key === "ArrowLeft") onIndex((index - 1 + images.length) % images.length);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [index, images.length, onIndex]);
  const image = index === null ? undefined : images[index];
  const thumbStart =
    index === null
      ? 0
      : Math.max(
          0,
          Math.min(
            index - THUMB_WINDOW_RADIUS,
            Math.max(0, images.length - (THUMB_WINDOW_RADIUS * 2 + 1)),
          ),
        );
  const thumbEnd = Math.min(images.length, thumbStart + THUMB_WINDOW_RADIUS * 2 + 1);
  return createPortal(
    <AnimatePresence onExitComplete={releaseBlur}>
      {image && index !== null && (
        <m.div
          role="dialog"
          aria-modal="true"
          aria-label={image.title ?? t("discover.project.close")}
          className="fixed inset-0 z-(--z-lightbox) flex flex-col items-center justify-center gap-3 bg-scrim px-10 pt-8 pb-6 lumi-window-clip"
          initial={{ opacity: 0 }}
          animate={{ opacity: 1, transition: { duration: duration.overlay, ease: ease.out } }}
          exit={{
            opacity: 0,
            transition: { duration: duration.press, ease: ease.in },
            pointerEvents: "none",
          }}
          onClick={onClose}
        >
          <m.img
            key={image.url}
            src={image.url}
            alt={image.title ?? ""}
            className="max-h-[72vh] max-w-full rounded-panel object-contain lumi-image-lift"
            initial={{ opacity: 0, scale: 0.98 }}
            animate={{ opacity: 1, scale: 1, transition: spring.silky }}
            onClick={(event) => event.stopPropagation()}
          />
          <div
            className="flex items-center gap-3 text-on-hero text-sm"
            onClick={(event) => event.stopPropagation()}
          >
            {image.title && <p className="truncate">{image.title}</p>}
            {images.length > 1 && (
              <span className="lumi-num rounded-badge lumi-mat-float px-2 py-0.5 text-2xs text-on-hero-muted">
                {index + 1} / {images.length}
              </span>
            )}
          </div>
          {actions && (
            <div
              className="flex flex-wrap items-center justify-center gap-2"
              onClick={(event) => event.stopPropagation()}
            >
              {actions(index)}
            </div>
          )}
          {images.length > 1 && (
            <div
              className="flex max-w-full items-center gap-1.5 overflow-x-auto rounded-panel lumi-mat-float p-1.5"
              onClick={(event) => event.stopPropagation()}
            >
              {images.slice(thumbStart, thumbEnd).map((thumb, offset) => {
                const idx = thumbStart + offset;
                return (
                  <button
                    key={`${thumb.url}:${idx}`}
                    type="button"
                    onClick={() => onIndex(idx)}
                    aria-label={`${idx + 1}`}
                    aria-current={idx === index}
                    className="lumi-thumb lumi-press relative h-10 w-16 shrink-0 cursor-pointer overflow-hidden rounded-badge opacity-60 hover:opacity-95 aria-[current=true]:opacity-100"
                  >
                    <img
                      src={thumb.thumbUrl ?? thumb.url}
                      alt=""
                      loading="lazy"
                      decoding="async"
                      className="size-full object-cover"
                    />
                  </button>
                );
              })}
            </div>
          )}
          <div className="absolute top-4 right-4">
            <IconButton label={t("discover.project.close")} variant="hero" onClick={onClose}>
              <X className="size-4" aria-hidden />
            </IconButton>
          </div>
          {images.length > 1 && (
            <>
              <div className="-translate-y-1/2 absolute top-1/2 left-4">
                <IconButton
                  label={t("discover.project.prev")}
                  variant="hero"
                  onClick={(event) => {
                    event.stopPropagation();
                    onIndex((index - 1 + images.length) % images.length);
                  }}
                >
                  <ChevronLeft className="size-5" aria-hidden />
                </IconButton>
              </div>
              <div className="-translate-y-1/2 absolute top-1/2 right-4">
                <IconButton
                  label={t("discover.project.next")}
                  variant="hero"
                  onClick={(event) => {
                    event.stopPropagation();
                    onIndex((index + 1) % images.length);
                  }}
                >
                  <ChevronRight className="size-5" aria-hidden />
                </IconButton>
              </div>
            </>
          )}
        </m.div>
      )}
    </AnimatePresence>,
    document.body,
  );
}
