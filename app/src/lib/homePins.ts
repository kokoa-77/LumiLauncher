export const HOME_PINS_KEY = "mcl.homePinnedTargets";
const MAX_PINS = 24;

export function worldPinKey(instanceId: string, folder: string): string {
  return `world:${instanceId}:${folder}`;
}

export function serverPinKey(instanceId: string, address: string): string {
  return `server:${instanceId}:${address.trim().toLowerCase()}`;
}

function normalizePins(raw: unknown): string[] {
  if (!Array.isArray(raw)) return [];
  const out: string[] = [];
  const seen = new Set<string>();
  for (const item of raw) {
    if (typeof item !== "string" || !item) continue;
    if (seen.has(item)) continue;
    seen.add(item);
    out.push(item);
    if (out.length >= MAX_PINS) break;
  }
  return out;
}

export function loadHomePins(): string[] {
  if (typeof localStorage === "undefined") return [];
  try {
    const raw = localStorage.getItem(HOME_PINS_KEY);
    if (!raw) return [];
    return normalizePins(JSON.parse(raw));
  } catch (error) {
    console.warn("[homePins] 读取置顶项失败", error);
    return [];
  }
}

export function saveHomePins(pins: readonly string[]): void {
  if (typeof localStorage === "undefined") return;
  try {
    localStorage.setItem(HOME_PINS_KEY, JSON.stringify(normalizePins(pins)));
  } catch (error) {
    console.warn("[homePins] 保存置顶项失败", error);
  }
}

export function toggleHomePin(
  pins: readonly string[],
  key: string,
): { next: string[]; pinned: boolean } {
  if (pins.includes(key)) {
    return { next: pins.filter((k) => k !== key), pinned: false };
  }
  return { next: [key, ...pins].slice(0, MAX_PINS), pinned: true };
}

export function sortWithPinned<T>(
  items: readonly T[],
  pins: readonly string[],
  keyOf: (item: T) => string,
): T[] {
  if (pins.length === 0) return [...items];
  const order = new Map(pins.map((key, idx) => [key, idx]));
  const pinned: { item: T; rank: number }[] = [];
  const rest: T[] = [];
  for (const item of items) {
    const rank = order.get(keyOf(item));
    if (rank !== undefined) {
      pinned.push({ item, rank });
    } else {
      rest.push(item);
    }
  }
  pinned.sort((a, b) => a.rank - b.rank);
  return [...pinned.map((entry) => entry.item), ...rest];
}
