// E2E 与截图矩阵共用的视口布局防溢出与无障碍基础卫生检查。
// 零外部依赖：可在 W3C WebDriver `execute/sync` 与 Chrome DevTools Protocol `Runtime.evaluate` 下直接运行。

export const VIEWPORT_HYGIENE_EXPRESSION = `(() => {
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const sw = document.documentElement.scrollWidth;
  const issues = [];
  const MAX_ISSUES = 40;

  const describe = (el) => {
    const tag = el.tagName.toLowerCase();
    const role = el.getAttribute("role");
    const aria = el.getAttribute("aria-label");
    const rawText = (el.innerText || el.textContent || "").replace(/\\s+/g, " ").trim().slice(0, 32);
    const label = aria || rawText || el.getAttribute("placeholder") || el.id || "";
    return label ? \`<\${tag}\${role ? \` role="\${role}"\` : ""} "\${label}">\` : \`<\${tag}\${role ? \` role="\${role}"\` : ""}>\`;
  };

  if (sw > vw + 1) {
    issues.push({
      kind: "document-horizontal-overflow",
      element: "documentElement",
      detail: \`scrollWidth \${sw}px > innerWidth \${vw}px\`,
    });
  }

  const selector = 'button, [role="button"], [role="menuitem"], [role="tab"], input';
  const nodes = Array.from(document.querySelectorAll(selector));
  let totalIssues = issues.length;

  for (const el of nodes) {
    if (el.closest('[aria-hidden="true"], [inert]')) continue;
    const style = getComputedStyle(el);
    if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") continue;
    const rect = el.getBoundingClientRect();
    if (rect.width < 1 || rect.height < 1) continue;

    const dialog = el.closest('[role="dialog"]');
    let boundLeft = 0;
    let boundRight = vw;
    let boundTop = 0;
    let boundBottom = vh;
    if (dialog) {
      const dRect = dialog.getBoundingClientRect();
      if (dRect.width < 1 || dRect.height < 1) continue;
      boundLeft = Math.max(0, dRect.left);
      boundRight = Math.min(vw, dRect.right);
      boundTop = Math.max(0, dRect.top);
      boundBottom = Math.min(vh, dRect.bottom);
    }

    let inHorizScroll = false;
    let cur = el.parentElement;
    while (cur && cur !== document.body && cur !== dialog) {
      const cs = getComputedStyle(cur);
      if (
        (cs.overflowX === "auto" || cs.overflowX === "scroll") &&
        cur.scrollWidth > cur.clientWidth + 1
      ) {
        inHorizScroll = true;
        break;
      }
      cur = cur.parentElement;
    }

    const inVerticalRange = rect.bottom > boundTop + 1 && rect.top < boundBottom - 1;
    if (!inHorizScroll && inVerticalRange) {
      if (rect.left < boundLeft - 1 || rect.right > boundRight + 1) {
        totalIssues += 1;
        if (issues.length < MAX_ISSUES) {
          issues.push({
            kind: "horizontal-clip",
            element: describe(el),
            detail: \`rect=[\${Math.round(rect.left)}..\${Math.round(rect.right)}] bounds=[\${Math.round(boundLeft)}..\${Math.round(boundRight)}]\`,
          });
        }
      }
    }

    if (el.tagName !== "INPUT") {
      const visibleText = (el.innerText || el.textContent || "").replace(/\\s+/g, "").trim();
      const ariaLabel = (el.getAttribute("aria-label") || "").trim();
      const labelledBy = (el.getAttribute("aria-labelledby") || "").trim();
      if (visibleText === "" && ariaLabel === "" && labelledBy === "") {
        totalIssues += 1;
        if (issues.length < MAX_ISSUES) {
          issues.push({
            kind: "missing-aria-label",
            element: describe(el),
            detail: "icon-only interactive element lacks aria-label / text",
          });
        }
      }
    }

    const nativeTitle = el.getAttribute("title");
    if (nativeTitle && nativeTitle.trim() !== "") {
      totalIssues += 1;
      if (issues.length < MAX_ISSUES) {
        issues.push({
          kind: "native-title",
          element: describe(el),
          detail: \`title="\${nativeTitle.trim().slice(0, 32)}"\`,
        });
      }
    }
  }

  return {
    viewport: { width: vw, height: vh, scrollWidth: sw },
    totalIssues,
    issues,
  };
})()`;

export const VIEWPORT_HYGIENE_WEBDRIVER_SCRIPT = `return ${VIEWPORT_HYGIENE_EXPRESSION};`;

export function formatHygieneIssues(pageLabel, report) {
  if (!report || !Array.isArray(report.issues) || report.issues.length === 0) {
    return null;
  }
  const count = report.totalIssues ?? report.issues.length;
  const lines = report.issues.map(
    (item) => `  - [${item.kind}] ${item.element}: ${item.detail}`,
  );
  return `${pageLabel} (${report.viewport?.width ?? "?"}x${report.viewport?.height ?? "?"}) 检出 ${count} 处布局/无障碍问题:\n${lines.join("\n")}`;
}
