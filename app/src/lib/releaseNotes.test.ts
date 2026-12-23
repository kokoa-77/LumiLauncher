import { describe, expect, it } from "vitest";
import {
  parseInlineMarkdown,
  parseReleaseBlocks,
  splitBilingualReleaseNotes,
} from "./releaseNotes";

const SAMPLE_BILINGUAL = [
  "## English",
  "",
  "English summary.",
  "",
  "### ✨ What's Changed",
  "- ✨ **Feature** — Added [docs](https://lumilauncher.org/docs).",
  "",
  "---",
  "",
  "## 简体中文",
  "",
  "中文概述。",
  "",
  "### ✨ 本次更新",
  "- ✨ **新功能** — 新增说明。",
].join("\r\n");

describe("splitBilingualReleaseNotes", () => {
  it("picks Chinese section for zh and zh-CN locales", () => {
    expect(splitBilingualReleaseNotes(SAMPLE_BILINGUAL, "zh-CN")).toContain("中文概述。");
    expect(splitBilingualReleaseNotes(SAMPLE_BILINGUAL, "zh-CN")).not.toContain("English summary.");
    expect(splitBilingualReleaseNotes(SAMPLE_BILINGUAL, "zh")).toContain("### ✨ 本次更新");
  });

  it("picks English section for en-US locale", () => {
    const out = splitBilingualReleaseNotes(SAMPLE_BILINGUAL, "en-US");
    expect(out).toContain("English summary.");
    expect(out).not.toContain("中文概述。");
  });

  it("returns original trimmed body when bilingual markers are absent", () => {
    expect(splitBilingualReleaseNotes("  ### Fixes\n- Bug fix  ", "zh-CN")).toBe(
      "### Fixes\n- Bug fix",
    );
  });

  it("falls back to the available language section when one side is missing", () => {
    const enOnly = "## English\n\nOnly English.";
    expect(splitBilingualReleaseNotes(enOnly, "zh-CN")).toBe("Only English.");
  });
});

describe("parseReleaseBlocks & parseInlineMarkdown", () => {
  it("parses headings, quotes, lists, bold, code and https links", () => {
    const blocks = parseReleaseBlocks(
      [
        "### ✨ Updates",
        "> **Note:** See [issues](https://github.com/kokoa-77/LumiLauncher/issues).",
        "- **Core** — Uses `latest.json`",
        "* Secondary item",
        "Plain paragraph",
      ].join("\n"),
    );

    expect(blocks.map((b) => b.type)).toEqual(["h3", "quote", "li", "li", "p"]);
    expect(blocks[1]?.tokens).toContainEqual({
      type: "link",
      label: "issues",
      href: "https://github.com/kokoa-77/LumiLauncher/issues",
    });
    expect(blocks[2]?.tokens).toContainEqual({ type: "code", value: "latest.json" });
  });

  it("downgrades non-HTTPS links and keeps raw HTML as plain text", () => {
    const tokens = parseInlineMarkdown(
      "[js](javascript:alert(1)) [http](http://example.com) [data](data:text/html,hi) <script>alert(1)</script>",
    );
    expect(tokens.some((t) => t.type === "link")).toBe(false);
    const renderedText = tokens.map((t) => (t.type === "text" ? t.value : "")).join("");
    expect(renderedText).toContain("js");
    expect(renderedText).toContain("http");
    expect(renderedText).toContain("data");
    expect(renderedText).toContain("<script>alert(1)</script>");
  });
});
