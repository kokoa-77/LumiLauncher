import { logError } from "@/lib/report";
import { COMMAND_CATALOG, type CommandSpec, type CommandVersion } from "./catalog";

export interface GeneratedCommand {
  command: string;
  warnings: string[];
}

export interface CommandPreset {
  id: string;
  name: string;
  commandId: string;
  version: CommandVersion;
  values: Record<string, string>;
  command: string;
  createdAt: number;
}

const PRESETS_KEY = "lumi.lab.commandPresets.v1";
const MAX_PRESETS = 50;

function val(values: Record<string, string>, key: string, fallback = ""): string {
  return (values[key] ?? fallback).trim();
}

function escapeSnbtDoubleQuote(text: string): string {
  return text.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
}

function buildGiveCommand(
  version: CommandVersion,
  values: Record<string, string>,
): GeneratedCommand {
  const warnings: string[] = [];
  const target = val(values, "target", "@p");
  const item = val(values, "item", "minecraft:diamond_sword") || "minecraft:diamond_sword";
  const count = val(values, "count", "1");
  const customName = val(values, "customName");
  const enchantId = val(values, "enchantId");
  const enchantLevel = val(values, "enchantLevel", "5") || "5";

  const modernComponents = version === "1.21.4+" || version === "1.20.5-1.21.3";
  let itemToken = item;

  if (modernComponents) {
    const parts: string[] = [];
    if (customName) {
      const escaped = escapeSnbtDoubleQuote(customName);
      parts.push(
        version === "1.21.4+"
          ? `minecraft:custom_name="${escaped}"`
          : `minecraft:custom_name='"${escaped}"'`,
      );
    }
    if (enchantId) {
      parts.push(
        version === "1.21.4+"
          ? `minecraft:enchantments={"${escapeSnbtDoubleQuote(enchantId)}":${enchantLevel}}`
          : `minecraft:enchantments={levels:{"${escapeSnbtDoubleQuote(enchantId)}":${enchantLevel}}}`,
      );
    }
    if (parts.length > 0) {
      itemToken = `${item}[${parts.join(",")}]`;
    }
  } else {
    const nbtParts: string[] = [];
    if (customName) {
      nbtParts.push(`display:{Name:'{"text":"${escapeSnbtDoubleQuote(customName)}"}'}`);
    }
    if (enchantId) {
      nbtParts.push(
        `Enchantments:[{id:"${escapeSnbtDoubleQuote(enchantId)}",lvl:${enchantLevel}s}]`,
      );
    }
    if (nbtParts.length > 0) {
      itemToken = `${item}{${nbtParts.join(",")}}`;
    }
  }

  const countSuffix = count && count !== "1" ? ` ${count}` : "";
  return { command: `give ${target} ${itemToken}${countSuffix}`, warnings };
}

function buildLocateCommand(
  version: CommandVersion,
  values: Record<string, string>,
): GeneratedCommand {
  const kind = val(values, "kind", "structure");
  const rawId = val(values, "id", "minecraft:stronghold") || "minecraft:stronghold";
  if (version === "1.13-1.18.2") {
    const bare = rawId.replace(/^minecraft:/, "");
    if (kind === "biome") {
      return { command: `locatebiome ${rawId}`, warnings: [] };
    }
    return { command: `locate ${bare}`, warnings: [] };
  }
  return { command: `locate ${kind} ${rawId}`, warnings: [] };
}

function buildEffectCommand(
  version: CommandVersion,
  values: Record<string, string>,
): GeneratedCommand {
  const warnings: string[] = [];
  const target = val(values, "target", "@s");
  const effect = val(values, "effect", "minecraft:night_vision");
  let seconds = val(values, "seconds", "300") || "300";
  const amplifier = val(values, "amplifier", "0") || "0";
  const hideParticles = val(values, "hideParticles", "true");

  if (seconds === "infinite" && version === "1.13-1.18.2") {
    warnings.push("1.13–1.18.2 不支持 infinite 关键字，已自动替换为 1000000 秒。");
    seconds = "1000000";
  }
  return {
    command: `effect give ${target} ${effect} ${seconds} ${amplifier} ${hideParticles}`,
    warnings,
  };
}

function buildTitleCommand(
  version: CommandVersion,
  values: Record<string, string>,
): GeneratedCommand {
  const target = val(values, "target", "@a");
  const slot = val(values, "slot", "title");
  const text = val(values, "text", "欢迎来到微光世界");
  const escaped = escapeSnbtDoubleQuote(text);
  const payload = version === "1.21.4+" ? `"${escaped}"` : `{"text":"${escaped}"}`;
  return { command: `title ${target} ${slot} ${payload}`, warnings: [] };
}

/** 根据选定版本和参数值生成可直接执行或放进命令方块的指令文本。 */
export function buildCommand(
  spec: CommandSpec,
  version: CommandVersion,
  values: Record<string, string>,
  includeSlash = true,
): GeneratedCommand {
  let result: GeneratedCommand;
  switch (spec.id) {
    case "give":
      result = buildGiveCommand(version, values);
      break;
    case "locate":
      result = buildLocateCommand(version, values);
      break;
    case "effect":
      result = buildEffectCommand(version, values);
      break;
    case "title":
      result = buildTitleCommand(version, values);
      break;
    case "tp":
      result = {
        command: `tp ${val(values, "target", "@s")} ${val(values, "destination", "~ ~10 ~")}`,
        warnings: [],
      };
      break;
    case "gamemode": {
      const target = val(values, "target");
      result = {
        command: `gamemode ${val(values, "mode", "creative")}${target ? ` ${target}` : ""}`,
        warnings: [],
      };
      break;
    }
    case "gamerule":
      result = {
        command: `gamerule ${val(values, "rule", "keepInventory")} ${val(values, "value", "true")}`,
        warnings: [],
      };
      break;
    case "summon": {
      const pos = val(values, "pos", "~ ~ ~");
      const nbt = val(values, "nbt");
      result = {
        command: `summon ${val(values, "entity", "minecraft:villager")} ${pos}${nbt ? ` ${nbt}` : ""}`,
        warnings: [],
      };
      break;
    }
    case "fill":
      result = {
        command: `fill ${val(values, "from", "~-5 ~ ~-5")} ${val(values, "to", "~5 ~3 ~5")} ${val(values, "block", "minecraft:stone")} ${val(values, "mode", "replace")}`,
        warnings: [],
      };
      break;
    case "setblock":
      result = {
        command: `setblock ${val(values, "pos", "~ ~ ~")} ${val(values, "block", "minecraft:glowstone")} ${val(values, "mode", "replace")}`,
        warnings: [],
      };
      break;
    case "clone":
      result = {
        command: `clone ${val(values, "begin", "~ ~ ~")} ${val(values, "end", "~8 ~8 ~8")} ${val(values, "dest", "~16 ~ ~")}`,
        warnings: [],
      };
      break;
    case "time":
      result = {
        command: `time ${val(values, "action", "set")} ${val(values, "value", "day")}`,
        warnings: [],
      };
      break;
    case "weather": {
      const dur = val(values, "duration");
      result = {
        command: `weather ${val(values, "type", "clear")}${dur ? ` ${dur}` : ""}`,
        warnings: [],
      };
      break;
    }
    case "xp":
      result = {
        command: `xp ${val(values, "action", "add")} ${val(values, "target", "@s")} ${val(values, "amount", "30")} ${val(values, "unit", "levels")}`,
        warnings: [],
      };
      break;
    case "clear": {
      const item = val(values, "item");
      const maxCount = val(values, "maxCount");
      const parts = [`clear ${val(values, "target", "@p")}`];
      if (item) {
        parts.push(item);
        if (maxCount) parts.push(maxCount);
      }
      result = { command: parts.join(" "), warnings: [] };
      break;
    }
    case "kill":
      result = {
        command: `kill ${val(values, "target", "@e[type=minecraft:item]")}`,
        warnings: [],
      };
      break;
    case "enchant":
      result = {
        command: `enchant ${val(values, "target", "@s")} ${val(values, "enchantment", "minecraft:unbreaking")} ${val(values, "level", "3")}`,
        warnings: [],
      };
      break;
    case "spawnpoint":
      result = {
        command: `spawnpoint ${val(values, "target", "@s")} ${val(values, "pos", "~ ~ ~")}`,
        warnings: [],
      };
      break;
    case "difficulty":
      result = { command: `difficulty ${val(values, "level", "normal")}`, warnings: [] };
      break;
    case "seed":
      result = { command: "seed", warnings: [] };
      break;
    case "msg":
      result = {
        command: `msg ${val(values, "target", "@p")} ${val(values, "message")}`,
        warnings: [],
      };
      break;
    case "trigger":
      result = {
        command: `trigger ${val(values, "objective", "home")} ${val(values, "mode", "add")} ${val(values, "value", "1")}`,
        warnings: [],
      };
      break;
    case "help": {
      const cmd = val(values, "command");
      result = { command: cmd ? `help ${cmd}` : "help", warnings: [] };
      break;
    }
    case "op":
      result = { command: `op ${val(values, "target", "Steve")}`, warnings: [] };
      break;
    case "whitelist": {
      const action = val(values, "action", "add");
      const player = val(values, "player");
      const needsPlayer = action === "add" || action === "remove";
      result = {
        command: needsPlayer && player ? `whitelist ${action} ${player}` : `whitelist ${action}`,
        warnings: [],
      };
      break;
    }
    case "save-all": {
      const flush = val(values, "flush");
      result = { command: flush ? `save-all ${flush}` : "save-all", warnings: [] };
      break;
    }
    default:
      result = { command: spec.name, warnings: [] };
      break;
  }

  const target = val(values, "target");
  if (target.startsWith("@n") && (version === "1.19-1.20.4" || version === "1.13-1.18.2")) {
    result.warnings.push(
      "@n 选择器自 Minecraft 1.21 起新增，低版本请改用 @e[limit=1,sort=nearest]。",
    );
  }

  const prefix = includeSlash ? "/" : "";
  return {
    command: `${prefix}${result.command.trim()}`,
    warnings: result.warnings,
  };
}

export function defaultParamsOf(spec: CommandSpec): Record<string, string> {
  const out: Record<string, string> = {};
  for (const param of spec.params) {
    out[param.key] = param.defaultValue ?? "";
  }
  return out;
}

export function findCommandSpec(id: string): CommandSpec {
  return COMMAND_CATALOG.find((c) => c.id === id) ?? COMMAND_CATALOG[0]!;
}

export function loadCommandPresets(): CommandPreset[] {
  try {
    const raw = localStorage.getItem(PRESETS_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (item): item is CommandPreset =>
        typeof item === "object" &&
        item !== null &&
        typeof (item as CommandPreset).id === "string" &&
        typeof (item as CommandPreset).name === "string" &&
        typeof (item as CommandPreset).commandId === "string" &&
        typeof (item as CommandPreset).command === "string",
    );
  } catch (error: unknown) {
    logError(error, "读取指令工坊本地预设");
    return [];
  }
}

export function saveCommandPreset(
  preset: Omit<CommandPreset, "id" | "createdAt">,
): CommandPreset[] {
  const existing = loadCommandPresets();
  const nextItem: CommandPreset = {
    ...preset,
    id: `cmd-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
    createdAt: Date.now(),
  };
  const next = [nextItem, ...existing].slice(0, MAX_PRESETS);
  try {
    localStorage.setItem(PRESETS_KEY, JSON.stringify(next));
  } catch (error: unknown) {
    logError(error, "保存指令工坊本地预设");
  }
  return next;
}

export function deleteCommandPreset(id: string): CommandPreset[] {
  const next = loadCommandPresets().filter((item) => item.id !== id);
  try {
    localStorage.setItem(PRESETS_KEY, JSON.stringify(next));
  } catch (error: unknown) {
    logError(error, "删除指令工坊本地预设");
  }
  return next;
}
