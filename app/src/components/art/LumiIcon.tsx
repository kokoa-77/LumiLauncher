import type { ReactNode } from "react";

/*
 * Copyright (C) 2026 kokoa-77. All Rights Reserved.
 * Original Lumi vector iconography — excluded from GPL-3.0-only (see LICENSE §B and TRADEMARK.md).
 * Do not copy, trace, adapt, or redistribute these vector icons in forks or third-party projects.
 */

export const LUMI_ICON_NAMES = [
  "home",
  "library",
  "lab",
  "discover",
  "link",
  "add",
  "settings",
  "download",
  "search",
  "sun",
  "moon",
  "palette",
  "play",
  "coffee",
  "skin",
  "screenshot",
  "log",
  "notes",
  "world",
  "game",
  "sync",
  "storage",
  "about",
  "general",
  "translate",
] as const;

export type LumiIconName = (typeof LUMI_ICON_NAMES)[number];
/** 画在哪个网格上：20 给侧栏、标题栏、按钮主图标；16 给行内、列表、菜单、设置左栏 */
export type LumiIconSize = 16 | 20;

interface Shape {
  layers: (dot: ReactNode) => ReactNode;
  /** 微光点的圆心；放不自然的图标不放（开始游戏、搜索、太阳这些） */
  dot?: [x: number, y: number];
  /** 微光点半径（不写时 20 网格 1.5、16 网格 1.15） */
  r?: number;
}

/** 6 齿圆顶齿轮：齿浅（外圆 8 / 内圆 6.2，16 网格 6 / 4.6），齿顶、齿根都是圆弧，不扎手；用脚本按角度算出来的 */
const GEAR_20 =
  "M7.98 4.14L8.2 2.21A8 8 0 0 1 11.8 2.21L12.02 4.14A6.2 6.2 0 0 1 14.07 5.32L15.85 4.54A8 8 0 0 1 17.65 7.66L16.09 8.82A6.2 6.2 0 0 1 16.09 11.18L17.65 12.34A8 8 0 0 1 15.85 15.46L14.07 14.68A6.2 6.2 0 0 1 12.02 15.86L11.8 17.79A8 8 0 0 1 8.2 17.79L7.98 15.86A6.2 6.2 0 0 1 5.93 14.68L4.15 15.46A8 8 0 0 1 2.35 12.34L3.91 11.18A6.2 6.2 0 0 1 3.91 8.82L2.35 7.66A8 8 0 0 1 4.15 4.54L5.93 5.32A6.2 6.2 0 0 1 7.98 4.14Z";
const GEAR_16 =
  "M6.5 3.65L6.65 2.15A6 6 0 0 1 9.35 2.15L9.5 3.65A4.6 4.6 0 0 1 11.02 4.53L12.39 3.91A6 6 0 0 1 13.74 6.25L12.52 7.12A4.6 4.6 0 0 1 12.52 8.88L13.74 9.75A6 6 0 0 1 12.39 12.09L11.02 11.47A4.6 4.6 0 0 1 9.5 12.35L9.35 13.85A6 6 0 0 1 6.65 13.85L6.5 12.35A4.6 4.6 0 0 1 4.98 11.47L3.61 12.09A6 6 0 0 1 2.26 9.75L3.48 8.88A4.6 4.6 0 0 1 3.48 7.12L2.26 6.25A6 6 0 0 1 3.61 3.91L4.98 4.53A4.6 4.6 0 0 1 6.5 3.65Z";

/** 平时看不见、只在动作里冒出来的小团（烟、喷出的气） */
function Wisp({ part, cx, cy, r }: { part: string; cx: number; cy: number; r: number }) {
  return (
    <circle
      className={`lumi-part-${part}`}
      cx={cx}
      cy={cy}
      r={r}
      fill="currentColor"
      stroke="none"
      opacity="0"
    />
  );
}

const SHAPES: Record<LumiIconSize, Record<LumiIconName, Shape>> = {
  20: {
    // 首页：方块小屋（人字屋顶 + 烟囱），窗里亮一颗微光点
    home: {
      layers: (dot) => (
        <>
          <g className="lumi-part-roof">
            <path d="M2 10 10 3l8 7" />
            <path d="M14 6.5v-3" />
          </g>
          <path d="M4 9v7a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1V9" />
          <Wisp part="smoke" cx={14} cy={1.5} r={1.1} />
          {dot}
        </>
      ),
      dot: [10, 13],
    },
    // 实例库：平摊着的一本翻开的书（用户画的草图）：两边书页上沿往上弯，两头竖着的书口和底下收向书脊的封面
    // 让它像有厚度的一块；微光悬在书的上方。翻动的那一页平时和右页上沿叠在一起，动作里绕书沟从右翻到左，翻到正中间时托起微光
    library: {
      layers: (dot) => (
        <>
          <path d="M10 13C8.5 10.5 5.5 9 3 9.5V13l7 3.5" />
          <path d="M10 13c1.5-2.5 4.5-4 7-3.5V13l-7 3.5" />
          <path d="M10 13v3.5" />
          <path className="lumi-part-page" d="M10 13c1.5-2.5 4.5-4 7-3.5" opacity="0" />
          {dot}
        </>
      ),
      dot: [10, 4],
    },
    // 实验室：圆底长颈药水瓶，瓶里的气泡就是微光
    lab: {
      layers: (dot) => (
        <>
          <path d="M7 3h6" />
          <path d="M8 3v4.5a5 5 0 1 0 4 0V3" />
          <circle
            className="lumi-part-bubble"
            cx={12.25}
            cy={11}
            r={1}
            fill="currentColor"
            stroke="none"
          />
          <Wisp part="puff" cx={10} cy={0.5} r={1.5} />
          {dot}
        </>
      ),
      dot: [9, 13.75],
    },
    // 联机：Minecraft 信标（底座 + 方块玻璃塔 + 双道扩散信号波），塔心的下界之星是微光点
    link: {
      layers: (dot) => (
        <>
          <path className="lumi-part-wave-2" d="M4.6 3.9a8.2 8.2 0 0 1 10.8 0" />
          <path className="lumi-part-wave-1" d="M7.2 6.4a4.6 4.6 0 0 1 5.6 0" />
          <path d="M6 17v-7a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v7" />
          <path d="M3 17h14" />
          {dot}
        </>
      ),
      dot: [10, 13],
    },
    // 发现：四角星 + 旁边一颗小星（用户说原来的好看，沿用旧造型），星心是微光
    discover: {
      layers: (dot) => (
        <>
          <g className="lumi-part-star">
            <path d="M10 3c.8 3.9 3.1 6.2 7 7-3.9.8-6.2 3.1-7 7-.8-3.9-3.1-6.2-7-7 3.9-.8 6.2-3.1 7-7Z" />
          </g>
          <g
            className="lumi-part-companion"
            style={{ strokeWidth: "calc(var(--lumi-stroke-20, 2px) * 0.75)" }}
          >
            <path d="M16 2.4Q16 4 17.6 4Q16 4 16 5.6Q16 4 14.4 4Q16 4 16 2.4Z" />
          </g>
          {dot}
        </>
      ),
      dot: [10, 10],
    },
    // 新建：一个大加号（用户要最开始那个简单直观的，不带微光点）
    add: {
      layers: () => (
        <g className="lumi-part-cross">
          <path d="M10 3v14M3 10h14" />
        </g>
      ),
    },
    // 设置：6 齿圆顶齿轮（齿浅、齿顶是圆弧，没有锯齿感），中间一圈空心轴
    settings: {
      layers: () => (
        <>
          <path className="lumi-part-gear" d={GEAR_20} />
          <circle className="lumi-part-hub" cx={10} cy={10} r={2.5} />
        </>
      ),
    },
    // 下载：箭头往下落进一只敞口箱子，箱底亮着微光
    download: {
      layers: (dot) => (
        <>
          <path className="lumi-part-arrow" d="M10 2v8.5M6.5 7 10 10.5 13.5 7" />
          <path className="lumi-part-box" d="M3 12v4a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-4" />
          {dot}
        </>
      ),
      dot: [10, 14],
    },
    // 搜索：放大镜 + 镜片上一道弧形高光（沿用旧造型，补 20 网格）
    search: {
      layers: () => (
        <>
          <g className="lumi-part-lens">
            <circle cx={9} cy={9} r={6} />
            <path d="m13.5 13.5 4 4" />
          </g>
          <path className="lumi-part-glint" d="M6 9a3 3 0 0 1 3-3" />
        </>
      ),
    },
    // 太阳：圆日 + 八道光（沿用旧造型，补 20 网格）
    sun: {
      layers: () => (
        <>
          <circle className="lumi-part-core" cx={10} cy={10} r={3.5} />
          <g className="lumi-part-rays">
            <path d="M10 1.5v2M10 16.5v2M1.5 10h2M16.5 10h2M4 4l1.4 1.4M14.6 14.6 16 16M4 16l1.4-1.4M14.6 5.4 16 4" />
          </g>
        </>
      ),
    },
    // 月亮：月牙 + 一颗小星（沿用旧造型，补 20 网格）
    moon: {
      layers: () => (
        <>
          <g className="lumi-part-crescent">
            <path d="M10 2.5a5 5 0 0 0 7.5 7.5 7.5 7.5 0 1 1-7.5-7.5Z" />
          </g>
          <g
            className="lumi-part-companion"
            style={{ strokeWidth: "calc(var(--lumi-stroke-20, 2px) * 0.75)" }}
          >
            <path d="M15.5 2Q15.5 3.6 17.1 3.6Q15.5 3.6 15.5 5.2Q15.5 3.6 13.9 3.6Q15.5 3.6 15.5 2Z" />
          </g>
        </>
      ),
    },
    // 调色盘：调色板 + 三点颜料（沿用旧造型，补 20 网格）
    palette: {
      layers: () => (
        <>
          <g className="lumi-part-board">
            <path d="M10 2.5a7.5 7.5 0 0 0 0 15c1.1 0 1.6-.8 1.4-1.8l-.3-.7c-.4-1.1.4-2.3 1.5-2.3h1.6a3.3 3.3 0 0 0 3.3-3.3C17.5 5.7 14.1 2.5 10 2.5Z" />
          </g>
          <g className="lumi-part-paints" fill="currentColor" stroke="none">
            <circle cx={6.6} cy={9.3} r={1.3} />
            <circle cx={9.3} cy={5.9} r={1.3} />
            <circle cx={13.4} cy={6.6} r={1.3} />
          </g>
        </>
      ),
    },
    // 开始游戏：圆角三角（不硬加微光点）
    play: {
      layers: () => (
        <g className="lumi-part-primary">
          <path d="M6 4.8v10.4a1 1 0 0 0 1.5.9l8.2-5.2a1 1 0 0 0 0-1.8L7.5 3.9A1 1 0 0 0 6 4.8Z" />
        </g>
      ),
    },
    // 咖啡：杯子 + 三缕热气（沿用旧造型，补 20 网格）
    coffee: {
      layers: () => (
        <>
          <g className="lumi-part-cup">
            <path d="M3 8h10v4.5a4 4 0 0 1-4 4H7a4 4 0 0 1-4-4Z" />
            <path d="M13 9.5h1.5a2.5 2.5 0 0 1 0 5H13" />
          </g>
          <path className="lumi-part-steam-1" d="M5.5 6c-.6-.6-.6-1.2 0-1.8s.6-1.2 0-1.8" />
          <path className="lumi-part-steam-2" d="M8 6c-.6-.6-.6-1.2 0-1.8s.6-1.2 0-1.8" />
          <path className="lumi-part-steam-3" d="M10.5 6c-.6-.6-.6-1.2 0-1.8s.6-1.2 0-1.8" />
        </>
      ),
    },
    // 皮肤：Minecraft 的胸甲（短袖、V 领），胸口一颗微光宝石。盔甲架缩小后像个「主」字，换成了胸甲
    skin: {
      layers: (dot) => (
        <g className="lumi-part-armor">
          <path d="M7.5 3 10 5.5 12.5 3H16l2 2v3h-3v9H5V8H2V5l2-2Z" />
          {dot}
        </g>
      ),
      dot: [10, 11],
    },
    // 截图：画框里一幅方块山丘，太阳是微光
    screenshot: {
      layers: (dot) => (
        <g className="lumi-part-frame">
          <path d="M2 4a1 1 0 0 1 1-1h14a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1Z" />
          <path className="lumi-part-hills" d="M2 14h3v-2h3v-2h3v2h3v2h4" />
          {dot}
        </g>
      ),
      dot: [6, 7.5],
    },
    // 日志：上下两根卷轴，中间一条记录，记录前面的圆点是微光
    log: {
      layers: (dot) => (
        <>
          <path className="lumi-part-roll-top" d="M4 3a1.5 1.5 0 0 0 0 3h12a1.5 1.5 0 0 0 0-3Z" />
          <path
            className="lumi-part-roll-bottom"
            d="M4 14a1.5 1.5 0 0 0 0 3h12a1.5 1.5 0 0 0 0-3Z"
          />
          <path d="M5 6v8M15 6v8M11 10h2" />
          {dot}
        </>
      ),
      dot: [8, 10],
    },
    // 笔记：一张纸（两行字）+ 一支羽毛笔，笔尖的墨点是微光
    notes: {
      layers: (dot) => (
        <>
          <path d="M4 3h8a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Z" />
          <path className="lumi-part-lines" d="M6 7h4M6 10h3" />
          <g className="lumi-part-quill">
            <path d="M18 2c-4.5 1-7.5 4.5-8.5 9.5 3-1 6.5-4 8.5-9.5Z" />
            <path d="M9.5 11.5 8.25 13.75" />
          </g>
          {dot}
        </>
      ),
      dot: [7.6, 14.75],
      r: 1.25,
    },
    // 世界：一座浮空小岛（平顶、台阶状的土底），岛上一棵方块树，天上的太阳是微光
    world: {
      layers: (dot) => (
        <>
          <g className="lumi-part-island">
            <path d="M2.5 10h15L15 13h-2l-1.5 3h-3L7 13H5Z" />
            <path d="M7 7v3" />
            <path d="M4 4a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1Z" />
          </g>
          {dot}
        </>
      ),
      dot: [14, 5],
    },
    // ── 设置栏目 ──
    // 游戏：一把 Minecraft 的剑（剑身、护手、剑柄）；平时没有微光，挥一下时剑尖迸出一颗火星。镐子缩小后像斜箭头，换成了剑
    game: {
      layers: () => (
        <>
          <g className="lumi-part-sword">
            <path d="M17 3 16.5 6.5 9 14l-3-3 7.5-7.5Z" />
            <path d="m4 10 6 6M7 13l-3.5 3.5" />
          </g>
          <Wisp part="spark" cx={17.5} cy={2.5} r={1.1} />
        </>
      ),
    },
    // 实例同步：两道箭头绕成一圈，中间是微光（两个实例围着同一份内容同步）
    sync: {
      layers: (dot) => (
        <>
          <g className="lumi-part-arrows">
            <path d="M15.5 6A6.5 6.5 0 0 0 4.5 7.5M15.5 2.5V6H12" />
            <path d="M4.5 14a6.5 6.5 0 0 0 11-1.5M4.5 17.5V14H8" />
          </g>
          {dot}
        </>
      ),
      dot: [10, 10],
    },
    // 存储与备份：一只横向的扁箱子（方的会像浏览器窗口），箱盖和箱身之间的锁扣是微光
    storage: {
      layers: (dot) => (
        <>
          <g className="lumi-part-lid">
            <path d="M2 9V6a1 1 0 0 1 1-1h14a1 1 0 0 1 1 1v3" />
            <path d="M2 9h6M12 9h6" />
          </g>
          <path d="M2 9v6a1 1 0 0 0 1 1h14a1 1 0 0 0 1-1V9" />
          {dot}
        </>
      ),
      dot: [10, 9],
      r: 1.75,
    },
    // 关于：一块告示牌，牌上亮着一颗微光（关于微光）
    about: {
      layers: (dot) => (
        <g className="lumi-part-sign">
          <path d="M3 4a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1Z" />
          <path d="M10 11v6" />
          {dot}
        </g>
      ),
      dot: [10, 7],
    },
    // 通用（实例设置）：一块命名牌，绳孔是微光，旁边一行名字
    general: {
      layers: (dot) => (
        <g className="lumi-part-tag">
          <path d="M7 5h9a1 1 0 0 1 1 1v8a1 1 0 0 1-1 1H7l-4.5-5Z" />
          <path d="M10 10h4" />
          {dot}
        </g>
      ),
      dot: [6.5, 10],
      r: 1.25,
    },
    // 语言与翻译：并排错落的双语石碑方框 + 右上角翻译微光
    translate: {
      layers: (dot) => (
        <g className="lumi-part-glyph">
          <path d="M3 4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1Z" />
          <path d="M5 6.5h4M7 5v3" />
          <path d="M9 10v6a1 1 0 0 0 1 1h6a1 1 0 0 0 1-1v-6a1 1 0 0 0-1-1h-3" />
          <path d="M11.5 15l1.5-4 1.5 4M12 13.8h2" />
          {dot}
        </g>
      ),
      dot: [15.5, 4.5],
    },
  },
  16: {
    home: {
      layers: (dot) => (
        <>
          <g className="lumi-part-roof">
            <path d="M1.5 9 8 3l6.5 6" />
            <path d="M11.5 6V3.5" />
          </g>
          <path d="M3.5 7.5v5a1 1 0 0 0 1 1h7a1 1 0 0 0 1-1v-5" />
          <Wisp part="smoke" cx={11.5} cy={1.6} r={0.85} />
          {dot}
        </>
      ),
      dot: [8, 10.5],
    },
    library: {
      layers: (dot) => (
        <>
          <path d="M8 10.5C6.8 8.5 4.5 7.3 2.5 7.7v2.8l5.5 3" />
          <path d="M8 10.5c1.2-2 3.5-3.2 5.5-2.8v2.8L8 13.5" />
          <path d="M8 10.5v3" />
          <path className="lumi-part-page" d="M8 10.5c1.2-2 3.5-3.2 5.5-2.8" opacity="0" />
          {dot}
        </>
      ),
      dot: [8, 3],
    },
    lab: {
      layers: (dot) => (
        <>
          <path d="M5.5 2.5h5" />
          <path d="M6.5 2.5V6a4 4 0 1 0 3 0V2.5" />
          <circle
            className="lumi-part-bubble"
            cx={9.75}
            cy={8.75}
            r={0.75}
            fill="currentColor"
            stroke="none"
          />
          <Wisp part="puff" cx={8} cy={0.6} r={1.1} />
          {dot}
        </>
      ),
      dot: [7.25, 10.75],
    },
    link: {
      layers: (dot) => (
        <>
          <path className="lumi-part-wave-2" d="M3.6 3.3a6.5 6.5 0 0 1 8.8 0" />
          <path className="lumi-part-wave-1" d="M5.7 5.3a3.6 3.6 0 0 1 4.6 0" />
          <path d="M4.5 13.5v-5a1 1 0 0 1 1-1h5a1 1 0 0 1 1 1v5" />
          <path d="M2.5 13.5h11" />
          {dot}
        </>
      ),
      dot: [8, 10.5],
    },
    discover: {
      layers: (dot) => (
        <>
          <g className="lumi-part-star">
            <path d="M8 2c.7 3.3 2.7 5.3 6 6-3.3.7-5.3 2.7-6 6-.7-3.3-2.7-5.3-6-6 3.3-.7 5.3-2.7 6-6Z" />
          </g>
          <g className="lumi-part-companion">
            <path d="M13 1.8Q13 3 14.2 3Q13 3 13 4.2Q13 3 11.8 3Q13 3 13 1.8Z" />
          </g>
          {dot}
        </>
      ),
      dot: [8, 8],
    },
    add: {
      layers: () => (
        <g className="lumi-part-cross">
          <path d="M8.5 2.5v12M2.5 8.5h12" />
        </g>
      ),
    },
    settings: {
      layers: () => (
        <>
          <path className="lumi-part-gear" d={GEAR_16} />
          <circle className="lumi-part-hub" cx={8} cy={8} r={1.9} />
        </>
      ),
    },
    // 有居中竖线的图标以 8.5 为中轴，竖线落在 .5 上才锐利
    download: {
      layers: (dot) => (
        <>
          <path className="lumi-part-arrow" d="M8.5 1.5V8M6 5.5l2.5 2.5L11 5.5" />
          <path className="lumi-part-box" d="M2.5 9.5v3a1 1 0 0 0 1 1h10a1 1 0 0 0 1-1v-3" />
          {dot}
        </>
      ),
      dot: [8.5, 11],
    },
    search: {
      layers: () => (
        <>
          <g className="lumi-part-lens">
            <circle cx={7} cy={7} r={4.5} />
            <path d="m10.5 10.5 3.5 3.5" />
          </g>
          <path className="lumi-part-glint" d="M5 7a2 2 0 0 1 2-2" />
        </>
      ),
    },
    sun: {
      layers: () => (
        <>
          <circle className="lumi-part-core" cx={8.5} cy={8.5} r={2.75} />
          <g className="lumi-part-rays">
            <path d="M8.5 1.5V3M8.5 14v1.5M1.5 8.5H3M14 8.5h1.5M3.55 3.55l1.06 1.06M12.39 12.39l1.06 1.06M3.55 13.45l1.06-1.06M12.39 4.61l1.06-1.06" />
          </g>
        </>
      ),
    },
    moon: {
      layers: () => (
        <>
          <g className="lumi-part-crescent">
            <path d="M8 2a4 4 0 0 0 6 6 6 6 0 1 1-6-6Z" />
          </g>
          <g className="lumi-part-companion">
            <path d="M12.5 2Q12.5 3.3 13.8 3.3Q12.5 3.3 12.5 4.6Q12.5 3.3 11.2 3.3Q12.5 3.3 12.5 2Z" />
          </g>
        </>
      ),
    },
    palette: {
      layers: () => (
        <>
          <g className="lumi-part-board">
            <path d="M8 2.5a5.5 5.5 0 0 0 0 11c.8 0 1.2-.6 1-1.3l-.2-.5c-.3-.8.3-1.7 1.1-1.7h1.2a2.4 2.4 0 0 0 2.4-2.4C13.5 4.8 11 2.5 8 2.5Z" />
          </g>
          <g className="lumi-part-paints" fill="currentColor" stroke="none">
            <circle cx={5.5} cy={7.5} r={1} />
            <circle cx={7.5} cy={5} r={1} />
            <circle cx={10.5} cy={5.5} r={1} />
          </g>
        </>
      ),
    },
    play: {
      layers: () => (
        <g className="lumi-part-primary">
          <path d="M4.5 3.8v8.4a.8.8 0 0 0 1.2.7l6.6-4.2a.8.8 0 0 0 0-1.4L5.7 3.1a.8.8 0 0 0-1.2.7Z" />
        </g>
      ),
    },
    coffee: {
      layers: () => (
        <>
          <g className="lumi-part-cup">
            <path d="M2.5 6.5h8V10a3 3 0 0 1-3 3h-2a3 3 0 0 1-3-3Z" />
            <path d="M10.5 7.5h1a2 2 0 0 1 0 4h-1" />
          </g>
          <path className="lumi-part-steam-1" d="M4.5 4.5c-.5-.5-.5-1 0-1.5s.5-1 0-1.5" />
          <path className="lumi-part-steam-2" d="M6.5 4.5c-.5-.5-.5-1 0-1.5s.5-1 0-1.5" />
          <path className="lumi-part-steam-3" d="M8.5 4.5c-.5-.5-.5-1 0-1.5s.5-1 0-1.5" />
        </>
      ),
    },
    skin: {
      layers: (dot) => (
        <g className="lumi-part-armor">
          <path d="M6 2.5 8 4.5l2-2h2.5l2 2v2h-2v7h-9v-7h-2v-2l2-2Z" />
          {dot}
        </g>
      ),
      dot: [8, 9],
    },
    screenshot: {
      layers: (dot) => (
        <g className="lumi-part-frame">
          <path d="M1.5 3.5a1 1 0 0 1 1-1h11a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1Z" />
          <path className="lumi-part-hills" d="M1.5 11.5h3v-2h2v-2h3v2h2v2h3" />
          {dot}
        </g>
      ),
      dot: [4.25, 5.75],
    },
    log: {
      layers: (dot) => (
        <>
          <path className="lumi-part-roll-top" d="M3.5 2.5a1 1 0 0 0 0 2h9a1 1 0 0 0 0-2Z" />
          <path className="lumi-part-roll-bottom" d="M3.5 11.5a1 1 0 0 0 0 2h9a1 1 0 0 0 0-2Z" />
          <path d="M4.5 4.5v7M11.5 4.5v7M9 8.5h1.5" />
          {dot}
        </>
      ),
      dot: [6.5, 8.5],
    },
    notes: {
      layers: (dot) => (
        <>
          <path d="M3.5 2.5h6a1 1 0 0 1 1 1v9a1 1 0 0 1-1 1h-6a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1Z" />
          <path className="lumi-part-lines" d="M4.5 5.5h3M4.5 7.5h2" />
          <g className="lumi-part-quill">
            <path d="M14.5 1.5c-3.5.8-6 3.5-6.8 7.5 2.4-.8 5.2-3.2 6.8-7.5Z" />
            <path d="M7.7 9 6.6 11" />
          </g>
          {dot}
        </>
      ),
      dot: [6.2, 11.6],
      r: 1,
    },
    world: {
      layers: (dot) => (
        <>
          <g className="lumi-part-island">
            <path d="M1.5 8.5h13l-2 2H11l-1 2H6l-1-2H3.5Z" />
            <path d="M5.5 5.5v3" />
            <path d="M3.5 3.5a1 1 0 0 1 1-1h2a1 1 0 0 1 1 1v1a1 1 0 0 1-1 1h-2a1 1 0 0 1-1-1Z" />
          </g>
          {dot}
        </>
      ),
      dot: [11.5, 4],
    },
    game: {
      layers: () => (
        <>
          <g className="lumi-part-sword">
            <path d="M13.5 2.5 13 5.5 7.5 11 5 8.5l5.5-5.5Z" />
            <path d="m3.5 8 5 5M6 10.5l-3 3" />
          </g>
          <Wisp part="spark" cx={14} cy={2} r={0.85} />
        </>
      ),
    },
    sync: {
      layers: (dot) => (
        <>
          <g className="lumi-part-arrows">
            <path d="M12.5 5.5a5 5 0 0 0-9 1M12.5 2.5v3h-3" />
            <path d="M3.5 10.5a5 5 0 0 0 9-1M3.5 13.5v-3h3" />
          </g>
          {dot}
        </>
      ),
      dot: [8, 8],
    },
    storage: {
      layers: (dot) => (
        <>
          <g className="lumi-part-lid">
            <path d="M1.5 6.5v-2a1 1 0 0 1 1-1h11a1 1 0 0 1 1 1v2" />
            <path d="M1.5 6.5H6M10 6.5h4.5" />
          </g>
          <path d="M1.5 6.5v5a1 1 0 0 0 1 1h11a1 1 0 0 0 1-1v-5" />
          {dot}
        </>
      ),
      dot: [8, 6.5],
      r: 1.3,
    },
    // 告示牌的立杆是居中竖线：以 8.5 为中轴
    about: {
      layers: (dot) => (
        <g className="lumi-part-sign">
          <path d="M3.5 2.5h10a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1h-10a1 1 0 0 1-1-1v-4a1 1 0 0 1 1-1Z" />
          <path d="M8.5 8.5v5" />
          {dot}
        </g>
      ),
      dot: [8.5, 5.5],
    },
    general: {
      layers: (dot) => (
        <g className="lumi-part-tag">
          <path d="M5.5 4.5h7a1 1 0 0 1 1 1v6a1 1 0 0 1-1 1h-7L2 8.5Z" />
          <path d="M8 8.5h3" />
          {dot}
        </g>
      ),
      dot: [5.25, 8.5],
      r: 1,
    },
    translate: {
      layers: (dot) => (
        <g className="lumi-part-glyph">
          <path d="M2.5 3.5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1h-4a1 1 0 0 1-1-1Z" />
          <path d="M4 5.5h3M5.5 4.2v2.6" />
          <path d="M7.5 8.5v4a1 1 0 0 0 1 1h4a1 1 0 0 0 1-1v-4a1 1 0 0 0-1-1h-2" />
          <path d="M9.5 11.8l1-3 1 3M9.8 11h1.4" />
          {dot}
        </g>
      ),
      dot: [12.5, 3.5],
      r: 1,
    },
  },
};

/**
 * 每个尺寸都有自己网格上画的一版（不拉伸、不退回别的网格），线条对齐像素，静止时是锐利的矢量。
 * 选中时微光点外面画两圈纯矢量光晕（不用 drop-shadow 滤镜，滤镜会让图标走位图缓存、发糊）。
 */
export function LumiIcon({
  name,
  active = false,
  size = 16,
  className = "",
}: {
  name: LumiIconName;
  active?: boolean;
  size?: LumiIconSize;
  className?: string;
}) {
  const shape = SHAPES[size][name];
  const r = shape.r ?? (size === 20 ? 1.5 : 1.15);
  const dot = shape.dot ? (
    <g className={`lumi-icon-dot ${active ? "text-accent" : ""}`} fill="currentColor" stroke="none">
      {active && (
        <>
          <circle cx={shape.dot[0]} cy={shape.dot[1]} r={r * 2.4} opacity="0.16" />
          <circle cx={shape.dot[0]} cy={shape.dot[1]} r={r * 1.65} opacity="0.3" />
        </>
      )}
      <circle cx={shape.dot[0]} cy={shape.dot[1]} r={r} />
    </g>
  ) : null;
  return (
    <svg
      aria-hidden
      width={size}
      height={size}
      viewBox={`0 0 ${size} ${size}`}
      fill="none"
      stroke="currentColor"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={`lumi-icon lumi-kinetic-${name} shrink-0 overflow-visible ${className}`}
      style={{ strokeWidth: `var(--lumi-stroke-${size}, ${size === 20 ? 2 : 1}px)` }}
    >
      {shape.layers(dot)}
      {/* 平时看不见；每次点击由导演放一圈涟漪出去 */}
      <circle
        className="lumi-icon-ripple"
        cx={size / 2}
        cy={size / 2}
        r={size * 0.46}
        style={{ strokeWidth: size / 16 }}
      />
    </svg>
  );
}
