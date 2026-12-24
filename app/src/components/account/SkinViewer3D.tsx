import { useEffect, useRef, useState } from "react";
import type { SkinModel } from "@/lib/bindings";
import type { CharacterDriver } from "@/lib/character/useCharacter";
import { scheduleIdle } from "@/lib/idle";
import { logError } from "@/lib/report";
import { useGameStore } from "@/stores/game";
import { createLumiRig, type LumiRig } from "./lumiRig";
import { SkinFigure } from "./SkinFigure";

export type SkinPose = "walk" | "idle" | "wave" | "run";
export type SkinLighting = "studio" | "daylight" | "twilight";

type SkinViewModule = typeof import("skinview3d");
type SkinViewerInstance = import("skinview3d").SkinViewer;

/** 延迟销毁队列：把路由退场中段（T=150ms）的 WebGL 上下文强清推迟到切页动画落地之后；新建上下文前先排空，杜绝双上下文并存 */
const pendingDisposals = new Set<() => void>();

function flushPendingDisposals(): void {
  for (const run of [...pendingDisposals]) {
    run();
  }
}

function disposeViewerNow(viewer: SkinViewerInstance, canvas: HTMLCanvasElement): void {
  // 补全上游 skinview3d.dispose() 遗漏的 4 步显存强清：EffectComposer RT + 几何/材质/贴图 + 强丢上下文 + 归零画布
  const withComposer = viewer as unknown as {
    composer?: {
      renderTarget1?: { depthTexture?: { dispose?: () => void }; dispose?: () => void };
      renderTarget2?: { depthTexture?: { dispose?: () => void }; dispose?: () => void };
      dispose?: () => void;
    };
  };
  withComposer.composer?.renderTarget1?.depthTexture?.dispose?.();
  withComposer.composer?.renderTarget1?.dispose?.();
  withComposer.composer?.renderTarget2?.depthTexture?.dispose?.();
  withComposer.composer?.renderTarget2?.dispose?.();
  withComposer.composer?.dispose?.();
  viewer.scene?.traverse((obj: unknown) => {
    const mesh = obj as {
      geometry?: { dispose?: () => void };
      material?:
        | { dispose?: () => void; map?: { dispose?: () => void } }
        | Array<{ dispose?: () => void; map?: { dispose?: () => void } }>;
    };
    mesh.geometry?.dispose?.();
    if (Array.isArray(mesh.material)) {
      for (const mat of mesh.material) {
        mat.map?.dispose?.();
        mat.dispose?.();
      }
    } else if (mesh.material) {
      mesh.material.map?.dispose?.();
      mesh.material.dispose?.();
    }
  });
  viewer.dispose();
  try {
    viewer.renderer?.forceContextLoss();
  } catch (error: unknown) {
    logError(error, "释放 3D 皮肤 WebGL 上下文");
  }
  canvas.width = 0;
  canvas.height = 0;
}

function scheduleViewerDispose(viewer: SkinViewerInstance, canvas: HTMLCanvasElement): void {
  let done = false;
  let timer = 0;
  let cancelIdle: (() => void) | null = null;
  const run = () => {
    if (done) return;
    done = true;
    window.clearTimeout(timer);
    cancelIdle?.();
    pendingDisposals.delete(run);
    disposeViewerNow(viewer, canvas);
  };
  pendingDisposals.add(run);
  timer = window.setTimeout(() => {
    cancelIdle = scheduleIdle(run, 200);
  }, 220);
}

/** 英雄 3/4 侧身朝向角（约 -27.5°），稳重自然且便于直接观察面部与肩袖层次 */
const HEROIC_YAW = -0.48;
/** 轻微俯仰纵深比，让人物站姿更有立体影棚层次 */
const HEROIC_CAMERA_ELEVATION = 0.06;
const DEFAULT_FOV = 42;
const DEFAULT_ZOOM = 0.86;
const RESET_DURATION_MS = 320;

function createPoseAnimation(skinview3d: SkinViewModule, pose: SkinPose) {
  switch (pose) {
    case "idle": {
      const idle = new skinview3d.IdleAnimation();
      idle.speed = 0.9;
      return idle;
    }
    case "wave": {
      const wave = new skinview3d.WaveAnimation();
      wave.speed = 0.9;
      return wave;
    }
    case "run": {
      const run = new skinview3d.RunningAnimation();
      run.speed = 0.85;
      return run;
    }
    default: {
      const walk = new skinview3d.WalkingAnimation();
      walk.speed = 0.55;
      return walk;
    }
  }
}

function applyLighting(viewer: SkinViewerInstance, lighting: SkinLighting): void {
  if (lighting === "daylight") {
    viewer.globalLight.intensity = 2.65;
    viewer.cameraLight.intensity = 1.5;
    viewer.cameraLight.position.set(22, 36, 26);
  } else if (lighting === "twilight") {
    viewer.globalLight.intensity = 1.25;
    viewer.cameraLight.intensity = 1.85;
    viewer.cameraLight.position.set(-22, 18, 24);
  } else {
    viewer.globalLight.intensity = 2.05;
    viewer.cameraLight.intensity = 1.65;
    viewer.cameraLight.position.set(18, 28, 30);
  }
}

function applyOuterLayer(viewer: SkinViewerInstance, visible: boolean): void {
  const { skin } = viewer.playerObject;
  skin.setOuterLayerVisible(visible);
  skin.head.outerLayer.visible = visible;
  skin.body.outerLayer.visible = visible;
  skin.leftArm.outerLayer.visible = visible;
  skin.rightArm.outerLayer.visible = visible;
  skin.leftLeg.outerLayer.visible = visible;
  skin.rightLeg.outerLayer.visible = visible;
}

function defaultCameraDistance(fov: number, zoom: number): number {
  const raw = 4.5 + 16.5 / Math.tan(((fov / 180) * Math.PI) / 2) / zoom;
  return Math.min(256, Math.max(10, raw));
}

function computeHeroicCameraPos(viewer: SkinViewerInstance): [number, number, number] {
  const distance = defaultCameraDistance(viewer.fov, viewer.zoom);
  const norm = Math.hypot(0, HEROIC_CAMERA_ELEVATION, 1);
  return [0, (HEROIC_CAMERA_ELEVATION / norm) * distance, (1 / norm) * distance];
}

function snapToHeroicStance(viewer: SkinViewerInstance): void {
  const [tx, ty, tz] = computeHeroicCameraPos(viewer);
  viewer.camera.position.set(tx, ty, tz);
  viewer.controls.target.set(0, 0, 0);
  viewer.playerWrapper.rotation.set(0, HEROIC_YAW, 0);
  viewer.controls.update();
}

function shortestAngleDelta(from: number, to: number): number {
  const twoPi = Math.PI * 2;
  let delta = (to - from) % twoPi;
  if (delta > Math.PI) delta -= twoPi;
  if (delta < -Math.PI) delta += twoPi;
  return delta;
}

function isDocumentPaused(): boolean {
  const { lumiPaused, lumiIdle } = document.documentElement.dataset;
  return document.hidden || lumiPaused === "true" || lumiIdle === "true";
}

const STANDALONE_ACTIVE_MS = 1000 / 60;
const STANDALONE_IDLE_MS = 1000 / 30;

/**
 * 3D 皮肤工坊（skinview3d，MIT，严格按需懒加载不占首屏）：
 * - 默认英雄 3/4 侧身静态视角（autoRotate 默认关闭），支持平滑 360° 手动拖拽旋转与滚轮缩放；
 * - 支持静止/行走/挥手/奔跑 4 种自然动作、影棚/日光/暮色 3 档灯光、外层装饰开关、平滑视角重置与高清 PNG 渲染导出；
 * - 内置 data-lumi-paused / 游戏运行态 0% GPU 冻结与 webglcontextlost 2D 优雅回退。
 */
export default function SkinViewer3D({
  skin,
  cape = null,
  model,
  width,
  height,
  still = false,
  pose = "idle",
  lighting = "studio",
  autoRotate = false,
  outerLayer = true,
  resetSignal = 0,
  onCaptureReady,
  driver,
}: {
  skin: string;
  cape?: string | null;
  model: SkinModel;
  width: number;
  height: number;
  /** 不放动画（减少动效） */
  still?: boolean;
  pose?: SkinPose;
  lighting?: SkinLighting;
  /** 是否开启自动旋转（默认 false） */
  autoRotate?: boolean;
  /** 是否显示外层装饰贴图（默认 true） */
  outerLayer?: boolean;
  /** 递增时平滑重置镜头与站姿到英雄 3/4 侧身视角 */
  resetSignal?: number;
  /** 注册透明高清 PNG 捕获回调，供工坊导出 3D 渲染图 */
  onCaptureReady?: (capture: (() => string | null) | null) => void;
  /** 首页人物：交给人物大脑驱动（眼神、眨眼、互动、状态、世界光），这时 `pose` 不起作用 */
  driver?: CharacterDriver;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const viewerRef = useRef<SkinViewerInstance | null>(null);
  const modRef = useRef<SkinViewModule | null>(null);
  const resetRafRef = useRef<number | null>(null);
  const lastResetRef = useRef(resetSignal);
  const rigRef = useRef<LumiRig | null>(null);
  const syncRuntimeRef = useRef<(resetPose?: boolean) => void>(() => {});
  const [contextLost, setContextLost] = useState(false);

  const hasRunningGame = useGameStore((s) =>
    Object.values(s.sessions).some((session) => session.state.kind !== "exited"),
  );

  // 用 ref 保存最新 props，供异步初始化与 DOM 监听读取而不触发重建 WebGL 上下文
  const latestRef = useRef({
    skin,
    cape,
    model,
    width,
    height,
    still,
    pose,
    lighting,
    autoRotate,
    outerLayer,
    hasRunningGame,
    onCaptureReady,
    driver,
  });
  latestRef.current = {
    skin,
    cape,
    model,
    width,
    height,
    still,
    pose,
    lighting,
    autoRotate,
    outerLayer,
    hasRunningGame,
    onCaptureReady,
    driver,
  };

  /** 有大脑时播大脑的动画，否则按 `pose` 播固定动作 */
  const makeAnimation = (mod: SkinViewModule) =>
    rigRef.current?.animation ?? createPoseAnimation(mod, latestRef.current.pose);
  const makeAnimationRef = useRef(makeAnimation);
  makeAnimationRef.current = makeAnimation;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    let disposed = false;

    const cancelResetAnim = () => {
      if (resetRafRef.current !== null) {
        window.cancelAnimationFrame(resetRafRef.current);
        resetRafRef.current = null;
      }
    };

    // 统一禁用 skinview3d 内置无上限 rAF 循环（300Hz 屏会空转 300 FPS）：
    // - 首页伴生模式（有 driver）：由 lumiRig 订阅 useCharacter 的 60/24/0 FPS 节拍直接 render，拖拽时按 60 FPS 补帧；
    // - 皮肤工坊独立模式（无 driver）：由下方限帧循环按 60 FPS（交互/跑走挥手/自旋）或 30 FPS（待机）步进并 render。
    let loopRaf = 0;
    let dragRaf = 0;
    let standaloneAnim: import("skinview3d").PlayerAnimation | null = null;
    let lastLoopAt = 0;
    let lastDragAt = 0;
    let draggingUntil = 0;

    const stopLoop = () => {
      if (loopRaf) {
        window.cancelAnimationFrame(loopRaf);
        loopRaf = 0;
      }
    };

    const scheduleDragRender = () => {
      const viewer = viewerRef.current;
      if (!viewer || viewer.disposed) return;
      draggingUntil = performance.now() + 360;
      if (dragRaf) return;
      const stepDrag = (now: number) => {
        dragRaf = 0;
        const active = viewerRef.current;
        if (!active || active.disposed) return;
        if (now - lastDragAt >= STANDALONE_ACTIVE_MS - 1.5) {
          lastDragAt = now;
          active.controls.update();
          active.render();
        }
        if (now < draggingUntil) {
          dragRaf = window.requestAnimationFrame(stepDrag);
        }
      };
      dragRaf = window.requestAnimationFrame(stepDrag);
    };

    const startStandaloneLoop = () => {
      if (loopRaf) return;
      lastLoopAt = performance.now();
      const tick = (now: number) => {
        loopRaf = 0;
        const viewer = viewerRef.current;
        if (!viewer || viewer.disposed) return;
        const cur = latestRef.current;
        if (cur.driver || cur.still || cur.hasRunningGame || isDocumentPaused()) return;
        const isHighFps = cur.autoRotate || cur.pose !== "idle" || now < draggingUntil;
        const minInterval = isHighFps ? STANDALONE_ACTIVE_MS : STANDALONE_IDLE_MS;
        if (now - lastLoopAt >= minInterval - 1.5) {
          const dt = Math.min(0.1, Math.max(0.001, (now - lastLoopAt) / 1000));
          lastLoopAt = now;
          if (cur.autoRotate) {
            viewer.playerWrapper.rotation.y += dt * viewer.autoRotateSpeed;
          }
          if (standaloneAnim && !standaloneAnim.paused) {
            standaloneAnim.update(viewer.playerObject, dt);
          }
          viewer.controls.update();
          viewer.render();
        }
        loopRaf = window.requestAnimationFrame(tick);
      };
      loopRaf = window.requestAnimationFrame(tick);
    };

    const syncRuntimeState = (resetPose = false) => {
      const viewer = viewerRef.current;
      const mod = modRef.current;
      if (!viewer || !mod) return;
      const cur = latestRef.current;
      // 始终保持 skinview3d 内置无上限循环关闭
      viewer.renderPaused = true;
      viewer.autoRotate = false;
      viewer.controls.autoRotate = false;
      if (cur.driver) {
        stopLoop();
        return;
      }
      const gpuPaused = cur.hasRunningGame || isDocumentPaused();
      if (gpuPaused || cur.still) {
        stopLoop();
        if (cur.still) {
          standaloneAnim = null;
          if (!gpuPaused) viewer.render();
        } else if (standaloneAnim) {
          standaloneAnim.paused = true;
        }
      } else {
        if (resetPose || !standaloneAnim) {
          standaloneAnim = makeAnimationRef.current(mod);
        }
        standaloneAnim.paused = false;
        startStandaloneLoop();
      }
    };
    syncRuntimeRef.current = syncRuntimeState;
    const onRuntimeTrigger = () => syncRuntimeState(false);

    const onContextLost = (event: Event) => {
      event.preventDefault();
      cancelResetAnim();
      stopLoop();
      setContextLost(true);
    };
    const onContextRestored = () => {
      setContextLost(false);
      syncRuntimeState(false);
    };
    const onPointerDown = () => {
      cancelResetAnim();
      scheduleDragRender();
    };
    const onWheel = () => scheduleDragRender();
    const onControlsChange = () => scheduleDragRender();

    canvas.addEventListener("webglcontextlost", onContextLost);
    canvas.addEventListener("webglcontextrestored", onContextRestored);
    canvas.addEventListener("pointerdown", onPointerDown);
    canvas.addEventListener("wheel", onWheel, { passive: true });
    document.addEventListener("visibilitychange", onRuntimeTrigger);

    const observer = new MutationObserver(onRuntimeTrigger);
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-lumi-paused", "data-lumi-idle"],
    });

    const capturePng = (): string | null => {
      const viewer = viewerRef.current;
      if (!viewer || viewer.disposed) return null;
      const prevRatio = viewer.pixelRatio;
      const prevPaused = viewer.renderPaused;
      const targetRatio = Math.min(2.5, Math.max(window.devicePixelRatio || 1, 2));
      try {
        viewer.pixelRatio = targetRatio;
        viewer.controls.update();
        viewer.render();
        return viewer.canvas.toDataURL("image/png");
      } catch (error: unknown) {
        logError(error, "导出 3D 皮肤渲染图");
        return null;
      } finally {
        viewer.pixelRatio = prevRatio;
        viewer.render();
        viewer.renderPaused = prevPaused;
      }
    };

    import("skinview3d")
      .then((skinview3d) => {
        if (disposed || !canvasRef.current) return;
        flushPendingDisposals();
        modRef.current = skinview3d;
        const cur = latestRef.current;
        const viewer = new skinview3d.SkinViewer({
          canvas: canvasRef.current,
          width: cur.width,
          height: cur.height,
          zoom: DEFAULT_ZOOM,
          fov: DEFAULT_FOV,
          // 默认关闭常驻离屏绘制缓冲与内置无上限 rAF 循环，改由限帧调度器按需渲染
          preserveDrawingBuffer: false,
          renderPaused: true,
        });
        viewer.pixelRatio = Math.min(window.devicePixelRatio || 1, cur.driver ? 1.25 : 1.5);
        viewer.controls.enableRotate = true;
        viewer.controls.enableZoom = true;
        viewer.controls.enablePan = false;
        viewer.controls.enableDamping = true;
        viewer.controls.dampingFactor = 0.08;
        viewer.controls.minDistance = 24;
        viewer.controls.maxDistance = 110;
        viewer.controls.autoRotate = false;
        viewer.controls.addEventListener("change", onControlsChange);
        viewer.autoRotate = false;
        viewer.autoRotateSpeed = 0.55;

        viewerRef.current = viewer;

        Promise.resolve(
          viewer.loadSkin(cur.skin, { model: cur.model === "slim" ? "slim" : "default" }),
        )
          .then(() => {
            if (!disposed && viewerRef.current === viewer) {
              applyOuterLayer(viewer, latestRef.current.outerLayer);
              viewer.render();
            }
          })
          .catch((error: unknown) => logError(error, "加载 3D 皮肤贴图"));

        if (cur.cape) {
          Promise.resolve(viewer.loadCape(cur.cape)).catch((error: unknown) =>
            logError(error, "加载 3D 官方披风"),
          );
        }

        applyLighting(viewer, cur.lighting);
        applyOuterLayer(viewer, cur.outerLayer);
        snapToHeroicStance(viewer);

        if (cur.driver) {
          rigRef.current = createLumiRig(skinview3d, viewer, cur.driver, cur.skin);
        } else if (!cur.still) {
          standaloneAnim = makeAnimationRef.current(skinview3d);
        }
        viewer.render();
        syncRuntimeState();
        cur.onCaptureReady?.(capturePng);
      })
      .catch((error: unknown) => logError(error, "加载 3D 皮肤预览"));

    return () => {
      disposed = true;
      cancelResetAnim();
      stopLoop();
      if (dragRaf) {
        window.cancelAnimationFrame(dragRaf);
        dragRaf = 0;
      }
      observer.disconnect();
      latestRef.current.onCaptureReady?.(null);
      canvas.removeEventListener("webglcontextlost", onContextLost);
      canvas.removeEventListener("webglcontextrestored", onContextRestored);
      canvas.removeEventListener("pointerdown", onPointerDown);
      canvas.removeEventListener("wheel", onWheel);
      document.removeEventListener("visibilitychange", onRuntimeTrigger);
      viewerRef.current?.controls?.removeEventListener("change", onControlsChange);
      syncRuntimeRef.current = () => {};
      rigRef.current?.dispose();
      rigRef.current = null;
      const viewer = viewerRef.current;
      viewerRef.current = null;
      modRef.current = null;
      if (viewer) {
        viewer.renderPaused = true;
        scheduleViewerDispose(viewer, canvas);
      } else {
        canvas.width = 0;
        canvas.height = 0;
      }
    };
  }, []);

  useEffect(() => {
    const viewer = viewerRef.current;
    const mod = modRef.current;
    if (!viewer) return;
    // 换了皮肤：大脑动画要换一套眨眼贴图
    const nextDriver = latestRef.current.driver;
    if (mod && nextDriver && rigRef.current) {
      rigRef.current.dispose();
      rigRef.current = createLumiRig(mod, viewer, nextDriver, skin);
    }
    Promise.resolve(viewer.loadSkin(skin, { model: model === "slim" ? "slim" : "default" }))
      .then(() => {
        if (viewerRef.current === viewer) {
          applyOuterLayer(viewer, latestRef.current.outerLayer);
          viewer.render();
        }
      })
      .catch((error: unknown) => logError(error, "3D 预览换皮肤"));
  }, [skin, model]);

  useEffect(() => {
    const viewer = viewerRef.current;
    if (!viewer) return;
    if (cape) {
      Promise.resolve(viewer.loadCape(cape))
        .then(() => viewer.render())
        .catch((error: unknown) => logError(error, "3D 预览切换披风"));
    } else {
      viewer.resetCape();
      viewer.render();
    }
  }, [cape]);

  useEffect(() => {
    void pose;
    void still;
    void hasRunningGame;
    syncRuntimeRef.current(true);
  }, [pose, still, hasRunningGame]);

  useEffect(() => {
    void autoRotate;
    void still;
    void hasRunningGame;
    syncRuntimeRef.current(false);
  }, [autoRotate, still, hasRunningGame]);

  useEffect(() => {
    const viewer = viewerRef.current;
    if (!viewer) return;
    applyLighting(viewer, lighting);
    viewer.render();
  }, [lighting]);

  useEffect(() => {
    const viewer = viewerRef.current;
    if (!viewer) return;
    applyOuterLayer(viewer, outerLayer);
    viewer.render();
  }, [outerLayer]);

  useEffect(() => {
    const viewer = viewerRef.current;
    if (!viewer) return;
    viewer.setSize(width, height);
    viewer.render();
  }, [width, height]);

  useEffect(() => {
    if (resetSignal === lastResetRef.current) return;
    lastResetRef.current = resetSignal;
    const viewer = viewerRef.current;
    if (!viewer) return;

    if (resetRafRef.current !== null) {
      window.cancelAnimationFrame(resetRafRef.current);
      resetRafRef.current = null;
    }

    if (still || hasRunningGame || isDocumentPaused()) {
      snapToHeroicStance(viewer);
      viewer.render();
      return;
    }

    const startCam = {
      x: viewer.camera.position.x,
      y: viewer.camera.position.y,
      z: viewer.camera.position.z,
    };
    const startTarget = {
      x: viewer.controls.target.x,
      y: viewer.controls.target.y,
      z: viewer.controls.target.z,
    };
    const startYaw = viewer.playerWrapper.rotation.y;
    const deltaYaw = shortestAngleDelta(startYaw, HEROIC_YAW);
    const [endX, endY, endZ] = computeHeroicCameraPos(viewer);
    const startedAt = performance.now();

    const step = (now: number) => {
      const active = viewerRef.current;
      if (!active || active.disposed) {
        resetRafRef.current = null;
        return;
      }
      const progress = Math.min(1, (now - startedAt) / RESET_DURATION_MS);
      const eased = 1 - (1 - progress) ** 3;
      active.camera.position.set(
        startCam.x + (endX - startCam.x) * eased,
        startCam.y + (endY - startCam.y) * eased,
        startCam.z + (endZ - startCam.z) * eased,
      );
      active.controls.target.set(
        startTarget.x * (1 - eased),
        startTarget.y * (1 - eased),
        startTarget.z * (1 - eased),
      );
      active.playerWrapper.rotation.y = startYaw + deltaYaw * eased;
      active.controls.update();
      active.render();
      if (progress < 1) {
        resetRafRef.current = window.requestAnimationFrame(step);
      } else {
        active.playerWrapper.rotation.y = HEROIC_YAW;
        active.controls.update();
        active.render();
        resetRafRef.current = null;
      }
    };

    resetRafRef.current = window.requestAnimationFrame(step);
  }, [resetSignal, still, hasRunningGame]);

  if (contextLost) {
    return (
      <div className="flex items-center justify-center" style={{ width, height }}>
        <SkinFigure skin={skin} model={model} className="h-full max-h-48" />
      </div>
    );
  }

  return <canvas ref={canvasRef} className="block cursor-grab active:cursor-grabbing" />;
}
