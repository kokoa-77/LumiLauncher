import type { AnnouncementEntry, AnnouncementSeverity } from "./bindings";

export const DISMISSED_ANNOUNCEMENTS_KEY = "lumi.dismissedAnnouncements";
const MAX_DISMISSED_IDS = 64;

const SEVERITY_RANK: Record<AnnouncementSeverity, number> = {
  danger: 3,
  warning: 2,
  info: 1,
};

function parseSemverParts(raw: string): [number, number, number] | null {
  const cleaned = raw.trim().replace(/^v/i, "").split(/[-+]/)[0] ?? "";
  const parts = cleaned.split(".");
  if (parts.length === 0 || parts.length > 4) return null;
  const nums: number[] = [];
  for (let i = 0; i < 3; i += 1) {
    const seg = parts[i] ?? "0";
    if (!/^\d+$/.test(seg)) return null;
    nums.push(Number.parseInt(seg, 10));
  }
  return [nums[0] ?? 0, nums[1] ?? 0, nums[2] ?? 0];
}

export function compareSemver(a: string, b: string): number {
  const pa = parseSemverParts(a);
  const pb = parseSemverParts(b);
  if (!pa || !pb) return 0;
  for (let i = 0; i < 3; i += 1) {
    const ai = pa[i] ?? 0;
    const bi = pb[i] ?? 0;
    if (ai !== bi) return ai < bi ? -1 : 1;
  }
  return 0;
}

export function filterActiveAnnouncements(
  entries: AnnouncementEntry[],
  {
    appVersion,
    nowMs = Date.now(),
    dismissedIds = new Set<string>(),
  }: {
    appVersion: string | null | undefined;
    nowMs?: number;
    dismissedIds?: ReadonlySet<string>;
  },
): AnnouncementEntry[] {
  const version = appVersion?.trim() ?? "";

  const active = entries.filter((entry) => {
    if (entry.dismissible && dismissedIds.has(entry.id)) {
      return false;
    }
    if (entry.minVersion && version) {
      if (!parseSemverParts(version) || !parseSemverParts(entry.minVersion)) return false;
      if (compareSemver(version, entry.minVersion) < 0) return false;
    }
    if (entry.maxVersion && version) {
      if (!parseSemverParts(version) || !parseSemverParts(entry.maxVersion)) return false;
      if (compareSemver(version, entry.maxVersion) > 0) return false;
    }
    if (entry.startsAt) {
      const start = Date.parse(entry.startsAt);
      if (Number.isNaN(start) || nowMs < start) return false;
    }
    if (entry.expiresAt) {
      const end = Date.parse(entry.expiresAt);
      if (Number.isNaN(end) || nowMs > end) return false;
    }
    return true;
  });

  return [...active].sort((a, b) => SEVERITY_RANK[b.severity] - SEVERITY_RANK[a.severity]);
}

export function loadDismissedAnnouncementIds(): Set<string> {
  try {
    const raw = window.localStorage.getItem(DISMISSED_ANNOUNCEMENTS_KEY);
    if (!raw) return new Set();
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return new Set();
    return new Set(parsed.filter((v): v is string => typeof v === "string"));
  } catch {
    return new Set();
  }
}

export function dismissAnnouncementId(id: string): Set<string> {
  const next = new Set(loadDismissedAnnouncementIds());
  next.delete(id);
  next.add(id);
  const trimmed = [...next].slice(-MAX_DISMISSED_IDS);
  try {
    window.localStorage.setItem(DISMISSED_ANNOUNCEMENTS_KEY, JSON.stringify(trimmed));
  } catch (error) {
    console.warn("[Lumi] 写入已读公告失败", error);
  }
  return new Set(trimmed);
}
