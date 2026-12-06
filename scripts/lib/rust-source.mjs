// Rust 源码的轻量处理：判断测试文件、去掉注释和 `#[cfg(test)]` 模块，给门禁规则用。
// 不是完整的解析器：只认字符串、字符字面量、注释三种会让大括号计数出错的东西。

/** 整个文件都是测试：`tests/` 目录、`benches/` 目录、`tests.rs`、`*_tests.rs`。 */
export function isRustTestFile(rel) {
  return (
    /(^|\/)(tests|benches)\//.test(rel) || /(^|\/)tests\.rs$/.test(rel) || /_tests\.rs$/.test(rel)
  );
}

/** 原始字符串 `r"…"` 前面那个字符；`br"…"` 跳过 `b` 再看。 */
function rawPrefix(text, i) {
  const prev = text[i - 1] ?? "";
  return prev === "b" ? (text[i - 2] ?? "") : prev;
}

/**
 * 把注释和字符串内容换成空格（换行保留，行号不变），方便后面数大括号、做文字匹配。
 * 字符串的引号保留，里面的内容清空；`keepStrings` 为真时字符串原样保留。
 */
export function blankRustComments(text, { keepStrings = false } = {}) {
  let out = "";
  let i = 0;
  const n = text.length;
  const blank = (s) => s.replace(/[^\n]/g, " ");
  while (i < n) {
    const c = text[i];
    const next = text[i + 1];
    if (c === "/" && next === "/") {
      const end = text.indexOf("\n", i);
      const stop = end === -1 ? n : end;
      out += blank(text.slice(i, stop));
      i = stop;
    } else if (c === "/" && next === "*") {
      let depth = 1;
      let j = i + 2;
      while (j < n && depth > 0) {
        if (text[j] === "/" && text[j + 1] === "*") {
          depth++;
          j += 2;
        } else if (text[j] === "*" && text[j + 1] === "/") {
          depth--;
          j += 2;
        } else {
          j++;
        }
      }
      out += blank(text.slice(i, j));
      i = j;
    } else if (c === "r" && /^r#*"/.test(text.slice(i, i + 10)) && !/[A-Za-z0-9_]/.test(rawPrefix(text, i))) {
      const hashes = text.slice(i + 1).match(/^#*/)[0];
      const open = i + 1 + hashes.length + 1;
      const close = text.indexOf(`"${hashes}`, open);
      const stop = close === -1 ? n : close + 1 + hashes.length;
      const body = text.slice(open, close === -1 ? n : close);
      out += text.slice(i, open) + (keepStrings ? body : blank(body)) + text.slice(close === -1 ? n : close, stop);
      i = stop;
    } else if (c === '"') {
      let j = i + 1;
      while (j < n && text[j] !== '"') j += text[j] === "\\" ? 2 : 1;
      const body = text.slice(i + 1, j);
      out += `"${keepStrings ? body : blank(body)}"`;
      i = j + 1;
    } else if (c === "'" && /^'(\\.|[^\\'\n])'/.test(text.slice(i, i + 4))) {
      // 字符字面量（`'{'`、`'\''`）；生命周期 `'a` 不会走到这里
      const len = text[i + 1] === "\\" ? 4 : 3;
      out += keepStrings ? text.slice(i, i + len) : "' '".padEnd(len, " ");
      i += len;
    } else {
      out += c;
      i++;
    }
  }
  return out;
}

/** `#[cfg(test)] mod xxx { ... }` 整块的范围 `[开始, 结束)`。`text` 要先过 `blankRustComments`。 */
export function cfgTestRanges(text) {
  const re = /#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{/g;
  const ranges = [];
  for (let m = re.exec(text); m; m = re.exec(text)) {
    let depth = 1;
    let j = m.index + m[0].length;
    while (j < text.length && depth > 0) {
      if (text[j] === "{") depth++;
      else if (text[j] === "}") depth--;
      j++;
    }
    ranges.push([m.index, j]);
    re.lastIndex = j;
  }
  return ranges;
}

function blankRanges(text, ranges) {
  let out = "";
  let last = 0;
  for (const [a, b] of ranges) {
    out += text.slice(last, a) + text.slice(a, b).replace(/[^\n]/g, " ");
    last = b;
  }
  return out + text.slice(last);
}

/**
 * 非测试代码：去掉注释和 `#[cfg(test)]` 模块（换成空白，行号不变）；测试文件返回空串。
 * 默认连字符串内容也清空；`keepStrings` 为真时字符串保留（查 `"settings.json"` 这类字面量用）。
 */
export function rustProductionCode(rel, text, { keepStrings = false } = {}) {
  if (isRustTestFile(rel)) return "";
  // 数大括号时字符串里的 `{` 会捣乱，所以先用清空字符串的版本找测试模块的范围
  const blanked = blankRustComments(text);
  const ranges = cfgTestRanges(blanked);
  return blankRanges(keepStrings ? blankRustComments(text, { keepStrings: true }) : blanked, ranges);
}

/** 某个偏移量在第几行（从 1 数）。 */
export function lineOf(text, index) {
  let line = 1;
  for (let i = 0; i < index; i++) if (text[i] === "\n") line++;
  return line;
}
