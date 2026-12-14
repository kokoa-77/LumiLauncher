export type SeedMapDimension = "overworld" | "nether" | "end";

/**
 * 将 Minecraft Java 版版本号映射为 Chunkbase Seed Map 支持的平台标识。
 * 兼容 1.18–1.21.x 及 26.x 新年号版本。
 */
export function mapChunkbasePlatform(gameVersion?: string | null): string {
  if (!gameVersion) return "java_1_21_4";
  const match = gameVersion.trim().match(/^(\d+)\.(\d+)(?:\.(\d+))?/);
  if (!match) return "java_1_21_4";

  const major = Number(match[1]);
  const minor = Number(match[2]);
  const patch = Number(match[3] ?? 0);

  if (major >= 26) return "java_1_21_4";
  if (major === 1) {
    if (minor > 21 || (minor === 21 && patch >= 4)) return "java_1_21_4";
    if (minor === 21 && patch >= 2) return "java_1_21_2";
    if (minor === 21) return "java_1_21";
    if (minor === 20 && patch >= 5) return "java_1_20_5";
    if (minor === 20) return "java_1_20";
    if (minor === 19) return "java_1_19";
    if (minor === 18) return "java_1_18";
    if (minor === 17) return "java_1_17";
    if (minor >= 14) return "java_1_16";
    if (minor >= 12) return "java_1_13";
  }
  return "java_1_21_4";
}

export function normalizeSeedDimension(raw?: string | null): SeedMapDimension {
  const lower = (raw ?? "").toLowerCase();
  if (lower.includes("nether")) return "nether";
  if (lower.includes("end")) return "end";
  return "overworld";
}

export function buildSeedMapUrl({
  seed,
  gameVersion,
  x = 0,
  z = 0,
  dimension,
}: {
  seed: string;
  gameVersion?: string | null;
  x?: number | null;
  z?: number | null;
  dimension?: string | null;
}): string {
  const platform = mapChunkbasePlatform(gameVersion);
  const dim = normalizeSeedDimension(dimension);
  const cx = Number.isFinite(x) ? Math.round(x as number) : 0;
  const cz = Number.isFinite(z) ? Math.round(z as number) : 0;
  return `https://www.chunkbase.com/apps/seed-map#seed=${encodeURIComponent(seed.trim())}&platform=${encodeURIComponent(platform)}&dimension=${encodeURIComponent(dim)}&x=${cx}&z=${cz}&zoom=0.5`;
}
