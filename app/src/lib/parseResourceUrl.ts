import type { ContentSource } from "./bindings";
import type { InstallKind } from "./discover";

export interface ParsedResourceUrl {
  source: ContentSource;
  kind: InstallKind;
  projectId: string;
  canonicalUrl: string;
}

const MODRINTH_HOSTS = new Set(["modrinth.com", "www.modrinth.com"]);
const CURSEFORGE_HOSTS = new Set(["curseforge.com", "www.curseforge.com", "legacy.curseforge.com"]);

const MODRINTH_KIND_MAP: Record<string, InstallKind> = {
  mod: "mod",
  modpack: "modpack",
  resourcepack: "resourcePack",
  shader: "shader",
  datapack: "datapack",
};

const CURSEFORGE_KIND_MAP: Record<string, InstallKind> = {
  "mc-mods": "mod",
  modpacks: "modpack",
  "texture-packs": "resourcePack",
  shaders: "shader",
  worlds: "map",
  "data-packs": "datapack",
};

const MODRINTH_ID_RE = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,95}$/;
const CURSEFORGE_SLUG_RE = /^[a-zA-Z0-9][a-zA-Z0-9_-]{0,95}$/;

/**
 * 识别粘贴的 Modrinth / CurseForge 项目链接并校验安全边界：
 * 仅放行官方域名白名单与合法项目 slug / ID，拒绝伪造子域、路径穿越与非 HTTP(S) 协议。
 */
export function parseResourceUrl(raw: string): ParsedResourceUrl | null {
  const trimmed = raw.trim();
  if (!trimmed || /\s/.test(trimmed)) return null;
  if (!/^https?:\/\//i.test(trimmed)) return null;

  let parsed: URL;
  try {
    parsed = new URL(trimmed);
  } catch {
    return null;
  }

  if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
    return null;
  }

  const host = parsed.hostname.toLowerCase();
  const segments = parsed.pathname.split("/").filter(Boolean);

  if (MODRINTH_HOSTS.has(host)) {
    const rawKind = segments[0]?.toLowerCase() ?? "";
    const id = segments[1] ?? "";
    const kind = MODRINTH_KIND_MAP[rawKind];
    if (!kind || !id || id.includes("..") || !MODRINTH_ID_RE.test(id)) {
      return null;
    }
    return {
      source: "modrinth",
      kind,
      projectId: id,
      canonicalUrl: `https://modrinth.com/${rawKind}/${id}`,
    };
  }

  if (CURSEFORGE_HOSTS.has(host)) {
    const root = segments[0]?.toLowerCase() ?? "";
    const rawKind = segments[1]?.toLowerCase() ?? "";
    const slug = segments[2] ?? "";
    const kind = CURSEFORGE_KIND_MAP[rawKind];
    if (root !== "minecraft" || !kind || !slug || !CURSEFORGE_SLUG_RE.test(slug)) {
      return null;
    }
    return {
      source: "curseForge",
      kind,
      projectId: slug,
      canonicalUrl: `https://www.curseforge.com/minecraft/${rawKind}/${slug}`,
    };
  }

  return null;
}
