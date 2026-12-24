import { m } from "motion/react";
import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { LightField } from "@/components/art/LightField";
import { subscribeAmbient } from "@/lib/ambientClock";
import type { HeroChrome, HeroTone } from "@/lib/cover";
import { scheduleIdle } from "@/lib/idle";
import { duration, ease } from "@/lib/motion";
import { type Backdrop, useEffectsLevel } from "@/stores/app";
import { WorldPicture } from "./WorldPicture";

const SceneBackground = lazy(async () => ({
  default: (await import("@/components/art/SceneBackground")).SceneBackground,
}));

const prewarmedBlurUrls = new Set<string>();
const PREWARM_CACHE_MAX = 32;

function rememberPrewarmedBlur(url: string) {
  if (prewarmedBlurUrls.has(url)) return;
  if (prewarmedBlurUrls.size >= PREWARM_CACHE_MAX) {
    const oldest = prewarmedBlurUrls.values().next().value;
    if (oldest !== undefined) prewarmedBlurUrls.delete(oldest);
  }
  prewarmedBlurUrls.add(url);
}

function sameBackdrop(a: Backdrop | null, b: Backdrop | null): boolean {
  return (
    a?.url === b?.url &&
    a?.kind === b?.kind &&
    a?.fit === b?.fit &&
    Boolean(a?.isVideo) === Boolean(b?.isVideo)
  );
}

function useSystemPaused(): boolean {
  const [paused, setPaused] = useState(() => {
    if (typeof document === "undefined") return false;
    const { lumiPaused, lumiIdle } = document.documentElement.dataset;
    return document.hidden || lumiPaused === "true" || lumiIdle === "true";
  });

  useEffect(() => {
    const sync = () => {
      // 仅在窗口不可见、游戏运行中或进入智能静驻（失焦>4s / 无人操作>30s）时暂停视频解码；鼠标移入或回焦 0ms 续播
      const { lumiPaused, lumiIdle } = document.documentElement.dataset;
      setPaused(document.hidden || lumiPaused === "true" || lumiIdle === "true");
    };
    document.addEventListener("visibilitychange", sync);
    const observer = new MutationObserver(sync);
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-lumi-paused", "data-lumi-idle"],
    });
    return () => {
      document.removeEventListener("visibilitychange", sync);
      observer.disconnect();
    };
  }, []);

  return paused;
}

function BackdropVideoLayer({
  url,
  paused,
  onReady,
  onError,
}: {
  url: string;
  paused: boolean;
  onReady: () => void;
  onError?: () => void;
}) {
  const videoRef = useRef<HTMLVideoElement>(null);

  useEffect(() => {
    const el = videoRef.current;
    if (!el) return;
    if (paused) {
      el.pause();
    } else {
      void el.play().catch(() => undefined);
    }
  }, [paused, url]);

  return (
    <video
      ref={videoRef}
      src={url}
      autoPlay={!paused}
      loop
      muted
      playsInline
      onLoadedData={onReady}
      onError={onError}
      className="absolute inset-0 size-full object-cover"
    />
  );
}

/** 双向防抖跟踪窗口宽度：缩小窗口后也能回落到更小档位缩略图，避免高分辨率位图永久滞留。 */
function useWindowWidth(): number {
  const [width, setWidth] = useState(() => window.innerWidth);
  useEffect(() => {
    let timer = 0;
    const onResize = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => setWidth(window.innerWidth), 400);
    };
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("resize", onResize);
      window.clearTimeout(timer);
    };
  }, []);
  return width;
}

/**
 * 首页宽银幕动态背景：
 * - 真实截图/自动封面/自定义横图：100% 全幅电影呈像 + 32×32 自适应去雾探针（data-hero-tone）；
 * - 仅有 64×64 原版小图标的世界：不再把马赛克绿雾裸铺全屏，改为以该世界 OKLCH 主色实时染色的昼夜微光天穹画布；
 * - 启动游戏瞬间触发细腻 1.035× 电影推镜入界效果，纯 transform 零模糊。
 */
/** 同一张图的预模糊小图地址（后端缓存，约 128 像素宽，铺满整窗时自然柔化） */
function blurredUrl(url: string): string {
  return `${url}${url.includes("?") ? "&" : "?"}blur=1`;
}

export function HomeBackdrop({
  backdrop,
  ready,
  heroTone = null,
  heroChrome,
  launching = false,
  receded = false,
}: {
  backdrop: Backdrop | null;
  ready: boolean;
  /** 首页舞台上这张图偏亮还是偏暗；在 HomeBackdrop 上保持稳定，避免退场 340ms 期间暗纱闪变 */
  heroTone?: HeroTone | null;
  /** 侧栏与标题栏右上暗角增强探针 */
  heroChrome?: HeroChrome;
  launching?: boolean;
  receded?: boolean;
}) {
  const animated = useEffectsLevel() === "rich";
  const systemPaused = useSystemPaused();
  const width = useWindowWidth();
  const backdropRootRef = useRef<HTMLDivElement>(null);
  const scaleStageRef = useRef<HTMLDivElement>(null);

  const [activeLayer, setActiveLayer] = useState<Backdrop | null>(backdrop);
  const [activeLoaded, setActiveLoaded] = useState(false);
  const [incomingLayer, setIncomingLayer] = useState<Backdrop | null>(null);
  const [incomingReady, setIncomingReady] = useState(false);
  const currentShownRef = useRef<Backdrop | null>(backdrop);
  currentShownRef.current = incomingLayer ?? activeLayer;

  // 零黑帧双层溶图：新图后台解码完成再叠加淡入并推镜，完成后再接管底层
  useEffect(() => {
    const shown = currentShownRef.current;
    if (sameBackdrop(backdrop, shown)) return;
    if (!backdrop || backdrop.kind === "icon" || !shown || shown.kind === "icon") {
      setIncomingLayer(null);
      setIncomingReady(false);
      setActiveLoaded(false);
      setActiveLayer(backdrop);
      return;
    }
    setIncomingLayer(backdrop);
    setIncomingReady(false);
  }, [backdrop]);

  useEffect(() => {
    if (!incomingLayer || !incomingReady) return;
    const ms = animated ? 360 : 40;
    const timer = window.setTimeout(() => {
      setActiveLayer(incomingLayer);
      setActiveLoaded(true);
      setIncomingLayer(null);
      setIncomingReady(false);
    }, ms);
    return () => window.clearTimeout(timer);
  }, [incomingLayer, incomingReady, animated]);

  // 兜底：避免极端情况下浏览器缓存图片未触发 onLoad 导致覆盖层长期停滞
  useEffect(() => {
    if (!incomingLayer || incomingReady) return;
    const fallback = window.setTimeout(() => setIncomingReady(true), 2400);
    return () => window.clearTimeout(fallback);
  }, [incomingLayer, incomingReady]);

  const effectiveBackdrop = incomingLayer && incomingReady ? incomingLayer : activeLayer;
  const hasPhoto = Boolean(effectiveBackdrop && effectiveBackdrop.kind !== "icon");
  const blurSource =
    activeLayer && !activeLayer.isVideo && activeLayer.kind !== "icon" ? activeLayer.url : null;
  const blurSrc = blurSource ? blurredUrl(blurSource) : null;
  // 首页封面展示稳定 1.5s 后在空闲期静默预热单张 480px 预模糊图（<0.5 MB），切离首页第 0 帧即就绪且零后端解码争抢；
  // 首页 1.5s 内直启游戏则自动取消，保持首启零多余解码。
  const [blurMounted, setBlurMounted] = useState(() =>
    Boolean(receded || (blurSrc && prewarmedBlurUrls.has(blurSrc))),
  );
  const [blurLoaded, setBlurLoaded] = useState(() =>
    Boolean(blurSrc && prewarmedBlurUrls.has(blurSrc)),
  );
  useEffect(() => {
    if (receded && !blurMounted) setBlurMounted(true);
  }, [receded, blurMounted]);
  useEffect(() => {
    if (!blurSrc) {
      setBlurLoaded(false);
      return;
    }
    const alreadyWarm = prewarmedBlurUrls.has(blurSrc);
    setBlurLoaded(alreadyWarm);
    if (alreadyWarm && !blurMounted) setBlurMounted(true);
  }, [blurSrc, blurMounted]);

  useEffect(() => {
    if (!blurSrc || receded || launching || !activeLoaded || prewarmedBlurUrls.has(blurSrc)) return;
    let cancelled = false;
    let cancelIdle: (() => void) | null = null;
    const timer = window.setTimeout(() => {
      cancelIdle = scheduleIdle(() => {
        if (cancelled) return;
        const img = new Image();
        img.decoding = "async";
        const markReady = () => {
          if (cancelled) return;
          rememberPrewarmedBlur(blurSrc);
          setBlurMounted(true);
          setBlurLoaded(true);
        };
        img.onload = () => {
          if (typeof img.decode === "function") {
            void img.decode().then(markReady, markReady);
          } else {
            markReady();
          }
        };
        img.src = blurSrc;
      }, 1000);
    }, 1500);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      cancelIdle?.();
    };
  }, [blurSrc, receded, launching, activeLoaded]);

  // 离开首页退场过渡结束后仅卸载重型视频解码器并静默归零视差（避免 T=150ms 硬弹）；静态背景保留挂载避免往返顿挫
  const [recededSettled, setRecededSettled] = useState(receded);
  useEffect(() => {
    if (!receded) {
      setRecededSettled(false);
      return;
    }
    const timer = window.setTimeout(
      () => {
        setRecededSettled(true);
        const root = backdropRootRef.current;
        if (root) {
          root.style.setProperty("--cam-x", "0");
          root.style.setProperty("--cam-y", "0");
        }
      },
      animated ? 380 : 60,
    );
    return () => window.clearTimeout(timer);
  }, [receded, animated]);

  // 仅在退场/推镜过渡期间临时启用 will-change: transform，静息即释放显存层
  const prevScaleStateRef = useRef<{ receded: boolean; launching: boolean }>({
    receded,
    launching,
  });
  useEffect(() => {
    const el = scaleStageRef.current;
    const prev = prevScaleStateRef.current;
    prevScaleStateRef.current = { receded, launching };
    if (!el || !animated || (prev.receded === receded && prev.launching === launching)) return;
    el.style.willChange = "transform";
    const timer = window.setTimeout(() => {
      if (scaleStageRef.current) scaleStageRef.current.style.willChange = "";
    }, 380);
    return () => {
      window.clearTimeout(timer);
      if (scaleStageRef.current) scaleStageRef.current.style.willChange = "";
    };
  }, [receded, launching, animated]);

  const videoPaused = receded || systemPaused;
  const keepSharpLayer = !activeLayer?.isVideo || !recededSettled;
  const heroBreatheRef = useRef<HTMLDivElement>(null);
  const breatheActive = Boolean(
    animated &&
      !receded &&
      activeLayer &&
      activeLayer.kind !== "icon" &&
      !activeLayer.isVideo &&
      activeLayer.fit !== "contain",
  );

  // 24s 电影慢呼吸推近（scale 1 -> 1.035 -> 1）交由统一 30 FPS 环境时钟驱动：
  // 亚像素级丝滑（每帧缩放变化 0.00005），与 LightField 在同一帧对齐提交，避免 144-300Hz 高刷屏重复重模糊
  useEffect(() => {
    const el = heroBreatheRef.current;
    if (!el) return;
    if (
      !animated ||
      !activeLayer ||
      activeLayer.kind === "icon" ||
      activeLayer.isVideo ||
      activeLayer.fit === "contain"
    ) {
      el.style.transform = "";
      return;
    }
    if (!breatheActive) return;
    return subscribeAmbient((elapsed) => {
      const wave = 0.5 - 0.5 * Math.cos((elapsed * Math.PI * 2) / 24);
      const scale = 1 + 0.035 * wave;
      el.style.transform = `scale3d(${scale.toFixed(5)}, ${scale.toFixed(5)}, 1)`;
    });
  }, [animated, activeLayer, breatheActive]);

  return (
    <m.div
      ref={backdropRootRef}
      aria-hidden
      className="pointer-events-none absolute inset-0 overflow-hidden"
      data-home-backdrop={effectiveBackdrop?.kind ?? "default"}
      data-hero-tone={hasPhoto && heroTone ? heroTone : undefined}
      data-hero-rail={hasPhoto && heroTone && heroChrome?.rail === "bright" ? "bright" : undefined}
      data-hero-bar={hasPhoto && heroTone && heroChrome?.bar === "bright" ? "bright" : undefined}
      // 离开首页：光点和封面呼吸停在当前一帧（不跳回原位），内容板的模糊不必每帧重算
      data-receded={receded || undefined}
      initial={animated ? { opacity: 0 } : false}
      animate={{
        opacity: 1,
        transition: { duration: animated ? duration.page : 0, ease: ease.out },
      }}
      exit={{
        opacity: 0,
        transition: { duration: animated ? duration.page : 0, ease: ease.inOut },
      }}
    >
      <div
        ref={scaleStageRef}
        className="absolute inset-0 transition-transform duration-(--motion-page) ease-out"
        style={{
          transform: receded
            ? animated
              ? "scale3d(0.97, 0.97, 1)"
              : "scale3d(0.985, 0.985, 1)"
            : animated && launching
              ? "scale3d(1.045, 1.045, 1)"
              : "scale3d(1, 1, 1)",
        }}
      >
        {activeLayer && activeLayer.kind !== "icon" ? (
          <>
            {/* 中景实景画幅：预缩放 1.045 防视差露边，离开首页且退场完成后卸载释放显存与视频解码器 */}
            {keepSharpLayer && (
              <div
                className="absolute inset-0"
                style={{
                  transform:
                    "scale(1.045) translate3d(calc(var(--cam-x, 0) * -12px), calc(var(--cam-y, 0) * -8px), 0)",
                }}
              >
                {activeLayer.isVideo ? (
                  <BackdropVideoLayer
                    url={activeLayer.url}
                    paused={videoPaused}
                    onReady={() => setActiveLoaded(true)}
                    onError={() => setActiveLoaded(true)}
                  />
                ) : (
                  <div ref={heroBreatheRef} className="absolute inset-0">
                    <WorldPicture
                      url={activeLayer.url}
                      kind={activeLayer.kind}
                      fit={activeLayer.fit}
                      width={width}
                      priority
                      onLoad={() => setActiveLoaded(true)}
                      onError={() => setActiveLoaded(true)}
                      className={`transition-opacity duration-(--motion-page) ease-out ${
                        activeLoaded ? "opacity-100" : "opacity-0"
                      }`}
                    />
                  </div>
                )}
                {incomingLayer && incomingLayer.kind !== "icon" && (
                  <div
                    className={`absolute inset-0 transition-[opacity,transform] duration-(--motion-page) ease-out ${
                      incomingReady ? "scale-100 opacity-100" : "scale-[1.03] opacity-0"
                    }`}
                  >
                    {incomingLayer.isVideo ? (
                      <BackdropVideoLayer
                        url={incomingLayer.url}
                        paused={videoPaused}
                        onReady={() => setIncomingReady(true)}
                        onError={() => setIncomingReady(true)}
                      />
                    ) : (
                      <WorldPicture
                        url={incomingLayer.url}
                        kind={incomingLayer.kind}
                        fit={incomingLayer.fit}
                        width={width}
                        priority
                        onLoad={() => setIncomingReady(true)}
                        onError={() => setIncomingReady(true)}
                      />
                    )}
                  </div>
                )}
              </div>
            )}
            {/*
              离开首页时内容浮板后面的世界背景：用后端预先模糊、提过饱和的小图（图片协议 ?blur=1）盖在清晰图上淡入，
              运行时不再做 CSS 模糊和滤镜；视频封面没有预模糊版本，只压暗
            */}
            {/* 外层后退时缩到 97%：这几层各往外多铺 3%，窗口边上不会露出一圈没模糊、没压色的图 */}
            {blurSrc && (receded || blurMounted) && (
              <img
                alt=""
                decoding="async"
                src={blurSrc}
                onLoad={() => {
                  rememberPrewarmedBlur(blurSrc);
                  setBlurLoaded(true);
                }}
                className={`absolute -inset-[3%] h-[106%] w-[106%] max-w-none object-cover transition-opacity duration-(--motion-page) ease-out ${
                  receded && blurLoaded ? "opacity-100" : "opacity-0"
                }`}
              />
            )}
            {ready && animated && (
              <div
                className={`absolute inset-0 transition-opacity duration-(--motion-page) ease-out ${
                  receded ? "opacity-0" : "opacity-100"
                }`}
                style={{
                  transform:
                    "translate3d(calc(var(--cam-x, 0) * 20px), calc(var(--cam-y, 0) * 14px), 0)",
                }}
              >
                <LightField
                  count={6}
                  seed={47}
                  area="low"
                  className="absolute inset-0 opacity-60"
                />
              </div>
            )}
          </>
        ) : (
          /* 与预模糊照片层保持一致的 3% 过扫描：切到实例库/发现页外层缩至 0.97 时四边绝不露白边移位 */
          <div className="absolute -inset-[3%] h-[106%] w-[106%] bg-linear-to-b from-sky-top to-sky-bottom">
            {/* 远景氛围微光层：0.25x 缓动视差 */}
            <div
              className="absolute inset-0"
              style={{
                background:
                  "radial-gradient(ellipse 75% 58% at 72% 38%, var(--glow) 0%, transparent 72%)",
                transform:
                  "translate3d(calc(var(--cam-x, 0) * -6px), calc(var(--cam-y, 0) * -4px), 0)",
              }}
            />
            {ready && (
              <div
                className="absolute inset-0"
                style={{
                  transform:
                    "scale(1.04) translate3d(calc(var(--cam-x, 0) * -12px), calc(var(--cam-y, 0) * -7px), 0)",
                }}
              >
                <Suspense fallback={null}>
                  <SceneBackground kind="home" showInLite />
                </Suspense>
              </div>
            )}
            {ready && animated && (
              <div
                className={`absolute inset-0 transition-opacity duration-(--motion-page) ease-out ${
                  receded ? "opacity-0" : "opacity-100"
                }`}
                style={{
                  transform:
                    "translate3d(calc(var(--cam-x, 0) * 22px), calc(var(--cam-y, 0) * 14px), 0)",
                }}
              >
                <LightField
                  count={14}
                  seed={41}
                  area="low"
                  className="absolute inset-0 opacity-80"
                />
              </div>
            )}
          </div>
        )}
      </div>

      {/*
        离开首页：整窗铺一层跟主题走的纱——浅色是一层亮白瓷（标题栏、侧栏那一圈也是白瓷的亮），
        深色压暗成夜色（原来的 68% 亮度）。只动透明度。
      */}
      <div
        className={`absolute inset-0 transition-opacity duration-(--motion-page) ease-out ${
          receded ? "opacity-100" : "opacity-0"
        }`}
        style={{ background: "var(--backdrop-veil)" }}
      />

      {/*
        首页托字的纱（3.4）：只在字和按钮后面——左下托世界名、右下托开始游戏，再加标题栏、侧栏那两条窄边；
        不横贯全宽、不整幅压色，画面中间保持原图的亮度和颜色。离开首页时淡掉。
      */}
      <div
        className={`lumi-hero-scrim absolute inset-0 transition-opacity duration-(--motion-page) ease-out ${
          receded ? "opacity-0" : "opacity-100"
        }`}
      />

      {/* 右下角主色氛围微光渗出 */}
      <div
        className="absolute right-0 bottom-0 h-72 w-96"
        style={{
          background:
            "radial-gradient(circle at 82% 86%, var(--ambient-bleed) 0%, transparent 70%)",
        }}
      />
    </m.div>
  );
}
