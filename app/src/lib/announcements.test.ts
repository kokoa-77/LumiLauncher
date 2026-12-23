import { describe, expect, it } from "vitest";
import { compareSemver, filterActiveAnnouncements } from "./announcements";
import type { AnnouncementEntry } from "./bindings";

function makeEntry(overrides: Partial<AnnouncementEntry> = {}): AnnouncementEntry {
  return {
    id: "n-1",
    severity: "info",
    titleZh: "提示",
    titleEn: "Notice",
    bodyZh: "正文",
    bodyEn: "Body",
    linkUrl: null,
    linkLabelZh: null,
    linkLabelEn: null,
    minVersion: null,
    maxVersion: null,
    startsAt: null,
    expiresAt: null,
    dismissible: true,
    ...overrides,
  };
}

describe("compareSemver", () => {
  it("compares core versions ignoring leading v and prerelease suffix", () => {
    expect(compareSemver("v0.12.0", "0.12.0")).toBe(0);
    expect(compareSemver("0.12.0-beta.1", "0.13.0")).toBe(-1);
    expect(compareSemver("1.0.1", "0.13.9")).toBe(1);
  });
});

describe("filterActiveAnnouncements", () => {
  const nowMs = Date.parse("2026-12-23T12:00:00Z");

  it("filters by inclusive minVersion and maxVersion", () => {
    const entries = [
      makeEntry({ id: "old", maxVersion: "0.11.9" }),
      makeEntry({ id: "hit", minVersion: "0.12.0", maxVersion: "0.13.0" }),
      makeEntry({ id: "future", minVersion: "0.14.0" }),
    ];
    expect(
      filterActiveAnnouncements(entries, { appVersion: "0.12.0", nowMs }).map((e) => e.id),
    ).toEqual(["hit"]);
  });

  it("filters by time window and rejects invalid timestamps", () => {
    const entries = [
      makeEntry({ id: "not-started", startsAt: "2026-12-24T00:00:00Z" }),
      makeEntry({ id: "expired", expiresAt: "2026-12-22T00:00:00Z" }),
      makeEntry({ id: "invalid", startsAt: "not-a-date" }),
      makeEntry({
        id: "active",
        startsAt: "2026-12-23T00:00:00Z",
        expiresAt: "2026-12-24T00:00:00Z",
      }),
    ];
    expect(
      filterActiveAnnouncements(entries, { appVersion: "0.12.0", nowMs }).map((e) => e.id),
    ).toEqual(["active"]);
  });

  it("respects dismissed state only when dismissible is true", () => {
    const entries = [
      makeEntry({ id: "d1", dismissible: true }),
      makeEntry({ id: "d2", dismissible: false }),
    ];
    const dismissedIds = new Set(["d1", "d2"]);
    expect(
      filterActiveAnnouncements(entries, { appVersion: "0.12.0", nowMs, dismissedIds }).map(
        (e) => e.id,
      ),
    ).toEqual(["d2"]);
  });

  it("sorts by severity danger > warning > info", () => {
    const entries = [
      makeEntry({ id: "i", severity: "info" }),
      makeEntry({ id: "d", severity: "danger" }),
      makeEntry({ id: "w", severity: "warning" }),
    ];
    expect(
      filterActiveAnnouncements(entries, { appVersion: "0.12.0", nowMs }).map((e) => e.id),
    ).toEqual(["d", "w", "i"]);
  });
});
