import { describe, expect, it } from "vitest";
import {
  evaluateWhatsNewOnBoot,
  getWhatsNewAutoOpen,
  setWhatsNewAutoOpen,
  WHATS_NEW_LAST_SEEN_KEY,
} from "./whatsNewState";

function memoryStorage(initial: Record<string, string> = {}) {
  const map = new Map<string, string>(Object.entries(initial));
  return {
    map,
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => {
      map.set(key, value);
    },
  };
}

describe("evaluateWhatsNewOnBoot", () => {
  it("never auto-opens outside Tauri runtime", () => {
    const storage = memoryStorage({ [WHATS_NEW_LAST_SEEN_KEY]: "0.11.0" });
    expect(
      evaluateWhatsNewOnBoot({
        currentVersion: "0.12.0",
        isTauri: false,
        onboarding: false,
        storage,
      }),
    ).toBe(false);
    expect(storage.getItem(WHATS_NEW_LAST_SEEN_KEY)).toBe("0.11.0");
  });

  it("silently records version on fresh install without opening", () => {
    const storage = memoryStorage();
    expect(
      evaluateWhatsNewOnBoot({
        currentVersion: "0.12.0",
        isTauri: true,
        onboarding: false,
        storage,
      }),
    ).toBe(false);
    expect(storage.getItem(WHATS_NEW_LAST_SEEN_KEY)).toBe("0.12.0");
  });

  it("silently records version during onboarding without opening", () => {
    const storage = memoryStorage({ [WHATS_NEW_LAST_SEEN_KEY]: "0.11.0" });
    expect(
      evaluateWhatsNewOnBoot({
        currentVersion: "0.12.0",
        isTauri: true,
        onboarding: true,
        storage,
      }),
    ).toBe(false);
    expect(storage.getItem(WHATS_NEW_LAST_SEEN_KEY)).toBe("0.12.0");
  });

  it("does not open when version matches last seen version", () => {
    const storage = memoryStorage({ [WHATS_NEW_LAST_SEEN_KEY]: "0.12.0" });
    expect(
      evaluateWhatsNewOnBoot({
        currentVersion: "0.12.0",
        isTauri: true,
        onboarding: false,
        storage,
      }),
    ).toBe(false);
  });

  it("opens after upgrading when auto-open is enabled", () => {
    const storage = memoryStorage({ [WHATS_NEW_LAST_SEEN_KEY]: "0.12.0" });
    expect(getWhatsNewAutoOpen(storage)).toBe(true);
    expect(
      evaluateWhatsNewOnBoot({
        currentVersion: "0.13.0",
        isTauri: true,
        onboarding: false,
        storage,
      }),
    ).toBe(true);
    expect(storage.getItem(WHATS_NEW_LAST_SEEN_KEY)).toBe("0.13.0");
  });

  it("respects user opt-out for auto-open", () => {
    const storage = memoryStorage({ [WHATS_NEW_LAST_SEEN_KEY]: "0.12.0" });
    setWhatsNewAutoOpen(false, storage);
    expect(getWhatsNewAutoOpen(storage)).toBe(false);
    expect(
      evaluateWhatsNewOnBoot({
        currentVersion: "0.13.0",
        isTauri: true,
        onboarding: false,
        storage,
      }),
    ).toBe(false);
    expect(storage.getItem(WHATS_NEW_LAST_SEEN_KEY)).toBe("0.13.0");
  });
});
