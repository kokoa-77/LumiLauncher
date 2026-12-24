import { create } from "zustand";
import type { ContentKind, ContentSource } from "@/lib/bindings";

export const MAX_CART_ITEMS = 50;
export const EMPTY_CART: readonly CartEntry[] = [];

export interface CartEntry {
  source: ContentSource;
  projectId: string;
  kind: ContentKind;
  title: string;
  iconUrl: string | null;
}

export function cartEntryKey(source: ContentSource, projectId: string): string {
  return `${source}:${projectId}`;
}

export interface AddManyResult {
  /** 本次新写入待装清单的条目数 */
  added: number;
  /** 因已在清单中或本次输入重复而被跳过的条目数 */
  duplicates: number;
  /** 因触及单实例容量上限未能加入的条目数 */
  skippedLimit: number;
  /** 本次请求中最终位于待装清单内的对应条目（含原本已在清单中的匹配项，按输入顺序去重） */
  entries: CartEntry[];
}

interface InstallCartStore {
  /** 按实例 ID 隔离的会话级待装清单（不落盘，重启清空）。 */
  itemsByInstance: Record<string, CartEntry[]>;
  add: (instanceId: string, entry: CartEntry) => boolean;
  addMany: (instanceId: string, entries: readonly CartEntry[]) => AddManyResult;
  remove: (instanceId: string, source: ContentSource, projectId: string) => void;
  toggle: (instanceId: string, entry: CartEntry) => boolean;
  removeMany: (instanceId: string, keys: Iterable<string>) => void;
  clear: (instanceId: string) => void;
  has: (instanceId: string, source: ContentSource, projectId: string) => boolean;
}

export const useInstallCart = create<InstallCartStore>((set, get) => ({
  itemsByInstance: {},

  add: (instanceId, entry) => {
    if (!instanceId) return false;
    const current = get().itemsByInstance[instanceId] ?? [];
    const targetKey = cartEntryKey(entry.source, entry.projectId);
    if (current.some((item) => cartEntryKey(item.source, item.projectId) === targetKey)) {
      return true;
    }
    if (current.length >= MAX_CART_ITEMS) return false;
    set((state) => ({
      itemsByInstance: {
        ...state.itemsByInstance,
        [instanceId]: [...(state.itemsByInstance[instanceId] ?? []), entry],
      },
    }));
    return true;
  },

  addMany: (instanceId, entries) => {
    if (!instanceId || entries.length === 0) {
      return { added: 0, duplicates: 0, skippedLimit: 0, entries: [] };
    }
    const current = get().itemsByInstance[instanceId] ?? [];
    const existingByKey = new Map(
      current.map((item) => [cartEntryKey(item.source, item.projectId), item] as const),
    );
    const toAppend: CartEntry[] = [];
    const seenBatch = new Set<string>();
    const resolvedEntries: CartEntry[] = [];
    let duplicates = 0;
    let skippedLimit = 0;

    for (const entry of entries) {
      const key = cartEntryKey(entry.source, entry.projectId);
      if (seenBatch.has(key)) {
        duplicates += 1;
        continue;
      }
      seenBatch.add(key);

      const existing = existingByKey.get(key);
      if (existing) {
        duplicates += 1;
        resolvedEntries.push(existing);
        continue;
      }

      if (current.length + toAppend.length >= MAX_CART_ITEMS) {
        skippedLimit += 1;
        continue;
      }

      toAppend.push(entry);
      resolvedEntries.push(entry);
    }

    if (toAppend.length > 0) {
      set((state) => {
        const prev = state.itemsByInstance[instanceId] ?? [];
        const prevKeys = new Set(prev.map((item) => cartEntryKey(item.source, item.projectId)));
        const fresh = toAppend.filter((item) => {
          const key = cartEntryKey(item.source, item.projectId);
          if (prevKeys.has(key)) return false;
          prevKeys.add(key);
          return true;
        });
        const room = Math.max(0, MAX_CART_ITEMS - prev.length);
        const accepted = fresh.slice(0, room);
        if (accepted.length === 0) return state;
        return {
          itemsByInstance: {
            ...state.itemsByInstance,
            [instanceId]: [...prev, ...accepted],
          },
        };
      });
    }

    return {
      added: toAppend.length,
      duplicates,
      skippedLimit,
      entries: resolvedEntries,
    };
  },

  remove: (instanceId, source, projectId) => {
    const targetKey = cartEntryKey(source, projectId);
    set((state) => {
      const current = state.itemsByInstance[instanceId];
      if (!current) return state;
      const next = current.filter(
        (item) => cartEntryKey(item.source, item.projectId) !== targetKey,
      );
      if (next.length === current.length) return state;
      return {
        itemsByInstance: {
          ...state.itemsByInstance,
          [instanceId]: next,
        },
      };
    });
  },

  toggle: (instanceId, entry) => {
    if (!instanceId) return false;
    const current = get().itemsByInstance[instanceId] ?? [];
    const exists = current.some(
      (item) =>
        cartEntryKey(item.source, item.projectId) === cartEntryKey(entry.source, entry.projectId),
    );
    if (exists) {
      get().remove(instanceId, entry.source, entry.projectId);
      return false;
    }
    return get().add(instanceId, entry);
  },

  removeMany: (instanceId, keys) => {
    const dropSet = new Set(keys);
    if (dropSet.size === 0) return;
    set((state) => {
      const current = state.itemsByInstance[instanceId];
      if (!current || current.length === 0) return state;
      const next = current.filter(
        (item) => !dropSet.has(cartEntryKey(item.source, item.projectId)),
      );
      if (next.length === current.length) return state;
      return {
        itemsByInstance: {
          ...state.itemsByInstance,
          [instanceId]: next,
        },
      };
    });
  },

  clear: (instanceId) =>
    set((state) => {
      if (!(instanceId in state.itemsByInstance)) return state;
      const next = { ...state.itemsByInstance };
      delete next[instanceId];
      return { itemsByInstance: next };
    }),

  has: (instanceId, source, projectId) => {
    const current = get().itemsByInstance[instanceId];
    if (!current) return false;
    const targetKey = cartEntryKey(source, projectId);
    return current.some((item) => cartEntryKey(item.source, item.projectId) === targetKey);
  },
}));
