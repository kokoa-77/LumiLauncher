import { describe, expect, it } from "vitest";
import type { RecordedMod } from "@/lib/bindings";
import { formatRecordedMods } from "./LogModListCopy";

const sampleMods: RecordedMod[] = [
  {
    title: "Sodium",
    version: "0.6.0",
    fileName: "sodium-0.6.0.jar",
    enabled: true,
    source: "modrinth",
  },
  {
    title: "Custom Tweaks",
    version: null,
    fileName: "custom-tweaks.jar.disabled",
    enabled: false,
    source: null,
  },
];

describe("formatRecordedMods", () => {
  it("returns empty string for empty mod list", () => {
    expect(formatRecordedMods([], "plain")).toBe("");
    expect(formatRecordedMods([], "markdown")).toBe("");
  });

  it("formats plain list with version and disabled state", () => {
    expect(formatRecordedMods(sampleMods, "plain")).toBe(
      [
        "Sodium (0.6.0) [sodium-0.6.0.jar]",
        "Custom Tweaks [custom-tweaks.jar.disabled] [disabled]",
      ].join("\n"),
    );
  });

  it("formats markdown list with version and disabled state", () => {
    expect(formatRecordedMods(sampleMods, "markdown")).toBe(
      [
        "- **Sodium** `0.6.0` (`sodium-0.6.0.jar`)",
        "- **Custom Tweaks** (`custom-tweaks.jar.disabled`) *(disabled)*",
      ].join("\n"),
    );
  });
});
