// 整个界面的浏览器预览（只在开发时用）：假装有后端，喂假数据，不用编译 Rust、不开启动器就能点来点去。
// `pnpm --dir app dev` 后浏览器打开 http://localhost:1420/preview.html 。正式包不包含它（vite 只打包 index.html）。
// 后端做的事（下载、启动游戏）这里都不会真的发生。
import type {
  AccountsState,
  AccountView,
  LinkCodeParseResult,
  LinkComponentImportMode,
  LinkComponentInfo,
  LinkSnapshot,
  UpdateMode,
  UpdateOffer,
} from "@/lib/bindings";
// 原创的简单示意图标（不用真实整合包的图标）。用 PNG：世界小图会在地址后面加尺寸参数，
// 而几 KB 的 SVG 打包时会被内联成 data 地址，加了参数就坏了
import gearsIcon from "./fixtures/icon-gears.png";
import pastureIcon from "./fixtures/icon-pasture.png";
import swiftIcon from "./fixtures/icon-swift.png";
// 原创的抽象人形（透明底的竖图），代替「自己选的立绘」看完整显示的样子
import standinArt from "./fixtures/standin-art.png";
import worldShot from "./fixtures/world-shot.jpg";

const now = Date.now();
const HOUR = 3_600_000;
// __LUMI_DEMO_NATIVE__: 演示与官网试玩直接读 `?lang=en|zh-CN`
const previewQuery = new URLSearchParams(location.search);
const isEnPreview = previewQuery.get("lang") === "en";
const DEMO_INSTANCE_ID = "Lumi Survival";
const DEMO_WORLD_FOLDER = "Starlight Valley";

type PreviewInstance = {
  id: string;
  name: string;
  gameVersion: string;
  loader: string | null;
  auxiliaryLoaders?: string[];
  pack: string | null;
  packVersion?: string | null;
  packSource?: "modrinth" | "curseForge" | null;
  packProjectId?: string | null;
  packVersionId?: string | null;
  packRollback?: { fromVersion: string; toVersion: string; createdAt: number } | null;
  createdAt: number;
  lastPlayed: number | null;
  group: string | null;
  pinnedAt: number | null;
  /** 关联的别家版本是哪家的 */
  linked?: string | null;
  coverUrl?: string | null;
  coverFit?: "cover" | "contain";
  coverPreset?: string | null;
};

const instances: PreviewInstance[] = [
  {
    id: DEMO_INSTANCE_ID,
    name: isEnPreview ? "Lumi Survival" : "微光生存",
    gameVersion: "1.21.1",
    loader: "NeoForge 21.1.265",
    pack: null,
    createdAt: now - 72 * HOUR,
    lastPlayed: now - 2 * HOUR,
    group: null,
    pinnedAt: now - 10 * HOUR,
  },
  {
    id: "Sunny Pastures [NeoForge]",
    name: isEnPreview ? "Sunny Pastures [NeoForge]" : "晴空牧场 [NeoForge]",
    gameVersion: "1.21.1",
    loader: "NeoForge 21.1.209",
    pack: "Sunny Pastures [NeoForge]",
    createdAt: now - 60 * HOUR,
    lastPlayed: now - 26 * HOUR,
    group: isEnPreview ? "Modpacks" : "整合包",
    pinnedAt: now - 12 * HOUR,
  },
  {
    id: "Gearworks",
    name: isEnPreview ? "Gearworks [Create]" : "齿轮工坊 · 机械动力",
    gameVersion: "1.21.1",
    loader: "NeoForge 21.1.215",
    pack: "Gearworks",
    createdAt: now - 50 * HOUR,
    lastPlayed: now - 70 * HOUR,
    group: isEnPreview ? "Modpacks" : "整合包",
    pinnedAt: now - 13 * HOUR,
  },
  {
    id: "Optimization",
    name: "Optimization",
    gameVersion: "1.21.1",
    loader: "NeoForge 21.1.248",
    pack: "Optimization",
    createdAt: now - 90 * HOUR,
    lastPlayed: now - 160 * HOUR,
    group: isEnPreview ? "Performance" : "性能",
    pinnedAt: now - 14 * HOUR,
  },
  {
    id: "1.21.1",
    name: "1.21.1",
    gameVersion: "1.21.1",
    loader: null,
    pack: null,
    createdAt: now - 95 * HOUR,
    lastPlayed: null,
    group: null,
    pinnedAt: null,
  },
  // 挂上的 PCL 版本
  {
    id: "1.21.1-NeoForge_21.1.244",
    name: "1.21.1-NeoForge_21.1.244",
    gameVersion: "1.21.1",
    loader: "NeoForge 21.1.244",
    pack: null,
    createdAt: now - 20 * HOUR,
    lastPlayed: null,
    group: "PCL2",
    pinnedAt: null,
    linked: "pcl",
  },
  {
    id: "1.20.1-Fabric 0.15.3",
    name: "1.20.1-Fabric 0.15.3",
    gameVersion: "1.20.1",
    loader: "Fabric 0.15.3",
    pack: null,
    createdAt: now - 20 * HOUR,
    lastPlayed: null,
    group: "PCL2",
    pinnedAt: null,
    linked: "pcl",
  },
];

// 挂上的别家目录、找到的目录、别家的实例
const linkedRoots = [
  {
    id: "root-pcl2",
    path: String.raw`C:\Games\PCL2\.minecraft`,
    name: "PCL2",
    launcher: "pcl",
    versions: 5,
    missing: false,
    hidden: 1,
  },
];
const foundRoots = [
  {
    id: "root-farm",
    path: String.raw`D:\MC意外农场模组\.minecraft`,
    name: "MC意外农场模组",
    launcher: "pcl",
    versions: 1,
    missing: false,
    hidden: 0,
  },
];
const foreignInstances = [
  {
    id: "mr-1",
    launcher: "modrinthApp",
    name: "NeoForge 26.3",
    gameVersion: "26.3",
    loader: "NeoForge 26.3.0.103",
    supported: true,
  },
  {
    id: "prism-1",
    launcher: "prism",
    name: "Fabulously Optimized",
    gameVersion: "1.21.1",
    loader: "Fabric 0.16.10",
    supported: false,
  },
];
/** 设置里「添加文件夹」选到的 Prism 实例 */
const pickedForeign = {
  id: "prism-2",
  launcher: "prism",
  name: "验收 Prism 实例",
  gameVersion: "1.21.1",
  loader: "NeoForge 21.1.265",
  supported: true,
};

const world = (
  folder: string,
  name: string,
  day: number,
  hoursAgo: number,
  image: string,
  kind: "screenshot" | "icon" | "auto" | "custom",
  fit: "cover" | "contain" = "cover",
) => ({
  folder,
  name,
  lastPlayed: now - hoursAgo * HOUR,
  day,
  gameMode: "survival",
  hardcore: false,
  version: "1.21.1",
  playSeconds: day * 1100,
  imageUrl: image,
  imageKind: kind,
  imageFit: fit,
  isVideo: false,
  seed: "-4172144997902289642",
  note: null as { kind: "todo" | "text"; text: string } | null,
  // 首页人物跟着世界变：星光山谷是夜景截图（夜晚，人物拿火把），齿轮之城下雨、牧场世界雷雨，其余按名字轮换时刻
  timeOfDay: (folder === DEMO_WORLD_FOLDER
    ? "night"
    : (["day", "dusk", "dawn", "night"] as const)[name.length % 4]) as
    | "dawn"
    | "day"
    | "dusk"
    | "night",
  weather: (folder === "Clockwork City"
    ? "rain"
    : folder === "Pasture World"
      ? "thunder"
      : "clear") as "clear" | "rain" | "thunder",
});

// 世界笔记：实例 ID + 存档文件夹 → 笔记
type FakeNotes = {
  places: { name: string; x: number; y: number; z: number; dimension: string }[];
  todos: { text: string; done: boolean }[];
  text: string;
};
const instanceNotes = new Map<string, string>([
  [
    DEMO_INSTANCE_ID,
    "# 实例备忘\n\n- [x] 已调好光影与 6G 内存\n- [ ] 探索下界要塞\n\n常用指令：`/tp @s 0 80 0`",
  ],
]);
const worldNotes = new Map<string, FakeNotes>([
  [
    `${DEMO_INSTANCE_ID}/${DEMO_WORLD_FOLDER}`,
    {
      places: [
        { name: isEnPreview ? "Base" : "家", x: 120, y: 64, z: -340, dimension: "overworld" },
        {
          name: isEnPreview ? "Nether Portal" : "下界传送门",
          x: 15,
          y: 70,
          z: -42,
          dimension: "nether",
        },
      ],
      todos: [
        { text: isEnPreview ? "Gather a stack of oak logs" : "砍够一组橡木", done: true },
        { text: isEnPreview ? "Find the Stronghold" : "去找要塞", done: false },
      ],
      text: isEnPreview
        ? "Village east of spawn with diamond horse armor in the blacksmith"
        : "村庄在出生点东边，铁匠铺有钻石马铠",
    },
  ],
]);
const noteLine = (notes: FakeNotes | undefined) => {
  const todo = notes?.todos.find((t) => !t.done);
  if (todo) return { kind: "todo" as const, text: todo.text };
  const line = notes?.text.split("\n").find((l) => l.trim());
  return line ? { kind: "text" as const, text: line.trim() } : null;
};

// 世界备份：实例 ID + 存档文件夹 → 备份（新的在前）
type FakeBackup = { id: string; at: number; reason: string; size: number };
const worldBackups = new Map<string, FakeBackup[]>([
  [
    `${DEMO_INSTANCE_ID}/${DEMO_WORLD_FOLDER}`,
    [
      { id: "3", at: Date.now() - 2 * 3600_000, reason: "afterPlay", size: 48_200_000 },
      { id: "2", at: Date.now() - 26 * 3600_000, reason: "afterPlay", size: 47_900_000 },
      { id: "1", at: Date.now() - 5 * 86400_000, reason: "manual", size: 41_000_000 },
    ],
  ],
]);

// 自己选的背景图（换背景图、完整显示 / 铺满、恢复默认都只改这里）：实例 ID + 存档文件夹 → 图
const backgrounds = new Map<string, { url: string; fit: "cover" | "contain" }>([
  ["Sunny Pastures [NeoForge]/Pasture World", { url: standinArt, fit: "contain" }],
]);
const backgroundKey = (args: Record<string, unknown>) =>
  `${String(args.instanceId)}/${String(args.folder)}`;
/** 选过图的世界换成那张图 */
function withBackground<T extends { imageUrl: string | null; imageKind: string | null }>(
  instanceId: string,
  w: T & { folder: string },
): T {
  const custom = backgrounds.get(`${instanceId}/${w.folder}`);
  const note = noteLine(worldNotes.get(`${instanceId}/${w.folder}`));
  const withNote = { ...w, note };
  return custom
    ? { ...withNote, imageUrl: custom.url, imageKind: "custom", imageFit: custom.fit }
    : withNote;
}

const lockedAutoCovers = new Map<string, string>();
const lockedContent = new Set<string>();
const previewRecentServers = [
  {
    instanceId: DEMO_INSTANCE_ID,
    quickPlay: true,
    name: isEnPreview ? "Lumi Survival SMP" : "微光生存服",
    address: "play.lumi.example",
  },
  {
    instanceId: "Sunny Pastures [NeoForge]",
    quickPlay: true,
    name: isEnPreview ? "Sunny Pastures Server" : "晴空牧场服",
    address: "pastures.lumi.example",
  },
];

const recent = [
  {
    instanceId: DEMO_INSTANCE_ID,
    quickPlay: true,
    world: world(
      DEMO_WORLD_FOLDER,
      isEnPreview ? "Starlight Valley" : "星光山谷",
      3,
      2,
      worldShot,
      "screenshot",
    ),
  },
  {
    instanceId: "Sunny Pastures [NeoForge]",
    quickPlay: true,
    world: world(
      "Pasture World",
      isEnPreview ? "Sunny Fields" : "晴空草原",
      42,
      26,
      pastureIcon,
      "icon",
    ),
  },
  {
    instanceId: "Gearworks",
    quickPlay: true,
    world: world(
      "Clockwork City",
      isEnPreview ? "Clockwork City" : "齿轮之城",
      7,
      70,
      worldShot,
      "auto",
    ),
  },
  {
    instanceId: "Optimization",
    quickPlay: true,
    world: world("New World", "New World", 301, 160, swiftIcon, "icon"),
  },
];

// 资源中心的假数据：三十来个项目，能翻页、能看大图卡片和合并两个平台
const sampleProjects: [string, string, string, string[], "client" | "both" | "either"][] = [
  [
    "Sodium",
    isEnPreview
      ? "Modern rendering engine that dramatically boosts frame rates and reduces stutter."
      : "现代的渲染引擎，大幅提升帧率，减少卡顿。",
    "jellysquid3",
    ["optimization"],
    "client",
  ],
  [
    "Iris Shaders",
    isEnPreview
      ? "Modern shaders mod compatible with OptiFine shader packs."
      : "兼容 OptiFine 光影包的光影加载器。",
    "coderbot",
    ["decoration", "optimization"],
    "client",
  ],
  [
    "Create",
    isEnPreview
      ? "Aesthetic kinetic technology: gears, belts, trains, and moving contraptions."
      : "机械动力：齿轮、传送带和会动的机器。",
    "simibubi",
    ["technology", "decoration"],
    "both",
  ],
  [
    "Jade",
    isEnPreview
      ? "Shows clean HUD information about the block or entity you are looking at."
      : "看着方块就显示它是什么、属于哪个模组。",
    "Snownee",
    ["utility"],
    "client",
  ],
  [
    "Waystones",
    isEnPreview
      ? "Teleportation waystones for effortless travel across your worlds."
      : "传送石碑，在世界各处快速移动。",
    "BlayTheNinth",
    ["transportation"],
    "both",
  ],
  [
    "AppleSkin",
    isEnPreview
      ? "Adds saturation and exhaustion overlays right onto the hunger bar."
      : "在饱食度条上显示食物能回复多少。",
    "squeek502",
    ["food", "utility"],
    "client",
  ],
  [
    "Farmer's Delight",
    isEnPreview ? "Cozy farming, cooking, and hearty meals." : "农夫乐事：种田、做菜、煮汤。",
    "vectorwing",
    ["food", "decoration"],
    "both",
  ],
  [
    "Xaero's Minimap",
    isEnPreview ? "Minimap with waypoints and cave mode." : "小地图，带路点和洞穴模式。",
    "xaero96",
    ["utility"],
    "client",
  ],
  [
    "Entity Culling",
    isEnPreview ? "Skip rendering hidden entities to boost FPS." : "看不见的实体不渲染，省帧率。",
    "tr7zw",
    ["optimization"],
    "client",
  ],
  [
    "Ferrite Core",
    isEnPreview ? "Reduces Minecraft memory usage." : "降低内存占用。",
    "malte0811",
    ["optimization"],
    "either",
  ],
  [
    "Supplementaries",
    isEnPreview
      ? "Hundreds of charming vanilla-friendly decorations."
      : "上百种小装饰和实用小东西。",
    "MehVahdJukaar",
    ["decoration"],
    "both",
  ],
  [
    "Comforts",
    isEnPreview ? "Sleeping bags and hammocks for travelers." : "睡袋和吊床。",
    "TheIllusiveC4",
    ["decoration"],
    "both",
  ],
];
const sampleIcons = [swiftIcon, pastureIcon, gearsIcon];
const PAGE = 20;
const TOTAL = 36;

/** 假的中文名：一部分项目有，看得到「中文名 + 灰色英文名」 */
const previewZh: Record<string, string> = {
  Sodium: "钠",
  Create: "机械动力",
  Waystones: "传送石碑",
  "Farmer's Delight": "农夫乐事",
  "Xaero's Minimap": "Xaero 的小地图",
  Supplementaries: "锦致装饰",
};
/** 假的中文名表（中文搜索用） */
const previewNames = [
  { zh: "机械动力", en: "Create", modrinth: "modrinth-mod-2", curseforge: null },
  {
    zh: "机械动力：蒸汽与铁路",
    en: "Create: Steam 'n' Rails",
    modrinth: "rails",
    curseforge: null,
  },
  { zh: "钠", en: "Sodium", modrinth: "modrinth-mod-0", curseforge: null },
  { zh: "传送石碑", en: "Waystones", modrinth: "modrinth-mod-4", curseforge: null },
  { zh: "农夫乐事", en: "Farmer's Delight", modrinth: "modrinth-mod-6", curseforge: null },
];

const fakeHit = (i: number, source: "modrinth" | "curseForge", kind: string) => {
  const [title, description, author, cats, side] =
    sampleProjects[i % sampleProjects.length] ?? sampleProjects[0]!;
  const round = Math.floor(i / sampleProjects.length);
  const name = round === 0 ? title : `${title} ${round + 1}`;
  return {
    projectId: `${source}-${kind}-${i}`,
    slug: name.toLowerCase().replace(/[^a-z0-9]+/g, "-"),
    title: name,
    description,
    author,
    iconUrl: i % 4 === 3 ? null : sampleIcons[i % sampleIcons.length],
    // 两个平台各算一份；排第一的合计约 2.56 亿，和钠在 Modrinth 上的真实量级一致，不夸大
    downloads: Math.round(1.28e8 / (i + 1)),
    // 每三个里有一个分类很多，卡片上会收成「+N」
    displayCategories:
      i % 3 === 0
        ? [...new Set([...cats, "utility", "library", "decoration", "technology", "magic"])]
        : cats,
    source,
    side: source === "modrinth" ? side : null,
    pageUrl: `https://modrinth.com/mod/${name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`,
    galleryUrl: i % 3 === 2 ? null : worldShot,
    authorUrl: `https://modrinth.com/user/${author}`,
    updated: new Date(now - (i + 1) * 5 * HOUR).toISOString(),
    // 发布时间和更新时间顺序不一样：切「最新发布」看得出变化
    published: new Date(now - ((i * 7) % 23) * 30 * 24 * HOUR).toISOString(),
    titleZh: round === 0 ? (previewZh[title] ?? null) : null,
    twinId: null,
  };
};

const fakePage = (source: "modrinth" | "curseForge", args: Record<string, unknown>) => {
  const offset = Number(args.offset ?? 0);
  const kind = String(args.kind ?? "modpack");
  const query = String(args.query ?? "")
    .trim()
    .toLowerCase();
  // CurseForge 这边只有一半，名字和 Modrinth 有重叠：看得到「合成一条」
  const total = source === "curseForge" ? TOTAL / 2 : TOTAL;
  const all = Array.from({ length: total }, (_, i) =>
    fakeHit(source === "curseForge" ? i * 2 : i, source, kind),
  );
  const category = args.category ? String(args.category) : null;
  // 分类：假数据只有几种分类，其余的按编号挑一部分，看得出「筛过了」
  const inCategory = (h: ReturnType<typeof fakeHit>, i: number) =>
    !category || h.displayCategories.includes(category) || i % 3 === 0;
  const matched = (query ? all.filter((h) => h.title.toLowerCase().includes(query)) : all).filter(
    inCategory,
  );
  const sort = String(args.sort ?? "relevance");
  const time = (iso: string) => Date.parse(iso);
  const sorted =
    sort === "updated"
      ? [...matched].sort((a, b) => time(b.updated) - time(a.updated))
      : sort === "newest"
        ? [...matched].sort((a, b) => time(b.published) - time(a.published))
        : sort === "downloads"
          ? [...matched].sort((a, b) => b.downloads - a.downloads)
          : matched;
  return { hits: sorted.slice(offset, offset + PAGE), total: sorted.length, offset };
};

// 服务器：一半要先装服务器自己的整合包
const serverPage = (args: Record<string, unknown>) => {
  const page = fakePage("modrinth", { ...args, kind: "server" });
  return {
    ...page,
    hits: page.hits.map((hit, i) => ({
      ...hit,
      side: null,
      server: {
        address: `${hit.slug}.example.net`,
        playersOnline: i % 5 === 4 ? null : 1200 - i * 37,
        playersMax: i % 5 === 4 ? null : 5000,
        gameVersions: ["1.21.1", "1.21", "1.20.1"],
        modpackVersion: i % 2 === 0 ? `pack-${i}` : null,
        modpackProject: i % 2 === 0 ? hit.projectId : null,
      },
    })),
  };
};

/** 实例多人游戏列表里已有的服务器 */
let joinedServers: { name: string; address: string }[] = [
  { name: "Sodium", address: "sodium.example.net" },
  { name: "家里的服务器", address: "192.168.1.20:25565" },
  { name: "远方的服务器", address: "far.example.org" },
];

/** 服务器状态：地址里带 192.168 的连不上，far 开头的延迟高，其余按地址算一个人数 */
function fakeServerStatus(address: string) {
  if (address.includes("192.168")) return { kind: "offline" as const, reason: "refused" as const };
  const seed = Array.from(address).reduce((n, c) => n + c.charCodeAt(0), 0);
  return {
    kind: "online" as const,
    latencyMs: address.startsWith("far") ? 320 : 30 + (seed % 90),
    playersOnline: seed % 300,
    playersMax: 500,
    version: "Paper 1.21.1",
    motd: "欢迎来玩\n生存 · 空岛 · 小游戏",
    favicon: null,
  };
}

const screenshots = Array.from({ length: 9 }, (_, i) => ({
  url: worldShot,
  name: `2026-11-${String(12 - i).padStart(2, "0")}_20.1${i}.0${i}.png`,
  takenAt: now - (i * 9 + 1) * HOUR,
  size: 1_420_000 + i * 85_000,
  width: 1920,
  height: 1080,
}));

const mods = [
  "Sodium",
  "Iris Shaders",
  "Jade",
  "Waystones",
  "Architectury API",
  "Balm",
  "AppleSkin",
];

let favoriteItems: { kind: string; hit: unknown; addedAt: number }[] = [];

// 启动记录：一次崩溃（有崩溃报告）、一次正常、一次被结束、一次没启动起来
const recordMods = mods.map((title, i) => ({
  title,
  version: `${1 + i}.0.${i}`,
  fileName: `${title.toLowerCase().replace(/ /g, "-")}.jar`,
  enabled: i !== 2,
  source: i % 3 === 2 ? "file" : "modrinth",
}));
const record = (
  id: string,
  minutesAgo: number,
  minutes: number,
  outcome: string,
  extra: Record<string, unknown> = {},
) => ({
  id,
  startedAt: now - minutesAgo * 60_000,
  endedAt: now - (minutesAgo - minutes) * 60_000,
  gameVersion: "1.21.1",
  loader: "NeoForge 21.1.265",
  javaPath: String.raw`C:\Games\Lumi\.minecraft\.mcl-java\java-runtime-delta\bin\javaw.exe`,
  javaVersion: "21.0.7",
  memoryMb: 6144,
  quickPlay: { kind: "world", folder: DEMO_WORLD_FOLDER },
  mods: recordMods,
  outcome,
  exitCode: 0,
  reachedWorld: true,
  reachedMainMenu: outcome !== "failed",
  auxiliaryLoaders: [] as string[],
  jvmArgs: [] as string[],
  classpathSummary:
    outcome === "failed"
      ? null
      : {
          asmVersion: "9.7.1",
          duplicateResolvedCount: 0,
          totalLibraries: 48,
          resolvedConflicts: [],
        },
  timings:
    outcome === "failed"
      ? {
          prepareMs: 310,
          spawnToWindowMs: null,
          spawnToMenuMs: null,
          spawnToWorldMs: null,
        }
      : {
          prepareMs: 620,
          spawnToWindowMs: 1450,
          spawnToMenuMs: 7800,
          spawnToWorldMs: outcome === "exited" ? 11200 : null,
        },
  logWarnings: outcome === "crashed" ? ["Mixin transformation warning"] : [],
  error: null,
  hasCrashReport: false,
  hasHsErr: false,
  errorCode: null,
  logLines: 3,
  omittedLines: 0,
  ...extra,
});
const records = [
  record("1763000000000-aa11bb", 25, 1, "crashed", {
    exitCode: -1,
    reachedWorld: false,
    hasCrashReport: true,
  }),
  record("1762990000000-cc22dd", 26 * 60, 42, "exited"),
  record("1762980000000-ee33ff", 3 * 24 * 60, 95, "stopped", { quickPlay: null }),
  record("1762970000000-gg44hh", 4 * 24 * 60, 0, "failed", {
    javaVersion: null,
    memoryMb: null,
    reachedWorld: false,
    reachedMainMenu: false,
    classpathSummary: null,
    logLines: 0,
    mods: [],
    error: "下载 Java 失败：网络连接超时，请检查网络后重试",
  }),
];
const recordLog = (id: string) =>
  id.startsWith("1763000000000")
    ? [
        {
          level: "info",
          thread: "main",
          message: "ModLauncher running: args [--username, LumiPlayer]",
        },
        { level: "info", thread: "Render thread", message: "Setting user: LumiPlayer" },
        {
          level: "warn",
          thread: "Render thread",
          message: "Missing sound for event: crashtest:boom",
        },
        ...Array.from({ length: 60 }, (_, i) => ({
          level: i % 7 === 0 ? "warn" : "info",
          thread: "modloading-worker-0",
          message: `Loading mod ${mods[i % mods.length]} (${i})`,
        })),
        {
          level: "error",
          thread: "Render thread",
          message:
            "Crash test mod says boom\njava.lang.RuntimeException: boom\n\tat crashtest.CrashTest.onTick(CrashTest.java:12)",
        },
        {
          level: "fatal",
          thread: "Render thread",
          message:
            "#@!@# Game crashed! Crash report saved to: #@!@# crash-reports\\crash-2026-11-12_15.00.00-client.txt",
        },
      ]
    : [
        { level: "info", thread: "Render thread", message: "Setting user: LumiPlayer" },
        { level: "info", thread: "Render thread", message: "Sound engine started" },
        { level: "info", thread: "Server thread", message: "Stopping server" },
      ];

// 核对界面用：preview.html?theme=dark&fx=lite 直接切深浅色和画面效果，&accent=fixed 让主色不跟世界封面变，
// 再加 &hue=350&chroma=0.148 指定固定主色的色相和彩度（截图脚本靠它）
const query = previewQuery;
const queryNumber = (key: string, fallback: number) => {
  const value = Number(query.get(key));
  return query.has(key) && Number.isFinite(value) ? value : fallback;
};
let settings = {
  schemaVersion: 2,
  appearance: {
    theme: query.get("theme") ?? "light",
    reduceMotion: query.get("motion") === "reduce",
    autoCover: true,
    accentFollowWorld: query.get("accent") !== "fixed",
    accentHue: queryNumber("hue", 245),
    accentChroma: queryNumber("chroma", 0.15),
    effects: query.get("fx") ?? "auto",
    uiScalePercent: 100,
  },
  download: {
    dohEnabled: true,
    sourcePolicy: "officialOnly",
    concurrencyMode: "auto",
    maxConcurrency: 32,
    segmentMode: "auto",
    maxSegmentsPerFile: 16,
    diskWriteMode: "auto",
    maxDiskWriters: 12,
    speedLimitKibPerSec: 0,
    meteredPolicy: "warn",
    meteredSpeedLimitKibPerSec: 2048,
    localReuseEnabled: true,
    customDohUrl: null,
    customMirrorRoot: null,
    modrinthFallbackMirror: false,
    moveClaimedFiles: false,
    preferredPlatform: "modrinth",
    autoDependencies: true,
    appendChineseNameOnDownload: true,
    preserveLocalAffixesOnUpdate: true,
    claimFolder: null,
    proxy: { mode: "system", scheme: "http", host: "", port: 7890 },
  },
  game: {
    memoryAuto: true,
    maxMemoryMb: 4096,
    directory: null,
    gcPreset: "auto",
    jvmArgs: "",
    gameArgs: "",
    highPerformanceGpu: true,
    releaseWebviewWhilePlaying: false,
    defaultLanguage: "followLauncher",
    afterLaunch: "keep",
    refocusOnExit: true,
    window: { mode: "default", width: 1280, height: 720 },
    envVars: [] as { name: string; value: string }[],
    hooks: { preLaunch: "", postExit: "" },
    customWindowTitle: "",
    discordRpc: false,
  },
  worlds: {
    autoBackup: false,
    keepBackups: 3,
    backupDir: null as string | null,
    albumEnabled: true,
  },
  sync: {
    enabled: false,
    options: true,
    optionsCategories: {
      keybinds: true,
      audio: true,
      video: false,
      accessibility: true,
    },
    servers: true,
    resourcePacks: false,
    shaderPacks: false,
    commandHistory: false,
    hotbar: false,
  },
  link: {
    privacyMode: false,
    directOnly: false,
    nodeRegion: "auto",
    maxPlayers: 8,
    customNodes: [],
  },
  language: {
    machineTranslateEnabled: true,
    translationProvider: "auto",
    translationTarget: "followLauncher",
  },
  autoCheckUpdates: true,
  telemetryEnabled: true,
};
let previewCacheBytes = 148_500_000;
let previewCacheFiles = 342;
let previewUnusedVersions = [
  { id: "1.19.4", bytes: 24_600_000 },
  { id: "1.20.4-fabric-0.15.11", bytes: 4_100_000 },
];

let previewSharedOptions: Record<string, string> = {
  fov: "0.25",
  renderDistance: "16",
  maxFps: "140",
  soundCategory_master: "0.80",
  lang: "zh_cn",
  "key_key.sprint": "key.keyboard.left.control",
};
let previewSharedServers = [
  { name: "微光生存服", address: "play.lumi.example" },
  { name: "晴空牧场服", address: "pastures.lumi.example" },
];
let previewSharedPacks: Record<string, { name: string; isDir: boolean; bytes: number }[]> = {
  resourcePacks: [{ name: "Faithful-32x.zip", isDir: false, bytes: 18_400_000 }],
  shaderPacks: [{ name: "ComplementaryReimagined_r5.4.zip", isDir: false, bytes: 320_000 }],
};
let previewSharedCommands: string[] = ["/gamemode creative", "/time set day", "/weather clear"];
let previewSharedHotbarBytes: number | null = 4_096;

// 实例自己的设置、导出、复制、删除
type Overrides = {
  memory: { auto: boolean; maxMemoryMb: number } | null;
  javaId: string | null;
  launch: { gcPreset: string; jvmArgs: string; gameArgs: string } | null;
  window: { mode: string; width: number; height: number } | null;
  envVars: { name: string; value: string }[] | null;
  syncDisabled: boolean;
  hooks: { preLaunch: string; postExit: string } | null;
  customWindowTitle: string | null;
  preferIpv4: boolean;
};
const instanceOverrides = new Map<string, Overrides>([
  [
    "Gearworks",
    {
      memory: { auto: false, maxMemoryMb: 8192 },
      javaId: null,
      launch: null,
      window: null,
      envVars: null,
      syncDisabled: false,
      hooks: null,
      customWindowTitle: null,
      preferIpv4: false,
    },
  ],
]);
const noOverrides: Overrides = {
  memory: null,
  javaId: null,
  launch: null,
  window: null,
  envVars: null,
  syncDisabled: false,
  hooks: null,
  customWindowTitle: null,
  preferIpv4: false,
};

/** 假任务：两秒里分十步跑完，结束时调 `onDone`（导出、复制用） */
function fakeJob(key: string, title: string, onDone?: () => void): string {
  const id = `job-${key}-${Date.now()}`;
  const startedAt = Date.now();
  const total = 180_000_000;
  const running = (state: string) => state === "running";
  const job = (state: string, done: number) => ({
    id,
    key,
    title,
    state,
    progress: { done, total, unit: "bytes", message: "打包" },
    error: null,
    startedAt,
    finishedAt: running(state) ? null : Date.now(),
    source: key.startsWith("content:") ? "modrinth" : "local",
    instanceId:
      key.startsWith("instance-create:import:") && running(state)
        ? null
        : (key.split(":")[1] ?? null),
    iconUrl: null,
    steps: [{ label: "打包", at: startedAt }],
    speed: running(state) && done > 0 ? 18_000_000 : null,
    eta: running(state) && done > 0 ? (total - done) / 18_000_000 : null,
    retryable: key.startsWith("content:"),
    fallbacks: 0,
    failedCount: 0,
    reusedBytes: 0,
    reusedFiles: 0,
    diagnosis: null,
  });
  for (let i = 0; i < 10; i += 1) {
    setTimeout(() => emitPreview("job-updated", job("running", (total * i) / 10)), 50 + i * 200);
  }
  setTimeout(() => {
    onDone?.();
    emitPreview("job-updated", job("succeeded", total));
  }, 2100);
  return id;
}

/** 假启动：准备 1.5 秒 → 启动中 → 加载 → 主菜单 → 正在连接服务器 → 进了世界；点「结束」就退出 */
const fakeRuns = new Map<string, number[]>();
function fakeLaunch(instanceId: string) {
  const startedAt = Date.now();
  const session = (state: Record<string, unknown>) => ({
    instanceId,
    state,
    startedAt,
    error: null,
    recordId: null,
  });
  const jobId = `job-launch-${startedAt}`;
  const job = (state: string) => ({
    id: jobId,
    key: `launch:${instanceId}`,
    title: `准备启动 ${instanceId}`,
    state,
    progress: { done: 0, total: null, unit: "bytes", message: "补齐文件" },
    error: null,
    startedAt,
    finishedAt: state === "running" ? null : Date.now(),
    source: "game",
    instanceId,
    iconUrl: null,
    steps: [],
    speed: null,
    eta: null,
    retryable: false,
    fallbacks: 0,
    failedCount: 0,
    reusedBytes: 0,
    reusedFiles: 0,
    diagnosis: null,
  });
  emitPreview("job-updated", job("running"));
  emitPreview("session-updated", session({ kind: "starting" }));
  const steps: [number, () => void][] = [
    [1500, () => emitPreview("job-updated", job("succeeded"))],
    [3000, () => emitPreview("session-updated", session({ kind: "loading" }))],
    [4500, () => emitPreview("session-updated", session({ kind: "mainMenu" }))],
    [5500, () => emitPreview("session-updated", session({ kind: "connecting" }))],
    [9000, () => emitPreview("session-updated", session({ kind: "inWorld" }))],
  ];
  fakeRuns.set(
    instanceId,
    steps.map(([ms, step]) => window.setTimeout(step, ms)),
  );
  return { jobId, startedAt, session, job };
}
const fakeSessions = new Map<string, ReturnType<typeof fakeLaunch>>();

function exportPreview(id: string) {
  const instance = instances.find((i) => i.id === id);
  const items = [
    {
      key: "mods/sodium-fabric-0.6.5.jar",
      label: "sodium-fabric-0.6.5.jar",
      group: "mods",
      folder: false,
      size: 1_240_000,
      defaultOn: true,
      disabled: false,
      isContentFile: true,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    {
      key: "mods/iris-fabric-1.8.1.jar",
      label: "iris-fabric-1.8.1.jar",
      group: "mods",
      folder: false,
      size: 2_680_000,
      defaultOn: true,
      disabled: false,
      isContentFile: true,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    {
      key: "mods/appleskin-local-3.0.9.jar",
      label: "appleskin-local-3.0.9.jar",
      group: "mods",
      folder: false,
      size: 840_000,
      defaultOn: true,
      disabled: false,
      isContentFile: true,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    {
      key: "mods/old-tweaks.jar.disabled",
      label: "old-tweaks.jar",
      group: "disabledMods",
      folder: false,
      size: 420_000,
      defaultOn: false,
      disabled: true,
      isContentFile: true,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    {
      key: "resourcepacks/Stay_True.zip",
      label: "Stay_True.zip",
      group: "resourcePacks",
      folder: false,
      size: 14_200_000,
      defaultOn: true,
      disabled: false,
      isContentFile: true,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    {
      key: "shaderpacks/ComplementaryReimagined_r5.4.zip",
      label: "ComplementaryReimagined_r5.4.zip",
      group: "shaderPacks",
      folder: false,
      size: 620_000,
      defaultOn: true,
      disabled: false,
      isContentFile: true,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    {
      key: "shaderpacks/ComplementaryReimagined_r5.4.zip.txt",
      label: "ComplementaryReimagined_r5.4.zip.txt",
      group: "shaderPacks",
      folder: false,
      size: 900,
      defaultOn: true,
      disabled: false,
      isContentFile: false,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    {
      key: "config/sodium-options.json",
      label: "sodium-options.json",
      group: "modConfigs",
      folder: false,
      size: 3_200,
      defaultOn: true,
      disabled: false,
      isContentFile: false,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    {
      key: "config/jei/bookmarks.ini",
      label: "bookmarks.ini",
      group: "privacy",
      folder: false,
      size: 4_800,
      defaultOn: false,
      disabled: false,
      isContentFile: false,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    {
      key: "kubejs/server_scripts/recipes.js",
      label: "recipes.js",
      group: "modConfigs",
      folder: false,
      size: 18_400,
      defaultOn: true,
      disabled: false,
      isContentFile: false,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    {
      key: "options.txt",
      label: "options.txt",
      group: "gameOptions",
      folder: false,
      size: 4_050,
      defaultOn: true,
      disabled: false,
      isContentFile: false,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    {
      key: "journeymap",
      label: "journeymap/",
      group: "privacy",
      folder: true,
      size: 286_000_000,
      defaultOn: false,
      disabled: false,
      isContentFile: false,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    {
      key: "servers.dat",
      label: "servers.dat",
      group: "privacy",
      folder: false,
      size: 2_048,
      defaultOn: false,
      disabled: false,
      isContentFile: false,
      modrinthLinked: false,
      curseforgeLinked: false,
    },
    ...(id === DEMO_INSTANCE_ID
      ? [
          {
            key: `saves/${DEMO_WORLD_FOLDER}`,
            label: isEnPreview ? "Starlight Valley" : "星光山谷",
            group: "worlds",
            folder: true,
            size: 38_000_000,
            defaultOn: false,
            disabled: false,
            isContentFile: false,
            modrinthLinked: false,
            curseforgeLinked: false,
          },
          {
            key: "saves/Voidblock",
            label: "Voidblock 空岛",
            group: "worlds",
            folder: true,
            size: 12_500_000,
            defaultOn: false,
            disabled: false,
            isContentFile: false,
            modrinthLinked: false,
            curseforgeLinked: false,
          },
        ]
      : []),
  ];
  return {
    token: `preview-export-${Date.now()}`,
    preview: {
      name: instance?.name ?? id,
      gameVersion: instance?.gameVersion ?? "1.21.1",
      loader: instance?.loader ?? null,
      recommendedMemoryMb: 4096,
      patchCount: 1,
      hasNotes: true,
      curseforgeAvailable: true,
      items,
    },
  };
}

// 内存与 Java：控制台里 `__previewMemory(3000)` 把「可用」改成 3000 MB，看内存不够的提示
const TOTAL_MB = 32_563;
let availableMb = 9_400;
/** 每个实例的模组数（「齿轮工坊」136 个，可用 4.5 GB 时自动模式想要 5.5 GB、给不够） */
const modCounts: Record<string, number> = {
  [DEMO_INSTANCE_ID]: 12,
  "Sunny Pastures [NeoForge]": 73,
  Gearworks: 136,
  Optimization: 40,
};
function memoryCheck(instanceId: string) {
  const mods = modCounts[instanceId] ?? 0;
  const auto = settings.game.memoryAuto;
  const half = TOTAL_MB / 2;
  const spare = Math.max(256, Math.floor((availableMb - 1024) / 256) * 256);
  const wanted = auto
    ? Math.floor(Math.min(Math.min(2560 + 24 * mods, 16384), half) / 256) * 256
    : settings.game.maxMemoryMb;
  const autoGive = Math.max(Math.min(wanted, spare), 2048);
  return {
    auto,
    mods,
    wantedMb: wanted,
    fromPack: false,
    spareMb: spare,
    totalMb: TOTAL_MB,
    availableMb,
    enough: wanted <= availableMb - 1024,
    fallbackMb: auto ? autoGive : Math.min(Math.max(spare, 2048), wanted),
  };
}
type PreviewJava = {
  id: string;
  major: number;
  version: string;
  vendor: string | null;
  is64bit: boolean;
  origin: "downloaded" | "manual" | "official" | "system";
  location: string;
};
let javas: PreviewJava[] = [
  {
    id: "a1b2c3d4e5f6",
    major: 21,
    version: "21.0.7",
    vendor: "Microsoft",
    is64bit: true,
    origin: "downloaded",
    location: String.raw`C:\Games\Lumi\.minecraft\.mcl-java\java-runtime-delta`,
  },
  {
    id: "b2c3d4e5f6a1",
    major: 21,
    version: "21.0.3",
    vendor: "Eclipse Adoptium",
    is64bit: true,
    origin: "system",
    location: String.raw`C:\Program Files\Eclipse Adoptium\jdk-21.0.3.9-hotspot`,
  },
  {
    id: "c3d4e5f6a1b2",
    major: 17,
    version: "17.0.15",
    vendor: "Microsoft",
    is64bit: true,
    origin: "official",
    location: String.raw`C:\Users\Player\AppData\Roaming\.minecraft\runtime\java-runtime-gamma`,
  },
  {
    id: "d4e5f6a1b2c3",
    major: 8,
    version: "1.8.0_451",
    vendor: "Oracle Corporation",
    is64bit: false,
    origin: "manual",
    location: String.raw`D:\Java\jre1.8.0_451`,
  },
];
const javaDefaults = new Map<number, string>();
function javaOverview() {
  return {
    systemIgnored: false,
    entries: javas.map((j) => ({
      ...j,
      chosen: javaDefaults.get(j.major) === j.id,
      auto: javas.find((other) => other.major === j.major)?.id === j.id,
      securityWarning: false,
    })),
  };
}

// 拖文件进窗口：控制台里 `__previewDrop()` 模拟拖进来一批，`__previewDrop("pack")` 只拖一个整合包，
// `__previewHover(true)` 显示「松手导入」那一层
const droppedSample = [
  {
    token: "d-ok",
    name: "jei-1.21.1-neoforge-19.21.jar",
    kind: "mod",
    problem: null,
    title: "Just Enough Items",
    version: "19.21.0",
    icon: pastureIcon,
    size: 1_400_000,
  },
  {
    token: "d-fabric",
    name: "sodium-fabric-0.6.5.jar",
    kind: "mod",
    problem: null,
    title: "Sodium",
    version: "0.6.5",
    icon: null,
    size: 1_100_000,
  },
  {
    token: "d-old",
    name: "jade-1.21.1-15.9.jar",
    kind: "mod",
    problem: null,
    title: "Jade",
    version: "15.9.0",
    icon: null,
    size: 820_000,
  },
  {
    token: "d-same",
    name: "appleskin-neoforge-3.0.5.jar",
    kind: "mod",
    problem: null,
    title: "AppleSkin",
    version: "3.0.5",
    icon: null,
    size: 120_000,
  },
  {
    token: "d-pack",
    name: "Faithful 32x.zip",
    kind: "resourcePack",
    problem: null,
    title: null,
    version: null,
    icon: null,
    size: 6_200_000,
  },
  {
    token: "d-data",
    name: "更多合成表.zip",
    kind: "dataPack",
    problem: null,
    title: null,
    version: null,
    icon: null,
    size: 40_000,
  },
  {
    token: "d-world",
    name: "空岛生存.zip",
    kind: "world",
    problem: null,
    title: "空岛生存",
    version: null,
    icon: null,
    size: 3_500_000,
  },
  {
    token: "d-installer",
    name: "neoforge-21.1.265-installer.jar",
    kind: "unknown",
    problem: "installer",
    title: null,
    version: null,
    icon: null,
    size: 9_800_000,
  },
  {
    token: "d-image",
    name: "截图.png",
    kind: "unknown",
    problem: "image",
    title: null,
    version: null,
    icon: null,
    size: 800_000,
  },
  {
    token: "d-minecraft",
    name: ".minecraft",
    kind: "unknown",
    problem: "gameDir",
    title: null,
    version: null,
    icon: null,
    size: 0,
    folder: { kind: "gameRoot", root: foundRoots[0], linked: false },
  },
];
// `__previewDrop("minecraft")`：只拖进来一个别家的 .minecraft（不弹「装到哪」，直接问挂不挂）
const droppedGameRoot = droppedSample.filter((d) => d.token === "d-minecraft");
// `__previewDrop("bundle")`：一包东西（懒人包），先「正在看看是什么」一秒，再拆出四十多样
const bundleName = "懒人包-生存必备.zip";
const droppedBundle = [
  ...Array.from({ length: 40 }, (_, i) => ({
    token: `b-mod-${i}`,
    name: `mod-${i + 1}-neoforge-1.21.1.jar`,
    kind: "mod",
    problem: null,
    title: `示例模组 ${i + 1}`,
    version: `1.${i}.0`,
    icon: i % 3 === 0 ? pastureIcon : null,
    size: 300_000 + i * 20_000,
    from: bundleName,
  })),
  {
    token: "b-shader",
    name: "ComplementaryReimagined_r5.9.3.zip",
    kind: "shader",
    problem: null,
    title: null,
    version: null,
    icon: null,
    size: 1_200_000,
    from: bundleName,
  },
  {
    token: "b-world",
    name: "空岛",
    kind: "world",
    problem: null,
    title: "空岛",
    version: null,
    icon: null,
    size: 0,
    from: bundleName,
  },
  {
    token: "b-schematic",
    name: "基地.litematic",
    kind: "schematic",
    problem: null,
    title: null,
    version: null,
    icon: null,
    size: 54_000,
    from: bundleName,
  },
  {
    token: "b-nested",
    name: "备用模组.zip",
    kind: "unknown",
    problem: "nestedBundle",
    title: null,
    version: null,
    icon: null,
    size: 8_000_000,
    from: bundleName,
  },
];
const droppedPack = [
  {
    token: "d-modpack",
    name: "Sunny Pastures.mrpack",
    kind: "modpack",
    problem: null,
    title: null,
    version: null,
    icon: null,
    size: 2_300_000,
  },
];

/** 下载历史的假数据：几种来源、几种结果，失败的带步骤、能重试 */
const minute = 60_000;
const pastJob = (
  id: string,
  over: Record<string, unknown> & { startedAt: number; finishedAt: number },
) => ({
  id,
  key: `preview:${id}`,
  title: id,
  state: "succeeded",
  progress: { done: 1, total: 1, unit: "items", message: null },
  error: null,
  source: "other",
  instanceId: null,
  iconUrl: null,
  steps: [],
  speed: null,
  eta: null,
  retryable: false,
  fallbacks: 0,
  failedCount: 0,
  reusedBytes: 0,
  reusedFiles: 0,
  diagnosis: null,
  ...over,
});
let previewHistory = (() => {
  const now = Date.now();
  const hour = 60 * minute;
  return [
    pastJob("past-sodium", {
      key: `content:${DEMO_INSTANCE_ID}:AANobbMI`,
      title: "安装 Sodium",
      source: "modrinth",
      instanceId: DEMO_INSTANCE_ID,
      progress: { done: 1_292_934, total: 1_292_934, unit: "bytes", message: "放进实例" },
      startedAt: now - 42 * minute,
      finishedAt: now - 42 * minute + 9000,
      steps: [
        { label: "下载", at: now - 42 * minute },
        { label: "放进实例", at: now - 42 * minute + 8000 },
      ],
      retryable: true,
    }),
    pastJob("past-pack", {
      key: "modpack-import:modrinth:1KVo5zza",
      title: "安装整合包 Fabulously Optimized",
      state: "failed",
      source: "modrinth",
      error: "有 3 个文件下载失败（服务器返回 503）",
      progress: {
        done: 61_000_000,
        total: 98_000_000,
        unit: "bytes",
        message: "下载整合包文件 81/84",
      },
      startedAt: now - 3 * hour,
      finishedAt: now - 3 * hour + 4 * minute,
      steps: [
        { label: "下载整合包", at: now - 3 * hour },
        { label: "检查整合包", at: now - 3 * hour + 20_000 },
        { label: "下载加载器依赖", at: now - 3 * hour + 30_000 },
        { label: "下载整合包文件", at: now - 3 * hour + 90_000 },
      ],
      retryable: true,
    }),
    pastJob("past-create", {
      key: "instance-create:新的生存",
      title: "新建实例 新的生存",
      state: "cancelled",
      source: "game",
      progress: {
        done: 120_000_000,
        total: 640_000_000,
        unit: "bytes",
        message: "补全游戏文件 812/3998",
      },
      startedAt: now - 26 * hour,
      finishedAt: now - 26 * hour + 2 * minute,
      steps: [{ label: "补全游戏文件", at: now - 26 * hour + 5000 }],
      retryable: true,
      fallbacks: 3,
    }),
    pastJob("past-interrupted", {
      key: "modpack-import:file:我的整合包",
      title: "导入整合包 我的整合包",
      state: "interrupted",
      source: "local",
      progress: {
        done: 30_000_000,
        total: 210_000_000,
        unit: "bytes",
        message: "下载整合包文件 40/212",
      },
      startedAt: now - 30 * hour,
      finishedAt: now - 30 * hour + 3 * minute,
      steps: [{ label: "下载整合包文件", at: now - 30 * hour + 3 * minute }],
      retryable: true,
    }),
    pastJob("past-java", {
      key: "java:21",
      title: "下载 Java 21",
      source: "java",
      progress: { done: 52_000_000, total: 52_000_000, unit: "bytes", message: null },
      startedAt: now - 48 * hour,
      finishedAt: now - 48 * hour + 40_000,
      steps: [{ label: "下载 Java 21", at: now - 48 * hour }],
      retryable: true,
    }),
    pastJob("past-gone", {
      key: "content:旧实例:abc",
      title: "安装 Lithium",
      source: "modrinth",
      instanceId: "旧实例",
      progress: { done: 700_000, total: 700_000, unit: "bytes", message: null },
      startedAt: now - 60 * hour,
      finishedAt: now - 60 * hour + 4000,
    }),
    pastJob("past-backup", {
      key: `backup:${DEMO_INSTANCE_ID}:${DEMO_WORLD_FOLDER}`,
      title: isEnPreview ? "Back up Starlight Valley" : "备份世界「星光山谷」",
      source: "local",
      instanceId: DEMO_INSTANCE_ID,
      progress: { done: 31_000_000, total: 31_000_000, unit: "bytes", message: null },
      startedAt: now - 72 * hour,
      finishedAt: now - 72 * hour + 6000,
    }),
  ];
})();

// 地址带 `?onboarding` 走首次引导，带 `?authUnavailable` 模拟 Microsoft 登录不可用。
// 假皮肤是画出来的（头、身体、手臂、腿各一个颜色），只在预览页用
function fakeSkin(arm: [number, number, number], slim: boolean): string {
  const canvas = document.createElement("canvas");
  canvas.width = 64;
  canvas.height = 64;
  const ctx = canvas.getContext("2d");
  if (!ctx) return "";
  const fill = (rgb: [number, number, number], x: number, y: number, w: number, h: number) => {
    ctx.fillStyle = `rgb(${rgb.join(",")})`;
    ctx.fillRect(x, y, w, h);
  };
  fill([236, 190, 150], 0, 0, 32, 16);
  fill([70, 50, 40], 0, 0, 32, 4);
  fill([70, 50, 40], 8, 8, 8, 2);
  fill([30, 30, 120], 9, 12, 2, 1);
  fill([30, 30, 120], 13, 12, 2, 1);
  fill([40, 170, 90], 16, 16, 24, 16);
  fill([40, 50, 140], 0, 16, 16, 16);
  fill([40, 50, 140], 16, 48, 16, 16);
  fill(arm, 40, 16, slim ? 14 : 16, 16);
  fill(arm, 32, 48, slim ? 14 : 16, 16);
  return canvas.toDataURL("image/png");
}
const previewSkins: Record<string, string> = {
  "skin-b": fakeSkin([250, 140, 20], true),
};
const previewGuestSkins: Record<string, string> = {
  "1c1a3a4e000040008000000000000011": fakeSkin([64, 180, 220], true),
  "1c1a3a4e000040008000000000000012": fakeSkin([145, 92, 220], false),
};
const previewParams = new URLSearchParams(location.search);
const previewUpdateParam = previewParams.get("updater");
const previewUpdateMode: UpdateMode =
  previewUpdateParam === "installed" || previewUpdateParam === "portable"
    ? previewUpdateParam
    : "disabled";
const previewUpdate: UpdateOffer = {
  version: "0.7.0",
  notes: "修复了启动时的显示问题。\n改善了实例列表的滚动表现。",
};
let previewOnboarding = previewParams.has("onboarding");
const previewMicrosoftAvailable = !previewParams.has("authUnavailable");
let previewAuthError: string | null = null;
let cancelPreviewLogin: (() => void) | null = null;
const microsoftAccount: AccountView = {
  id: "acc-microsoft",
  name: "LumiPlayer",
  uuid: "1c1a3a4e-0000-4000-8000-000000000003",
  hasSkin: true,
  skinModel: "slim",
  skinHash: "skin-b",
  capes: [],
};
let previewAccounts: AccountView[] =
  previewOnboarding || !previewMicrosoftAvailable ? [] : [microsoftAccount];
let previewSelected: string | null = previewAccounts[0]?.id ?? null;
const previewAccountState = (): AccountsState => ({
  selected: previewSelected,
  accounts: previewAccounts,
  onboarding: previewOnboarding,
  microsoftAvailable: previewMicrosoftAvailable,
  security: {
    vaultKind: "windowsCredentialManager",
    vaultPersistent: true,
    pkceMethod: "S256",
    responseMode: "form_post",
    sessionPipe: true,
    callbackMode: "dualstack-localhost",
  },
  health: Object.fromEntries(
    previewAccounts.map((a) => [
      a.id,
      { status: "ready", verifiedAtMs: Date.now() - 30_000, errorCode: null },
    ]),
  ),
});
const previewAuthFailure = (code: string) => ({
  code,
  message: "预览页模拟 Microsoft 登录状态",
  detail: null,
});
const accountHandlers: Record<string, (args: Record<string, unknown>) => unknown> = {
  accounts_list: previewAccountState,
  accounts_skin: (args) => {
    const hash = previewAccounts.find((a) => a.id === args.accountId)?.skinHash;
    return hash ? (previewSkins[hash] ?? null) : null;
  },
  accounts_cape_texture: () => null,
  accounts_select: (args) => {
    const account = previewAccounts.find((a) => a.id === args.accountId);
    if (!account) throw { code: "accounts.not_found", message: "找不到这个账户", detail: null };
    previewSelected = account.id;
    return null;
  },
  accounts_remove: (args) => {
    previewAccounts = previewAccounts.filter((a) => a.id !== args.accountId);
    if (previewSelected === args.accountId) previewSelected = previewAccounts[0]?.id ?? null;
    return previewAccountState();
  },
  accounts_microsoft_login: () => {
    if (!previewMicrosoftAvailable) throw previewAuthFailure("auth.app_unavailable");
    if (cancelPreviewLogin) throw previewAuthFailure("auth.login_in_progress");
    return new Promise<AccountsState>((resolve, reject) => {
      emitPreview("auth-progress-updated", { stage: "waitingBrowser", expiresInSecs: 300 });
      const timer = window.setTimeout(() => {
        cancelPreviewLogin = null;
        if (previewAuthError) {
          reject(previewAuthFailure(previewAuthError));
          return;
        }
        if (!previewAccounts.some((account) => account.id === microsoftAccount.id)) {
          previewAccounts = [...previewAccounts, microsoftAccount];
        }
        previewSelected = microsoftAccount.id;
        resolve(previewAccountState());
      }, 800);
      cancelPreviewLogin = () => {
        window.clearTimeout(timer);
        cancelPreviewLogin = null;
        reject(previewAuthFailure("auth.cancelled"));
      };
    });
  },
  accounts_microsoft_reopen_browser: () => null,
  accounts_microsoft_copy_url: () => null,
  accounts_microsoft_cancel: () => {
    if (!cancelPreviewLogin) return false;
    cancelPreviewLogin();
    return true;
  },
  accounts_prewarm: () => ({ status: "ready", verifiedAtMs: Date.now(), errorCode: null }),
  accounts_skin_refresh: previewAccountState,
  accounts_skin_upload: previewAccountState,
  accounts_skin_reset: previewAccountState,
  accounts_cape_set: previewAccountState,
  accounts_finish_onboarding: () => {
    previewOnboarding = false;
    return null;
  },
  accounts_restart_onboarding: () => {
    previewOnboarding = true;
    return null;
  },
};

const handlers: Record<string, (args: Record<string, unknown>) => unknown> = {
  ...accountHandlers,
  // ?updater=installed 或 ?updater=portable，预览无需联网和安装。
  updates_mode: () => previewUpdateMode,
  updates_check: () => (previewUpdateMode === "installed" ? previewUpdate : null),
  updates_install: async (args) => {
    if (previewUpdateMode !== "installed" || args.version !== previewUpdate.version) {
      throw { code: "updates.recheck", message: "没有匹配的更新，请重新检查。", detail: null };
    }
    const total = 32_000_000;
    for (const fraction of [0.25, 0.5, 0.75, 1]) {
      await new Promise((resolve) => window.setTimeout(resolve, 250));
      emitPreview("update-progress", {
        downloaded: total * fraction,
        total,
        bytesPerSec: 2_800_000,
        sourceHost: "lumilauncher.org",
      });
    }
    return null;
  },
  jobs_history: () => previewHistory,
  jobs_clear_history: () => {
    previewHistory = [];
    return null;
  },
  jobs_remove: (args) => {
    previewHistory = previewHistory.filter((j) => j.id !== args.id);
    return true;
  },
  jobs_retry: (args) => {
    const old = previewHistory.find((j) => j.id === args.id);
    previewHistory = previewHistory.filter((j) => j.id !== args.id);
    return fakeJob(old?.key ?? `content:${DEMO_INSTANCE_ID}:retry`, old?.title ?? "重试");
  },
  jobs_pause: () => true,
  jobs_resume: () => true,
  jobs_retry_failed: (args) => fakeJob(`retry:${String(args.jobId ?? "job")}`, "仅重试失败项"),
  net_runtime_status: () => ({
    seq: 1,
    timestampMs: Date.now(),
    speedBytesPerSec: 0,
    routeKind: "direct",
    routeLabel: "直连 (无代理)",
    proxyEpoch: 1,
    protocol: "h2",
    activeConnections: 0,
    maxConnections: 32,
    activeH2Streams: 0,
    activeH1Segments: 0,
    memBufferUsedBytes: 0,
    diskKind: "ssd",
    diskWritersActive: 0,
    diskWritersLimit: 12,
    diskQueueDepth: 0,
    diskWriteEwmaMs: 4,
    reusedBytes: 0,
    reusedFiles: 0,
    workSteals: 0,
    fallbacks: 0,
    metered: false,
    meteredThrottled: false,
    effectiveSpeedLimitKib: 0,
    recentEvents: [],
    activeDiagnosis: null,
    dohSummary: "阿里 DoH 32ms",
  }),
  net_test_proxy: () =>
    new Promise((resolve) =>
      setTimeout(
        () =>
          resolve({
            ok: true,
            latencyMs: 68,
            httpStatus: 204,
            error: null,
          }),
        450,
      ),
    ),
  net_apply_quick_fix: () => ({
    applied: true,
    message: "已自动应用建议配置",
    openSettingsSection: null,
    focusSettingId: null,
    retriedJobId: null,
  }),
  net_doh_test: () =>
    new Promise((resolve) =>
      setTimeout(
        () =>
          resolve([
            { name: "阿里 DoH", ms: 32, addresses: ["150.171.110.100"], error: null },
            { name: "Cloudflare DoH", ms: null, addresses: [], error: "超时" },
            {
              name: "系统 DNS",
              ms: 12,
              addresses: ["150.171.110.100", "150.171.109.100"],
              error: null,
            },
          ]),
        900,
      ),
    ),
  net_diagnostics: () =>
    new Promise((resolve) =>
      setTimeout(
        () =>
          resolve([
            {
              id: "microsoftAuth",
              host: "login.microsoftonline.com",
              status: "ok",
              httpStatus: 200,
              latencyMs: 148,
              error: null,
              httpVersion: "HTTP/2",
              failureCause: null,
            },
            {
              id: "mojang",
              host: "piston-meta.mojang.com",
              status: "ok",
              httpStatus: 200,
              latencyMs: 216,
              error: null,
              httpVersion: "HTTP/2",
              failureCause: null,
            },
            {
              id: "modrinth",
              host: "api.modrinth.com",
              status: "ok",
              httpStatus: 200,
              latencyMs: 184,
              error: null,
              httpVersion: "HTTP/2",
              failureCause: null,
            },
            {
              id: "curseforge",
              host: "api.curseforge.com",
              status: "ok",
              httpStatus: 403,
              latencyMs: 295,
              error: null,
              httpVersion: "HTTP/2",
              failureCause: null,
            },
            {
              id: "modrinthCdn",
              host: "cdn.modrinth.com",
              status: "ok",
              httpStatus: 404,
              latencyMs: 168,
              error: null,
              httpVersion: "H2",
              failureCause: null,
            },
            {
              id: "neoforgeMain",
              host: "maven.neoforged.net",
              status: "ok",
              httpStatus: 200,
              latencyMs: 260,
              error: null,
              httpVersion: "HTTP/2",
              failureCause: null,
            },
            {
              id: "neoforgeCdn",
              host: "neoforged.forgecdn.net",
              status: "ok",
              httpStatus: 200,
              latencyMs: 192,
              error: null,
              httpVersion: "HTTP/2",
              failureCause: null,
            },
            {
              id: "lumiUpdater",
              host: "lumilauncher.org",
              status: "ok",
              httpStatus: 200,
              latencyMs: 210,
              error: null,
              httpVersion: "H2",
              failureCause: null,
            },
          ]),
        700,
      ),
    ),
  claim_folder_info: () => ({ path: String.raw`C:\Users\玩家\Downloads`, custom: false }),
  claim_folder_choose: () => ({ path: String.raw`D:\下载`, custom: true }),
  claim_folder_reset: () => ({ path: String.raw`C:\Users\玩家\Downloads`, custom: false }),
  drops_check: (args) =>
    (args.tokens as string[]).map((token) => ({
      token,
      fit:
        token === "d-fabric" || token === "b-mod-7" || token === "b-mod-23"
          ? { kind: "wrongLoader", needs: ["fabric", "quilt"] }
          : { kind: "fits" },
      duplicate:
        token === "d-old"
          ? { kind: "otherVersion", file: "jade-1.21.1-15.8.jar", version: "15.8.2" }
          : token === "d-same"
            ? { kind: "same" }
            : null,
    })),
  drops_install: (args) => {
    const id = `job-${Date.now()}`;
    const key = `drop:${String(args.instanceId)}:${id}`;
    const n = (args.choices as unknown[]).length;
    const startedAt = Date.now();
    const job = (state: string, done: number) => ({
      id,
      key,
      title: `装进 ${String(args.instanceId)}：${n} 个文件`,
      state,
      progress: { done, total: n, unit: "items", message: null },
      error: null,
      startedAt,
      finishedAt: state === "running" ? null : Date.now(),
      source: "local",
      instanceId: String(args.instanceId),
      iconUrl: null,
      steps: [],
      speed: null,
      eta: null,
      retryable: false,
      fallbacks: 0,
      failedCount: 0,
      reusedBytes: 0,
      reusedFiles: 0,
      diagnosis: null,
    });
    // 慢慢走完，看得到任务中心里的进度（一大包也在 3 秒左右走完）
    const step = Math.min(500, 3000 / Math.max(n, 1));
    for (let i = 0; i < n; i += 1) {
      setTimeout(() => emitPreview("job-updated", job("running", i)), 50 + i * step);
    }
    setTimeout(() => emitPreview("job-updated", job("succeeded", n)), 50 + n * step);
    return id;
  },
  drops_modpack: () => ({
    token: "pack-1",
    preview: {
      format: "modrinth",
      name: "Sunny Pastures",
      version: "1.6.1",
      summary: "放牧与农场主题的整合包",
      gameVersion: "1.21.1",
      loader: { kind: "neoforge", version: "21.1.209" },
      fileCount: 142,
      downloadBytes: 380_000_000,
      overrideCount: 36,
      optionalFiles: [],
      manualFiles: [],
      fromModrinth: 0,
      recommendedMemoryMb: null,
      patchCount: 0,
      patchNames: [],
      javaMajors: [],
      securityWarnings: [],
    },
    readiness: {
      gameInstalled: true,
      loaderInstalled: true,
      javaRequired: 21,
      javaFound: "21.0.7",
    },
  }),
  drops_discard: () => null,
  // 界面开始监听拖放事件时调用；预览里没有通过双击 .mrpack 打开、等着交给界面的文件
  drops_shell_ready: () => null,
  modpack_discard: () => null,
  app_info: () => ({
    version: "0.7.2（预览）",
    backdrop: "solid",
    memoryMb: 32768,
    gpuRenderer: "Preview Hardware GPU",
  }),
  memory_status: () => {
    // 像真的一样每次读都有一点起伏
    availableMb = Math.max(1500, availableMb + Math.round((Math.random() - 0.5) * 120));
    const spare = Math.floor((availableMb - 1024) / 256) * 256;
    return {
      totalMb: TOTAL_MB,
      availableMb,
      autoMaxMb: Math.max(Math.min(16384, TOTAL_MB / 2, spare), 2048),
    };
  },
  memory_check: (args) => memoryCheck(String(args.instanceId)),
  launch_preflight: () => ({ issues: [], checkedMods: 12, elapsedMs: 14 }),
  memory_programs: () => [
    { name: "Google Chrome", memoryMb: 2150, processes: 23 },
    { name: "Adobe Photoshop 2025", memoryMb: 1840, processes: 2 },
    { name: "Visual Studio Code", memoryMb: 980, processes: 9 },
    { name: "QQ", memoryMb: 620, processes: 5 },
  ],
  memory_clean: async () => {
    await new Promise((resolve) => setTimeout(resolve, 1500));
    availableMb += 1230;
    return { freedMb: 1230, availableMb };
  },
  java_list: () => javaOverview(),
  java_add: () => null,
  java_install: (args) => {
    const major = Number(args.major);
    const id = `job-java-${major}-${Date.now()}`;
    const startedAt = Date.now();
    const total = 99_000_000;
    const job = (state: string, done: number) => ({
      id,
      key: `java:${major}`,
      title: `下载 Java ${major}`,
      state,
      progress: { done, total, unit: "bytes", message: `下载 Java ${major}` },
      error: null,
      startedAt,
      finishedAt: state === "running" ? null : Date.now(),
    });
    for (let i = 0; i < 10; i += 1) {
      setTimeout(() => emitPreview("job-updated", job("running", (total * i) / 10)), 50 + i * 200);
    }
    setTimeout(() => {
      javas = [
        ...javas,
        {
          id: `dl-${major}`,
          major,
          version: major === 8 ? "1.8.0_462" : `${major}.0.8`,
          vendor: "Microsoft",
          is64bit: true,
          origin: "downloaded" as const,
          location: String.raw`C:\Games\Lumi\.minecraft\.mcl-java\java-runtime-${major}`,
        },
      ].sort((a, b) => b.major - a.major);
      emitPreview("job-updated", job("succeeded", total));
    }, 2100);
    return id;
  },
  java_set_default: (args) => {
    const major = Number(args.major);
    if (args.id) javaDefaults.set(major, String(args.id));
    else javaDefaults.delete(major);
    return javaOverview();
  },
  java_remove: (args) => {
    javas = javas.filter((j) => j.id !== args.id);
    return javaOverview();
  },
  java_delete: (args) => {
    javas = javas.filter((j) => j.id !== args.id);
    return javaOverview();
  },
  app_ready: () => null,
  app_set_ui_language: () => null,
  app_set_ui_scale: (args) => {
    const pct = Math.min(125, Math.max(85, Number(args.percent ?? 100)));
    document.documentElement.style.zoom = `${pct}%`;
    return null;
  },
  app_log: () => null,
  telemetry_report_error: () => null,
  telemetry_track_features: () => null,
  settings_get: () => ({ revision: settingsRevision, settings }),
  settings_patch: (args) =>
    changePreviewSettings(
      (current) => mergeSettingsPatch(current, JSON.parse(String(args.patch))) as typeof settings,
    ),
  settings_export: () => true,
  settings_import: () => settings,
  storage_scan: () => {
    const instancesBytes = 1_420_000_000;
    const sharedGameBytes = 980_000_000;
    const javaBytes = 410_000_000;
    const backupsBytes = Array.from(worldBackups.values())
      .flat()
      .reduce((sum, item) => sum + item.size, 0);
    const cacheBytes = previewCacheBytes;
    return {
      instancesBytes,
      sharedGameBytes,
      javaBytes,
      backupsBytes,
      cacheBytes,
      totalBytes: instancesBytes + sharedGameBytes + javaBytes + backupsBytes + cacheBytes,
      cacheFiles: previewCacheFiles,
      pathHasBang: false,
    };
  },
  storage_clean_cache: () => {
    const result = { freedBytes: previewCacheBytes, removedFiles: previewCacheFiles };
    previewCacheBytes = 0;
    previewCacheFiles = 0;
    return result;
  },
  storage_unused_versions: () => previewUnusedVersions.map((v) => ({ ...v })),
  storage_clean_unused_versions: (args) => {
    const ids = new Set((args.ids as string[]) ?? []);
    let freedBytes = 0;
    let removedCount = 0;
    previewUnusedVersions = previewUnusedVersions.filter((item) => {
      if (ids.has(item.id)) {
        freedBytes += item.bytes;
        removedCount += 1;
        return false;
      }
      return true;
    });
    return { freedBytes, removedCount };
  },
  app_translocation_warning: () => false,
  storage_cas_stats: () => ({
    objectCount: 412,
    totalBytes: 286_400_000,
    referencedObjects: 398,
    unreferencedBytes: 18_200_000,
  }),
  storage_cas_gc: () => ({
    scanned: 412,
    deleted: 14,
    reclaimedBytes: 18_200_000,
    keptReferenced: 398,
    keptWithinGrace: 0,
  }),
  backups_dir_info: () => ({
    path: settings.worlds.backupDir,
    custom: settings.worlds.backupDir !== null,
  }),
  backups_dir_choose: () => {
    changePreviewSettings((current) => ({
      ...current,
      worlds: { ...current.worlds, backupDir: String.raw`E:\LumiBackups` },
    }));
    return {
      info: { path: settings.worlds.backupDir, custom: true },
      movedFiles: 3,
      movedBytes: 137_100_000,
    };
  },
  backups_dir_reset: () => {
    changePreviewSettings((current) => ({
      ...current,
      worlds: { ...current.worlds, backupDir: null },
    }));
    return {
      info: { path: null, custom: false },
      movedFiles: 3,
      movedBytes: 137_100_000,
    };
  },
  sync_overview: () => {
    const owned = instances.filter((i) => !i.linked);
    const detached = owned.filter((i) => instanceOverrides.get(i.id)?.syncDisabled).length;
    return {
      participatingInstances: owned.length - detached,
      detachedInstances: detached,
      linkedInstances: instances.length - owned.length,
      sharedOptionsKeys: Object.keys(previewSharedOptions).length,
      sharedServers: previewSharedServers.length,
      sharedResourcePacks: previewSharedPacks.resourcePacks?.length ?? 0,
      sharedShaderPacks: previewSharedPacks.shaderPacks?.length ?? 0,
      sharedCommands: previewSharedCommands.length,
      sharedHotbarBytes: previewSharedHotbarBytes,
    };
  },
  sync_preview: () => ({
    sharedHasData:
      Object.keys(previewSharedOptions).length > 0 ||
      previewSharedServers.length > 0 ||
      previewSharedCommands.length > 0 ||
      previewSharedHotbarBytes !== null,
    instances: instances
      .filter((i) => !i.linked && !instanceOverrides.get(i.id)?.syncDisabled)
      .map((i, idx) => ({
        instanceId: i.id,
        instanceName: i.name,
        optionsConflicts: idx === 0 ? 0 : 3,
        serversDiff: idx === 1 ? 1 : 0,
        packsPending: settings.sync.resourcePacks ? 1 : 0,
        commandsDiff: settings.sync.commandHistory ? 1 : 0,
        hotbarDiff: Boolean(settings.sync.hotbar),
        willBackupFirst: idx > 0,
      })),
  }),
  sync_apply: () => ({
    updatedInstances: 3,
    backupsCreated: 2,
    optionsWritten: 9,
    serversMerged: 2,
    packsSynced: settings.sync.resourcePacks ? 3 : 0,
    commandsMerged: settings.sync.commandHistory ? 2 : 0,
    hotbarsSynced: settings.sync.hotbar ? 2 : 0,
  }),
  sync_open_shared_folder: () => null,
  sync_shared_options_get: () => ({ ...previewSharedOptions }),
  sync_shared_options_set: (args) => {
    previewSharedOptions = { ...((args.entries as Record<string, string>) ?? {}) };
    return { ...previewSharedOptions };
  },
  sync_shared_servers_list: () => previewSharedServers.map((s) => ({ ...s })),
  sync_shared_servers_add: (args) => {
    const address = String(args.address ?? "").trim();
    const name = String(args.name ?? "").trim() || address;
    if (!previewSharedServers.some((s) => s.address.toLowerCase() === address.toLowerCase())) {
      previewSharedServers = [...previewSharedServers, { name, address }];
    }
    return previewSharedServers.map((s) => ({ ...s }));
  },
  sync_shared_servers_remove: (args) => {
    const address = String(args.address ?? "").toLowerCase();
    previewSharedServers = previewSharedServers.filter((s) => s.address.toLowerCase() !== address);
    return previewSharedServers.map((s) => ({ ...s }));
  },
  sync_shared_packs_list: (args) =>
    (previewSharedPacks[String(args.kind)] ?? []).map((p) => ({ ...p })),
  sync_shared_packs_remove: (args) => {
    const kind = String(args.kind);
    const name = String(args.name);
    previewSharedPacks[kind] = (previewSharedPacks[kind] ?? []).filter((p) => p.name !== name);
    return previewSharedPacks[kind].map((p) => ({ ...p }));
  },
  sync_shared_commands_get: () => [...previewSharedCommands],
  sync_shared_commands_set: (args) => {
    previewSharedCommands = [...((args.lines as string[]) ?? [])];
    return [...previewSharedCommands];
  },
  sync_shared_hotbar_clear: () => {
    previewSharedHotbarBytes = null;
    return null;
  },
  sync_import_from_instance: (args) => {
    if (args.importHotbar) previewSharedHotbarBytes = 4_096;
    return null;
  },
  game_dir_info: () => ({ path: String.raw`C:\Games\Lumi\.minecraft`, locked: true }),
  catalog_game_versions: () => ["26.3", "1.21.1", "1.20.1", "1.16.5", "1.12.2", "1.7.10", "1.1"],
  catalog_game_version_entries: () => [
    {
      id: "26.3",
      category: "release",
      releaseTime: "2026-06-10T12:00:00Z",
      isLatestRelease: true,
      isLatestSnapshot: false,
    },
    {
      id: "1.21.1",
      category: "release",
      releaseTime: "2024-08-08T12:00:00Z",
      isLatestRelease: false,
      isLatestSnapshot: false,
    },
    {
      id: "1.20.1",
      category: "release",
      releaseTime: "2023-06-12T12:00:00Z",
      isLatestRelease: false,
      isLatestSnapshot: false,
    },
    {
      id: "1.16.5",
      category: "release",
      releaseTime: "2021-01-15T12:00:00Z",
      isLatestRelease: false,
      isLatestSnapshot: false,
    },
    {
      id: "1.12.2",
      category: "release",
      releaseTime: "2017-09-18T12:00:00Z",
      isLatestRelease: false,
      isLatestSnapshot: false,
    },
    {
      id: "1.7.10",
      category: "release",
      releaseTime: "2014-06-26T12:00:00Z",
      isLatestRelease: false,
      isLatestSnapshot: false,
    },
    {
      id: "26.4-pre-1",
      category: "snapshot",
      releaseTime: "2026-07-01T12:00:00Z",
      isLatestRelease: false,
      isLatestSnapshot: true,
    },
    {
      id: "25w14craftmine",
      category: "aprilFools",
      releaseTime: "2025-04-01T12:00:00Z",
      isLatestRelease: false,
      isLatestSnapshot: false,
    },
    {
      id: "24w14potato",
      category: "aprilFools",
      releaseTime: "2024-04-01T12:00:00Z",
      isLatestRelease: false,
      isLatestSnapshot: false,
    },
    {
      id: "b1.7.3",
      category: "ancient",
      releaseTime: "2011-07-08T12:00:00Z",
      isLatestRelease: false,
      isLatestSnapshot: false,
    },
    {
      id: "a1.2.6",
      category: "ancient",
      releaseTime: "2010-12-03T12:00:00Z",
      isLatestRelease: false,
      isLatestSnapshot: false,
    },
  ],
  catalog_loader_versions: (args) => {
    const mc = String(args.gameVersion);
    switch (args.kind) {
      case "neoforge":
        if (mc === "26.3") return [{ version: "26.3.0.113", stable: true }];
        if (mc === "1.20.1") return [{ version: "47.1.106", stable: true }];
        return mc === "1.21.1" ? [{ version: "21.1.265", stable: true }] : [];
      case "forge": {
        const versions: Record<string, string> = {
          "26.3": "66.1.8",
          "1.21.1": "52.1.20",
          "1.20.1": "47.4.28",
          "1.16.5": "36.2.34",
          "1.12.2": "14.23.5.2860",
          "1.7.10": "10.13.4.1614",
        };
        const version = versions[mc];
        return version ? [{ version, stable: true }] : null;
      }
      case "fabric":
        return [{ version: "0.16.10", stable: true }];
      case "quilt":
        return mc === "1.12.2" ? [] : [{ version: "0.24.0", stable: true }];
      case "legacyfabric":
        return mc === "1.12.2" || mc === "1.7.10" ? [{ version: "0.16.10", stable: true }] : [];
      case "babric":
        return mc === "b1.7.3" ? [{ version: "0.16.10", stable: true }] : [];
      default:
        return [];
    }
  },
  catalog_refresh: () => null,
  instances_create: (args) => {
    const name = String(args.name);
    const gameVersion = String(args.gameVersion);
    const loader = args.loader as { kind: string; version: string } | null;
    const labels: Record<string, string> = {
      neoforge: "NeoForge",
      forge: "Forge",
      fabric: "Fabric",
      quilt: "Quilt",
      legacyfabric: "Legacy Fabric",
      babric: "Babric",
    };
    return fakeJob(`instance-create:${name}`, `新建实例 ${name}`, () => {
      instances.unshift({
        id: name,
        name,
        gameVersion,
        loader: loader ? `${labels[loader.kind] ?? loader.kind} ${loader.version}` : null,
        pack: null,
        createdAt: Date.now(),
        lastPlayed: null,
        group: null,
        pinnedAt: null,
      });
    });
  },
  jobs_list: () => [],
  launch_sessions: () => [],
  launch_log: () => [],
  // 每次给一份副本：真的后端每次都是新数据，界面靠这个知道变了
  instances_list: () =>
    instances.map((i) => ({
      ...i,
      auxiliaryLoaders: i.auxiliaryLoaders ?? [],
      packVersion: i.packVersion ?? (i.pack ? "1.3.2" : null),
      packSource: i.packSource ?? (i.pack ? "modrinth" : null),
      packProjectId: i.packProjectId ?? (i.pack ? "demo-pack" : null),
      packVersionId: i.packVersionId ?? (i.pack ? "pack-ver-prev" : null),
      packRollback: i.packRollback ?? null,
    })),
  instances_open_folder: () => null,
  instances_settings_get: (args) => {
    const id = String(args.instanceId);
    return {
      name: instances.find((i) => i.id === id)?.name ?? id,
      overrides: instanceOverrides.get(id) ?? noOverrides,
      requiredJava: 21,
      autoJavaId: javaOverview().entries.find((e) => e.major === 21 && e.auto)?.id ?? null,
    };
  },
  instances_settings_set: (args) => {
    const id = String(args.instanceId);
    const instance = instances.find((i) => i.id === id);
    if (instance && String(args.name).trim()) instance.name = String(args.name).trim();
    instanceOverrides.set(id, args.overrides as Overrides);
    return {
      name: instance?.name ?? id,
      overrides: args.overrides,
      requiredJava: 21,
      autoJavaId: javaOverview().entries.find((e) => e.major === 21 && e.auto)?.id ?? null,
    };
  },
  instances_notes_get: (args) => instanceNotes.get(String(args.instanceId)) ?? "",
  instances_notes_set: (args) => {
    const id = String(args.instanceId);
    const text = String(args.content ?? "").replace(/\r\n?/g, "\n");
    if (!text.trim()) {
      instanceNotes.delete(id);
      return "";
    }
    instanceNotes.set(id, text);
    return text;
  },
  instances_export_preview: async (args) => {
    await new Promise((resolve) => setTimeout(resolve, 180));
    return exportPreview(String(args.instanceId));
  },
  instances_export_match: async () => {
    await new Promise((resolve) => setTimeout(resolve, 650));
    return {
      modrinthLinked: [
        "mods/sodium-fabric-0.6.5.jar",
        "mods/iris-fabric-1.8.1.jar",
        "shaderpacks/ComplementaryReimagined_r5.4.zip",
      ],
      curseforgeLinked: ["mods/sodium-fabric-0.6.5.jar", "resourcepacks/Stay_True.zip"],
      modrinthError: null,
      curseforgeError: null,
      contentTotal: 4,
      modrinthFromCache: 1,
      curseforgeFromCache: 0,
      modrinthUnmatchedOnError: 0,
      curseforgeUnmatchedOnError: 0,
    };
  },
  instances_export_discard: () => null,
  instances_export: (args) => {
    const options = args.options as { format?: string; name: string; version: string };
    const ext = options.format === "modrinth" ? "mrpack" : "zip";
    return fakeJob(
      `instance-export:${args.instanceId}`,
      `导出整合包 ${options.name}-${options.version || "1.0.0"}.${ext}`,
    );
  },
  instances_reveal_export: () => null,
  instances_upgrade_preview: (args) => {
    const id = String(args.instanceId);
    const inst = instances.find((i) => i.id === id);
    const targetGame = String(args.gameVersion ?? "1.21.1");
    const targetLoader = (args.loader ?? null) as { kind: string; version: string } | null;
    return {
      token: `preview-upgrade-${Date.now()}`,
      preview: {
        instanceId: id,
        instanceName: inst?.name ?? id,
        currentGameVersion: inst?.gameVersion ?? "1.21.1",
        currentLoader: { kind: "neoforge", version: "21.1.209" },
        targetGameVersion: targetGame,
        targetLoader,
        sameGameVersion: targetGame === (inst?.gameVersion ?? "1.21.1"),
        sameLoaderKind: targetLoader?.kind === "neoforge",
        lookupFailed: false,
        manualCount: 0,
        hasPatches: false,
        patchNames: [],
        isDowngrade: false,
        hasCustomJava: false,
        managedPackName: null,
        isLinked: Boolean(inst?.linked),
        hasWorlds: true,
        counts: {
          compatible: 1,
          upgradable: targetLoader ? 1 : 0,
          incompatible: targetLoader ? 1 : 3,
          locked: 0,
          unknown: 0,
          disabled: 0,
        },
        mods: [
          {
            fileName: "sodium.jar",
            title: "Sodium",
            titleZh: "钠",
            iconUrl: null,
            pageUrl: "https://modrinth.com/project/AANobbMI",
            currentVersion: "0.6.0",
            targetVersion: targetLoader ? "0.6.5" : null,
            status: targetLoader ? "upgradable" : "incompatible",
            delivery: targetLoader ? "direct" : null,
          },
          {
            fileName: "waystones.jar",
            title: "Waystones",
            titleZh: "传送石碑",
            iconUrl: null,
            pageUrl: "https://modrinth.com/project/LOpKHB2A",
            currentVersion: "21.1.0",
            targetVersion: null,
            status: targetLoader ? "compatible" : "incompatible",
            delivery: null,
          },
          {
            fileName: "legacy-helper.jar",
            title: "Legacy Helper",
            titleZh: null,
            iconUrl: null,
            pageUrl: null,
            currentVersion: "1.0.0",
            targetVersion: null,
            status: "incompatible",
            delivery: null,
          },
        ],
      },
    };
  },
  instances_upgrade_cancel_preview: () => null,
  instances_cover_pick: () => false,
  instances_cover_set_preset: (args) => {
    const target = instances.find((i) => i.id === args.instanceId);
    if (target) {
      target.coverUrl = null;
      target.coverPreset = (args.preset as string | null) ?? null;
    }
    return null;
  },
  instances_cover_clear: (args) => {
    const target = instances.find((i) => i.id === args.instanceId);
    if (target) {
      target.coverUrl = null;
      target.coverPreset = null;
    }
    return null;
  },
  instances_upgrade_discard: () => null,
  instances_upgrade_start: (args) => {
    const options = (args.options ?? {}) as { mode?: string; cloneName?: string | null };
    const id = options.mode === "clone" ? (options.cloneName ?? "upgraded-copy") : "demo";
    const jobId = fakeJob(`instance-upgrade:${id}`, `切换版本 ${id}`, () => {});
    return { jobId, instanceId: id };
  },
  instances_copy: (args) => {
    const from = instances.find((i) => i.id === args.instanceId);
    const name = String(args.name);
    const jobId = fakeJob(`instance-copy:${args.instanceId}`, `复制实例 ${name}`, () => {
      if (from)
        instances.push({
          ...from,
          id: name,
          name,
          createdAt: Date.now(),
          lastPlayed: null,
          pinnedAt: null,
        });
    });
    return { jobId, instanceId: name };
  },
  linked_roots_list: () => linkedRoots.map((r) => ({ ...r })),
  linked_roots_discover: () => foundRoots.map((r) => ({ ...r })),
  linked_roots_add: (args) => {
    const index = foundRoots.findIndex((r) => r.id === args.suggestionId);
    const [root] = index >= 0 ? foundRoots.splice(index, 1) : [];
    if (root) {
      linkedRoots.push(root);
      return { ...root };
    }
    // 已经挂上的再挂一次：移除过的加回来
    const known = linkedRoots.find((r) => r.id === args.suggestionId);
    if (known) known.hidden = 0;
    return known ? { ...known } : null;
  },
  // 设置里「添加文件夹」：假装选到了一个 Prism 实例（打开导入窗口）
  linked_roots_pick: () => ({ kind: "foreign", instances: [{ ...pickedForeign }] }),
  linked_roots_remove: (args) => {
    const index = linkedRoots.findIndex((r) => r.id === args.id);
    if (index >= 0) foundRoots.push(...linkedRoots.splice(index, 1));
    return 2;
  },
  linked_roots_restore: (args) => {
    const root = linkedRoots.find((r) => r.id === args.id);
    if (!root) return null;
    root.hidden = 0;
    return { ...root };
  },
  foreign_list: () => foreignInstances.map((i) => ({ ...i })),
  // 导入窗口里「选择文件夹」：假装选到了意外农场的 .minecraft（还没挂上时问一句，挂上了说一声）
  foreign_pick: () => {
    const farm = foundRoots.find((r) => r.id === "root-farm");
    if (farm) return { kind: "gameRoot", root: { ...farm }, linked: false };
    const linked = linkedRoots.find((r) => r.id === "root-farm");
    return linked ? { kind: "gameRoot", root: { ...linked }, linked: true } : null;
  },
  foreign_import: (args) => {
    const found = [...foreignInstances, pickedForeign].find((i) => i.id === args.id);
    return fakeJob(`instance-create:import:${String(args.id)}`, `导入实例 ${found?.name ?? ""}`);
  },
  instances_delete: (args) => {
    const index = instances.findIndex((i) => i.id === args.instanceId);
    if (index >= 0) instances.splice(index, 1);
    return null;
  },
  worlds_recent: () => recent.map((r) => ({ ...r, world: withBackground(r.instanceId, r.world) })),
  worlds_recent_servers: () => previewRecentServers,
  worlds_list: (args) => {
    const id = String(args.instanceId);
    const entry = recent.find((r) => r.instanceId === id);
    if (!entry) return { quickPlay: true, worlds: [] };
    return {
      quickPlay: true,
      worlds: [
        entry.world,
        world("创造测试", "创造测试", 1, 30, pastureIcon, "icon"),
        { ...world("空岛", "空岛生存", 18, 200, worldShot, "screenshot"), hardcore: true },
        { ...world("旧存档", "旧存档", 120, 900, "", "icon"), imageUrl: null, imageKind: null },
      ].map((w) => withBackground(id, w)),
    };
  },
  worlds_notes_get: (args) =>
    worldNotes.get(backgroundKey(args)) ?? { places: [], todos: [], text: "" },
  worlds_notes_set: (args) => {
    const notes = args.notes as FakeNotes;
    const cleaned = {
      places: notes.places ?? [],
      todos: (notes.todos ?? []).filter((t) => t.text.trim()),
      text: notes.text ?? "",
    };
    worldNotes.set(backgroundKey(args), cleaned);
    return cleaned;
  },
  backups_list: (args) => worldBackups.get(backgroundKey(args)) ?? [],
  backups_create: (args) =>
    fakeJob(`backup:${String(args.instanceId)}:${String(args.folder)}`, "备份世界", () => {
      const key = backgroundKey(args);
      worldBackups.set(key, [
        { id: String(Date.now()), at: Date.now(), reason: "manual", size: 48_300_000 },
        ...(worldBackups.get(key) ?? []),
      ]);
    }),
  backups_restore: (args) =>
    fakeJob(`backup:${String(args.instanceId)}:${String(args.folder)}`, "恢复世界", () => {
      const key = backgroundKey(args);
      worldBackups.set(key, [
        { id: String(Date.now()), at: Date.now(), reason: "beforeRestore", size: 48_400_000 },
        ...(worldBackups.get(key) ?? []),
      ]);
    }),
  backups_delete: (args) => {
    const key = backgroundKey(args);
    worldBackups.set(
      key,
      (worldBackups.get(key) ?? []).filter((b) => b.id !== args.backupId),
    );
    return null;
  },
  backups_reveal: () => null,
  backups_decide: (args) =>
    args.auto
      ? fakeJob(`backup:${String(args.instanceId)}:${String(args.folder)}`, "备份世界")
      : null,
  backups_usage: () => {
    const all = [...worldBackups.values()].flat();
    return { bytes: all.reduce((sum, b) => sum + b.size, 0), count: all.length };
  },
  backups_clear: () => {
    const all = [...worldBackups.values()].flat();
    worldBackups.clear();
    return all.reduce((sum, b) => sum + b.size, 0);
  },
  app_announcements: () => [],
  news_feed: () => [
    {
      id: "demo-news-1",
      title: "Minecraft 1.21.11 Spring Drop: Vibrant Gardens & Firefly Lanterns",
      summary:
        "Explore new luminous flora, crafted campfire ambiance, and smoother Vibrant Visuals defaults.",
      date: "2026-11-24",
      category: "update",
      imageUrl: worldShot,
      link: "https://www.minecraft.net/en-us/article",
    },
    {
      id: "demo-news-2",
      title: "Java Edition Release Notes · Graphics & World Streaming",
      summary:
        "Faster chunk meshing, sharper mipmaps, and lower memory spikes during modpack launches.",
      date: "2026-11-20",
      category: "patch",
      imageUrl: standinArt,
      link: "https://www.minecraft.net/en-us/article",
    },
    {
      id: "demo-news-3",
      title: "Builder Showcase: Cozy Redstone & Copper Clocktowers",
      summary: "Community builds pairing oxidized copper domes with hidden honeycomb doors.",
      date: "2026-11-16",
      category: "article",
      imageUrl: worldShot,
      link: "https://www.minecraft.net/en-us/article",
    },
  ],
  worlds_background_pick: (args) => {
    backgrounds.set(backgroundKey(args), { url: standinArt, fit: "contain" });
    return true;
  },
  worlds_background_fit: (args) => {
    const current = backgrounds.get(backgroundKey(args));
    if (current)
      backgrounds.set(backgroundKey(args), { ...current, fit: args.fit as "cover" | "contain" });
    return null;
  },
  worlds_background_clear: (args) => {
    backgrounds.delete(backgroundKey(args));
    return null;
  },
  worlds_auto_covers_list: (args) => {
    const key = backgroundKey(args);
    const locked = lockedAutoCovers.get(key) ?? null;
    const files = ["3.jpg", "2.jpg", "1.jpg"];
    return files.map((file, i) => ({
      file,
      url: worldShot,
      takenAt: now - (i + 1) * 4 * HOUR,
      locked: locked === file,
      active: locked ? locked === file : i === 0,
    }));
  },
  worlds_auto_cover_lock: (args) => {
    lockedAutoCovers.set(backgroundKey(args), String(args.file));
    return null;
  },
  worlds_auto_cover_unlock: (args) => {
    lockedAutoCovers.delete(backgroundKey(args));
    return null;
  },
  worlds_save_share_card: (args) => {
    const a = document.createElement("a");
    a.href = String(args.pngBase64);
    a.download = String(args.suggestedName || "lumi-world-card.png");
    a.click();
    return true;
  },
  worlds_album_list: () => [
    { file: "00003-1000.jpg", day: 3, takenAt: now - 48 * HOUR, url: worldShot },
    { file: "00018-2000.jpg", day: 18, takenAt: now - 20 * HOUR, url: worldShot },
    { file: "00042-3000.jpg", day: 42, takenAt: now - 2 * HOUR, url: worldShot },
  ],
  worlds_datapacks_list: () => [
    {
      fileName: "terralith-2.5.zip",
      name: "terralith-2.5",
      enabled: true,
      isDir: false,
      size: 1_240_000,
    },
    {
      fileName: "incendium-5.3.zip.disabled",
      name: "incendium-5.3",
      enabled: false,
      isDir: false,
      size: 840_000,
    },
  ],
  worlds_datapacks_set_enabled: (args) =>
    args.enabled
      ? String(args.fileName).replace(/\.disabled$/, "")
      : `${String(args.fileName)}.disabled`,
  worlds_datapacks_remove: () => null,
  stats_weekly_report: () => ({
    totalSeconds: 18_420,
    sessionCount: 9,
    longestSessionSecs: 5_400,
    daily: [
      { dateLabel: "06/04", dayStartMs: now - 6 * 24 * HOUR, seconds: 1800, sessions: 1 },
      { dateLabel: "06/05", dayStartMs: now - 5 * 24 * HOUR, seconds: 3200, sessions: 2 },
      { dateLabel: "06/06", dayStartMs: now - 4 * 24 * HOUR, seconds: 0, sessions: 0 },
      { dateLabel: "06/07", dayStartMs: now - 3 * 24 * HOUR, seconds: 5400, sessions: 1 },
      { dateLabel: "06/08", dayStartMs: now - 2 * 24 * HOUR, seconds: 2600, sessions: 2 },
      { dateLabel: "06/09", dayStartMs: now - 1 * 24 * HOUR, seconds: 3420, sessions: 2 },
      { dateLabel: "06/10", dayStartMs: now, seconds: 2000, sessions: 1 },
    ],
    topInstances: [
      { name: isEnPreview ? "Lumi Survival" : "微光生存", seconds: 12_600, sessions: 6 },
      { name: "Sunny Pastures [NeoForge]", seconds: 5_820, sessions: 3 },
    ],
    topWorlds: [{ name: DEMO_WORLD_FOLDER, seconds: 12_600, sessions: 6 }],
  }),
  stats_play_heatmap: (args) => {
    const rawDays = Number(args.days ?? 365);
    const days = rawDays <= 0 ? 365 : Math.min(366, Math.max(1, Math.floor(rawDays)));
    const offsetMin = Number(args.utcOffsetMinutes ?? -new Date().getTimezoneOffset());
    const offsetMs = Math.max(-840, Math.min(840, Math.trunc(offsetMin))) * 60_000;
    const msPerDay = 86_400_000;
    const todayDay = Math.floor((now + offsetMs) / msPerDay);
    const startDay = todayDay - (days - 1);
    return Array.from({ length: days }, (_, idx) => {
      const day = startDay + idx;
      const d = new Date(day * msPerDay);
      const yyyy = String(d.getUTCFullYear()).padStart(4, "0");
      const mm = String(d.getUTCMonth() + 1).padStart(2, "0");
      const dd = String(d.getUTCDate()).padStart(2, "0");
      const pattern = (idx * 17 + (day % 7) * 5) % 11;
      const sessions = pattern < 4 ? 0 : pattern < 8 ? 1 : pattern < 10 ? 2 : 3;
      const playSecs = sessions === 0 ? 0 : sessions * (1_200 + ((idx * 313) % 2_400));
      return { date: `${yyyy}-${mm}-${dd}`, playSecs, sessions };
    });
  },
  content_list: (args) =>
    args.kind === "mod"
      ? mods.map((title, i) => {
          const fileName = `${title.toLowerCase().replace(/ /g, "-")}.jar`;
          const lockKey = `${String(args.instanceId)}/${String(args.kind)}/${fileName}`;
          return {
            kind: "mod",
            fileName,
            title,
            enabled: i !== 2,
            size: 200_000 + i * 50_000,
            projectId: i % 3 === 2 ? null : `mod-${i}`,
            versionId: `ver-${i}-1`,
            versionNumber: `${1 + i}.0.${i}`,
            locked: lockedContent.has(lockKey),
            iconUrl: i % 2 === 0 ? sampleIcons[i % sampleIcons.length] : null,
            source: i % 3 === 2 ? "file" : i % 3 === 1 ? "curseForge" : "modrinth",
            isFolder: false,
            author: i % 3 === 2 ? null : (sampleProjects[i]?.[2] ?? "someone"),
            authorUrl: i % 3 === 0 ? `https://modrinth.com/user/${sampleProjects[i]?.[2]}` : null,
            pageUrl: i % 3 === 2 ? null : `https://modrinth.com/project/mod-${i}`,
            modified: now - (i + 1) * 7 * HOUR,
            titleZh: previewZh[title] ?? null,
            twinId: null,
            modDir: null,
            fromPack: i < 2,
          };
        })
      : [],
  content_set_locked: (args) => {
    const lockKey = `${String(args.instanceId)}/${String(args.kind)}/${String(args.fileName)}`;
    if (args.locked) lockedContent.add(lockKey);
    else lockedContent.delete(lockKey);
    return Boolean(args.locked);
  },
  content_switch_version: (args) => {
    const update = args.update as { title: string; versionNumber: string };
    return fakeJob(
      `content:${String(args.instanceId)}:update`,
      `切换 ${update.title} 到 ${update.versionNumber}`,
    );
  },
  content_resolve_version: async (args) => {
    await new Promise((resolve) => setTimeout(resolve, 400));
    return [
      {
        projectId: String(args.projectId),
        versionId: String(args.versionId),
        title: `项目 ${String(args.projectId)}`,
        versionNumber: String(args.versionId),
        fileName: `${String(args.projectId)}-${String(args.versionId)}.jar`,
        size: 1_200_000,
        kind: args.kind,
        iconUrl: null,
        reason: "requested",
        source: args.source,
        delivery: "direct",
        pageUrl: null,
      },
    ];
  },
  discover_versions: (args) => {
    const source = args.source === "curseForge" ? "curseForge" : "modrinth";
    const projectId = String(args.projectId);
    const gv = args.gameVersion ? String(args.gameVersion) : "1.21.1";
    const loader = args.loader ? String(args.loader) : "neoforge";
    return [
      {
        id: "ver-latest",
        projectId,
        source,
        name: "2.1.0",
        versionNumber: "2.1.0+mc1.21.1",
        releaseType: "release",
        gameVersions: [gv],
        loaders: [loader],
        published: new Date(now - 6 * HOUR).toISOString(),
        downloads: 48200,
        changelog:
          source === "modrinth"
            ? "### 更新内容\n- 修复 1.21.1 NeoForge 兼容性问题\n- 优化区块渲染帧率"
            : null,
        changelogFormat: source === "modrinth" ? "markdown" : "html",
        fileName: `${projectId}-2.1.0.jar`,
        fileSize: 842_000,
        delivery: "direct",
        pageUrl: null,
      },
      {
        id: "ver-0-1",
        projectId,
        source,
        name: "1.0.0",
        versionNumber: "1.0.0",
        releaseType: "release",
        gameVersions: [gv, "1.21"],
        loaders: [loader],
        published: new Date(now - 30 * 24 * HOUR).toISOString(),
        downloads: 120500,
        changelog: source === "modrinth" ? "首个 1.21.1 正式版发布。" : null,
        changelogFormat: source === "modrinth" ? "markdown" : "html",
        fileName: `${projectId}-1.0.0.jar`,
        fileSize: 790_000,
        delivery: "direct",
        pageUrl: null,
      },
      {
        id: "ver-beta",
        projectId,
        source,
        name: "2.2.0-beta.1",
        versionNumber: "2.2.0-beta.1",
        releaseType: "beta",
        gameVersions: [gv],
        loaders: [loader],
        published: new Date(now - 2 * HOUR).toISOString(),
        downloads: 3200,
        changelog: source === "modrinth" ? "测试版：实验性内存优化。" : null,
        changelogFormat: source === "modrinth" ? "markdown" : "html",
        fileName: `${projectId}-2.2.0-beta.1.jar`,
        fileSize: 860_000,
        delivery: "direct",
        pageUrl: null,
      },
    ];
  },
  discover_version_changelog: () =>
    "<p>CurseForge 版本更新日志：</p><ul><li>修复模组兼容问题</li><li>提升性能</li></ul>",
  content_refresh: (args) => handlers.content_list?.(args),
  content_history: () => [],
  modrinth_search: (args) => fakePage("modrinth", args),
  curseforge_search: (args) => fakePage("curseForge", args),
  curseforge_key_status: () => ({ source: "builtIn", inMemoryOnly: false }),
  curseforge_key_set: (args) =>
    args.key
      ? { source: "custom", inMemoryOnly: false }
      : { source: "builtIn", inMemoryOnly: false },
  curseforge_key_test: () => true,
  deep_link_take: () => null,
  modpack_search: (args) =>
    fakePage(args.source === "curseForge" ? "curseForge" : "modrinth", args),
  discover_project: (args) => {
    const id = String(args.projectId);
    const index = Number(id.split("-").pop() ?? 0);
    const hit = fakeHit(index, args.source === "curseForge" ? "curseForge" : "modrinth", "mod");
    return {
      hit,
      body: `## ${hit.title}\n\n${hit.description}\n\n- 支持 NeoForge 1.21.1\n- 装好就能用，不用另外设置\n\n![截图](${worldShot})\n\n更多说明见 [项目主页](https://modrinth.com/)。\n\n<script>alert("这行会被清洗掉")</script>`,
      bodyFormat: "markdown",
      gallery: [
        { url: worldShot, thumbUrl: worldShot, title: "主城夜景" },
        { url: worldShot, thumbUrl: worldShot, title: null },
      ],
      links: [
        { kind: "source", url: "https://github.com/" },
        { kind: "issues", url: "https://github.com/issues" },
        { kind: "discord", url: "https://discord.gg/" },
      ],
      license: "MIT",
      published: new Date(now - 400 * 24 * HOUR).toISOString(),
      followers: 12345,
      gameVersions: [
        "26.3",
        "26.2",
        "26.1.1",
        "26.1",
        "1.21.1",
        "1.21",
        "1.20.1",
        "1.20",
        "1.19.2",
        "1.19",
        "1.18.2",
        "1.18",
        "1.17.1",
        "1.16.5",
        "1.16",
        "1.15.2",
        "1.14.4",
        "1.13.2",
        "1.12.2",
      ],
      loaders: ["neoforge", "fabric"],
      members: [
        { name: hit.author, role: "Owner", avatarUrl: null, url: hit.authorUrl },
        { name: "helper", role: "Maintainer", avatarUrl: null, url: null },
      ],
    };
  },
  discover_platform_tags: () => ({
    gameVersions: [
      { version: "26.4", versionType: "release", date: "2026-12-01T00:00:00Z", major: true },
      {
        version: "26.4-pre-1",
        versionType: "snapshot",
        date: "2026-11-28T00:00:00Z",
        major: false,
      },
      { version: "26.3", versionType: "release", date: "2026-10-01T00:00:00Z", major: true },
      { version: "1.21.1", versionType: "release", date: "2024-08-08T00:00:00Z", major: true },
    ],
    loaders: [
      { name: "neoforge", icon: null, supportedProjectTypes: ["mod", "modpack"] },
      { name: "fabric", icon: null, supportedProjectTypes: ["mod", "modpack"] },
      { name: "forge", icon: null, supportedProjectTypes: ["mod", "modpack"] },
      { name: "quilt", icon: null, supportedProjectTypes: ["mod", "modpack"] },
    ],
    fetchedAtMs: now,
  }),
  favorites_list: () => favoriteItems,
  names_match: (args) => {
    const query = String(args.query ?? "").trim();
    if (!/\p{Script=Han}/u.test(query)) return [];
    return previewNames.filter((n) => n.zh.includes(query) || query.includes(n.zh));
  },
  names_table_status: () => ({
    entryCount: 4128,
    baselineCount: 4128,
    hasOverlay: false,
    lastCheckedMs: Date.now() - 3_600_000,
  }),
  names_table_sync: () => ({
    entryCount: 4256,
    baselineCount: 4128,
    hasOverlay: true,
    lastCheckedMs: Date.now(),
  }),
  discover_translate_project: async (args) => {
    await new Promise((resolve) => setTimeout(resolve, 350));
    const targetLang =
      settings.language.translationTarget === "zhTw"
        ? "zh-TW"
        : settings.language.translationTarget === "enUs"
          ? "en"
          : isEnPreview
            ? "en"
            : "zh-CN";
    const provider =
      settings.language.translationProvider === "google"
        ? "google"
        : settings.language.translationProvider === "bing"
          ? "bing"
          : "bilibili";
    const providerLabel =
      provider === "google" ? "Google" : provider === "bing" ? "微软必应" : "哔哩哔哩 Index";
    const rawDesc = String(args.description ?? "").trim();
    const rawBody = String(args.body ?? "").trim();
    return {
      description: rawDesc ? `[${providerLabel}] ${rawDesc}` : "",
      body: rawBody
        ? targetLang === "en"
          ? `<h3>Translated Preview (${provider})</h3>\n${rawBody}`
          : `<h3>机翻预览（${providerLabel}）</h3>\n${rawBody}`
        : "",
      provider,
      targetLang,
      cached: false,
    };
  },
  discover_translation_cache_status: () => ({
    entries: 4,
    ttlDays: 7,
  }),
  discover_clear_translation_cache: () => 4,
  favorites_toggle: (args) => {
    const hit = args.hit as { source: string; projectId: string };
    const exists = favoriteItems.some(
      (f) =>
        (f.hit as typeof hit).source === hit.source &&
        (f.hit as typeof hit).projectId === hit.projectId,
    );
    favoriteItems = exists
      ? favoriteItems.filter(
          (f) =>
            !(
              (f.hit as typeof hit).source === hit.source &&
              (f.hit as typeof hit).projectId === hit.projectId
            ),
        )
      : [{ kind: String(args.kind), hit, addedAt: Date.now() }, ...favoriteItems];
    return !exists;
  },
  // 解析要一会儿、都带一个共用前置（连着点几个，确认窗一个一个弹）
  content_resolve: async (args) => {
    await new Promise((resolve) => setTimeout(resolve, 900));
    const item = (projectId: string, title: string, reason: string) => ({
      projectId,
      versionId: "v1",
      title,
      versionNumber: "1.0.0",
      fileName: `${projectId}.jar`,
      size: 1_200_000,
      kind: args.kind,
      iconUrl: null,
      reason,
      source: args.source,
      delivery: "direct",
      pageUrl: null,
    });
    return [
      item(String(args.projectId), `项目 ${String(args.projectId)}`, "requested"),
      item("puzzleslib", "Puzzles Lib", "dependency"),
    ];
  },
  content_resolve_batch: (args) => {
    const items =
      (args.items as {
        source: "modrinth" | "curseForge";
        projectId: string;
        kind: "mod" | "shader" | "resourcePack";
        title: string;
      }[]) ?? [];
    return {
      items: items.map((item) => ({
        source: item.source,
        projectId: item.projectId,
        versionId: `preview-ver-${item.projectId}`,
        kind: item.kind,
        title: item.title,
        fileName: `${item.projectId}.jar`,
        sizeBytes: 512 * 1024,
        delivery: "direct",
        reason: "requested",
      })),
      failed: [],
    };
  },
  content_install: (args) => {
    const plan = args.plan as { projectId: string; title: string; reason?: string }[];
    const requested = plan.filter((item) => item.reason === "requested");
    const first = plan[0];
    const key =
      requested.length > 1
        ? `content:${args.instanceId}:batch:preview`
        : `content:${args.instanceId}:${first?.projectId}`;
    return fakeJob(
      key,
      requested.length > 1 ? `安装 ${requested.length} 项内容` : `安装 ${first?.title}`,
    );
  },
  content_remove: () => null,
  content_remove_many: (args) => (args.fileNames as string[]).length,
  content_set_enabled: () => null,
  content_set_many_enabled: (args) => args.fileNames as string[],
  // 上次改到一半被关掉：preview.html?recovered 看启动时的提示
  content_recovered: () =>
    new URLSearchParams(location.search).has("recovered")
      ? [
          {
            instanceId: "Sunny Pastures [NeoForge]",
            instanceName: isEnPreview ? "Sunny Pastures" : "晴空牧场",
            summary: "更新 Sodium 等 3 项",
            ok: true,
            message: null,
          },
          {
            instanceId: "Fabric Pack",
            instanceName: isEnPreview ? "Lumi Survival" : "微光生存",
            summary: "",
            ok: false,
            message:
              "这个实例上次「删除 3 项：Jade、AppleSkin、Mouse Tweaks」没做完，退回时出了问题：「jade.jar」被别的程序占用（可能是游戏或杀毒软件）。关掉可能占着文件的程序（游戏、杀毒软件）后再试",
          },
        ]
      : [],
  content_check_updates: (args) => {
    if (args.kind !== "mod") return { updates: [], checked: 0, unchecked: 0, lookupFailed: false };
    const instanceId = String(args.instanceId);
    const unlocked = mods.filter(
      (title) =>
        !lockedContent.has(`${instanceId}/mod/${title.toLowerCase().replace(/ /g, "-")}.jar`),
    );
    const updates = unlocked.slice(0, 2).map((title, i) => ({
      kind: "mod",
      fileName: `${title.toLowerCase().replace(/ /g, "-")}.jar`,
      title,
      currentVersion: `${1 + i}.0.${i}`,
      versionId: i === 1 ? "901234" : `ver-new-${i}`,
      versionNumber: `${2 + i}.1.0`,
      source: i === 1 ? "curseForge" : "modrinth",
      projectId: `mod-${i}`,
      delivery: "direct",
      pageUrl: null,
    }));
    const checked = Math.max(updates.length, Math.ceil(unlocked.length / 2));
    return {
      updates,
      checked,
      unchecked: Math.max(0, unlocked.length - checked),
      lookupFailed: false,
    };
  },
  content_reveal: () => null,
  // 地图：三张里有一张作者不许第三方下载
  maps_search: (args) => {
    const page = fakePage("curseForge", { ...args, kind: "map" });
    return { ...page, hits: page.hits.map((hit, i) => ({ ...hit, manualOnly: i % 3 === 0 })) };
  },
  maps_install: () => "preview-job",
  datapacks_search: (args) => fakePage("modrinth", { ...args, kind: "datapack" }),
  datapacks_install: () => "preview-job",
  servers_search: serverPage,
  servers_list: () => joinedServers,
  servers_status: async (args) => {
    await new Promise((resolve) => setTimeout(resolve, 400 + Math.random() * 600));
    return fakeServerStatus(String(args.address));
  },
  instances_set_group: (args) => {
    const found = instances.find((i) => i.id === args.instanceId);
    const group = typeof args.group === "string" ? args.group.trim().slice(0, 24) : "";
    if (found) found.group = group || null;
    return null;
  },
  instances_set_pinned: (args) => {
    const found = instances.find((i) => i.id === args.instanceId);
    if (found) found.pinnedAt = args.pinned ? (found.pinnedAt ?? Date.now()) : null;
    return null;
  },
  instances_rename_group: (args) => {
    const to = typeof args.to === "string" ? args.to.trim() || null : null;
    let changed = 0;
    for (const i of instances) {
      if (i.group === args.from) {
        i.group = to;
        changed += 1;
      }
    }
    return changed;
  },
  shortcut_create: (args) => {
    const instance = instances.find((i) => i.id === args.instanceId);
    return args.world ? `${instance?.name} · ${args.world}` : (instance?.name ?? "");
  },
  shortcut_take: () => null,
  window_progress: () => null,
  window_show: () => null,
  servers_add: (args) => {
    const address = String(args.address);
    if (joinedServers.some((s) => s.address === address)) return false;
    joinedServers = [{ name: String(args.name), address }, ...joinedServers];
    return true;
  },
  instances_servers_add: (args) => {
    const inst = instances.find((i) => i.id === args.instanceId);
    if (inst?.linked) {
      throw {
        code: "servers.linked_readonly",
        message: "外部关联启动器目录禁止修改服务器列表，请在原启动器中编辑",
        detail: null,
      };
    }
    const name = String(args.name ?? "").trim();
    const address = String(args.address ?? "").trim();
    if (!name) {
      throw { code: "server.empty_name", message: "服务器名称不能为空", detail: null };
    }
    if (!address || /\s/.test(address) || address.includes("..")) {
      throw { code: "server.bad_address", message: `服务器地址不对：${address}`, detail: null };
    }
    if (joinedServers.some((s) => s.address.toLowerCase() === address.toLowerCase())) {
      throw {
        code: "server.duplicate_address",
        message: `列表中已经存在相同的服务器地址：${address}`,
        detail: null,
      };
    }
    joinedServers = [{ name, address }, ...joinedServers];
    return joinedServers.map((s) => ({ ...s }));
  },
  instances_servers_update: (args) => {
    const inst = instances.find((i) => i.id === args.instanceId);
    if (inst?.linked) {
      throw {
        code: "servers.linked_readonly",
        message: "外部关联启动器目录禁止修改服务器列表，请在原启动器中编辑",
        detail: null,
      };
    }
    const oldAddress = String(args.oldAddress ?? "").trim();
    const name = String(args.name ?? "").trim();
    const address = String(args.address ?? "").trim();
    if (!name) {
      throw { code: "server.empty_name", message: "服务器名称不能为空", detail: null };
    }
    if (!address || /\s/.test(address) || address.includes("..")) {
      throw { code: "server.bad_address", message: `服务器地址不对：${address}`, detail: null };
    }
    const targetIdx = joinedServers.findIndex(
      (s) => s.address.toLowerCase() === oldAddress.toLowerCase(),
    );
    if (targetIdx < 0) {
      throw { code: "server.not_found", message: `找不到服务器条目：${oldAddress}`, detail: null };
    }
    if (
      joinedServers.some(
        (s, idx) => idx !== targetIdx && s.address.toLowerCase() === address.toLowerCase(),
      )
    ) {
      throw {
        code: "server.duplicate_address",
        message: `列表中已经存在相同的服务器地址：${address}`,
        detail: null,
      };
    }
    joinedServers = joinedServers.map((s, idx) => (idx === targetIdx ? { name, address } : s));
    return joinedServers.map((s) => ({ ...s }));
  },
  instances_servers_remove: (args) => {
    const inst = instances.find((i) => i.id === args.instanceId);
    if (inst?.linked) {
      throw {
        code: "servers.linked_readonly",
        message: "外部关联启动器目录禁止修改服务器列表，请在原启动器中编辑",
        detail: null,
      };
    }
    const address = String(args.address ?? "")
      .trim()
      .toLowerCase();
    joinedServers = joinedServers.filter((s) => s.address.toLowerCase() !== address);
    return joinedServers.map((s) => ({ ...s }));
  },
  instances_screenshots: (args) => (args.instanceId === DEMO_INSTANCE_ID ? screenshots : []),
  instances_open_screenshots: () => null,
  instances_screenshot_set_cover: () => null,
  instances_screenshots_trash: (args) => (Array.isArray(args.names) ? args.names.length : 0),
  worlds_open_folder: () => null,
  launch_start: (args) => {
    if (!previewMicrosoftAvailable) throw previewAuthFailure("auth.app_unavailable");
    const account = previewAccounts.find((item) => item.id === previewSelected);
    if (!account) throw previewAuthFailure("auth.no_account");
    const id = String(args.instanceId);
    if (previewAuthError) {
      const error = previewAuthFailure(previewAuthError);
      window.setTimeout(() => {
        emitPreview("launch-auth-blocked", {
          instanceId: id,
          code: error.code,
          message: error.message,
          world: args.world ?? null,
          serverAddress: args.server ?? null,
          memoryMb: args.memoryMb ?? null,
          linkPlay: false,
        });
      }, 250);
      return null;
    }
    fakeSessions.set(id, fakeLaunch(id));
    return null;
  },
  launch_stop: (args) => {
    const id = String(args.instanceId);
    for (const timer of fakeRuns.get(id) ?? []) window.clearTimeout(timer);
    const run = fakeSessions.get(id);
    if (run && Date.now() - run.startedAt < 1500) emitPreview("job-updated", run.job("cancelled"));
    if (run) emitPreview("session-updated", run.session({ kind: "exited", code: 0 }));
    return true;
  },
  launch_records: (args) => (args.instanceId === DEMO_INSTANCE_ID ? records : []),
  launch_record_log: (args) => {
    const lines = recordLog(String(args.recordId));
    return { lines, total: lines.length, skipped: 0 };
  },
  launch_record_diagnosis: () => ({
    kind: "unknown",
    rule: null,
    summary: null,
    evidence: null,
    suspects: [],
  }),
  launch_record_diagnostic_export: () => true,
  instances_repair_files: () => "preview-repair",
  launch_record_crash: () =>
    "---- Minecraft Crash Report ----\n// Who set us up the TNT?\n\nTime: 2026-11-12 15:00:00\nDescription: Ticking entity\n\njava.lang.RuntimeException: boom\n\tat crashtest.CrashTest.onTick(CrashTest.java:12)\n",
  launch_record_reveal: () => null,
  launch_record_upload_log: () => ({
    url: "https://mclo.gs/LumiDemo1",
    raw: "https://api.mclo.gs/1/raw/LumiDemo1",
  }),
  claim_list: () => [],
  claim_skip: () => null,
  claim_pick: () => null,
  app_hide_to_tray: () => null,
  game_dir_open: () => null,
  logs_dir_open: () => null,
  linked_roots_open: () => null,
  loose_folder_import: (args) =>
    fakeJob(`loose-import:${String(args.id)}`, `导入散装文件夹 ${String(args.name)}`),
  content_update: (args) =>
    fakeJob(`update:${String(args.instanceId)}`, `更新 ${String(args.instanceId)} 模组`),
  content_rollback: () => null,
  content_crash_offer: () => null,
  content_restore_snapshot: () => 2,
  content_timeline: () => ({
    latestVerifiedId: "tl-verified",
    hasUnsavedChanges: false,
    changedSinceVerified: true,
    entries: [
      {
        kind: "launch",
        recordId: "preview-rec-crash",
        at: now - 3 * 60_000,
        endedAt: now - 2 * 60_000,
        outcome: "crashed",
        reachedWorld: false,
        exitCode: -1,
        gameVersion: "1.21.1",
        loader: "NeoForge 21.1.244",
        modCount: 14,
        hasCrashReport: true,
        error: null,
        crashedAfterChange: true,
        verifiedPlay: false,
      },
      {
        kind: "snapshot",
        id: "tl-latest",
        at: now - 5 * 60_000,
        trigger: "change",
        summary: "安装 Physics Mod",
        verified: false,
        isLatestVerified: false,
        isCurrent: true,
        sameAsCurrent: true,
        gameVersion: "1.21.1",
        versionMismatch: false,
        crashedAfter: true,
        fileCount: 15,
        restorable: true,
        changes: [
          {
            kind: "mod",
            change: "added",
            title: "Physics Mod",
            fromVersion: null,
            toVersion: "3.0.21",
          },
          {
            kind: "mod",
            change: "disabled",
            title: "Entity Culling",
            fromVersion: null,
            toVersion: null,
          },
        ],
      },
      {
        kind: "launch",
        recordId: "preview-rec-good",
        at: now - 40 * 60_000,
        endedAt: now - 22 * 60_000,
        outcome: "exited",
        reachedWorld: true,
        exitCode: 0,
        gameVersion: "1.21.1",
        loader: "NeoForge 21.1.244",
        modCount: 13,
        hasCrashReport: false,
        error: null,
        crashedAfterChange: false,
        verifiedPlay: true,
      },
      {
        kind: "snapshot",
        id: "tl-verified",
        at: now - 45 * 60_000,
        trigger: "change",
        summary: "更新 Sodium",
        verified: true,
        isLatestVerified: true,
        isCurrent: false,
        sameAsCurrent: false,
        gameVersion: "1.21.1",
        versionMismatch: false,
        crashedAfter: false,
        fileCount: 14,
        restorable: true,
        changes: [
          {
            kind: "mod",
            change: "updated",
            title: "Sodium",
            fromVersion: "0.6.3",
            toVersion: "0.6.5",
          },
        ],
      },
      {
        kind: "snapshot",
        id: "tl-init",
        at: now - 2 * HOUR,
        trigger: "initial",
        summary: "初始状态",
        verified: false,
        isLatestVerified: false,
        isCurrent: false,
        sameAsCurrent: false,
        gameVersion: "1.21.1",
        versionMismatch: false,
        crashedAfter: false,
        fileCount: 14,
        restorable: true,
        changes: [],
      },
    ],
  }),
  content_restore_timeline_node: () => 2,
  content_mod_deps: () => ({
    items: {
      "balm.jar": {
        requiredBy: [{ fileName: "waystones.jar", title: "Waystones", enabled: true }],
        requires: [],
        autoDependency: true,
        embeddedCount: 0,
      },
      "waystones.jar": {
        requiredBy: [],
        requires: [{ fileName: "balm.jar", title: "Balm", enabled: true }],
        autoDependency: false,
        embeddedCount: 0,
      },
      "architectury-api.jar": {
        requiredBy: [],
        requires: [],
        autoDependency: true,
        embeddedCount: 2,
      },
      "iris-shaders.jar": {
        requiredBy: [],
        requires: [{ fileName: "sodium.jar", title: "Sodium", enabled: true }],
        autoDependency: false,
        embeddedCount: 1,
      },
    },
  }),
  content_mod_impact: () => ({ dependentWarnings: [], orphans: [] }),
  content_mod_relations: (args) => {
    const fileName = String(args.fileName ?? "architectury-api.jar").replace(/\.disabled$/, "");
    if (fileName === "architectury-api.jar") {
      return {
        fileName,
        enabled: true,
        modId: "architectury",
        name: "Architectury API",
        version: "13.0.8",
        loader: "neoforge",
        provides: ["architectury-api"],
        embedded: [
          {
            modId: "mixinextras",
            name: "MixinExtras",
            version: "0.4.1",
            loader: "library",
            jarPath: "META-INF/jarjar/mixinextras-neoforge-0.4.1.jar",
          },
          {
            modId: "architectury_loom_runtime",
            name: "Architectury Runtime Bridge",
            version: "13.0.8",
            loader: "neoforge",
            jarPath: "META-INF/jarjar/architectury-bridge-13.0.8.jar",
          },
        ],
        depends: [
          {
            id: "neoforge",
            versionRange: "[21.1,)",
            side: "both",
            optional: false,
            status: "builtin",
            matchedMods: [],
          },
        ],
        breaks: [],
        requiredBy: [],
      };
    }
    return {
      fileName,
      enabled: fileName !== "jade.jar",
      modId: fileName.replace(/\.jar$/, "").replace(/-/g, "_"),
      name: fileName.replace(/\.jar$/, ""),
      version: "1.0.0",
      loader: "neoforge",
      provides: [],
      embedded:
        fileName === "iris-shaders.jar"
          ? [
              {
                modId: "glsl_transformer",
                name: "GLSL Transformer",
                version: "2.0.1",
                loader: "library",
                jarPath: "META-INF/jarjar/glsl-transformer-2.0.1.jar",
              },
            ]
          : [],
      depends: [
        ...(fileName === "waystones.jar"
          ? [
              {
                id: "balm",
                versionRange: ">=21.0.0",
                side: "both",
                optional: false,
                status: "matchedEnabled",
                matchedMods: [{ fileName: "balm.jar", title: "Balm", enabled: true }],
              },
            ]
          : []),
        {
          id: "neoforge",
          versionRange: "[21.1,)",
          side: "both",
          optional: false,
          status: "builtin",
          matchedMods: [],
        },
      ],
      breaks:
        fileName === "iris-shaders.jar"
          ? [
              {
                id: "optifine",
                versionRange: "*",
                side: "client",
                optional: false,
                status: "missing",
                matchedMods: [],
              },
            ]
          : [],
      requiredBy:
        fileName === "balm.jar"
          ? [{ fileName: "waystones.jar", title: "Waystones", enabled: true }]
          : [],
    };
  },
  game_dir_choose: () => null,
  modpack_pick: () => null,
  modpack_versions: () => [
    {
      id: "pack-ver-latest",
      name: "1.4.0",
      versionNumber: "1.4.0",
      gameVersion: "1.21.1",
      loaders: ["neoforge"],
      beta: false,
      recommended: true,
      published: new Date(now - 2 * 24 * HOUR).toISOString(),
    },
    {
      id: "pack-ver-prev",
      name: "1.3.2",
      versionNumber: "1.3.2",
      gameVersion: "1.21.1",
      loaders: ["neoforge"],
      beta: false,
      recommended: false,
      published: new Date(now - 14 * 24 * HOUR).toISOString(),
    },
  ],
  modpack_readiness: () => ({
    javaMajor: 21,
    hasJava: true,
    recommendedMemoryMb: 4096,
  }),
  modpack_install: (args) =>
    fakeJob(`pack:${String(args.projectId)}`, `安装整合包 ${String(args.title)}`),
  modpack_import: (args) => fakeJob(`import:${String(args.token)}`, "导入本地整合包"),
  modpack_update_versions: () => [
    {
      id: "pack-ver-latest",
      versionNumber: "1.4.0",
      gameVersions: ["1.21.1"],
      loaders: ["NeoForge"],
      release: true,
      size: 2_400_000,
      recommended: true,
      published: new Date(now - 2 * 24 * HOUR).toISOString(),
      changelog: "### 1.4.0\n- Updated Sodium & Iris\n- Fixed farm crop tick lag",
      changelogFormat: "markdown",
    },
    {
      id: "pack-ver-prev",
      versionNumber: "1.3.2",
      gameVersions: ["1.21.1"],
      loaders: ["NeoForge"],
      release: true,
      size: 2_100_000,
      recommended: false,
      published: new Date(now - 14 * 24 * HOUR).toISOString(),
      changelog: "### 1.3.2\n- Stability improvements",
      changelogFormat: "markdown",
    },
  ],
  modpack_update_preview_remote: (args) => {
    const id = String(args.instanceId);
    const inst = instances.find((i) => i.id === id);
    return {
      token: `preview-pack-update-${Date.now()}`,
      preview: {
        instanceId: id,
        instanceName: inst?.name ?? id,
        packName: inst?.pack ?? inst?.name ?? id,
        format: "modrinth",
        currentPackVersion: "1.3.2",
        targetPackVersion: "1.4.0",
        currentGameVersion: inst?.gameVersion ?? "1.21.1",
        targetGameVersion: inst?.gameVersion ?? "1.21.1",
        currentLoader: { kind: "neoforge", version: "21.1.209" },
        targetLoader: { kind: "neoforge", version: "21.1.248" },
        changelog: "### 1.4.0\n- Updated Sodium & Iris\n- Fixed farm crop tick lag",
        changelogFormat: "markdown",
        addedCount: 1,
        updatedCount: 2,
        removedCount: 1,
        unchangedCount: 42,
        playerAddedCount: 2,
        playerModifiedCount: 1,
        manualFiles: [],
        downloadBytes: 18_400_000,
        hasOriginBaseline: true,
        mcVersionChanged: false,
        loaderChanged: true,
        isDowngrade: false,
        hasWorlds: true,
        items: [
          {
            path: "mods/sodium-0.6.5.jar",
            kind: "updated",
            category: "mod",
            hasTarget: true,
            manual: false,
          },
          {
            path: "mods/iris-1.8.2.jar",
            kind: "added",
            category: "mod",
            hasTarget: true,
            manual: false,
          },
          {
            path: "mods/legacy-fix.jar",
            kind: "removed",
            category: "mod",
            hasTarget: false,
            manual: false,
          },
          {
            path: "config/farmersdelight.toml",
            kind: "playerModified",
            category: "config",
            hasTarget: true,
            manual: false,
          },
          {
            path: "mods/my-extra-minimap.jar",
            kind: "playerAdded",
            category: "mod",
            hasTarget: false,
            manual: false,
          },
        ],
      },
    };
  },
  modpack_update_preview_file: () => null,
  modpack_update_discard: () => null,
  modpack_update_start: (args) => fakeJob(`modpack-update:${String(args.token)}`, "更新整合包"),
  modpack_update_rollback: (args) => ({
    instanceId: String(args.instanceId),
    restoredVersion: "1.3.2",
    revertedFrom: "1.4.0",
    restoredFiles: 3,
    removedFiles: 1,
  }),
  lab_atlas_inspect: () => ({
    worldName: "微光生存档",
    versionName: "1.21.4",
    seed: "3257840388504953787",
    spawnX: 128,
    spawnY: 72,
    spawnZ: -64,
    playerX: 256.5,
    playerY: 64,
    playerZ: -112.2,
    playerDimension: "minecraft:overworld",
  }),
  lab_atlas_check_portals: (args) => {
    const portals =
      (args.portals as
        | { id: string; label: string; dimension: string; x: number; y: number; z: number }[]
        | undefined) ?? [];
    const cand =
      (args.candidate as
        | { dimension: string; x: number; y: number; z: number }
        | null
        | undefined) ?? null;
    const links = portals.map((p) => {
      const ix = p.dimension === "overworld" ? Math.floor(p.x / 8) : p.x * 8;
      const iz = p.dimension === "overworld" ? Math.floor(p.z / 8) : p.z * 8;
      return {
        sourceId: p.id,
        idealX: ix,
        idealY: p.y,
        idealZ: iz,
        targetId: null,
        targetLabel: null,
        distanceBlocks: null,
        crossLinked: false,
        reciprocal: false,
        status: "unlinked",
      };
    });
    const candidate = cand
      ? (() => {
          const isOw = cand.dimension === "overworld";
          const nx = isOw ? Math.floor(cand.x / 8) : cand.x;
          const nz = isOw ? Math.floor(cand.z / 8) : cand.z;
          const ny = Math.max(1, Math.min(120, cand.y));
          return {
            idealTargetDimension: isOw ? "nether" : "overworld",
            idealX: isOw ? nx : cand.x * 8,
            idealY: ny,
            idealZ: isOw ? nz : cand.z * 8,
            horizontalConflicts: [],
            recommendedOverworld: [
              isOw ? cand.x : cand.x * 8,
              cand.y,
              isOw ? cand.z : cand.z * 8,
            ] as [number, number, number],
            recommendedNether: [nx, ny, nz] as [number, number, number],
            safe: true,
          };
        })()
      : null;
    return { links, hasCrossLink: false, candidate };
  },
  lab_atlas_slime_grid: (args) => {
    const cx = Number(args.centerChunkX ?? 0);
    const cz = Number(args.centerChunkZ ?? 0);
    const radius = Math.min(16, Math.max(1, Number(args.radius ?? 8)));
    const cells = [];
    let slimeCount = 0;
    for (let dz = -radius; dz <= radius; dz += 1) {
      for (let dx = -radius; dx <= radius; dx += 1) {
        const isSlime = Math.abs((cx + dx) * 31 + (cz + dz) * 17) % 10 === 0;
        if (isSlime) slimeCount += 1;
        cells.push({ chunkX: cx + dx, chunkZ: cz + dz, isSlime });
      }
    }
    return {
      seed: String(args.seedInput ?? "0"),
      centerChunkX: cx,
      centerChunkZ: cz,
      radius,
      slimeCount,
      cells,
    };
  },
  lab_atlas_triangulate: () => ({
    overworldX: 1420,
    overworldZ: -860,
    netherX: 178,
    netherZ: -108,
    angleDeg: 36.4,
    confidence: "high",
  }),
  lab_keybinds_scan: () => ({
    hasOptionsFile: true,
    totalBindings: 4,
    conflictKeys: 1,
    conflictEntries: 2,
    entries: [
      {
        optionKey: "key_key.jei.showRecipe",
        label: "查看合成配方",
        modSource: "jei",
        rawCode: "key.keyboard.r",
        keyId: "r",
        displayKey: "R",
        isConflict: true,
        conflictCount: 2,
      },
      {
        optionKey: "key_key.xaero.waypoint",
        label: "添加路径点",
        modSource: "xaerominimap",
        rawCode: "key.keyboard.r",
        keyId: "r",
        displayKey: "R",
        isConflict: true,
        conflictCount: 2,
      },
      {
        optionKey: "key_key.forward",
        label: "前进",
        modSource: "Minecraft",
        rawCode: "key.keyboard.w",
        keyId: "w",
        displayKey: "W",
        isConflict: false,
        conflictCount: 1,
      },
      {
        optionKey: "key_key.jump",
        label: "跳跃",
        modSource: "Minecraft",
        rawCode: "key.keyboard.space",
        keyId: "space",
        displayKey: "Space",
        isConflict: false,
        conflictCount: 1,
      },
    ],
    clusters: [],
  }),
  lab_keybinds_set: () => handlers.lab_keybinds_scan?.({}) ?? null,
  lab_packs_audit: () => ({
    gameVersion: "1.21.1",
    expectedPackFormat: 34,
    resourcePacks: [
      {
        fileName: "Faithful-32x.zip",
        kind: "resourcepack",
        enabled: true,
        packFormat: 34,
        formatStatus: "compatible",
        description: "Classic 32x textures",
        assetCount: 412,
      },
    ],
    shaderPacks: [
      {
        fileName: "ComplementaryReimagined_r5.4.zip",
        kind: "shaderpack",
        enabled: true,
        packFormat: null,
        formatStatus: "unknown",
        description: null,
        assetCount: 0,
      },
    ],
    overrideConflicts: [],
    shaderAdvice: [
      {
        severity: "info",
        title: "光影渲染前置链状态正常",
        detail: "未发现渲染引擎冲突，可放心切换与调试光影。",
      },
    ],
  }),
  lab_mod_diff: () => ({
    leftCount: 12,
    rightCount: 13,
    matched: 10,
    versionDiff: 1,
    onlyLeft: 1,
    onlyRight: 2,
    entries: [
      {
        key: "sodium",
        kind: "versionDiff",
        leftFile: "sodium-0.6.0.jar",
        rightFile: "sodium-0.6.5.jar",
        leftEnabled: true,
        rightEnabled: true,
      },
    ],
  }),
  lab_presets_list: () => [],
  lab_presets_save: (args) => ({
    id: `preset-${Date.now()}`,
    name: String(args.name ?? ""),
    description: String(args.description ?? ""),
    enabledFiles: ["sodium-0.6.0.jar", "iris-1.8.0.jar"],
    updatedAtMs: Date.now(),
  }),
  lab_presets_apply: () => ({ enabledCount: 2, disabledCount: 1, missingFiles: [] }),
  lab_presets_delete: () => true,
  lab_bisect_get: () => null,
  lab_bisect_start: () => ({
    state: "running",
    round: 1,
    estimatedRounds: 4,
    totalGroups: 12,
    suspectGroups: 12,
    pinnedLibraryCount: 2,
    activeTestFiles: ["create-0.5.1.jar", "jei-19.0.jar"],
    suspects: [],
    culprit: null,
    startedAtMs: Date.now(),
  }),
  lab_bisect_step: () => ({
    state: "found",
    round: 2,
    estimatedRounds: 2,
    totalGroups: 12,
    suspectGroups: 1,
    pinnedLibraryCount: 2,
    activeTestFiles: ["bad-mod-1.0.jar"],
    suspects: [],
    culprit: { id: "bad-mod", label: "Bad Mod", files: ["bad-mod-1.0.jar"] },
    startedAtMs: Date.now(),
  }),
  lab_bisect_abort: () => null,
  lab_bisect_disable_culprit: () => ["bad-mod-1.0.jar"],
  lab_tm_list_snapshots: () => [
    {
      snapshotId: "tm-preview-1",
      worldFolder: "survival",
      reason: "Manual",
      createdAtMs: Date.now() - 3_600_000,
      fileCount: 42,
      rawBytes: 94_000_000,
      storedBytes: 18_400_000,
      reusedBytes: 75_600_000,
    },
  ],
  lab_tm_create_snapshot: (args) => ({
    snapshotId: `tm-preview-${Date.now()}`,
    worldFolder: String(args.worldFolder ?? "survival"),
    reason: String(args.reason ?? "Manual"),
    createdAtMs: Date.now(),
    fileCount: 42,
    rawBytes: 94_500_000,
    storedBytes: 1_200_000,
    reusedBytes: 93_300_000,
  }),
  lab_tm_diff_snapshot: (args) => ({
    snapshotId: String(args.snapshotId ?? "tm-preview-1"),
    addedFiles: 1,
    modifiedFiles: 2,
    removedFiles: 0,
    changedBytes: 420_000,
    changedPaths: ["region/r.0.0.mca", "level.dat"],
    changedRegions: [{ x: 0, z: 0 }],
  }),
  lab_tm_restore_snapshot: (args) => ({
    snapshotId: String(args.snapshotId ?? "tm-preview-1"),
    safetySnapshotId: "tm-safety-auto",
    restoredFiles: 42,
    restoredChunks: 0,
  }),
  lab_tm_restore_chunks: (args) => ({
    snapshotId: String(args.snapshotId ?? "tm-preview-1"),
    safetySnapshotId: "tm-safety-auto",
    restoredFiles: 1,
    restoredChunks: 1,
  }),
  lab_tm_delete_snapshot: () => null,
  lab_repair_scan_world: (args) => ({
    dimension: String(args.dimension ?? "minecraft:overworld"),
    scannedRegions: 4,
    totalChunks: 128,
    corruptedChunks: [],
    problemEntities: [
      {
        entityId: "minecraft:item",
        uuid: "00000000-0000-0000-0000-000000000001",
        chunkX: 2,
        chunkZ: -3,
        entityIndex: 0,
        fromCrashLog: true,
        reason: "Crash report reference",
      },
    ],
    heatmap: [
      { chunkX: 0, chunkZ: 0, inhabitedTicks: 18_400, entityCount: 12, corrupted: false },
      { chunkX: 18, chunkZ: -22, inhabitedTicks: 40, entityCount: 0, corrupted: false },
    ],
    crashHint: null,
  }),
  lab_repair_remove_entity: () => ({
    safetySnapshotId: "tm-safety-entity",
    modifiedChunks: 1,
    removedChunks: 0,
    removedEntities: 1,
  }),
  lab_repair_reset_chunks: () => ({
    safetySnapshotId: "tm-safety-reset",
    modifiedChunks: 0,
    removedChunks: 1,
    removedEntities: 0,
  }),
  lab_repair_prune_chunks: () => ({
    safetySnapshotId: "tm-safety-prune",
    modifiedChunks: 0,
    removedChunks: 12,
    removedEntities: 0,
  }),
  lab_schematic_list: () => [
    {
      fileName: "oak_villa.litematic",
      location: "schematics/",
      sizeBytes: 14_200,
      relPath: "schematics/oak_villa.litematic",
    },
  ],
  lab_schematic_inspect: (args) => ({
    token: "preview-schematic-token",
    relPath: (args.relPath as string | null) ?? null,
    summary: {
      fileName: "oak_villa.litematic",
      format: "Litematica",
      name: "Oak Villa",
      author: "Builder",
      width: 16,
      height: 12,
      length: 18,
      totalBlocks: 642,
      entityCount: 2,
      materials: [
        {
          blockId: "minecraft:oak_planks",
          count: 320,
          stacks: 5,
          remainder: 0,
          shulkerBoxes: 0.19,
        },
        {
          blockId: "minecraft:cobblestone",
          count: 180,
          stacks: 2,
          remainder: 52,
          shulkerBoxes: 0.1,
        },
      ],
      previewGrid: [
        { x: 0, z: 0, height: 6, topBlock: "minecraft:oak_planks" },
        { x: 1, z: 0, height: 8, topBlock: "minecraft:cobblestone" },
      ],
    },
  }),
  lab_schematic_import: () => ({
    fileName: "oak_villa.litematic",
    location: "schematics/",
    sizeBytes: 14_200,
    relPath: "schematics/oak_villa.litematic",
  }),
  lab_sandbox_simulate: (args) => ({
    currentGameVersion: "1.20.1",
    targetGameVersion: String(args.targetGameVersion ?? "1.21.1"),
    currentLoader: "fabric",
    targetLoader: String(args.targetLoader ?? "fabric"),
    counts: {
      total: 3,
      compatible: 1,
      directUpdate: 1,
      replacement: 1,
      missing: 0,
      conflict: 0,
      disabled: 0,
    },
    entries: [
      {
        fileName: "sodium-fabric-0.5.8.jar",
        title: "Sodium",
        modIds: ["sodium"],
        currentVersion: "0.5.8",
        targetVersion: "0.6.5",
        source: "modrinth",
        projectId: "AANobbMI",
        status: "directUpdate",
        replacement: null,
        reason: "平台存在兼容新版 0.6.5，克隆升级时自动更新",
        fileSize: 1_240_000,
      },
      {
        fileName: "OptiFine_1.20.1.jar",
        title: "OptiFine",
        modIds: ["optifine"],
        currentVersion: "HD_U_I6",
        targetVersion: null,
        source: null,
        projectId: null,
        status: "replacement",
        replacement: {
          matchedId: "optifine",
          targetSlugs: ["sodium", "iris", "continuity"],
          noteZh: "建议迁移至 Sodium + Iris + Continuity 现代开源组合。",
          noteEn: "Migrate to Sodium + Iris + Continuity.",
          builtinSinceMc: null,
        },
        reason: "推荐平替：sodium + iris + continuity",
        fileSize: 6_200_000,
      },
    ],
    conflictTrees: [],
    lookupWarnings: [],
    readyToClone: true,
  }),
  lab_sandbox_clone_upgraded: () => ({
    jobId: "preview-sandbox-clone",
    instanceId: "preview-migrated",
  }),
  link_status: () => previewLinkSnapshot,
  link_diagnostics: () => {
    const snap = previewLinkSnapshot;
    return [
      "Lumi Link Diagnostics | v0.10.2 | windows x86_64 | portable=false",
      `Component: ${snap.component?.state ?? "unknown"} v${snap.component?.version ?? "2.6.4"} | Settings: mode=${snap.tunnelMode} privacy=${settings.link.privacyMode} directOnly=${settings.link.directOnly} maxPlayers=${settings.link.maxPlayers} customNodes=${settings.link.customNodes.length}`,
      `State: role=${snap.role} phase=${snap.phase} lastEnd=${snap.lastEnd ?? "none"} players=${snap.players.length} rev=${snap.revision}`,
      ...(snap.error ? [`Error: ${snap.error.code} - ${snap.error.message}`] : []),
      "Recent events & EasyTier logs:",
      "  (preview mock)",
    ].join("\n");
  },
  link_component_install: () => {
    const prev = previewLinkSnapshot;
    const baseComponent = prev.component ?? PREVIEW_LINK_COMPONENT;
    previewLinkSnapshot = {
      ...prev,
      component: {
        ...baseComponent,
        state: "installed",
        watchingImport: false,
        importNotice: null,
      },
      revision: prev.revision + 1,
    };
    emitPreview("link-updated", previewLinkSnapshot);
    return "preview-link-component";
  },
  link_component_import: (args) => {
    const mode = args.mode as LinkComponentImportMode;
    const prev = previewLinkSnapshot;
    const baseComponent = prev.component ?? PREVIEW_LINK_COMPONENT;
    const nextComponent: LinkComponentInfo =
      mode === "watch"
        ? { ...baseComponent, watchingImport: true, importNotice: null }
        : mode === "cancel"
          ? { ...baseComponent, watchingImport: false, importNotice: null }
          : {
              ...baseComponent,
              state: "installed",
              watchingImport: false,
              importNotice: null,
            };
    previewLinkSnapshot = {
      ...prev,
      component: nextComponent,
      revision: prev.revision + 1,
    };
    emitPreview("link-updated", previewLinkSnapshot);
    return previewLinkSnapshot;
  },
  link_host_open: (args) => {
    const instanceId = String(args.instanceId ?? "");
    const rawPort = args.lanPort as number | null | undefined;
    const prev = previewLinkSnapshot;
    const lanPort =
      typeof rawPort === "number" && rawPort > 0 ? rawPort : (prev.lanOffer?.port ?? null);
    const mode = settings.link.privacyMode
      ? "privacy"
      : settings.link.directOnly
        ? "directOnly"
        : "standard";
    const inst = instances.find((item) => item.id === instanceId);
    previewLinkSnapshot = {
      ...prev,
      role: "host",
      phase: lanPort !== null ? "ready" : "waitingLan",
      roomCode: PREVIEW_LINK_CODE,
      lanOffer:
        lanPort !== null
          ? {
              instanceId,
              port: lanPort,
              protocolVersion: 767,
              manual: typeof rawPort === "number" && rawPort > 0,
            }
          : null,
      hostName: "Steve",
      hostInstanceId: instanceId,
      players: [
        {
          name: "Alex",
          uuid: "1c1a3a4e-0000-4000-8000-000000000011",
          connection: mode === "privacy" ? "relay" : "direct",
          latencyMs: mode === "privacy" ? 42 : 18,
          online: true,
        },
        {
          name: "BuilderLin",
          uuid: "1c1a3a4e-0000-4000-8000-000000000012",
          connection: "relay",
          latencyMs: 96,
          online: true,
        },
        {
          name: "Charlie",
          uuid: "1c1a3a4e-0000-4000-8000-000000000013",
          connection: "relay",
          latencyMs: null,
          online: false,
        },
      ],
      manifest: {
        gameVersion: inst?.gameVersion ?? "1.21.1",
        protocolVersion: lanPort !== null ? 767 : null,
        loader: inst?.loader ? { kind: "neoforge", version: "21.1.148" } : null,
        mods: [],
      },
      tunnelMode: mode,
      error: null,
      lastEnd: null,
      hostAwayRemainingSecs: null,
      revision: prev.revision + 1,
    };
    emitPreview("link-updated", previewLinkSnapshot);
    return previewLinkSnapshot;
  },
  link_host_set_port: (args) => {
    const port = Number(args.port ?? 0);
    const prev = previewLinkSnapshot;
    const instanceId = prev.hostInstanceId ?? instances[0]?.id ?? "inst-preview";
    previewLinkSnapshot = {
      ...prev,
      phase: "ready",
      lanOffer: {
        instanceId,
        port,
        protocolVersion: 767,
        manual: true,
      },
      error: null,
      hostAwayRemainingSecs: null,
      revision: prev.revision + 1,
    };
    emitPreview("link-updated", previewLinkSnapshot);
    return previewLinkSnapshot;
  },
  link_host_close: () => {
    const prev = previewLinkSnapshot;
    previewLinkSnapshot = {
      ...prev,
      role: "idle",
      phase: "idle",
      roomCode: null,
      lanOffer: null,
      hostName: null,
      hostInstanceId: null,
      players: [],
      manifest: null,
      error: null,
      lastEnd: null,
      hostAwayRemainingSecs: null,
      revision: prev.revision + 1,
    };
    emitPreview("link-updated", previewLinkSnapshot);
    return previewLinkSnapshot;
  },
  link_kick: (args) => {
    const prev = previewLinkSnapshot;
    if (prev.role !== "host") {
      throw { code: "link.gateRejected", message: "只有房主可以请出玩家" };
    }
    const target = String(args.uuid ?? "")
      .trim()
      .replaceAll("-", "")
      .toLowerCase();
    previewLinkSnapshot = {
      ...prev,
      players: prev.players.filter(
        (player) => player.uuid.replaceAll("-", "").toLowerCase() !== target,
      ),
      revision: prev.revision + 1,
    };
    emitPreview("link-updated", previewLinkSnapshot);
    return previewLinkSnapshot;
  },
  link_player_avatar: (args) => {
    const key = String(args.uuid ?? "")
      .trim()
      .replaceAll("-", "")
      .toLowerCase();
    if (!key) return null;
    const localAcc = previewAccounts.find(
      (item) => item.uuid.replaceAll("-", "").toLowerCase() === key,
    );
    if (localAcc?.skinHash && previewSkins[localAcc.skinHash]) {
      return previewSkins[localAcc.skinHash];
    }
    return previewGuestSkins[key] ?? null;
  },
  link_code_parse: (args) => parsePreviewRoomCode(String(args.raw ?? "")),
  link_join: (args) => {
    const parsed = parsePreviewRoomCode(String(args.roomCode ?? ""));
    if (!parsed.valid) {
      throw {
        code: "link.codeInvalid",
        message: "房间码格式无效或校验未通过，请核对后重新输入。",
      };
    }
    const account =
      previewAccounts.find((item) => item.id === previewSelected) ?? previewAccounts[0];
    if (!account) {
      throw { code: "auth.no_account", message: "请先使用 Microsoft 账号登录" };
    }
    const prev = previewLinkSnapshot;
    const mode = settings.link.privacyMode
      ? "privacy"
      : settings.link.directOnly
        ? "directOnly"
        : "standard";
    const matchedMods = [
      {
        fileName: "cloth-config-15.0.140-neoforge.jar",
        sha1: "0000000000000000000000000000000000000001",
        size: 1_120_000,
        modrinthProjectId: "9s6osm5g",
        curseforgeProjectId: null,
        versionNumber: "15.0.140",
      },
      {
        fileName: "ferritecore-7.0.2-neoforge.jar",
        sha1: "0000000000000000000000000000000000000002",
        size: 145_000,
        modrinthProjectId: "uXXizFIs",
        curseforgeProjectId: null,
        versionNumber: "7.0.2",
      },
      {
        fileName: "jade-1.21.1-neoforge-15.9.2.jar",
        sha1: "0000000000000000000000000000000000000003",
        size: 612_000,
        modrinthProjectId: "nvQzSEkH",
        curseforgeProjectId: null,
        versionNumber: "15.9.2",
      },
    ];
    const missingMods = [
      {
        fileName: "jei-1.21.1-neoforge-19.21.0.247.jar",
        sha1: "0000000000000000000000000000000000000011",
        size: 1_540_000,
        modrinthProjectId: "u6dXQJwZ",
        curseforgeProjectId: null,
        versionNumber: "19.21.0.247",
      },
      {
        fileName: "appleskin-neoforge-mc1.21-3.0.6.jar",
        sha1: "0000000000000000000000000000000000000012",
        size: 86_000,
        modrinthProjectId: "EsAfCjCV",
        curseforgeProjectId: null,
        versionNumber: "3.0.6",
      },
    ];
    const extraMods = [
      {
        fileName: "iris-neoforge-1.8.8+mc1.21.1.jar",
        sha1: "0000000000000000000000000000000000000021",
        size: 2_380_000,
        modrinthProjectId: "YL57xq9U",
        curseforgeProjectId: null,
        versionNumber: "1.8.8",
      },
    ];
    const versionDiffMods = [
      {
        key: "sodium",
        hostFile: "sodium-neoforge-0.6.5+mc1.21.1.jar",
        guestFile: "sodium-neoforge-0.6.3+mc1.21.1.jar",
        hostVersion: "0.6.5",
        guestVersion: "0.6.3",
      },
    ];
    const hostVersionDiffEntries = versionDiffMods.map((item, idx) => ({
      fileName: item.hostFile,
      sha1: `000000000000000000000000000000000000010${idx}`,
      size: 980_000,
      modrinthProjectId: "AANobbMI",
      curseforgeProjectId: null,
      versionNumber: item.hostVersion,
    }));
    previewLinkSnapshot = {
      ...prev,
      role: "guest",
      phase: "ready",
      roomCode: null,
      lanOffer: null,
      hostName: "Steve",
      hostInstanceId: null,
      players: [
        {
          name: account.name,
          uuid: account.uuid,
          connection: "local",
          latencyMs: null,
          online: true,
        },
        {
          name: "Alex",
          uuid: "1c1a3a4e-0000-4000-8000-000000000011",
          connection: mode === "privacy" ? "relay" : "direct",
          latencyMs: mode === "privacy" ? 42 : 16,
          online: true,
        },
        {
          name: "Charlie",
          uuid: "1c1a3a4e-0000-4000-8000-000000000013",
          connection: "relay",
          latencyMs: 142,
          online: true,
        },
      ],
      manifest: {
        gameVersion: "1.21.1",
        protocolVersion: 767,
        loader: { kind: "neoforge", version: "21.1.248" },
        mods: [...matchedMods, ...missingMods, ...hostVersionDiffEntries],
      },
      matchedInstance: {
        instanceId: DEMO_INSTANCE_ID,
        diff: {
          gameVersionMatch: true,
          loaderKindMatch: true,
          loaderVersionMatch: false,
          compatible: true,
          matchedCount: matchedMods.length,
          missingCount: missingMods.length,
          extraCount: extraMods.length,
          versionDiffCount: versionDiffMods.length,
          missing: missingMods,
          extra: extraMods,
          versionDiff: versionDiffMods,
        },
      },
      localProxyPort: 45678,
      boundAccountUuid: account.uuid,
      boundAccountName: account.name,
      tunnelMode: mode,
      error: null,
      lastEnd: null,
      hostAwayRemainingSecs: null,
      revision: prev.revision + 1,
    };
    emitPreview("link-updated", previewLinkSnapshot);
    return previewLinkSnapshot;
  },
  link_leave: () => {
    const prev = previewLinkSnapshot;
    previewLinkSnapshot = {
      ...prev,
      role: "idle",
      phase: "idle",
      roomCode: null,
      lanOffer: null,
      hostName: null,
      hostInstanceId: null,
      players: [],
      manifest: null,
      matchedInstance: null,
      localProxyPort: null,
      boundAccountUuid: null,
      boundAccountName: null,
      error: null,
      lastEnd: null,
      hostAwayRemainingSecs: null,
      revision: prev.revision + 1,
    };
    emitPreview("link-updated", previewLinkSnapshot);
    return previewLinkSnapshot;
  },
  link_play: (args) => {
    const account = previewAccounts.find((item) => item.id === previewSelected);
    if (!account) {
      throw { code: "auth.no_account", message: "请先使用 Microsoft 账号登录" };
    }
    const bound = previewLinkSnapshot.boundAccountUuid?.replaceAll("-", "").toLowerCase();
    const currentUuid = account.uuid.replaceAll("-", "").toLowerCase();
    if (bound && currentUuid !== bound) {
      throw {
        code: "link.accountChanged",
        message: `当前选中的账号和加入房间时绑定的不是同一个，请切回「${previewLinkSnapshot.boundAccountName ?? ""}」或使用当前账号重新加入。`,
      };
    }
    return handlers.launch_start?.({
      instanceId: String(args.instanceId ?? ""),
      world: null,
      server: null,
      memoryMb: args.memoryMb ?? null,
    });
  },
};

const PREVIEW_LINK_CODE = "LUMI-07JT-FGXS-T821-1AKJ";
const PREVIEW_CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

function parsePreviewRoomCode(raw: string): LinkCodeParseResult {
  const compact = raw.replace(/[\s-]+/g, "").toUpperCase();
  if (!compact) {
    return { valid: false, normalized: null, errorCode: "empty" };
  }
  const body = compact.startsWith("LUMI") ? compact.slice(4) : compact;
  if (body.length !== 16) {
    return { valid: false, normalized: null, errorCode: "invalidFormat" };
  }
  let bits = 0n;
  for (const ch of body) {
    const norm = ch === "O" ? "0" : ch === "I" || ch === "L" ? "1" : ch;
    const idx = PREVIEW_CROCKFORD.indexOf(norm);
    if (idx < 0) {
      return { valid: false, normalized: null, errorCode: "invalidFormat" };
    }
    bits = (bits << 5n) | BigInt(idx);
  }
  const checksum = Number(bits & 0x3ffn);
  const payload70 = bits >> 10n;
  let reg = 0;
  for (let shift = 69n; shift >= 0n; shift--) {
    const bit = Number((payload70 >> shift) & 1n);
    const msb = (reg >> 9) & 1;
    reg = (reg << 1) & 0x3ff;
    if ((msb ^ bit) !== 0) reg ^= 0x233;
  }
  if (reg !== checksum) {
    return { valid: false, normalized: null, errorCode: "invalidChecksum" };
  }
  let formatted = "";
  for (let i = 0; i < 16; i++) {
    const sym = Number((bits >> BigInt((15 - i) * 5)) & 0x1fn);
    formatted += PREVIEW_CROCKFORD[sym];
  }
  return {
    valid: true,
    normalized: `LUMI-${formatted.slice(0, 4)}-${formatted.slice(4, 8)}-${formatted.slice(8, 12)}-${formatted.slice(12, 16)}`,
    errorCode: null,
  };
}

const PREVIEW_LINK_COMPONENT: LinkComponentInfo = {
  state: "installed",
  version: "2.6.4",
  releaseUrl: "https://github.com/EasyTier/EasyTier/releases/tag/v2.6.4",
  archiveUrl:
    "https://github.com/EasyTier/EasyTier/releases/download/v2.6.4/easytier-windows-x86_64-v2.6.4.zip",
  archiveName: "easytier-windows-x86_64-v2.6.4.zip",
  archiveSize: 32657720,
  watchingImport: false,
  importNotice: null,
};

let previewLinkSnapshot: LinkSnapshot = {
  role: "idle",
  phase: "idle",
  roomCode: null,
  lanOffer: null,
  hostName: null,
  hostInstanceId: null,
  players: [],
  manifest: null,
  matchedInstance: null,
  localProxyPort: null,
  boundAccountUuid: null,
  boundAccountName: null,
  tunnelMode: "standard",
  error: null,
  lastEnd: null,
  hostAwayRemainingSecs: null,
  component: PREVIEW_LINK_COMPONENT,
  revision: 0,
};

/** 设置的版本号：和后端一样每改一次加 1 */
let settingsRevision = 0;
/** 和后端的设置补丁一样：对象逐层合并，别的值整个换掉 */
function mergeSettingsPatch(base: unknown, patch: unknown): unknown {
  if (
    typeof base !== "object" ||
    base === null ||
    Array.isArray(base) ||
    typeof patch !== "object" ||
    patch === null ||
    Array.isArray(patch)
  ) {
    return patch;
  }
  const merged: Record<string, unknown> = { ...(base as Record<string, unknown>) };
  for (const [key, value] of Object.entries(patch))
    merged[key] = mergeSettingsPatch(merged[key], value);
  return merged;
}

/** 和后端一样：改设置时换一份新的、版本号加 1、发 settings-changed */
function changePreviewSettings(change: (current: typeof settings) => typeof settings) {
  settings = change(settings);
  settingsRevision += 1;
  const snapshot = { revision: settingsRevision, settings };
  emitPreview("settings-changed", snapshot);
  return snapshot;
}

let callbackId = 1;
// 事件：记下订阅，`emitPreview` 时调用（模拟后端推事件）
const callbacks = new Map<number, (message: unknown) => void>();
const listeners = new Map<string, number[]>();
function emitPreview(event: string, payload: unknown) {
  for (const id of listeners.get(event) ?? []) callbacks.get(id)?.({ event, id, payload });
}
// 和 @tauri-apps/api 约定的全局对象：invoke 走这里，事件订阅返回假编号
Object.assign(window, {
  __previewDrop: (which?: string) => {
    // `__previewDrop("skin")`：模拟旧版本报告的皮肤拖放。
    if (which === "skin") {
      emitPreview("files-dropped", {
        items: [
          {
            token: "skin-drop",
            name: "我的皮肤.png",
            kind: "skin",
            problem: null,
            title: null,
            version: null,
            icon: null,
            size: 2100,
            from: null,
            folder: null,
          },
        ],
        rests: [],
      });
      return;
    }
    if (which === "bundle") {
      emitPreview("files-reading", true);
      window.setTimeout(
        () =>
          emitPreview("files-dropped", {
            items: droppedBundle,
            rests: [{ name: bundleName, count: 12 }],
          }),
        1000,
      );
      return;
    }
    emitPreview("files-dropped", {
      items:
        which === "pack" ? droppedPack : which === "minecraft" ? droppedGameRoot : droppedSample,
      rests: [],
    });
  },
  __previewHover: (on: boolean) => emitPreview("file-drag-hover", on),
  // 大世界要不要自动备份：控制台里 `__previewBackupAsk()`
  __previewBackupAsk: () =>
    emitPreview("backup-ask", {
      instanceId: DEMO_INSTANCE_ID,
      folder: DEMO_WORLD_FOLDER,
      worldName: isEnPreview ? "Starlight Valley" : "星光山谷",
      bytes: 1_520_000_000,
    }),
  __previewMemory: (mb: number) => {
    availableMb = mb;
  },
  __previewEmit: emitPreview,
  __previewAuthError: (code: string | null) => {
    previewAuthError = code;
  },
  __TAURI_INTERNALS__: {
    metadata: {
      currentWindow: { label: "main" },
      currentWebview: { windowLabel: "main", label: "main" },
    },
    transformCallback: (callback: (message: unknown) => void) => {
      const id = callbackId++;
      callbacks.set(id, callback);
      return id;
    },
    unregisterCallback: () => undefined,
    convertFileSrc: (path: string) => path,
    invoke: async (cmd: string, args: Record<string, unknown> = {}) => {
      if (cmd === "plugin:event|listen") {
        const event = String(args.event);
        const handler = Number(args.handler);
        listeners.set(event, [...(listeners.get(event) ?? []), handler]);
        return handler;
      }
      if (cmd.startsWith("plugin:event|")) return callbackId++;
      if (cmd.startsWith("plugin:")) return null;
      const handler = handlers[cmd];
      if (!handler) {
        console.warn("预览页没有模拟这个命令", cmd, args);
        return null;
      }
      return handler(args);
    },
  },
  __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener: () => undefined },
});

// 模拟好后端再加载真正的界面
await import("../main");
