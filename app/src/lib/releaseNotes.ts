export type InlineToken =
  | { type: "text"; value: string }
  | { type: "code"; value: string }
  | { type: "bold"; children: Array<{ type: "text" | "code"; value: string }> }
  | { type: "link"; label: string; href: string };

export type ReleaseBlock = {
  type: "h3" | "quote" | "li" | "p";
  tokens: InlineToken[];
};

const SAFE_HTTPS_URL_RE = /^https:\/\/[^\s)>]+$/i;
const ENGLISH_HEADING_RE = /^##\s+English\s*$/im;
const CHINESE_HEADING_RE = /^##\s+简体中文\s*$/im;

function stripDividers(text: string): string {
  return text
    .replace(/^\s*(?:---\s*\n)+/, "")
    .replace(/(?:\n\s*---)+\s*$/, "")
    .trim();
}

/**
 * 按当前界面语言从双语 Release 说明（`## English` / `## 简体中文`）中提取对应语言段落。
 * 若正文不包含双语分节标记，则原样返回修剪后的正文。
 */
export function splitBilingualReleaseNotes(body: string, lang: string): string {
  const normalized = body.replace(/\r\n/g, "\n").trim();
  if (!normalized) return "";

  const enMatch = ENGLISH_HEADING_RE.exec(normalized);
  const zhMatch = CHINESE_HEADING_RE.exec(normalized);
  if (!enMatch && !zhMatch) {
    return stripDividers(normalized);
  }

  const sections: Array<{ key: "en" | "zh"; headingStart: number; contentStart: number }> = [];
  if (enMatch) {
    sections.push({
      key: "en",
      headingStart: enMatch.index,
      contentStart: enMatch.index + enMatch[0].length,
    });
  }
  if (zhMatch) {
    sections.push({
      key: "zh",
      headingStart: zhMatch.index,
      contentStart: zhMatch.index + zhMatch[0].length,
    });
  }
  sections.sort((a, b) => a.headingStart - b.headingStart);

  const picked: Partial<Record<"en" | "zh", string>> = {};
  for (let i = 0; i < sections.length; i += 1) {
    const current = sections[i];
    if (!current) continue;
    const next = sections[i + 1];
    const rawSlice = normalized.slice(
      current.contentStart,
      next?.headingStart ?? normalized.length,
    );
    const cleaned = stripDividers(rawSlice);
    if (cleaned) {
      picked[current.key] = cleaned;
    }
  }

  const preferZh = lang.toLowerCase().startsWith("zh");
  if (preferZh) {
    return picked.zh ?? picked.en ?? stripDividers(normalized);
  }
  return picked.en ?? picked.zh ?? stripDividers(normalized);
}

export function splitInlineCode(text: string): Array<{ type: "text" | "code"; value: string }> {
  const parts: Array<{ type: "text" | "code"; value: string }> = [];
  const regex = /`([^`]+)`/g;
  let last = 0;
  for (const match of text.matchAll(regex)) {
    const idx = match.index ?? 0;
    if (idx > last) {
      parts.push({ type: "text", value: text.slice(last, idx) });
    }
    parts.push({ type: "code", value: match[1] ?? "" });
    last = idx + match[0].length;
  }
  if (last < text.length) {
    parts.push({ type: "text", value: text.slice(last) });
  }
  return parts.length > 0 ? parts : [{ type: "text", value: text }];
}

export function parseInlineMarkdown(text: string): InlineToken[] {
  const tokens: InlineToken[] = [];
  const tokenRe = /\[([^\]]+)\]\(([^\s()]+(?:\([^\s()]*\)[^\s()]*)*)\)|\*\*([^*]+)\*\*|`([^`]+)`/g;
  let last = 0;

  for (const match of text.matchAll(tokenRe)) {
    const idx = match.index ?? 0;
    if (idx > last) {
      tokens.push({ type: "text", value: text.slice(last, idx) });
    }

    if (match[1] !== undefined && match[2] !== undefined) {
      const label = match[1];
      const href = match[2];
      if (SAFE_HTTPS_URL_RE.test(href)) {
        tokens.push({ type: "link", label, href });
      } else {
        tokens.push({ type: "text", value: label });
      }
    } else if (match[3] !== undefined) {
      tokens.push({ type: "bold", children: splitInlineCode(match[3]) });
    } else if (match[4] !== undefined) {
      tokens.push({ type: "code", value: match[4] });
    }

    last = idx + match[0].length;
  }

  if (last < text.length) {
    tokens.push({ type: "text", value: text.slice(last) });
  }

  return tokens.length > 0 ? tokens : [{ type: "text", value: text }];
}

export function parseReleaseBlocks(body: string): ReleaseBlock[] {
  const blocks: ReleaseBlock[] = [];
  for (const raw of body.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line === ">" || line === "---") continue;
    if (line.startsWith("### ")) {
      blocks.push({ type: "h3", tokens: parseInlineMarkdown(line.slice(4).trim()) });
    } else if (line.startsWith("## ")) {
      blocks.push({ type: "h3", tokens: parseInlineMarkdown(line.slice(3).trim()) });
    } else if (line.startsWith("> ")) {
      blocks.push({ type: "quote", tokens: parseInlineMarkdown(line.slice(2).trim()) });
    } else if (line.startsWith("- ") || line.startsWith("* ")) {
      blocks.push({ type: "li", tokens: parseInlineMarkdown(line.slice(2).trim()) });
    } else {
      blocks.push({ type: "p", tokens: parseInlineMarkdown(line) });
    }
  }
  return blocks;
}
