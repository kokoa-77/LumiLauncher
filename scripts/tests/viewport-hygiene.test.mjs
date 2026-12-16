import assert from "node:assert/strict";
import { test } from "node:test";

import {
  formatHygieneIssues,
  VIEWPORT_HYGIENE_EXPRESSION,
  VIEWPORT_HYGIENE_WEBDRIVER_SCRIPT,
} from "../lib/viewport-hygiene.mjs";

test("视口卫生脚本对 CDP 与 WebDriver 语法均合法", () => {
  assert.doesNotThrow(() => new Function(`return ${VIEWPORT_HYGIENE_EXPRESSION};`));
  assert.doesNotThrow(() => new Function(VIEWPORT_HYGIENE_WEBDRIVER_SCRIPT));
});

test("formatHygieneIssues 在无问题时返回 null，有问题时输出结构化摘要", () => {
  assert.equal(
    formatHygieneIssues("Home", { viewport: { width: 940, height: 600 }, totalIssues: 0, issues: [] }),
    null,
  );
  const formatted = formatHygieneIssues("Settings", {
    viewport: { width: 940, height: 600, scrollWidth: 940 },
    totalIssues: 2,
    issues: [
      { kind: "horizontal-clip", element: '<button "Apply">', detail: "rect=[900..960] bounds=[0..940]" },
      { kind: "missing-aria-label", element: "<button>", detail: "icon-only interactive element lacks aria-label / text" },
    ],
  });
  assert.ok(formatted?.includes("Settings (940x600)"));
  assert.ok(formatted?.includes("[horizontal-clip]"));
  assert.ok(formatted?.includes("[missing-aria-label]"));
});
