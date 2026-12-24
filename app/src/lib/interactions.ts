// 交互原语：轻磁吸、容器级 1px 追光边框、ViewTransition 昼夜虹膜转场。
import { type MotionValue, useMotionValue, useSpring } from "motion/react";
import {
  type PointerEvent as ReactPointerEvent,
  type RefObject,
  useCallback,
  useEffect,
  useRef,
} from "react";
import { flushSync } from "react-dom";
import { prefersReducedMotion } from "./mediaQuery";
import { duration, ease, spring } from "./motion";
import { playLumiSound } from "./sound";

function isHighTierMotion(): boolean {
  if (typeof document === "undefined") return false;
  const ds = document.documentElement.dataset;
  if (ds.fx !== "rich" || ds.gpuTier !== "high" || ds.reduceMotion === "true") return false;
  return !prefersReducedMotion();
}

function isIrisAllowed(): boolean {
  if (typeof document === "undefined") return false;
  const ds = document.documentElement.dataset;
  if (ds.fx !== "rich" || ds.reduceMotion === "true") return false;
  return !prefersReducedMotion();
}

/**
 * 轻磁吸交互（仅 data-gpu-tier="high" 且非减动效时激活）：
 * 返回直接绑定于 motion 元素的阻尼弹簧 x / y MotionValue，最大偏移 ±maxPx。
 */
export function useMagnetic(maxPx = 4): {
  x: MotionValue<number>;
  y: MotionValue<number>;
  handlers: {
    onPointerEnter: (event: ReactPointerEvent<HTMLElement>) => void;
    onPointerMove: (event: ReactPointerEvent<HTMLElement>) => void;
    onPointerLeave: () => void;
  };
} {
  const rawX = useMotionValue(0);
  const rawY = useMotionValue(0);
  const x = useSpring(rawX, spring.magnetic);
  const y = useSpring(rawY, spring.magnetic);
  const rectRef = useRef<DOMRect | null>(null);
  const rafRef = useRef<number>(0);
  const coordsRef = useRef<{ x: number; y: number }>({ x: 0, y: 0 });

  useEffect(() => {
    return () => {
      if (rafRef.current) cancelAnimationFrame(rafRef.current);
    };
  }, []);

  const onPointerEnter = useCallback((event: ReactPointerEvent<HTMLElement>) => {
    if (!isHighTierMotion()) return;
    rectRef.current = event.currentTarget.getBoundingClientRect();
  }, []);

  const onPointerMove = useCallback(
    (event: ReactPointerEvent<HTMLElement>) => {
      if (!isHighTierMotion()) return;
      if (!rectRef.current) {
        rectRef.current = event.currentTarget.getBoundingClientRect();
      }
      coordsRef.current = { x: event.clientX, y: event.clientY };
      if (rafRef.current) return;
      rafRef.current = requestAnimationFrame(() => {
        rafRef.current = 0;
        const rect = rectRef.current;
        if (!rect?.width || !rect.height) return;
        const nx = (coordsRef.current.x - (rect.left + rect.width / 2)) / (rect.width / 2);
        const ny = (coordsRef.current.y - (rect.top + rect.height / 2)) / (rect.height / 2);
        rawX.set(Math.max(-1, Math.min(1, nx)) * maxPx);
        rawY.set(Math.max(-1, Math.min(1, ny)) * maxPx);
      });
    },
    [maxPx, rawX, rawY],
  );

  const onPointerLeave = useCallback(() => {
    rectRef.current = null;
    if (rafRef.current) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = 0;
    }
    rawX.set(0);
    rawY.set(0);
  }, [rawX, rawY]);

  return { x, y, handlers: { onPointerEnter, onPointerMove, onPointerLeave } };
}

/**
 * 容器级单 pointermove + rAF 合并与 DOMRect 缓存，更新局部 --mx / --my 供 .lumi-specular-card 使用。
 * 严禁用于虚拟滚动长列表行。
 */
export function useSpecularBorder<T extends HTMLElement>(ref: RefObject<T | null>) {
  const rafRef = useRef<number>(0);
  const rectRef = useRef<DOMRect | null>(null);
  const coordsRef = useRef<{ x: number; y: number }>({ x: 0, y: 0 });

  useEffect(() => {
    return () => {
      if (rafRef.current) cancelAnimationFrame(rafRef.current);
    };
  }, []);

  const onPointerEnter = useCallback(() => {
    if (!isHighTierMotion() || !ref.current) return;
    rectRef.current = ref.current.getBoundingClientRect();
  }, [ref]);

  const onPointerMove = useCallback(
    (event: ReactPointerEvent<T>) => {
      if (!isHighTierMotion() || !ref.current) return;
      if (!rectRef.current) {
        rectRef.current = ref.current.getBoundingClientRect();
      }
      coordsRef.current = { x: event.clientX, y: event.clientY };
      if (rafRef.current) return;
      rafRef.current = requestAnimationFrame(() => {
        rafRef.current = 0;
        const el = ref.current;
        const rect = rectRef.current;
        if (!el || !rect?.width || !rect.height) return;
        const px = (((coordsRef.current.x - rect.left) / rect.width) * 100).toFixed(1);
        const py = (((coordsRef.current.y - rect.top) / rect.height) * 100).toFixed(1);
        el.style.setProperty("--mx", `${px}%`);
        el.style.setProperty("--my", `${py}%`);
      });
    },
    [ref],
  );

  const onPointerLeave = useCallback(() => {
    rectRef.current = null;
    if (rafRef.current) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = 0;
    }
  }, []);

  return { onPointerEnter, onPointerMove, onPointerLeave };
}

/** 虹膜边缘那一圈柔光有多宽（像素）：新主题从按钮处像一圈光慢慢铺开，不是硬边的圆 */
const IRIS_FEATHER = 96;

/**
 * 昼夜虹膜转场：以按钮中心向窗口最远角展开圆形虹膜（450ms、正弦缓出、边缘一圈柔光，
 * 遮罩写在 global.css 的 ::view-transition-new(root)，这里只动 --iris-r）。
 * 切换的那一帧关掉所有颜色过渡（根节点 data-theme-switching），新画面一开始就是最终颜色，
 * 转场结束时卡片、按钮不会再「跳」一下。低配 / 减动效模式零开销直切。
 */
export function useThemeIris() {
  return useCallback((applyChange: () => void, origin?: { clientX: number; clientY: number }) => {
    playLumiSound("themeIris");
    const doc = document as Document & {
      startViewTransition?: (cb: () => void) => {
        ready: Promise<void>;
        finished: Promise<void>;
      };
    };
    if (!isIrisAllowed() || typeof doc.startViewTransition !== "function") {
      applyChange();
      return;
    }
    const root = document.documentElement;
    const x = origin?.clientX ?? window.innerWidth / 2;
    const y = origin?.clientY ?? 0;
    const endRadius =
      Math.hypot(Math.max(x, window.innerWidth - x), Math.max(y, window.innerHeight - y)) +
      IRIS_FEATHER;
    root.style.setProperty("--iris-x", `${x}px`);
    root.style.setProperty("--iris-y", `${y}px`);
    root.style.setProperty("--iris-feather", `${IRIS_FEATHER}px`);
    const done = () => {
      delete root.dataset.themeSwitching;
    };
    try {
      const transition = doc.startViewTransition(() => {
        root.dataset.themeSwitching = "";
        flushSync(applyChange);
      });
      void transition.ready
        .then(() => {
          root.animate(
            { "--iris-r": ["0px", `${endRadius}px`] },
            {
              duration: duration.iris * 1000,
              easing: `cubic-bezier(${ease.iris.join(", ")})`,
              pseudoElement: "::view-transition-new(root)",
              fill: "both",
            },
          );
        })
        .catch(() => undefined);
      void transition.finished.then(done, done);
    } catch {
      done();
      applyChange();
    }
  }, []);
}

/**
 * 首页 3 层相机微视差（useCinemaParallax）：
 * 单窗口 rAF 节流写入 --cam-x / --cam-y（范围 -1..1）到背景与角色舞台节点，零 React 重渲染；
 * 仅在 data-gpu-tier="high" 且非减动效/非游戏暂停态启用；
 * 传入 `preserveOnExit: true`（切离首页退场期）时立刻冻结监听与 rAF，但保留当前偏移直到背景退场后再静默归零，防止背景硬弹。
 */
export function useCinemaParallax(enabled: boolean, preserveOnExit = false): void {
  const preserveRef = useRef(preserveOnExit);
  preserveRef.current = preserveOnExit;

  useEffect(() => {
    const root = document.documentElement;
    let cachedTargets: HTMLElement[] = [];
    let lastX = "";
    let lastY = "";
    const collectTargets = () => {
      cachedTargets = Array.from(
        document.querySelectorAll<HTMLElement>("[data-home-backdrop], [data-home-parallax]"),
      );
    };
    const setCam = (x: string, y: string) => {
      if (x === lastX && y === lastY) return;
      lastX = x;
      lastY = y;
      // 缓存消费 --cam-x/y 的背景与角色舞台节点，仅在节点失效时刷新，避免每帧 querySelectorAll
      if (cachedTargets.length === 0 || cachedTargets.some((el) => !el.isConnected)) {
        collectTargets();
      }
      if (cachedTargets.length > 0) {
        for (const el of cachedTargets) {
          el.style.setProperty("--cam-x", x);
          el.style.setProperty("--cam-y", y);
        }
      } else {
        root.style.setProperty("--cam-x", x);
        root.style.setProperty("--cam-y", y);
      }
    };

    if (!enabled) {
      if (!preserveRef.current) setCam("0", "0");
      return;
    }

    collectTargets();
    let raf = 0;
    let lastFrameAt = 0;
    let targetX = 0;
    let targetY = 0;
    let curX = 0;
    let curY = 0;
    let viewW = window.innerWidth || 1;
    let viewH = window.innerHeight || 1;
    const PARALLAX_FRAME_MS = 1000 / 60;

    const tick = (now: number) => {
      raf = 0;
      if (!isHighTierMotion() || root.dataset.lumiPaused === "true") {
        curX = 0;
        curY = 0;
        setCam("0", "0");
        return;
      }
      if (now - lastFrameAt < PARALLAX_FRAME_MS - 1.5) {
        raf = requestAnimationFrame(tick);
        return;
      }
      lastFrameAt = now;
      curX += (targetX - curX) * 0.14;
      curY += (targetY - curY) * 0.14;
      const dx = Math.abs(targetX - curX);
      const dy = Math.abs(targetY - curY);
      if (dx < 0.001 && dy < 0.001) {
        curX = targetX;
        curY = targetY;
      } else {
        raf = requestAnimationFrame(tick);
      }
      setCam(curX.toFixed(3), curY.toFixed(3));
    };

    const schedule = () => {
      if (!raf) raf = requestAnimationFrame(tick);
    };

    const onResize = () => {
      viewW = window.innerWidth || 1;
      viewH = window.innerHeight || 1;
    };

    const onMove = (event: PointerEvent) => {
      if (!isHighTierMotion() || root.dataset.lumiPaused === "true") return;
      // 中心 10% 微死区（借鉴 GTA 6 视角稳定感），边缘平滑收敛至 ±1
      const rawX = (event.clientX / viewW - 0.5) * 2;
      const rawY = (event.clientY / viewH - 0.5) * 2;
      targetX = Math.abs(rawX) < 0.08 ? 0 : Math.max(-1, Math.min(1, rawX));
      targetY = Math.abs(rawY) < 0.08 ? 0 : Math.max(-1, Math.min(1, rawY));
      schedule();
    };

    const onLeave = () => {
      targetX = 0;
      targetY = 0;
      schedule();
    };

    const pauseObserver = new MutationObserver(() => {
      if (root.dataset.lumiPaused === "true") {
        targetX = 0;
        targetY = 0;
        curX = 0;
        curY = 0;
        if (raf) {
          cancelAnimationFrame(raf);
          raf = 0;
        }
        setCam("0", "0");
      }
    });
    pauseObserver.observe(root, { attributes: true, attributeFilter: ["data-lumi-paused"] });

    window.addEventListener("resize", onResize, { passive: true });
    window.addEventListener("pointermove", onMove, { passive: true });
    document.addEventListener("pointerleave", onLeave);
    return () => {
      if (raf) cancelAnimationFrame(raf);
      pauseObserver.disconnect();
      window.removeEventListener("resize", onResize);
      window.removeEventListener("pointermove", onMove);
      document.removeEventListener("pointerleave", onLeave);
      if (!preserveRef.current) setCam("0", "0");
    };
  }, [enabled]);
}
