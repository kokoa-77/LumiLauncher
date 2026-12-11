import { unwrap } from "./api";
import { commands, type GameVersionEntry, type PlatformTags } from "./bindings";
import { logError } from "./report";

/** 游戏版本目录与平台标签前端内存缓存有效期（15 分钟，与后端 `CATALOG_TTL` 一致）。 */
export const CATALOG_TTL_MS = 15 * 60_000;

interface CacheEntry<T> {
  at: number;
  value: T;
}

let entriesCache: CacheEntry<GameVersionEntry[]> | null = null;
let entriesInflight: Promise<GameVersionEntry[]> | null = null;

let tagsCache: CacheEntry<PlatformTags> | null = null;
let tagsInflight: Promise<PlatformTags | null> | null = null;

const isFresh = <T>(entry: CacheEntry<T> | null): entry is CacheEntry<T> =>
  entry !== null && Date.now() - entry.at < CATALOG_TTL_MS;

/** 读取 Mojang 游戏版本目录（15 分钟自动过期，`force = true` 立即重拉）。 */
export async function getGameVersionEntries(force = false): Promise<GameVersionEntry[]> {
  if (!force && isFresh(entriesCache)) return entriesCache.value;
  if (!force && entriesInflight) return entriesInflight;
  const req = commands
    .catalogGameVersionEntries()
    .then(unwrap)
    .then((list) => {
      entriesCache = { at: Date.now(), value: list };
      return list;
    })
    .finally(() => {
      if (entriesInflight === req) entriesInflight = null;
    });
  entriesInflight = req;
  return req;
}

/** 同步 Modrinth 平台版本与加载器标签（离线或失败时返回最近一次成功值或 null）。 */
export async function getPlatformTags(force = false): Promise<PlatformTags | null> {
  if (!force && isFresh(tagsCache)) return tagsCache.value;
  if (!force && tagsInflight) return tagsInflight;
  const req = commands
    .discoverPlatformTags(force)
    .then(unwrap)
    .then((tags) => {
      tagsCache = { at: Date.now(), value: tags };
      return tags;
    })
    .catch((error: unknown) => {
      logError(error, "同步平台版本与加载器标签");
      return tagsCache?.value ?? null;
    })
    .finally(() => {
      if (tagsInflight === req) tagsInflight = null;
    });
  tagsInflight = req;
  return req;
}

/** 手动点击刷新后失效全部版本/平台标签前端缓存。 */
export function invalidateCatalogCache(): void {
  entriesCache = null;
  entriesInflight = null;
  tagsCache = null;
  tagsInflight = null;
}

/** 合并 Mojang 版本清单与平台版本标签（去重保序；可选是否包含快照与预发布版）。 */
export function mergeVersionOptions(
  entries: readonly GameVersionEntry[],
  platformTags: PlatformTags | null,
  includeSnapshots: boolean,
): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  const allowCategory = (cat: string) =>
    cat === "release" || (includeSnapshots && cat === "snapshot");

  // 平台可能更早收录新发布版本，先合并平台中尚未进入 Mojang 清单前列的条目
  const mojangMap = new Map(entries.map((e) => [e.id, e]));
  for (const tag of platformTags?.gameVersions ?? []) {
    const t = tag.versionType.toLowerCase();
    const isSnap = t === "snapshot";
    const isRel = t === "release";
    if (!isRel && !(includeSnapshots && isSnap)) continue;
    if (!mojangMap.has(tag.version) && !seen.has(tag.version)) {
      seen.add(tag.version);
      out.push(tag.version);
    }
  }
  for (const entry of entries) {
    if (!allowCategory(entry.category) || seen.has(entry.id)) continue;
    seen.add(entry.id);
    out.push(entry.id);
  }
  return out;
}
