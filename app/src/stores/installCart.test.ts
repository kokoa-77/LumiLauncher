import { beforeEach, describe, expect, it } from "vitest";
import { type CartEntry, cartEntryKey, MAX_CART_ITEMS, useInstallCart } from "./installCart";

function makeEntry(id: string, source: "modrinth" | "curseForge" = "modrinth"): CartEntry {
  return {
    source,
    projectId: id,
    kind: "mod",
    title: `Mod ${id}`,
    iconUrl: null,
  };
}

describe("useInstallCart", () => {
  beforeEach(() => {
    useInstallCart.setState({ itemsByInstance: {} });
  });

  it("isolates carts per instance and deduplicates entries", () => {
    const store = useInstallCart.getState();
    expect(store.add("inst-a", makeEntry("sodium"))).toBe(true);
    expect(store.add("inst-a", makeEntry("sodium"))).toBe(true);
    expect(store.add("inst-a", makeEntry("sodium", "curseForge"))).toBe(true);
    expect(store.add("inst-b", makeEntry("iris"))).toBe(true);

    const a = useInstallCart.getState().itemsByInstance["inst-a"] ?? [];
    const b = useInstallCart.getState().itemsByInstance["inst-b"] ?? [];
    expect(a.map((i) => `${i.source}:${i.projectId}`)).toEqual([
      "modrinth:sodium",
      "curseForge:sodium",
    ]);
    expect(b.map((i) => i.projectId)).toEqual(["iris"]);
    expect(useInstallCart.getState().has("inst-a", "modrinth", "sodium")).toBe(true);
    expect(useInstallCart.getState().has("inst-b", "modrinth", "sodium")).toBe(false);
  });

  it("supports toggle, remove, removeMany, and clear", () => {
    const store = useInstallCart.getState();
    expect(store.toggle("inst-a", makeEntry("lithium"))).toBe(true);
    expect(store.toggle("inst-a", makeEntry("ferritecore"))).toBe(true);
    expect(store.toggle("inst-a", makeEntry("sodium"))).toBe(true);
    expect(store.toggle("inst-a", makeEntry("lithium"))).toBe(false);

    expect(
      (useInstallCart.getState().itemsByInstance["inst-a"] ?? []).map((i) => i.projectId),
    ).toEqual(["ferritecore", "sodium"]);

    store.removeMany("inst-a", [cartEntryKey("modrinth", "ferritecore")]);
    expect(
      (useInstallCart.getState().itemsByInstance["inst-a"] ?? []).map((i) => i.projectId),
    ).toEqual(["sodium"]);

    store.clear("inst-a");
    expect(useInstallCart.getState().itemsByInstance["inst-a"]).toBeUndefined();
  });

  it("enforces the 50-item per-instance cart limit", () => {
    const store = useInstallCart.getState();
    for (let i = 0; i < MAX_CART_ITEMS; i += 1) {
      expect(store.add("inst-a", makeEntry(`mod-${i}`))).toBe(true);
    }
    expect(store.add("inst-a", makeEntry("mod-overflow"))).toBe(false);
    expect((useInstallCart.getState().itemsByInstance["inst-a"] ?? []).length).toBe(MAX_CART_ITEMS);
  });

  it("batch-adds entries atomically with deduplication and capacity limits", () => {
    const store = useInstallCart.getState();
    expect(store.addMany("", [makeEntry("sodium")])).toEqual({
      added: 0,
      duplicates: 0,
      skippedLimit: 0,
      entries: [],
    });

    store.add("inst-a", makeEntry("sodium"));
    const first = store.addMany("inst-a", [
      makeEntry("sodium"),
      makeEntry("iris"),
      makeEntry("iris"),
      makeEntry("lithium", "curseForge"),
    ]);
    expect(first.added).toBe(2);
    expect(first.duplicates).toBe(2);
    expect(first.skippedLimit).toBe(0);
    expect(first.entries.map((i) => `${i.source}:${i.projectId}`)).toEqual([
      "modrinth:sodium",
      "modrinth:iris",
      "curseForge:lithium",
    ]);
    expect(
      (useInstallCart.getState().itemsByInstance["inst-a"] ?? []).map(
        (i) => `${i.source}:${i.projectId}`,
      ),
    ).toEqual(["modrinth:sodium", "modrinth:iris", "curseForge:lithium"]);

    const bulk = Array.from({ length: MAX_CART_ITEMS }, (_, idx) => makeEntry(`extra-${idx}`));
    const overflow = store.addMany("inst-a", bulk);
    expect(overflow.added).toBe(MAX_CART_ITEMS - 3);
    expect(overflow.skippedLimit).toBe(3);
    expect(overflow.entries).toHaveLength(MAX_CART_ITEMS - 3);
    expect((useInstallCart.getState().itemsByInstance["inst-a"] ?? []).length).toBe(MAX_CART_ITEMS);
  });
});
