// 图标动作表：
// - 每个图标按「部件」写三种动作：入场（鼠标划进来播一次，有力、带过冲）、停留（入场后一直循环，
//   幅度小）、点击（和入场不同种、更有力，点了不能像又悬停了一次）。
// - 每个动作都从静止姿态开始、回到静止姿态结束，用 composite: add 叠加：入场、循环、点击、
//   快速重复可以同时播，随时开始随时停都不跳。离开时导演让还在播的加速播完（不打断），
//   所以鼠标快速扫过一排图标，每个都会完整地动一下。
// - 只跳、浮、压扁、生长、旋转；一个动作可以「出去再回来」一次，但不左右来回摇摆。
// - 转圈的部件转到「看起来和静止一样」的角度为止（齿轮 360°、四角星 90° 的倍数、八条光芒 45°）。

export interface IconClip {
  keyframes: Keyframe[];
  duration: number;
  delay?: number;
  /** 默认 add（叠加）；不能相加的属性（透明度、虚线）用 replace，只用在入场、点击 */
  composite?: CompositeOperation;
}

export interface PartMotion {
  /** 鼠标划进来时播一次 */
  enter?: IconClip;
  /** 停留期间循环（带 delay：入场快结束时才接上） */
  idle?: IconClip;
  /** 每次点击（含键盘回车）播一次 */
  activate?: IconClip;
}

export interface IconMotion {
  /** 部件选择器（在图标的 svg 里找）→ 动作；`:scope` 指整个图标 */
  parts: Record<string, PartMotion>;
  /** 部件的转动 / 缩放中心（相对部件自己的外框，如 "50% 100%" 是底边中点）；不写时绕中心 */
  origins?: Record<string, string>;
}

/** `none`：保留组件自己的悬停样子（标题栏前进后退、窗口三键） */
export type IconMotionEntry = IconMotion | "none";

/** `[位置, 值, 从这里开始的这一段用的缓动]` */
type Stop = readonly [offset: number, value: string, easing?: string];

/** 一个属性的关键帧；每段默认用 `easing` */
export function frames(property: string, stops: readonly Stop[], easing = "ease-out"): Keyframe[] {
  return stops.map(([offset, value, segment]) => ({
    offset,
    [property]: value,
    easing: segment ?? easing,
  }));
}

/** 循环用：从静止到峰值再回到静止，两头都是静止 */
export function bob(make: (amount: number) => string, peak: number, rest = 0): Keyframe[] {
  return frames(
    "transform",
    [
      [0, make(rest)],
      [0.5, make(peak)],
      [1, make(rest)],
    ],
    "ease-in-out",
  );
}

const ty = (y: number) => `translateY(${y}px)`;
const sc = (s: number) => `scale(${s})`;
const rot = (deg: number) => `rotate(${deg}deg)`;

// ── 常用动作（给 lucide 图标整体用，也给自绘图标的部件用）──

/** 起跳：先拉长起跳，落地压扁，再回弹两下 */
function jump(height: number): Keyframe[] {
  return frames("transform", [
    [0, "translateY(0px) scale(1, 1)"],
    [0.16, `translateY(${-height * 0.8}px) scale(0.92, 1.1)`],
    [0.32, `translateY(${-height}px) scale(1, 1)`, "ease-in"],
    [0.5, "translateY(0px) scale(1.14, 0.84)"],
    [0.66, "translateY(0px) scale(0.95, 1.06)"],
    [0.82, "translateY(0px) scale(1.02, 0.98)"],
    [1, "translateY(0px) scale(1, 1)"],
  ]);
}

/** 盖章：先压扁，再弹高，回弹落定（点击用，比起跳更重） */
function stamp(): Keyframe[] {
  return frames("transform", [
    [0, "translateY(0px) scale(1, 1)"],
    [0.12, "translateY(0px) scale(1.22, 0.7)"],
    [0.34, "translateY(-2px) scale(0.9, 1.14)"],
    [0.54, "translateY(0px) scale(1.07, 0.93)"],
    [0.74, "translateY(0px) scale(0.98, 1.02)"],
    [1, "translateY(0px) scale(1, 1)"],
  ]);
}

/** 抛起再落下（带一次小回弹） */
function toss(height: number): Keyframe[] {
  return frames("transform", [
    [0, ty(0)],
    [0.12, ty(0.6)],
    [0.36, ty(-height), "ease-in"],
    [0.58, ty(0.6)],
    [0.76, ty(-0.5)],
    [1, ty(0)],
  ]);
}

/** 转到 `turn` 度：一开始就快，最后一段长长地减速，带一次过冲落定 */
function spin(turn: number): Keyframe[] {
  const sign = Math.sign(turn) || 1;
  return frames("transform", [
    [0, rot(0), "cubic-bezier(0.2, 0.8, 0.3, 1)"],
    [0.55, rot(turn + sign * 14)],
    [0.78, rot(turn - sign * 4), "ease-in-out"],
    [1, rot(turn)],
  ]);
}

/** 匀速转 `turn` 度一圈（循环用，每圈的终点看起来和起点一样） */
function turnLoop(turn: number): Keyframe[] {
  return frames(
    "transform",
    [
      [0, rot(0)],
      [1, rot(turn)],
    ],
    "linear",
  );
}

/** 弹一下：放大、回缩、落定 */
function pop(peak: number): Keyframe[] {
  return frames("transform", [
    [0, sc(1)],
    [0.18, sc(peak)],
    [0.44, sc(1 - (peak - 1) * 0.45)],
    [0.7, sc(1 + (peak - 1) * 0.2)],
    [1, sc(1)],
  ]);
}

/** 先捏小再迸开（点击用） */
function burst(peak: number, twist = 0): Keyframe[] {
  return frames("transform", [
    [0, `scale(1) ${rot(0)}`],
    [0.16, `scale(0.66) ${rot(0)}`],
    [0.44, `scale(${peak}) ${rot(twist)}`],
    [0.68, `scale(0.96) ${rot(twist)}`],
    [1, `scale(1) ${rot(twist)}`],
  ]);
}

/** 往一个方向出去再回来（一次，带过冲） */
function dart(x: number, y: number): Keyframe[] {
  return frames("transform", [
    [0, "translate(0px, 0px)"],
    [0.3, `translate(${x}px, ${y}px)`, "ease-in-out"],
    [0.62, `translate(${-x * 0.18}px, ${-y * 0.18}px)`],
    [1, "translate(0px, 0px)"],
  ]);
}

/** 歪一下再回正（一次，不来回摇） */
function tip(deg: number): Keyframe[] {
  return frames("transform", [
    [0, rot(0), "cubic-bezier(0.2, 0.8, 0.35, 1)"],
    [0.3, rot(deg)],
    [0.62, rot(-deg * 0.12), "ease-in-out"],
    [1, rot(0)],
  ]);
}

const clip = (keyframes: Keyframe[], duration: number, delay?: number): IconClip =>
  delay === undefined ? { keyframes, duration } : { keyframes, duration, delay };

/** 带透明度的动作不能叠加，用 replace */
const replaceClip = (keyframes: Keyframe[], duration: number, delay?: number): IconClip => ({
  ...clip(keyframes, duration, delay),
  composite: "replace",
});

/**
 * 平时看不见的一小团（烟、喷出的气）：冒出来、往上飘、变大、散掉。
 * 首尾都是静止姿态、透明度 0（最后一下跳回原位时已经看不见了）。
 */
function wisp(rise: number, grow: number, peak = 0.85): Keyframe[] {
  return [
    { offset: 0, opacity: 0, transform: "translateY(0px) scale(1)", easing: "ease-out" },
    {
      offset: 0.22,
      opacity: peak,
      transform: `translateY(${-rise * 0.25}px) scale(${1 + (grow - 1) * 0.3})`,
      easing: "ease-out",
    },
    { offset: 0.98, opacity: 0, transform: `translateY(${-rise}px) scale(${grow})` },
    { offset: 1, opacity: 0, transform: "translateY(0px) scale(1)" },
  ];
}

/** 气泡往上浮、边浮边淡，散掉以后从原处淡回来 */
function rise(height: number): Keyframe[] {
  return [
    { offset: 0, opacity: 1, transform: "translateY(0px)", easing: "ease-in" },
    { offset: 0.55, opacity: 0, transform: `translateY(${-height}px)` },
    { offset: 0.56, opacity: 0, transform: "translateY(0px)", easing: "ease-out" },
    { offset: 1, opacity: 1, transform: "translateY(0px)" },
  ];
}

/** 翻一页要多久（入场翻一页，停留时一页接一页） */
const PAGE_MS = 900;

/**
 * 翻一页：这一页平时看不见（和右边书页叠在一起），浮出来、绕书脊从右翻到左、和左边书页叠上以后淡掉，
 * 看不见的时候跳回右边。首尾都是静止姿态、透明度 0，一页接一页循环也不跳。
 */
function pageFlip(turn: number): Keyframe[] {
  return [
    { offset: 0, opacity: 0, transform: rot(0) },
    { offset: 0.06, opacity: 1, transform: rot(0), easing: "cubic-bezier(0.45, 0, 0.25, 1)" },
    { offset: 0.62, opacity: 1, transform: rot(turn) },
    { offset: 0.72, opacity: 0, transform: rot(turn) },
    { offset: 0.98, opacity: 0, transform: rot(turn) },
    { offset: 1, opacity: 0, transform: rot(0) },
  ];
}

/** 接住东西：先不动，接住那一下压扁，再回弹 */
function land(): Keyframe[] {
  return frames("transform", [
    [0, "scale(1, 1)"],
    [0.32, "scale(1, 1)"],
    [0.46, "scale(1.08, 0.86)"],
    [0.68, "scale(0.98, 1.04)"],
    [1, "scale(1, 1)"],
  ]);
}

/** 箱盖绕铰链掀开、停一下、落回去（落下时轻轻一磕） */
function lidOpen(deg: number): Keyframe[] {
  return frames("transform", [
    [0, rot(0), "cubic-bezier(0.2, 0.8, 0.35, 1)"],
    [0.28, rot(deg)],
    [0.5, rot(deg), "ease-in"],
    [0.7, rot(-deg * 0.08)],
    [0.84, rot(deg * 0.03)],
    [1, rot(0)],
  ]);
}

/** 原地转一圈展示：水平压扁翻到背面，再翻回正面 */
function turnaround(): Keyframe[] {
  return frames("transform", [
    [0, "scaleX(1)", "ease-in"],
    [0.25, "scaleX(0)", "ease-out"],
    [0.5, "scaleX(-1)", "ease-in"],
    [0.75, "scaleX(0)", "ease-out"],
    [1, "scaleX(1)"],
  ]);
}

/** 太阳沉下去再升起来（带一点过冲） */
function sunrise(): Keyframe[] {
  return frames("transform", [
    [0, ty(0), "ease-in"],
    [0.25, ty(2)],
    [0.6, ty(-1.2), "ease-in-out"],
    [0.8, ty(0.3)],
    [1, ty(0)],
  ]);
}

/** 字从左往右写出来：先缩到左端，再伸展开 */
function writeOut(): Keyframe[] {
  return frames("transform", [
    [0, "scaleX(1)", "ease-in"],
    [0.18, "scaleX(0.15)", "ease-out"],
    [0.7, "scaleX(1.04)"],
    [1, "scaleX(1)"],
  ]);
}

/** 书页扫过中间时微光被带起来：往左上飘、往右打个旋、再落回原处 */
function drift(): Keyframe[] {
  return frames("transform", [
    [0, "translate(0px, 0px)"],
    [0.28, "translate(0px, 0px)", "ease-out"],
    [0.46, "translate(-1.2px, -2.6px)", "ease-in-out"],
    [0.62, "translate(1.2px, -2px)", "ease-in-out"],
    [0.8, "translate(-0.4px, -0.6px)", "ease-in"],
    [1, "translate(0px, 0px)"],
  ]);
}

// ── lucide 图标：只动整个图标（:scope），按「性格」分几类 ──

const whole = (motion: PartMotion): IconMotion => ({ parts: { ":scope": motion } });

/** 跳的：文件夹、盒子、服务器这类「物件」 */
const hopper = (height = 2.5): IconMotion =>
  whole({
    enter: clip(jump(height), 620),
    idle: clip(
      bob((y) => ty(y), -1.2),
      1200,
      560,
    ),
    activate: clip(stamp(), 560),
  });

/** 转的：刷新、关闭、加号这类对称图形 */
const spinner = (turn: number, idleMs = 0): IconMotion =>
  whole({
    enter: clip(spin(turn), 760),
    ...(idleMs > 0 ? { idle: clip(turnLoop(turn), idleMs, 760) } : {}),
    activate: clip(burst(1.2, turn > 0 ? 90 : -90), 560),
  });

/** 歪的：笔、钥匙、链接这类「工具」 */
const tipper = (deg: number): IconMotion =>
  whole({
    enter: clip(tip(deg), 560),
    idle: clip(
      bob((d) => rot(d), deg * 0.35),
      1400,
      520,
    ),
    activate: clip(burst(1.18), 520),
  });

/** 往前冲的：箭头、外链、复制 */
const darter = (x: number, y: number): IconMotion =>
  whole({
    enter: clip(dart(x, y), 520),
    idle: clip(
      bob((a) => `translate(${x * a}px, ${y * a}px)`, 0.5),
      1000,
      480,
    ),
    activate: clip(dart(x * 1.8, y * 1.8), 460),
  });

/** 跳动的：心、对勾、更多 */
const pulser = (peak: number): IconMotion =>
  whole({
    enter: clip(pop(peak), 520),
    idle: clip(
      bob((s) => sc(s), 1 + (peak - 1) * 0.5, 1),
      1000,
      480,
    ),
    activate: clip(burst(peak + 0.08), 520),
  });

/** 没登记的图标：只有导演给所有图标的「悬停弹一下、按下压扁、点击涟漪」 */
export const DEFAULT_MOTION: IconMotion = { parts: {} };

// ── 自绘图标（LumiIcon）：按部件写，每个一套拟物小戏 ──

const LUMI_MOTIONS: Record<string, IconMotion> = {
  // 发现：四角星一下子转起来、长长地减速停正；旁边的小星一闪。停留时大星慢慢转、小星忽明忽暗；点击先捏小再弹开。
  discover: {
    parts: {
      ".lumi-part-star": {
        enter: clip(spin(180), 900),
        idle: clip(
          frames(
            "transform",
            [
              [0, rot(0)],
              [0.7, rot(90)],
              [1, rot(90)],
            ],
            "ease-in-out",
          ),
          2000,
          900,
        ),
        activate: clip(burst(1.2, 90), 640),
      },
      ".lumi-part-companion": {
        enter: clip(burst(1.9, 90), 620, 140),
        idle: clip(
          bob((s) => sc(s), 1.6, 1),
          1300,
          1000,
        ),
        activate: clip(burst(2.2, 90), 600, 80),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.6), 520, 120),
        activate: clip(burst(1.8), 560),
      },
    },
  },
  // 新建：加号转四分之一圈；停留时呼吸；点击先捏小再迸开。
  add: {
    parts: {
      ".lumi-part-cross": {
        enter: clip(spin(90), 700),
        idle: clip(
          bob((s) => sc(s), 1.12, 1),
          1100,
          620,
        ),
        activate: clip(burst(1.2, 90), 600),
      },
    },
  },
  // 开始游戏：三角往前一顶；停留时轻轻往前送；点击是一记重击。
  play: {
    origins: { ".lumi-part-primary": "30% 50%" },
    parts: {
      ".lumi-part-primary": {
        enter: clip(
          frames("transform", [
            [0, "translateX(0px) scale(1, 1)"],
            [0.2, "translateX(-0.6px) scale(0.92, 1.06)"],
            [0.46, "translateX(1.6px) scale(1.08, 0.96)"],
            [0.72, "translateX(-0.3px) scale(0.99, 1.01)"],
            [1, "translateX(0px) scale(1, 1)"],
          ]),
          560,
        ),
        idle: clip(
          bob((x) => `translateX(${x}px)`, 0.9),
          900,
          520,
        ),
        activate: clip(
          frames("transform", [
            [0, "translateX(0px) scale(1)"],
            [0.14, "translateX(-1px) scale(0.8)"],
            [0.4, "translateX(2.4px) scale(1.12)"],
            [0.66, "translateX(-0.4px) scale(0.98)"],
            [1, "translateX(0px) scale(1)"],
          ]),
          540,
        ),
      },
    },
  },
  // 搜索：放大镜歪头凑近、镜片高光扫过；停留时镜片微微呼吸；点击是「看清了」的一记放大。
  search: {
    origins: { ".lumi-part-lens": "40% 40%" },
    parts: {
      ".lumi-part-lens": {
        enter: clip(
          frames("transform", [
            [0, `${rot(0)} scale(1)`, "cubic-bezier(0.2, 0.8, 0.35, 1)"],
            [0.3, `${rot(-16)} scale(1.12)`],
            [0.62, `${rot(2)} scale(0.98)`, "ease-in-out"],
            [1, `${rot(0)} scale(1)`],
          ]),
          600,
        ),
        idle: clip(
          bob((s) => sc(s), 1.06, 1),
          1400,
          560,
        ),
        activate: clip(pop(1.24), 520),
      },
      ".lumi-part-glint": {
        enter: clip(dart(0.8, -0.8), 520, 120),
        idle: clip(
          bob((s) => sc(s), 1.4, 1),
          1400,
          800,
        ),
      },
    },
  },
  // 太阳：光芒转 45° 并放大一圈、太阳核一缩一胀；停留时光芒慢慢转；点击是一次爆闪。
  sun: {
    parts: {
      ".lumi-part-rays": {
        enter: clip(
          frames("transform", [
            [0, `${rot(0)} scale(1)`, "cubic-bezier(0.2, 0.8, 0.3, 1)"],
            [0.5, `${rot(52)} scale(1.16)`],
            [0.78, `${rot(43)} scale(0.98)`, "ease-in-out"],
            [1, `${rot(45)} scale(1)`],
          ]),
          760,
        ),
        idle: clip(
          frames(
            "transform",
            [
              [0, rot(0)],
              [0.7, rot(45)],
              [1, rot(45)],
            ],
            "ease-in-out",
          ),
          2400,
          760,
        ),
        activate: clip(burst(1.3, 45), 600),
      },
      ".lumi-part-core": {
        enter: clip(
          frames("transform", [
            [0, sc(1)],
            [0.2, sc(0.82)],
            [0.5, sc(1.14)],
            [1, sc(1)],
          ]),
          620,
        ),
        idle: clip(
          bob((s) => sc(s), 1.1, 1),
          1200,
          760,
        ),
        activate: clip(pop(1.4), 560),
      },
    },
  },
  // 月亮：弯月往后仰一下再回来、小星一闪；停留时弯月轻轻浮、小星忽明忽暗；点击是翻个跟头。
  moon: {
    parts: {
      ".lumi-part-crescent": {
        enter: clip(tip(-22), 700),
        idle: clip(
          bob((y) => ty(y), -0.8),
          1600,
          640,
        ),
        activate: clip(spin(-360), 760),
      },
      ".lumi-part-companion": {
        enter: clip(burst(1.9, 90), 600, 150),
        idle: clip(
          bob((s) => sc(s), 1.5, 1),
          1100,
          900,
        ),
        activate: clip(burst(2.2, 90), 600, 120),
      },
    },
  },
  // 调色盘：调色板歪一下，三点颜料一起弹起；停留时颜料轻轻鼓起；点击颜料一齐蹦高。
  palette: {
    parts: {
      ".lumi-part-board": {
        enter: clip(tip(-16), 640),
        idle: clip(
          bob((d) => rot(d), -5),
          1400,
          600,
        ),
        activate: clip(burst(1.16), 560),
      },
      ".lumi-part-paints": {
        enter: clip(pop(1.5), 480, 80),
        idle: clip(
          bob((s) => sc(s), 1.12, 1),
          1200,
          700,
        ),
        activate: clip(toss(2.5), 500),
      },
    },
  },
  // 咖啡：三缕热气错开着往上冒（杯子跟着整体弹一下）；停留时热气一直冒；点击热气一下子蹿高。
  coffee: {
    origins: {
      ".lumi-part-steam-1": "50% 100%",
      ".lumi-part-steam-2": "50% 100%",
      ".lumi-part-steam-3": "50% 100%",
    },
    parts: {
      ".lumi-part-steam-1": {
        enter: clip(toss(1.8), 560, 60),
        idle: clip(
          bob((y) => `translateY(${y}px) scaleY(${1 - y * 0.08})`, -1.4),
          1200,
          560,
        ),
        activate: clip(toss(3), 520, 60),
      },
      ".lumi-part-steam-2": {
        enter: clip(toss(1.8), 560, 140),
        idle: clip(
          bob((y) => `translateY(${y}px) scaleY(${1 - y * 0.08})`, -1.4),
          1200,
          760,
        ),
        activate: clip(toss(3), 520, 120),
      },
      ".lumi-part-steam-3": {
        enter: clip(toss(1.8), 560, 220),
        idle: clip(
          bob((y) => `translateY(${y}px) scaleY(${1 - y * 0.08})`, -1.4),
          1200,
          960,
        ),
        activate: clip(toss(3), 520, 180),
      },
    },
  },

  // ── 主导航与场景图标动效预设 ──

  // 首页：屋顶连烟囱掀起再落回，窗灯一亮，烟囱冒一团烟；停留时屋顶轻轻浮、一会儿冒一团烟；点击屋顶掀得更高、烟一下子蹿上去。
  home: {
    origins: { ".lumi-part-roof": "50% 100%" },
    parts: {
      ".lumi-part-roof": {
        enter: clip(toss(2.2), 700),
        idle: clip(
          bob((y) => ty(y), -0.7),
          1200,
          720,
        ),
        activate: clip(toss(3.6), 620),
      },
      ".lumi-part-smoke": {
        enter: replaceClip(wisp(4, 1.7), 900, 240),
        idle: replaceClip(wisp(4, 1.6, 0.6), 1800, 1100),
        activate: replaceClip(wisp(6, 2.1), 720, 80),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.7), 560, 160),
        idle: clip(
          bob((s) => sc(s), 1.3, 1),
          1100,
          760,
        ),
        activate: clip(burst(2), 560),
      },
    },
  },
  // 实例库（平摊着的翻开的书）：鼠标一移上来就一页一页地翻（入场翻第一页，停留接着一直翻），右页掀起来、
  // 翻到正中间时托起上方的微光：往上飘、打个旋、再落回原处；移开时翻完这一页就停。点击快速翻一页，微光迸开。
  library: {
    origins: { ".lumi-part-page": "0% 100%" },
    parts: {
      ".lumi-part-page": {
        enter: replaceClip(pageFlip(-126), PAGE_MS),
        idle: replaceClip(pageFlip(-126), PAGE_MS, PAGE_MS),
        activate: replaceClip(pageFlip(-126), 520),
      },
      ".lumi-icon-dot": {
        enter: clip(drift(), PAGE_MS),
        idle: clip(drift(), PAGE_MS, PAGE_MS),
        activate: clip(burst(1.9), 560),
      },
    },
  },
  // 实验室：小气泡从瓶里浮上去、出了瓶口散掉，大气泡（微光）一亮；停留时气泡一上一下；点击瓶口喷出一团气、气泡蹦一下。
  lab: {
    parts: {
      ".lumi-part-bubble": {
        enter: replaceClip(rise(7.5), 900),
        idle: clip(
          bob((y) => ty(y), -1.2),
          1000,
          900,
        ),
        activate: replaceClip(rise(7.5), 560),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.6), 560, 120),
        idle: clip(
          bob((s) => sc(s), 1.25, 1),
          1300,
          820,
        ),
        activate: clip(toss(2.5), 520, 60),
      },
      ".lumi-part-puff": {
        enter: replaceClip(wisp(2.5, 1.5, 0.55), 640, 420),
        activate: replaceClip(wisp(3.5, 2.2), 700),
      },
    },
  },
  // 设置（6 齿圆顶齿轮）：转一整圈、过一点再卡回到位，停留时慢慢转（每圈 60°，和静止时一样），中间的轴一鼓；点击再转两齿。
  settings: {
    parts: {
      ".lumi-part-gear": {
        enter: clip(spin(360), 900),
        idle: clip(turnLoop(60), 1600, 900),
        activate: clip(spin(120), 640),
      },
      ".lumi-part-hub": {
        enter: clip(pop(1.3), 480, 520),
        activate: clip(burst(1.4), 520),
      },
    },
  },
  // 下载：箭头往下落进箱子，箱子接住时压扁一下，箱底的微光一亮；停留时箭头一下一下往下点；点击落得更深。
  download: {
    origins: { ".lumi-part-box": "50% 100%" },
    parts: {
      ".lumi-part-arrow": {
        enter: clip(dart(0, 2.5), 560),
        idle: clip(
          bob((y) => ty(y), 1),
          1000,
          560,
        ),
        activate: clip(dart(0, 3.5), 480),
      },
      ".lumi-part-box": {
        enter: clip(land(), 600),
        activate: clip(land(), 520, 60),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.6), 480, 220),
        activate: clip(burst(1.8), 520, 120),
      },
    },
  },
  // 皮肤（胸甲）：胸甲跳一下，胸口的宝石（微光）一亮；停留时轻轻浮；点击在原地转一圈展示（水平翻过去再翻回来）。
  skin: {
    origins: { ".lumi-part-armor": "50% 100%" },
    parts: {
      ".lumi-part-armor": {
        enter: clip(jump(2.5), 640),
        idle: clip(
          bob((y) => ty(y), -0.6),
          1200,
          640,
        ),
        activate: clip(turnaround(), 720),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.7), 520, 220),
        idle: clip(
          bob((s) => sc(s), 1.25, 1),
          1200,
          900,
        ),
        activate: clip(pop(1.7), 520, 200),
      },
    },
  },
  // 截图：画框一鼓，山丘从地里长出来，太阳（微光）沉下去再升起来；停留时太阳呼吸；点击像闪光灯一样一鼓、太阳迸开。
  screenshot: {
    origins: { ".lumi-part-hills": "50% 100%" },
    parts: {
      ".lumi-part-frame": {
        enter: clip(pop(1.06), 520),
        activate: clip(burst(1.1), 520),
      },
      ".lumi-part-hills": {
        enter: clip(
          frames("transform", [
            [0, "scaleY(1)"],
            [0.2, "scaleY(0.6)", "ease-in"],
            [0.55, "scaleY(1.12)"],
            [0.8, "scaleY(0.97)"],
            [1, "scaleY(1)"],
          ]),
          680,
          60,
        ),
      },
      ".lumi-icon-dot": {
        enter: clip(sunrise(), 760, 160),
        idle: clip(
          bob((s) => sc(s), 1.3, 1),
          1200,
          960,
        ),
        activate: clip(burst(2), 560),
      },
    },
  },
  // 日志（卷轴）：上下两根卷轴往外一拉（像把卷轴展开），记录前的圆点（微光）一亮；停留时圆点呼吸；点击拉得更开。
  log: {
    parts: {
      ".lumi-part-roll-top": {
        enter: clip(dart(0, -1.5), 560),
        activate: clip(dart(0, -2.5), 480),
      },
      ".lumi-part-roll-bottom": {
        enter: clip(dart(0, 1.5), 560),
        activate: clip(dart(0, 2.5), 480),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.7), 520, 220),
        idle: clip(
          bob((s) => sc(s), 1.3, 1),
          1200,
          900,
        ),
        activate: clip(burst(1.8), 520, 80),
      },
    },
  },
  // 笔记：羽毛笔绕笔尖歪一下，纸上两行字从左往右「写」出来，笔尖的墨点（微光）一亮；停留时笔轻轻摆；点击笔往上一提再点下。
  notes: {
    origins: {
      ".lumi-part-quill": "0% 100%",
      ".lumi-part-lines": "0% 50%",
    },
    parts: {
      ".lumi-part-quill": {
        enter: clip(tip(-10), 600),
        idle: clip(
          bob((d) => rot(d), -4),
          1300,
          600,
        ),
        activate: clip(dart(1.2, -1.2), 460),
      },
      ".lumi-part-lines": {
        enter: clip(writeOut(), 700, 120),
        activate: clip(writeOut(), 560),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.7), 520, 320),
        activate: clip(burst(1.8), 520, 100),
      },
    },
  },
  // 世界（浮空小岛）：小岛往上一浮再落回原处，太阳（微光）沉下去再升起来；停留时小岛慢慢上下浮、太阳呼吸；点击小岛一颠、太阳迸开。
  world: {
    origins: { ".lumi-part-island": "50% 100%" },
    parts: {
      ".lumi-part-island": {
        enter: clip(toss(1.8), 700),
        idle: clip(
          bob((y) => ty(y), -0.8),
          1400,
          700,
        ),
        activate: clip(stamp(), 600),
      },
      ".lumi-icon-dot": {
        enter: clip(sunrise(), 760, 160),
        idle: clip(
          bob((s) => sc(s), 1.3, 1),
          1200,
          960,
        ),
        activate: clip(burst(2), 560),
      },
    },
  },
  // ── 设置栏目 ──
  // 游戏（剑）：绕剑柄末端往上扬一下再落回；点击挥一剑，剑尖迸出一颗火星（平时看不见）。
  game: {
    origins: { ".lumi-part-sword": "0% 100%" },
    parts: {
      ".lumi-part-sword": {
        enter: clip(tip(-18), 600),
        idle: clip(
          bob((d) => rot(d), -5),
          1300,
          600,
        ),
        activate: clip(
          frames("transform", [
            [0, rot(0), "ease-in"],
            [0.25, rot(-24), "ease-in"],
            [0.45, rot(6), "ease-out"],
            [0.7, rot(-2)],
            [1, rot(0)],
          ]),
          520,
        ),
      },
      ".lumi-part-spark": {
        enter: replaceClip(wisp(2, 1.4, 0.6), 560, 300),
        activate: replaceClip(wisp(3, 1.7), 520, 120),
      },
    },
  },
  // 实例同步：两道箭头一起转半圈（转完和静止一样），中间的微光一亮；停留时慢慢转；点击转一整圈。
  sync: {
    parts: {
      ".lumi-part-arrows": {
        enter: clip(spin(180), 760),
        idle: clip(turnLoop(180), 2400, 760),
        activate: clip(spin(360), 700),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.6), 520, 200),
        idle: clip(
          bob((s) => sc(s), 1.3, 1),
          1200,
          900,
        ),
        activate: clip(burst(1.8), 520),
      },
    },
  },
  // 存储与备份（箱子）：箱盖绕左边铰链掀开再合上，锁扣的微光一亮；停留时锁扣呼吸；点击掀得更开。
  storage: {
    origins: { ".lumi-part-lid": "0% 100%" },
    parts: {
      ".lumi-part-lid": {
        enter: clip(lidOpen(-22), 820),
        activate: clip(lidOpen(-34), 700),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.6), 520, 260),
        idle: clip(
          bob((s) => sc(s), 1.3, 1),
          1200,
          900,
        ),
        activate: clip(burst(1.8), 520, 100),
      },
    },
  },
  // 关于（告示牌）：牌子跳一下落地，牌上的微光一亮；停留时轻轻浮；点击盖章。
  about: {
    origins: { ".lumi-part-sign": "50% 100%" },
    parts: {
      ".lumi-part-sign": {
        enter: clip(jump(2), 620),
        idle: clip(
          bob((y) => ty(y), -0.6),
          1200,
          620,
        ),
        activate: clip(stamp(), 560),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.7), 520, 200),
        idle: clip(
          bob((s) => sc(s), 1.3, 1),
          1200,
          900,
        ),
        activate: clip(burst(1.9), 520),
      },
    },
  },
  // 通用（命名牌）：绕绳孔歪一下回正，绳孔的微光一亮；停留时轻轻摆一点；点击一鼓。
  general: {
    origins: { ".lumi-part-tag": "28% 50%" },
    parts: {
      ".lumi-part-tag": {
        enter: clip(tip(-12), 600),
        idle: clip(
          bob((d) => rot(d), -4),
          1400,
          600,
        ),
        activate: clip(burst(1.12), 520),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.7), 520, 160),
        activate: clip(burst(1.8), 520),
      },
    },
  },
  // 联机（信标）：光核先弹亮，两道信号波由内向外依次上涌；停留时错开呼吸；点击光核迸开、双波轻抛回位。
  link: {
    origins: {
      ".lumi-part-wave-1": "50% 100%",
      ".lumi-part-wave-2": "50% 100%",
    },
    parts: {
      ".lumi-part-wave-1": {
        enter: clip(dart(0, -1.2), 620, 60),
        idle: clip(
          bob((y) => ty(y), -0.9),
          1200,
          680,
        ),
        activate: clip(toss(2.2), 540),
      },
      ".lumi-part-wave-2": {
        enter: clip(dart(0, -1.6), 660, 140),
        idle: clip(
          bob((y) => ty(y), -1.1),
          1200,
          820,
        ),
        activate: clip(toss(3), 580, 60),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.65), 520, 100),
        idle: clip(
          bob((s) => sc(s), 1.28, 1),
          1200,
          760,
        ),
        activate: clip(burst(1.9), 520),
      },
    },
  },
  // 语言与翻译：双语卡片一弹、右上角微光闪烁；停留时微光呼吸；点击整体落定并伴微光迸亮。
  translate: {
    parts: {
      ".lumi-part-glyph": {
        enter: clip(pop(1.06), 540),
        activate: clip(stamp(), 560),
      },
      ".lumi-icon-dot": {
        enter: clip(pop(1.65), 520, 100),
        idle: clip(
          bob((s) => sc(s), 1.28, 1),
          1200,
          760,
        ),
        activate: clip(burst(1.9), 520),
      },
    },
  },
};

/** 登记了动作的自绘图标（单测核对它和 components/art/LumiIcon.tsx 的 LUMI_ICON_NAMES 一一对应） */
export const LUMI_MOTION_NAMES = Object.keys(LUMI_MOTIONS);

/** lucide 图标（类名 lucide-<名字>）按「性格」归类 */
const LUCIDE_MOTIONS: Record<string, IconMotionEntry> = {
  x: spinner(90),
  plus: spinner(90),
  "refresh-cw": spinner(360, 1600),
  "rotate-ccw": spinner(-360),
  "undo-2": tipper(-18),
  "chevron-right": darter(1.8, 0),
  "chevron-left": darter(-1.8, 0),
  "chevron-down": darter(0, 1.8),
  "chevron-up": darter(0, -1.8),
  "arrow-right": darter(2.2, 0),
  "arrow-up": darter(0, -2.2),
  "external-link": darter(1.4, -1.4),
  copy: darter(1.2, -1.2),
  "log-in": darter(2, 0),
  "file-down": darter(0, 2),
  upload: darter(0, -2),
  "trash-2": hopper(2.2),
  folder: hopper(2),
  "folder-open": hopper(2),
  "folder-plus": hopper(2),
  "folder-minus": hopper(2),
  lock: hopper(1.8),
  "lock-keyhole": hopper(1.8),
  "lock-open": hopper(1.8),
  unlock: hopper(1.8),
  pin: hopper(2.4),
  server: hopper(1.6),
  "hard-drive": hopper(1.6),
  shirt: hopper(2.4),
  layers: hopper(2),
  boxes: hopper(2),
  box: hopper(2),
  package: hopper(2),
  archive: hopper(2),
  "user-round": hopper(1.8),
  "list-todo": hopper(1.6),
  "bar-chart-3": hopper(1.8),
  "chart-column": hopper(1.8),
  newspaper: hopper(1.6),
  "scroll-text": hopper(1.6),
  "wand-2": tipper(-18),
  "notebook-pen": tipper(-12),
  pencil: tipper(-16),
  palette: tipper(-16),
  globe: tipper(-16),
  languages: tipper(-12),
  "gamepad-2": tipper(-12),
  images: tipper(-10),
  image: tipper(-10),
  "link-2": tipper(-20),
  unlink: tipper(-20),
  "sliders-horizontal": tipper(-10),
  heart: pulser(1.28),
  check: pulser(1.24),
  "circle-check": pulser(1.22),
  "circle-check-big": pulser(1.22),
  sparkles: pulser(1.24),
  wifi: pulser(1.16),
  "more-horizontal": pulser(1.2),
  "more-vertical": pulser(1.2),
};

/**
 * 从图标的类名认出它是谁：自绘图标看 `lumi-kinetic-<名字>`，lucide 看 `lucide-<名字>`。
 * 标题栏前进后退（lumi-icon-back / forward）、窗口三键（lumi-icon-min / close / max）用自己的 CSS，返回 none。
 */
export function motionFor(classList: Iterable<string>): IconMotionEntry {
  let lumi: string | null = null;
  let lucide: string | null = null;
  for (const cls of classList) {
    if (cls.startsWith("lumi-kinetic-")) lumi = cls.slice("lumi-kinetic-".length);
    else if (cls.startsWith("lucide-")) lucide = cls.slice("lucide-".length);
    else if (
      cls === "lumi-icon-back" ||
      cls === "lumi-icon-forward" ||
      cls === "lumi-icon-min" ||
      cls === "lumi-icon-close" ||
      cls === "lumi-icon-max"
    ) {
      return "none";
    }
  }
  if (lumi && LUMI_MOTIONS[lumi]) return LUMI_MOTIONS[lumi] ?? DEFAULT_MOTION;
  if (lucide && LUCIDE_MOTIONS[lucide]) return LUCIDE_MOTIONS[lucide] ?? DEFAULT_MOTION;
  return DEFAULT_MOTION;
}

/** 单测用：全部登记了的动作 */
export const ALL_MOTIONS: Record<string, IconMotionEntry> = { ...LUCIDE_MOTIONS, ...LUMI_MOTIONS };
