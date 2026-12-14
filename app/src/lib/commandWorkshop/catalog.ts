import { COMMAND_CATALOG_EXTRA } from "./catalogExtra";

/**
 * 纯离线「指令工坊（命令生成器）」目录与版本矩阵：
 * - 零联网、零外部依赖，完整覆盖 Minecraft Java 版 1.13–26.x 的高频命令；
 * - 支持按 OP 权限等级（0–4）与功能分类筛选、目标选择器快捷标签及中文 Wiki 入口。
 */

export type CommandVersion = "1.21.4+" | "1.20.5-1.21.3" | "1.19-1.20.4" | "1.13-1.18.2";

export type OpLevel = 0 | 1 | 2 | 3 | 4;

export type CommandCategory = "items" | "world" | "blocks" | "entities" | "admin" | "utility";

export type ParamType = "target" | "text" | "number" | "coords" | "select";

export interface CommandParamSpec {
  key: string;
  labelZh: string;
  labelEn: string;
  type: ParamType;
  required?: boolean;
  defaultValue?: string;
  placeholderZh?: string;
  placeholderEn?: string;
  options?: { value: string; labelZh: string; labelEn: string }[];
  minVersion?: CommandVersion;
}

export interface CommandSpec {
  id: string;
  name: string;
  titleZh: string;
  titleEn: string;
  summaryZh: string;
  summaryEn: string;
  category: CommandCategory;
  opLevel: OpLevel;
  wikiSlug: string;
  params: CommandParamSpec[];
}

export interface SelectorPreset {
  token: string;
  labelZh: string;
  labelEn: string;
  minVersion?: CommandVersion;
}

export const COMMAND_VERSIONS: {
  id: CommandVersion;
  labelZh: string;
  labelEn: string;
}[] = [
  {
    id: "1.21.4+",
    labelZh: "1.21.4 – 26.x（最新数据组件）",
    labelEn: "1.21.4 – 26.x (Latest Components)",
  },
  {
    id: "1.20.5-1.21.3",
    labelZh: "1.20.5 – 1.21.3（数据组件）",
    labelEn: "1.20.5 – 1.21.3 (Components)",
  },
  {
    id: "1.19-1.20.4",
    labelZh: "1.19 – 1.20.4（传统 NBT）",
    labelEn: "1.19 – 1.20.4 (Legacy NBT)",
  },
  {
    id: "1.13-1.18.2",
    labelZh: "1.13 – 1.18.2（扁平化指令）",
    labelEn: "1.13 – 1.18.2 (Flattening)",
  },
];

export const TARGET_SELECTORS: SelectorPreset[] = [
  { token: "@s", labelZh: "@s · 自己", labelEn: "@s · Self" },
  { token: "@p", labelZh: "@p · 最近玩家", labelEn: "@p · Nearest player" },
  { token: "@a", labelZh: "@a · 所有玩家", labelEn: "@a · All players" },
  { token: "@r", labelZh: "@r · 随机玩家", labelEn: "@r · Random player" },
  { token: "@e", labelZh: "@e · 所有实体", labelEn: "@e · All entities" },
  {
    token: "@n",
    labelZh: "@n · 最近实体 (1.21+)",
    labelEn: "@n · Nearest entity (1.21+)",
    minVersion: "1.20.5-1.21.3",
  },
];

export const SELECTOR_MODIFIERS: { suffix: string; labelZh: string; labelEn: string }[] = [
  { suffix: "[distance=..10]", labelZh: "10 格内", labelEn: "Within 10m" },
  { suffix: "[gamemode=survival]", labelZh: "仅生存模式", labelEn: "Survival only" },
  { suffix: "[type=!player]", labelZh: "排除玩家", labelEn: "Exclude players" },
  { suffix: "[type=minecraft:zombie]", labelZh: "仅僵尸", labelEn: "Zombies only" },
  { suffix: "[limit=1,sort=nearest]", labelZh: "最近 1 个", labelEn: "Nearest 1" },
];

/** 按实例游戏版本自动推断对应的指令代际。 */
export function inferCommandVersion(gameVersion?: string | null): CommandVersion {
  if (!gameVersion) return "1.21.4+";
  const clean = gameVersion.trim();
  const match = clean.match(/^(\d+)\.(\d+)(?:\.(\d+))?/);
  if (!match) return "1.21.4+";
  const major = Number(match[1]);
  const minor = Number(match[2]);
  const patch = Number(match[3] ?? 0);

  if (major >= 26) return "1.21.4+";
  if (major === 1) {
    if (minor > 21 || (minor === 21 && patch >= 4)) return "1.21.4+";
    if (minor === 21 || (minor === 20 && patch >= 5)) return "1.20.5-1.21.3";
    if (minor >= 19) return "1.19-1.20.4";
    return "1.13-1.18.2";
  }
  return "1.21.4+";
}

export function buildCommandWikiUrl(wikiSlug: string, isZh: boolean): string {
  if (isZh) {
    return `https://zh.minecraft.wiki/w/${encodeURIComponent(`命令/${wikiSlug}`)}`;
  }
  return `https://minecraft.wiki/w/Commands/${encodeURIComponent(wikiSlug)}`;
}

export function buildCommandPortalWikiUrl(isZh: boolean): string {
  if (isZh) {
    return "https://zh.minecraft.wiki/w/%E5%91%BD%E4%BB%A4";
  }
  return "https://minecraft.wiki/w/Commands";
}

export const COMMAND_CATALOG: CommandSpec[] = [
  {
    id: "give",
    name: "give",
    titleZh: "给予物品 (/give)",
    titleEn: "Give Item (/give)",
    summaryZh: "向目标玩家发放指定物品，自动按版本切换数据组件或传统 NBT。",
    summaryEn: "Gives an item to targets using version-appropriate components or NBT.",
    category: "items",
    opLevel: 2,
    wikiSlug: "give",
    params: [
      {
        key: "target",
        labelZh: "目标玩家",
        labelEn: "Target",
        type: "target",
        required: true,
        defaultValue: "@p",
      },
      {
        key: "item",
        labelZh: "物品 ID",
        labelEn: "Item ID",
        type: "text",
        required: true,
        defaultValue: "minecraft:diamond_sword",
        placeholderZh: "如 minecraft:diamond_sword",
        placeholderEn: "e.g. minecraft:diamond_sword",
      },
      { key: "count", labelZh: "数量", labelEn: "Count", type: "number", defaultValue: "1" },
      {
        key: "customName",
        labelZh: "自定义名称（可选）",
        labelEn: "Custom Name (optional)",
        type: "text",
        defaultValue: "",
        placeholderZh: "如 微光之刃",
        placeholderEn: "e.g. Lumi Blade",
      },
      {
        key: "enchantId",
        labelZh: "附魔 ID（可选）",
        labelEn: "Enchantment ID (optional)",
        type: "text",
        defaultValue: "",
        placeholderZh: "如 minecraft:sharpness",
        placeholderEn: "e.g. minecraft:sharpness",
      },
      {
        key: "enchantLevel",
        labelZh: "附魔等级",
        labelEn: "Enchant Level",
        type: "number",
        defaultValue: "5",
      },
    ],
  },
  {
    id: "tp",
    name: "tp",
    titleZh: "传送 (/tp)",
    titleEn: "Teleport (/tp)",
    summaryZh: "将玩家或实体传送到指定坐标或另一个目标处。",
    summaryEn: "Teleports entities to coordinates or another entity.",
    category: "entities",
    opLevel: 2,
    wikiSlug: "teleport",
    params: [
      {
        key: "target",
        labelZh: "被传送目标",
        labelEn: "Target",
        type: "target",
        required: true,
        defaultValue: "@s",
      },
      {
        key: "destination",
        labelZh: "目的坐标或实体",
        labelEn: "Destination / Coords",
        type: "coords",
        required: true,
        defaultValue: "~ ~10 ~",
      },
    ],
  },
  {
    id: "gamemode",
    name: "gamemode",
    titleZh: "切换游戏模式 (/gamemode)",
    titleEn: "Game Mode (/gamemode)",
    summaryZh: "切换目标玩家的生存、创造、冒险或旁观模式。",
    summaryEn: "Sets a player's game mode.",
    category: "utility",
    opLevel: 2,
    wikiSlug: "gamemode",
    params: [
      {
        key: "mode",
        labelZh: "模式",
        labelEn: "Mode",
        type: "select",
        required: true,
        defaultValue: "creative",
        options: [
          { value: "survival", labelZh: "生存 (survival)", labelEn: "Survival" },
          { value: "creative", labelZh: "创造 (creative)", labelEn: "Creative" },
          { value: "adventure", labelZh: "冒险 (adventure)", labelEn: "Adventure" },
          { value: "spectator", labelZh: "旁观 (spectator)", labelEn: "Spectator" },
        ],
      },
      { key: "target", labelZh: "目标玩家", labelEn: "Target", type: "target", defaultValue: "@s" },
    ],
  },
  {
    id: "gamerule",
    name: "gamerule",
    titleZh: "修改游戏规则 (/gamerule)",
    titleEn: "Game Rule (/gamerule)",
    summaryZh: "调整死亡不掉落、防爆、昼夜循环、玩家睡眠比例等世界规则。",
    summaryEn: "Sets or queries a game rule value.",
    category: "world",
    opLevel: 2,
    wikiSlug: "gamerule",
    params: [
      {
        key: "rule",
        labelZh: "规则名",
        labelEn: "Rule",
        type: "select",
        required: true,
        defaultValue: "keepInventory",
        options: [
          {
            value: "keepInventory",
            labelZh: "死亡不掉落 (keepInventory)",
            labelEn: "keepInventory",
          },
          { value: "mobGriefing", labelZh: "生物破坏方块 (mobGriefing)", labelEn: "mobGriefing" },
          {
            value: "doDaylightCycle",
            labelZh: "昼夜循环 (doDaylightCycle)",
            labelEn: "doDaylightCycle",
          },
          {
            value: "doWeatherCycle",
            labelZh: "天气变化 (doWeatherCycle)",
            labelEn: "doWeatherCycle",
          },
          { value: "doFireTick", labelZh: "火焰蔓延 (doFireTick)", labelEn: "doFireTick" },
          {
            value: "playersSleepingPercentage",
            labelZh: "入睡跳过夜晚比例 (%)",
            labelEn: "playersSleepingPercentage",
          },
          {
            value: "randomTickSpeed",
            labelZh: "随机刻速率 (randomTickSpeed)",
            labelEn: "randomTickSpeed",
          },
        ],
      },
      {
        key: "value",
        labelZh: "设定值",
        labelEn: "Value",
        type: "text",
        required: true,
        defaultValue: "true",
      },
    ],
  },
  {
    id: "effect",
    name: "effect",
    titleZh: "状态效果 (/effect give)",
    titleEn: "Status Effect (/effect give)",
    summaryZh: "给予目标指定药水效果、持续秒数与倍率（支持隐藏粒子）。",
    summaryEn: "Applies a status effect to targets.",
    category: "entities",
    opLevel: 2,
    wikiSlug: "effect",
    params: [
      {
        key: "target",
        labelZh: "目标",
        labelEn: "Target",
        type: "target",
        required: true,
        defaultValue: "@s",
      },
      {
        key: "effect",
        labelZh: "效果 ID",
        labelEn: "Effect",
        type: "select",
        required: true,
        defaultValue: "minecraft:night_vision",
        options: [
          {
            value: "minecraft:night_vision",
            labelZh: "夜视 (night_vision)",
            labelEn: "Night Vision",
          },
          { value: "minecraft:speed", labelZh: "迅捷 (speed)", labelEn: "Speed" },
          { value: "minecraft:haste", labelZh: "急迫 (haste)", labelEn: "Haste" },
          { value: "minecraft:strength", labelZh: "力量 (strength)", labelEn: "Strength" },
          {
            value: "minecraft:regeneration",
            labelZh: "生命恢复 (regeneration)",
            labelEn: "Regeneration",
          },
          {
            value: "minecraft:resistance",
            labelZh: "抗性提升 (resistance)",
            labelEn: "Resistance",
          },
          {
            value: "minecraft:fire_resistance",
            labelZh: "抗火 (fire_resistance)",
            labelEn: "Fire Resistance",
          },
          {
            value: "minecraft:water_breathing",
            labelZh: "水下呼吸 (water_breathing)",
            labelEn: "Water Breathing",
          },
        ],
      },
      {
        key: "seconds",
        labelZh: "持续秒数或 infinite",
        labelEn: "Seconds or infinite",
        type: "text",
        defaultValue: "300",
      },
      {
        key: "amplifier",
        labelZh: "等级减 1 (0=I级)",
        labelEn: "Amplifier (0=Lvl I)",
        type: "number",
        defaultValue: "0",
      },
      {
        key: "hideParticles",
        labelZh: "隐藏粒子",
        labelEn: "Hide particles",
        type: "select",
        defaultValue: "true",
        options: [
          { value: "true", labelZh: "隐藏 (true)", labelEn: "Hide (true)" },
          { value: "false", labelZh: "显示 (false)", labelEn: "Show (false)" },
        ],
      },
    ],
  },
  {
    id: "summon",
    name: "summon",
    titleZh: "召唤实体 (/summon)",
    titleEn: "Summon Entity (/summon)",
    summaryZh: "在指定坐标生成生物、闪电、TNT 或展示实体。",
    summaryEn: "Summons an entity at the given coordinates.",
    category: "entities",
    opLevel: 2,
    wikiSlug: "summon",
    params: [
      {
        key: "entity",
        labelZh: "实体 ID",
        labelEn: "Entity ID",
        type: "text",
        required: true,
        defaultValue: "minecraft:villager",
      },
      { key: "pos", labelZh: "坐标", labelEn: "Position", type: "coords", defaultValue: "~ ~ ~" },
      {
        key: "nbt",
        labelZh: "附加 NBT（可选）",
        labelEn: "NBT (optional)",
        type: "text",
        defaultValue: "",
        placeholderZh: "如 {NoAI:1b}",
        placeholderEn: "e.g. {NoAI:1b}",
      },
    ],
  },
  {
    id: "fill",
    name: "fill",
    titleZh: "区域填充 (/fill)",
    titleEn: "Fill Blocks (/fill)",
    summaryZh: "批量填充、清空（air）或替换两个对角坐标之间的方块。",
    summaryEn: "Fills all or specific blocks in a region.",
    category: "blocks",
    opLevel: 2,
    wikiSlug: "fill",
    params: [
      {
        key: "from",
        labelZh: "起点坐标",
        labelEn: "From",
        type: "coords",
        required: true,
        defaultValue: "~-5 ~ ~-5",
      },
      {
        key: "to",
        labelZh: "终点坐标",
        labelEn: "To",
        type: "coords",
        required: true,
        defaultValue: "~5 ~3 ~5",
      },
      {
        key: "block",
        labelZh: "方块 ID",
        labelEn: "Block",
        type: "text",
        required: true,
        defaultValue: "minecraft:stone",
      },
      {
        key: "mode",
        labelZh: "填充模式",
        labelEn: "Mode",
        type: "select",
        defaultValue: "replace",
        options: [
          { value: "replace", labelZh: "替换 (replace)", labelEn: "Replace" },
          { value: "hollow", labelZh: "空心外壳 (hollow)", labelEn: "Hollow" },
          { value: "outline", labelZh: "仅外框 (outline)", labelEn: "Outline" },
          { value: "keep", labelZh: "仅填空气 (keep)", labelEn: "Keep" },
          { value: "destroy", labelZh: "破坏旧块 (destroy)", labelEn: "Destroy" },
        ],
      },
    ],
  },
  {
    id: "setblock",
    name: "setblock",
    titleZh: "放置方块 (/setblock)",
    titleEn: "Set Block (/setblock)",
    summaryZh: "在指定精确坐标放置或替换单个方块。",
    summaryEn: "Changes a block to another block.",
    category: "blocks",
    opLevel: 2,
    wikiSlug: "setblock",
    params: [
      {
        key: "pos",
        labelZh: "坐标",
        labelEn: "Position",
        type: "coords",
        required: true,
        defaultValue: "~ ~ ~",
      },
      {
        key: "block",
        labelZh: "方块 ID",
        labelEn: "Block",
        type: "text",
        required: true,
        defaultValue: "minecraft:glowstone",
      },
      {
        key: "mode",
        labelZh: "方式",
        labelEn: "Mode",
        type: "select",
        defaultValue: "replace",
        options: [
          { value: "replace", labelZh: "替换 (replace)", labelEn: "Replace" },
          { value: "keep", labelZh: "仅空处放置 (keep)", labelEn: "Keep" },
          { value: "destroy", labelZh: "破坏原方块 (destroy)", labelEn: "Destroy" },
        ],
      },
    ],
  },
  {
    id: "clone",
    name: "clone",
    titleZh: "克隆建筑区域 (/clone)",
    titleEn: "Clone Region (/clone)",
    summaryZh: "将一片三维方块区域完整复制到目标基准坐标。",
    summaryEn: "Clones blocks from one region to another.",
    category: "blocks",
    opLevel: 2,
    wikiSlug: "clone",
    params: [
      {
        key: "begin",
        labelZh: "源起点",
        labelEn: "Begin",
        type: "coords",
        required: true,
        defaultValue: "~ ~ ~",
      },
      {
        key: "end",
        labelZh: "源终点",
        labelEn: "End",
        type: "coords",
        required: true,
        defaultValue: "~8 ~8 ~8",
      },
      {
        key: "dest",
        labelZh: "目标放置点",
        labelEn: "Destination",
        type: "coords",
        required: true,
        defaultValue: "~16 ~ ~",
      },
    ],
  },
  ...COMMAND_CATALOG_EXTRA,
];
