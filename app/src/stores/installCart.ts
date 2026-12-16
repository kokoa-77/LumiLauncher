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

interface InstallCartStore {
  /** 按实例 ID 隔离的会话级待装清单（不落盘，重启清空）。 */
  itemsByInstance: Record<string, CartEntry[]>;
  add: (instanceId: string, entry: CartEntry) => boolean;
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
