import { ArrowDown, Box, LogIn, Shirt, Sparkles, UserRound } from "lucide-react";
import { lazy, Suspense, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { SkinPuppet } from "@/components/account/SkinPuppet";
import { PlayerHead } from "@/components/PlayerHead";
import { Button } from "@/components/ui/Button";
import { HoverHint } from "@/components/ui/HoverCard";
import { subscribeAmbient } from "@/lib/ambientClock";
import type { AccountView, TimeOfDay, Weather } from "@/lib/bindings";
import type { CharacterLight, LauncherActivity } from "@/lib/character/brain";
import {
  type CharacterDriver,
  type CharacterScene,
  useCharacter,
} from "@/lib/character/useCharacter";
import { playLumiSound } from "@/lib/sound";
import { useAccountStore, useCape, useCurrentAccount, useSkin } from "@/stores/accounts";
import { useEffectsLevel } from "@/stores/app";
import { useGameStore } from "@/stores/game";

const loadViewer = () => import("@/components/account/SkinViewer3D");
const SkinViewer3D = lazy(loadViewer);

/** 记住首页人物看 2D 还是 3D */
const VIEW_KEY = "mcl.homeCharacter3d";
/** 双击的第二下之后等这么久没有第三下，才算双击（打开皮肤工坊）；有第三下就是连点 */
const DOUBLE_CLICK_WAIT = 280;

function useWideStage(): boolean {
  const [wide, setWide] = useState(() =>
    typeof window !== "undefined" ? window.matchMedia("(min-width: 1280px)").matches : false,
  );
  useEffect(() => {
    const mq = window.matchMedia("(min-width: 1280px)");
    const sync = () => setWide(mq.matches);
    sync();
    mq.addEventListener("change", sync);
    return () => mq.removeEventListener("change", sync);
  }, []);
  return wide;
}

function readView3d(): boolean {
  try {
    return localStorage.getItem(VIEW_KEY) === "1";
  } catch {
    return false;
  }
}

function saveView3d(on: boolean) {
  try {
    localStorage.setItem(VIEW_KEY, on ? "1" : "0");
  } catch {
    // 受限存储环境：只是不记住，不影响使用
  }
}

const stagePos =
  "pointer-events-auto absolute top-[clamp(76px,12vh,124px)] right-[clamp(44px,6.5vw,108px)] z-(--z-sticky) hidden min-[940px]:flex flex-col items-center text-on-hero transition-[opacity,scale] duration-(--motion-enter)";

/**
 * 首页 · 右上宽银幕纯净伴生角色舞台（HomeCharacterStage）：
 * - 已登录：人物由人物大脑（`lib/character`）驱动——眼神跟鼠标、眨眼、悬停挥手、点了会跳（连点有彩蛋）、
 *   启动时蓄力起跑、游戏中坐下打盹、下载时举牌、跟着世界的时刻和天气换光、拿火把、下雨；
 *   2D 像素木偶和 3D 预览照着同一个大脑画，选哪个会记住；
 * - 未登录：呈现发光液态玻璃「冒险者档案登录邀请卡」，最大化全屏下登录入口一眼可见、充满仪式感。
 */
export function HomeCharacterStage({
  dimmed = false,
  exiting = false,
  world = null,
}: {
  /** 正在启动当前实例 */
  dimmed?: boolean;
  /** 首页正在退场（切往其他路由）：立刻冻结人物渲染与环境光效，保留当前帧淡出 */
  exiting?: boolean;
  /** 首页选中的世界（时刻、天气） */
  world?: { timeOfDay: TimeOfDay; weather: Weather } | null;
}) {
  const { t } = useTranslation();
  const account = useCurrentAccount();
  const setAddOpen = useAccountStore((s) => s.setAddOpen);
  const inviteSparkleRef = useRef<SVGSVGElement>(null);

  useEffect(() => {
    if (account || exiting) return;
    const el = inviteSparkleRef.current;
    if (!el) return;
    return subscribeAmbient((elapsed) => {
      const wave = 0.5 - 0.5 * Math.cos((elapsed * Math.PI * 2) / 3.2);
      el.style.opacity = (0.72 + 0.28 * wave).toFixed(3);
      const scale = 0.94 + 0.18 * wave;
      const deg = -6 + 18 * wave;
      el.style.transform = `scale3d(${scale.toFixed(4)}, ${scale.toFixed(4)}, 1) rotate(${deg.toFixed(2)}deg)`;
    });
  }, [account, exiting]);

  if (!account) {
    return (
      <aside
        aria-label={t("account.addTitle")}
        className={`${stagePos} ${dimmed ? "pointer-events-none scale-[0.96] opacity-15" : "opacity-100"}`}
        style={{
          transform: "translate3d(calc(var(--cam-x, 0) * 6px), calc(var(--cam-y, 0) * 4px), 0)",
        }}
      >
        <div className="lumi-mat-float relative flex w-[244px] flex-col items-center overflow-hidden rounded-dialog px-5 py-6 text-center xl:w-[272px]">
          <div
            aria-hidden
            className="pointer-events-none absolute -top-10 inset-x-4 h-36 rounded-pill opacity-80"
            style={{
              background:
                "radial-gradient(ellipse at center, color-mix(in oklch, var(--accent) 34%, transparent) 0%, transparent 72%)",
            }}
          />
          <div className="relative grid size-16 place-items-center rounded-panel bg-accent/16 ring-1 ring-line-accent/70">
            <UserRound className="size-6 text-accent" aria-hidden />
            <Sparkles
              ref={inviteSparkleRef}
              className="lumi-invite-sparkle absolute -top-1.5 -right-1.5 size-4 text-accent"
              aria-hidden
            />
          </div>
          <p className="relative mt-4 font-semibold text-base text-on-hero">
            {t("home.character.signInTitle")}
          </p>
          <p className="relative mt-1 text-on-hero-muted text-xs leading-relaxed">
            {t("home.character.signInHint")}
          </p>
          <Button variant="primary" className="mt-4 w-full" onClick={() => setAddOpen(true)}>
            <LogIn className="size-4 shrink-0" aria-hidden />
            <span>{t("account.microsoft.signIn")}</span>
          </Button>
        </div>
      </aside>
    );
  }

  return <CharacterStage account={account} launching={dimmed} exiting={exiting} world={world} />;
}

/** 舞台背光：白天跟主色走，黎明、黄昏带上天色，夜里暗一点（火把自己会亮） */
const STAGE_GLOW: Record<CharacterLight, string> = {
  day: "color-mix(in oklch, var(--accent) 30%, transparent)",
  dawn: "color-mix(in oklch, var(--light-dawn) 30%, color-mix(in oklch, var(--accent) 12%, transparent))",
  dusk: "color-mix(in oklch, var(--light-dusk) 34%, color-mix(in oklch, var(--accent) 10%, transparent))",
  night: "color-mix(in oklch, var(--accent) 16%, transparent)",
};

function CharacterStage({
  account,
  launching,
  exiting,
  world,
}: {
  account: AccountView;
  launching: boolean;
  exiting: boolean;
  world: { timeOfDay: TimeOfDay; weather: Weather } | null;
}) {
  const { t } = useTranslation();
  const skin = useSkin(account);
  const activeCape = account.capes.find((c) => c.active)?.hash ?? null;
  const cape = useCape(activeCape);
  const openSkin = useAccountStore((s) => s.openSkin);
  const fx = useEffectsLevel();
  const wide = useWideStage();
  const [preview3d, setPreview3d] = useState(readView3d);
  const [hopCount, setHopCount] = useState(0);
  const [hovered, setHovered] = useState(false);
  const figureRef = useRef<HTMLDivElement>(null);
  const shadowRef = useRef<HTMLDivElement>(null);
  const workshopTimer = useRef<number | undefined>(undefined);
  const pressAt = useRef<{ x: number; y: number } | null>(null);
  const exitingRef = useRef(exiting);
  exitingRef.current = exiting;

  useEffect(() => {
    if (exiting) return;
    const el = shadowRef.current;
    if (!el) return;
    return subscribeAmbient((elapsed) => {
      const wave = 0.5 - 0.5 * Math.cos((elapsed * Math.PI * 2) / 4.4);
      el.style.opacity = (0.85 - 0.23 * wave).toFixed(3);
      const scale = 1 - 0.07 * wave;
      el.style.transform = `scale3d(${scale.toFixed(4)}, ${scale.toFixed(4)}, 1)`;
    });
  }, [exiting]);

  // 启动器在干什么：启动中 > 游戏中 > 下载中
  const starting = useGameStore((s) =>
    Object.values(s.sessions).some(
      (session) => session.state.kind === "starting" || session.state.kind === "loading",
    ),
  );
  const playing = useGameStore((s) =>
    Object.values(s.sessions).some((session) =>
      ["mainMenu", "connecting", "inWorld"].includes(session.state.kind),
    ),
  );
  const downloading = useGameStore((s) =>
    Object.values(s.jobs).some((job) => job.state === "running" && !job.key.startsWith("launch:")),
  );
  const activity: LauncherActivity =
    launching || starting
      ? "launching"
      : playing
        ? "playing"
        : downloading
          ? "downloading"
          : "idle";

  const { driver, scene } = useCharacter({
    anchor: figureRef,
    hovered: hovered && !exiting,
    activity,
    world: world ? { timeOfDay: world.timeOfDay, weather: world.weather } : null,
  });

  // 首页退场第 0 帧立即切断渲染端帧回调（冻结 2D 木偶 DOM 变换与 3D WebGL 绘制，保持当前帧平滑淡出）
  const gatedDriver = useMemo<CharacterDriver>(
    () => ({
      current: () => driver.current(),
      click: (hop) => {
        if (!exitingRef.current) driver.click(hop);
      },
      onFrame: (listener) =>
        driver.onFrame((out, live) => {
          if (exitingRef.current) return;
          listener(out, live);
        }),
    }),
    [driver],
  );

  const skinDialogOpen = useAccountStore((s) => s.skinFor !== null);
  const canUse3D = fx !== "lite" && Boolean(skin);
  // 游戏中或皮肤工坊打开时主动卸载首页 3D，杜绝双 WebGL 上下文并存与游戏期显存占坑
  const show3d = preview3d && canUse3D && Boolean(skin) && !playing && !skinDialogOpen;

  useEffect(() => () => window.clearTimeout(workshopTimer.current), []);

  // 单击跳一下；双击打开皮肤工坊（第二下只攒能量、不再起跳）；连点三下以上算连点，不开工坊
  const onFigureClick = (detail: number) => {
    playLumiSound("tick");
    if (detail === 2) {
      driver.click(false);
      workshopTimer.current = window.setTimeout(() => openSkin(account.id), DOUBLE_CLICK_WAIT);
      return;
    }
    window.clearTimeout(workshopTimer.current);
    driver.click(true);
    setHopCount((n) => n + 1);
  };

  const toggle3d = () => {
    setPreview3d((prev) => {
      saveView3d(!prev);
      return !prev;
    });
  };

  return (
    <aside
      data-home-parallax=""
      aria-label={t("home.character.stageLabel")}
      className={`group ${stagePos} ${
        launching ? "pointer-events-none scale-[0.97] opacity-75" : "opacity-95 hover:opacity-100"
      }`}
      style={{
        transform: "translate3d(calc(var(--cam-x, 0) * 8px), calc(var(--cam-y, 0) * 5px), 0)",
      }}
    >
      <div
        ref={figureRef}
        className="relative flex h-48 w-36 items-end justify-center pb-2 xl:h-56 xl:w-44"
        onPointerEnter={() => setHovered(true)}
        onPointerLeave={() => setHovered(false)}
      >
        {/* 同源 --accent 氛围影棚背光晕（跟着世界的时刻换天色） */}
        <div
          aria-hidden
          className="pointer-events-none absolute -inset-x-6 top-0 bottom-0 rounded-pill opacity-80 transition-opacity duration-(--motion-enter) group-hover:opacity-100"
          style={{
            background: `radial-gradient(ellipse 68% 64% at 50% 54%, ${STAGE_GLOW[scene.light]} 0%, transparent 72%)`,
          }}
        />
        {/* 雷雨天偶尔一闪 */}
        <div
          aria-hidden
          className={`pointer-events-none absolute -inset-x-8 -inset-y-4 rounded-pill transition-opacity duration-(--motion-press) ${
            scene.lightning ? "opacity-30" : "opacity-0"
          }`}
          style={{
            background:
              "radial-gradient(ellipse at 50% 40%, var(--sprite-flash) 0%, transparent 70%)",
          }}
        />
        {/* 脚底柔和雾影与微光托底 */}
        <div
          ref={shadowRef}
          aria-hidden
          className="lumi-character-shadow pointer-events-none absolute right-4 bottom-0 left-4 h-5 rounded-pill opacity-85 transition-transform duration-(--motion-toggle) group-hover:scale-110"
          style={{
            background:
              "radial-gradient(ellipse at center, color-mix(in oklch, var(--accent) 44%, transparent) 0%, color-mix(in oklch, var(--hero-scrim) 42%, transparent) 56%, transparent 78%)",
          }}
        />
        <StageSprites scene={scene} />
        {show3d && skin ? (
          <div
            className="relative"
            onPointerDownCapture={(event) => {
              pressAt.current = { x: event.clientX, y: event.clientY };
            }}
            onClick={(event) => {
              // 拖着转身松手不算点击
              const from = pressAt.current;
              if (from && Math.hypot(event.clientX - from.x, event.clientY - from.y) > 6) return;
              onFigureClick(event.detail || 1);
            }}
          >
            <Suspense
              fallback={
                <SkinPuppet
                  skin={skin}
                  model={account.skinModel}
                  driver={gatedDriver}
                  className="h-44 w-22 xl:h-52 xl:w-26"
                />
              }
            >
              <SkinViewer3D
                skin={skin}
                cape={cape}
                model={account.skinModel}
                width={wide ? 156 : 132}
                height={wide ? 196 : 168}
                still={exiting}
                autoRotate={false}
                driver={gatedDriver}
              />
            </Suspense>
          </div>
        ) : (
          <button
            type="button"
            aria-label={t("home.character.stageLabel")}
            onClick={(event) => onFigureClick(event.detail || 1)}
            className="relative grid cursor-pointer place-items-center rounded-panel p-1 transition-transform duration-(--motion-toggle) ease-out hover:-translate-y-1.5 lumi-press"
          >
            <Sparkles
              aria-hidden
              data-icon-still
              className="lumi-character-sparkle pointer-events-none absolute top-2 right-1 size-4 text-accent opacity-0 transition-opacity duration-(--motion-toggle) group-hover:opacity-100"
            />
            {hopCount > 0 && (
              <span
                key={`hop-fx-${hopCount}`}
                aria-hidden
                className="pointer-events-none absolute inset-x-0 -top-2 flex justify-center"
              >
                {[-28, 0, 28].map((deg) => (
                  <span key={deg} className="mx-1 block" style={{ transform: `rotate(${deg}deg)` }}>
                    <span className="lumi-character-hop-dot block size-1.5 rounded-pill bg-accent shadow-[0_0_6px_var(--accent)]" />
                  </span>
                ))}
              </span>
            )}
            {skin ? (
              <SkinPuppet
                skin={skin}
                model={account.skinModel}
                driver={gatedDriver}
                torch={scene.item === "torch"}
                className="h-44 w-22 xl:h-52 xl:w-26"
              />
            ) : (
              <PlayerHead name={account.name} skin={null} className="size-20 rounded-panel" />
            )}
          </button>
        )}
      </div>

      {/* 瞬态液态玻璃控制微条：悬停 / 聚焦 / 3D 预览态平滑浮现 */}
      <div
        className={`mt-2 flex items-center gap-1.5 transition-[opacity,transform] duration-(--motion-toggle) ease-out ${
          show3d
            ? "translate-y-0 opacity-100"
            : "pointer-events-none translate-y-1 opacity-0 group-focus-within:pointer-events-auto group-focus-within:translate-y-0 group-focus-within:opacity-100 group-hover:pointer-events-auto group-hover:translate-y-0 group-hover:opacity-100"
        }`}
      >
        {canUse3D && (
          <HoverHint hint={show3d ? t("home.character.view2d") : t("home.character.view3d")}>
            <button
              type="button"
              onClick={toggle3d}
              aria-pressed={show3d}
              className="lumi-mat-float inline-flex h-6 cursor-pointer items-center gap-1 rounded-pill px-2.5 font-medium text-2xs text-on-hero"
            >
              <Box className="size-3" aria-hidden />
              {show3d ? "2D" : "3D"}
            </button>
          </HoverHint>
        )}
        <button
          type="button"
          onClick={() => openSkin(account.id)}
          className="lumi-mat-float inline-flex h-6 cursor-pointer items-center gap-1 rounded-pill px-2.5 font-medium text-2xs text-on-hero"
        >
          <Shirt className="size-3" aria-hidden />
          {t("home.character.workshop")}
        </button>
      </div>
    </aside>
  );
}

/**
 * 雨滴的位置、快慢（固定的伪随机，不每次渲染都变）。
 * 延迟用负数：一出现就是下到一半的样子；游戏中循环停住时，停下的那一帧也看得见。
 */
const RAIN = Array.from({ length: 16 }, (_, i) => ({
  left: (i * 37 + 11) % 100,
  delay: -((i * 173) % 900),
  dur: 700 + ((i * 89) % 320),
}));

const ZZZ_SIZE = ["text-2xs", "text-xs", "text-sm"];

/** 人物身边的小精灵：雨、打盹的 Zzz、下载时举着的牌子（2D、3D 共用） */
function StageSprites({ scene }: { scene: CharacterScene }) {
  return (
    <div aria-hidden className="pointer-events-none absolute inset-0">
      {scene.particles === "rain" && (
        <div className="absolute -inset-x-3 -top-3 bottom-2 overflow-hidden">
          {RAIN.map((drop) => (
            <span
              key={drop.left}
              className="lumi-rain-drop absolute top-0 block h-2.5 w-px rounded-pill opacity-0"
              style={
                {
                  left: `${drop.left}%`,
                  background: "var(--sprite-rain)",
                  "--rain-delay": `${drop.delay}ms`,
                  "--rain-dur": `${drop.dur}ms`,
                } as React.CSSProperties
              }
            />
          ))}
        </div>
      )}
      {scene.particles === "zzz" && (
        <div className="absolute top-3 right-5 font-bold text-on-hero-muted">
          {/* 负延迟：游戏中循环停住时三个 z 停在不同的位置，都看得见 */}
          {[-300, -650, -1000].map((delay, i) => (
            <span
              key={delay}
              className={`lumi-zzz absolute block ${ZZZ_SIZE[i]}`}
              style={
                {
                  left: `${i * 5}px`,
                  top: `${-i * 6}px`,
                  "--zzz-delay": `${delay}ms`,
                } as React.CSSProperties
              }
            >
              z
            </span>
          ))}
        </div>
      )}
      {scene.pose === "sign" && (
        <div
          className="lumi-sign-bob absolute top-0 right-1 grid size-6 place-items-center rounded-badge"
          style={{ background: "var(--sprite-paper)", color: "var(--sprite-ink)" }}
        >
          <ArrowDown className="lumi-stroke-wide size-4" data-icon-still />
        </div>
      )}
    </div>
  );
}
