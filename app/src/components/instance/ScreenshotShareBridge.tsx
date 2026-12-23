import { Copy, Download, Sparkles } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { Button } from "@/components/ui/Button";
import { Dialog } from "@/components/ui/Dialog";
import { Field, TextInput } from "@/components/ui/Field";
import { Segmented } from "@/components/ui/Segmented";
import { Switch } from "@/components/ui/Switch";
import { unwrap } from "@/lib/api";
import { commands, type InstanceSummary, type ScreenshotView } from "@/lib/bindings";
import { readCanvasColors } from "@/lib/canvasPalette";
import { formatSize } from "@/lib/format";
import { getUiLanguage } from "@/lib/i18n";
import { logError, reportError } from "@/lib/report";

type CardTheme = "dark" | "light";

const CARD_W = 1200;
const CARD_H = 675;
const FRAME_PAD = 24;

function loadImage(url: string): Promise<HTMLImageElement | null> {
  return new Promise((resolve) => {
    const img = new Image();
    img.crossOrigin = "anonymous";
    img.onload = () => resolve(img);
    img.onerror = () => resolve(null);
    img.src = url;
  });
}

function roundRectPath(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
) {
  const radius = Math.min(r, w / 2, h / 2);
  ctx.beginPath();
  ctx.moveTo(x + radius, y);
  ctx.arcTo(x + w, y, x + w, y + h, radius);
  ctx.arcTo(x + w, y + h, x, y + h, radius);
  ctx.arcTo(x, y + h, x, y, radius);
  ctx.arcTo(x, y, x + w, y, radius);
  ctx.closePath();
}

function truncateText(ctx: CanvasRenderingContext2D, text: string, maxWidth: number): string {
  if (ctx.measureText(text).width <= maxWidth) return text;
  let cut = text;
  while (cut.length > 1 && ctx.measureText(`${cut}…`).width > maxWidth) {
    cut = cut.slice(0, -1);
  }
  return `${cut}…`;
}

function drawPill(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  text: string,
  fill: string,
  stroke: string,
  textColor: string,
  fontSize = 16,
): number {
  ctx.save();
  ctx.font = `500 ${fontSize}px "Segoe UI Variable", "Microsoft YaHei UI", system-ui, sans-serif`;
  const padX = 14;
  const h = fontSize + 16;
  const w = Math.ceil(ctx.measureText(text).width) + padX * 2;
  roundRectPath(ctx, x, y, w, h, h / 2);
  ctx.fillStyle = fill;
  ctx.fill();
  ctx.strokeStyle = stroke;
  ctx.lineWidth = 1.2;
  ctx.stroke();
  ctx.fillStyle = textColor;
  ctx.textBaseline = "middle";
  ctx.fillText(text, x + padX, y + h / 2 + 0.5);
  ctx.restore();
  return w;
}

/**
 * Lumi 玻璃风截图明信片：
 * 纯本地 Canvas 1200×675 合成（零上云保隐私），自动叠加版本/加载器、光影与拍摄元信息。
 */
export function ScreenshotShareBridge({
  instance,
  shot,
  onClose,
}: {
  instance: InstanceSummary;
  shot: ScreenshotView | null;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [theme, setTheme] = useState<CardTheme>("dark");
  const [caption, setCaption] = useState(instance.name);
  const [showMeta, setShowMeta] = useState(true);
  const [shaders, setShaders] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!shot) return;
    setCaption(instance.name);
    let cancelled = false;
    commands
      .contentList(instance.id, "shader")
      .then(unwrap)
      .then((list) => {
        if (cancelled) return;
        setShaders(list.filter((item) => item.enabled).map((item) => item.titleZh ?? item.title));
      })
      .catch((error: unknown) => {
        logError(error, "读取截图明信片光影信息");
        if (!cancelled) setShaders([]);
      });
    return () => {
      cancelled = true;
    };
  }, [instance.id, instance.name, shot]);

  const draw = useCallback(async () => {
    const canvas = canvasRef.current;
    if (!canvas || !shot) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const isDark = theme === "dark";
    const palette = readCanvasColors(isDark ? "dark" : "light", {
      accent: "var(--accent)",
      bgBase: "var(--share-bg)",
      bgDeep: "var(--share-bg-deep)",
      textMain: "var(--share-fg)",
      textMuted: "var(--share-muted)",
      pillBg: "var(--share-pill)",
      pillBorder: "var(--share-pill-line)",
      frameStroke: "var(--share-frame)",
      scrim0: "var(--share-scrim-0)",
      scrim1: "var(--share-scrim-1)",
      scrim2: "var(--share-scrim-2)",
      scrim3: "var(--share-scrim-3)",
    });

    ctx.clearRect(0, 0, CARD_W, CARD_H);

    // 1. 外围哑光底渐变 + 主色微光晕
    const outerGrad = ctx.createLinearGradient(0, 0, CARD_W, CARD_H);
    outerGrad.addColorStop(0, palette.bgBase);
    outerGrad.addColorStop(1, palette.bgDeep);
    ctx.fillStyle = outerGrad;
    ctx.fillRect(0, 0, CARD_W, CARD_H);

    const glow = ctx.createRadialGradient(180, 120, 20, 180, 120, 520);
    glow.addColorStop(0, palette.accent);
    glow.addColorStop(1, "transparent");
    ctx.save();
    ctx.globalAlpha = isDark ? 0.22 : 0.16;
    ctx.fillStyle = glow;
    ctx.fillRect(0, 0, CARD_W, CARD_H);
    ctx.restore();

    // 2. 圆角玻璃明信片内框并等比裁切铺入原截图
    const frameX = FRAME_PAD;
    const frameY = FRAME_PAD;
    const frameW = CARD_W - FRAME_PAD * 2;
    const frameH = CARD_H - FRAME_PAD * 2;

    ctx.save();
    roundRectPath(ctx, frameX, frameY, frameW, frameH, 24);
    ctx.clip();

    const img = await loadImage(shot.url);
    if (img && img.naturalWidth > 0 && img.naturalHeight > 0) {
      const scale = Math.max(frameW / img.naturalWidth, frameH / img.naturalHeight);
      const dw = img.naturalWidth * scale;
      const dh = img.naturalHeight * scale;
      const dx = frameX + (frameW - dw) / 2;
      const dy = frameY + (frameH - dh) / 2;
      ctx.drawImage(img, dx, dy, dw, dh);
    }

    // 3. 轻盈顶底遮罩，中央画面保持纯净通透
    const topScrim = ctx.createLinearGradient(0, frameY, 0, frameY + 110);
    topScrim.addColorStop(0, palette.scrim2);
    topScrim.addColorStop(1, palette.scrim0);
    ctx.fillStyle = topScrim;
    ctx.fillRect(frameX, frameY, frameW, 110);

    const bottomScrim = ctx.createLinearGradient(0, frameY + frameH - 170, 0, frameY + frameH);
    bottomScrim.addColorStop(0, palette.scrim0);
    bottomScrim.addColorStop(0.45, palette.scrim1);
    bottomScrim.addColorStop(1, palette.scrim3);
    ctx.fillStyle = bottomScrim;
    ctx.fillRect(frameX, frameY + frameH - 170, frameW, 170);

    // 4. 顶栏品牌标识 + 版本/加载器胶囊
    const innerPad = 34;
    const topY = frameY + innerPad;
    ctx.save();
    roundRectPath(ctx, frameX + innerPad, topY + 2, 12, 12, 6);
    ctx.fillStyle = palette.accent;
    ctx.fill();
    ctx.font = '600 18px "Segoe UI Variable", "Microsoft YaHei UI", system-ui, sans-serif';
    ctx.fillStyle = palette.textMain;
    ctx.textBaseline = "middle";
    ctx.fillText(t("shareCard.brandTag"), frameX + innerPad + 22, topY + 8);
    ctx.restore();

    const versionLabel = instance.loader
      ? `${instance.gameVersion} · ${instance.loader}`
      : `${instance.gameVersion} · ${t("discover.loader.vanilla")}`;
    ctx.save();
    ctx.font = '500 16px "Segoe UI Variable", "Microsoft YaHei UI", system-ui, sans-serif';
    const badgeW = Math.ceil(ctx.measureText(versionLabel).width) + 28;
    drawPill(
      ctx,
      frameX + frameW - innerPad - badgeW,
      topY - 8,
      versionLabel,
      palette.pillBg,
      palette.pillBorder,
      palette.textMain,
      16,
    );
    ctx.restore();

    // 5. 底部标题、光影胶囊与拍摄元信息
    const displayCaption = caption.trim() || instance.name;
    const metaParts: string[] = [];
    if (showMeta) {
      if (shot.width && shot.height) metaParts.push(`${shot.width}×${shot.height}`);
      if (shot.size && shot.size > 0) metaParts.push(formatSize(shot.size));
      if (shot.takenAt) metaParts.push(new Date(shot.takenAt).toLocaleDateString(getUiLanguage()));
    }
    const baseBottomY = frameY + frameH - innerPad;
    if (showMeta && metaParts.length > 0) {
      ctx.save();
      ctx.font = '500 16px "Segoe UI Variable", "Microsoft YaHei UI", system-ui, sans-serif';
      ctx.fillStyle = palette.textMuted;
      ctx.textBaseline = "alphabetic";
      ctx.fillText(metaParts.join(" · "), frameX + innerPad, baseBottomY);
      ctx.restore();
    }

    const titleY = showMeta && metaParts.length > 0 ? baseBottomY - 30 : baseBottomY - 4;
    ctx.save();
    ctx.font = '700 34px "Segoe UI Variable", "Microsoft YaHei UI", system-ui, sans-serif';
    ctx.fillStyle = palette.textMain;
    ctx.textBaseline = "alphabetic";
    ctx.fillText(
      truncateText(ctx, displayCaption, frameW - innerPad * 2 - 260),
      frameX + innerPad,
      titleY,
    );
    ctx.restore();

    if (showMeta && shaders.length > 0) {
      const shaderLabel =
        shaders.length === 1 ? (shaders[0] ?? "") : `${shaders[0] ?? ""} +${shaders.length - 1}`;
      ctx.save();
      ctx.font = '500 15px "Segoe UI Variable", "Microsoft YaHei UI", system-ui, sans-serif';
      const sw = Math.ceil(ctx.measureText(shaderLabel).width) + 28;
      drawPill(
        ctx,
        frameX + frameW - innerPad - sw,
        baseBottomY - 32,
        shaderLabel,
        palette.pillBg,
        palette.pillBorder,
        palette.textMain,
        15,
      );
      ctx.restore();
    }

    ctx.restore();

    // 6. 1.5px 镜面内描边
    ctx.save();
    roundRectPath(ctx, frameX, frameY, frameW, frameH, 24);
    ctx.strokeStyle = palette.frameStroke;
    ctx.lineWidth = 1.5;
    ctx.stroke();
    ctx.restore();
  }, [
    caption,
    instance.gameVersion,
    instance.loader,
    instance.name,
    shaders,
    shot,
    showMeta,
    t,
    theme,
  ]);

  useEffect(() => {
    void draw();
  }, [draw]);

  const copyCard = async () => {
    const canvas = canvasRef.current;
    if (!canvas || busy) return;
    setBusy(true);
    try {
      const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/png"));
      if (!blob || typeof ClipboardItem === "undefined" || !navigator.clipboard?.write) {
        toast.info(t("shareCard.copyFailed"));
        return;
      }
      await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
      toast.success(t("screenshotCard.copied"));
    } catch (error) {
      logError(error, "复制截图明信片");
      toast.info(t("shareCard.copyFailed"));
    } finally {
      setBusy(false);
    }
  };

  const saveCard = async () => {
    const canvas = canvasRef.current;
    if (!canvas || !shot || busy) return;
    setBusy(true);
    try {
      const dataUrl = canvas.toDataURL("image/png");
      const stem = shot.name.replace(/\.(png|jpg|jpeg)$/i, "");
      const suggested = `${instance.name}-${stem}-postcard.png`;
      const saved = unwrap(await commands.worldsSaveShareCard(suggested, dataUrl));
      if (saved) toast.success(t("screenshotCard.saved"));
    } catch (error) {
      reportError(error, "保存截图明信片");
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog
      open={shot !== null}
      onClose={onClose}
      wide
      title={t("screenshotCard.title")}
      footer={
        <>
          <Button variant="secondary" disabled={busy} onClick={() => void copyCard()}>
            <Copy className="size-4" aria-hidden />
            {t("shareCard.copy")}
          </Button>
          <Button variant="primary" disabled={busy} onClick={() => void saveCard()}>
            <Download className="size-4" aria-hidden />
            {t("shareCard.save")}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <p className="text-fg-muted text-sm">{t("screenshotCard.subtitle")}</p>
        <div className="overflow-hidden rounded-panel lumi-mat-well">
          <canvas
            ref={canvasRef}
            width={CARD_W}
            height={CARD_H}
            className="block aspect-video w-full"
          />
        </div>
        <Field label={t("screenshotCard.captionLabel")}>
          <TextInput
            value={caption}
            maxLength={60}
            placeholder={instance.name}
            onChange={(event) => setCaption(event.target.value)}
          />
        </Field>
        <div className="flex flex-wrap items-center justify-between gap-3">
          <Segmented<CardTheme>
            label={t("screenshotCard.title")}
            value={theme}
            onChange={setTheme}
            options={[
              { value: "dark", label: t("shareCard.themeDark") },
              { value: "light", label: t("shareCard.themeLight") },
            ]}
          />
          <div className="flex items-center gap-2.5 text-sm">
            <Sparkles className="size-4 text-accent" aria-hidden />
            <span>{t("screenshotCard.showMeta")}</span>
            <Switch
              checked={showMeta}
              onChange={setShowMeta}
              label={t("screenshotCard.showMeta")}
            />
          </div>
        </div>
      </div>
    </Dialog>
  );
}
