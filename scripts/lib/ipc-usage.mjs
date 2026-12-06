// 读 bindings.ts 里导出的命令和事件，再统计前端源码里「真正写出来」的调用点。
// 只认语法树里的属性访问：`commands.xxx`、`events.xxx`（`commands` / `events` 必须是从 bindings 导入的那个名字，
// 允许 `import { commands as c }` 这样改名）、`commands["xxx"]`、`const { xxx } = commands`。
// 注释、字符串、别的标识符里出现同名单词都不算。

import { createRequire } from "node:module";
import { join } from "node:path";

let tsCache = null;

/** 用 app 里已经装好的 TypeScript 编译器（不是新依赖）。 */
export function loadTypeScript(root) {
  if (!tsCache) {
    const require = createRequire(join(root, "app", "package.json"));
    tsCache = require("typescript");
  }
  return tsCache;
}

/** 从 bindings.ts 文本里取出命令 `{ fnName, cmdName }` 和事件名。 */
export function parseBindings(text) {
  const commands = [];
  for (const m of text.matchAll(
    /^\s*([a-zA-Z0-9_]+)\s*:\s*\([^)]*\)\s*=>[^\n]*__TAURI_INVOKE\("([^"]+)"/gm,
  )) {
    commands.push({ fnName: m[1], cmdName: m[2] });
  }
  const events = [];
  for (const m of text.matchAll(/^\s*([a-zA-Z0-9_]+)\s*:\s*makeEvent</gm)) {
    events.push(m[1]);
  }
  return { commands, events };
}

function isBindingsModule(spec) {
  return /(^|\/)lib\/bindings$/.test(spec) || spec === "./bindings";
}

/** 解析一个前端文件（`.tsx` 按 TSX 解析）。 */
export function parseSource(ts, rel, text) {
  const kind = rel.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS;
  return ts.createSourceFile(rel, text, ts.ScriptTarget.Latest, true, kind);
}

/** 本文件里从 bindings 导入的 `commands` / `events` 用的本地名字 → 原名。 */
export function bindingAliases(ts, sf) {
  const aliases = new Map();
  for (const stmt of sf.statements) {
    if (!ts.isImportDeclaration(stmt)) continue;
    if (!ts.isStringLiteral(stmt.moduleSpecifier)) continue;
    if (!isBindingsModule(stmt.moduleSpecifier.text)) continue;
    if (stmt.importClause?.isTypeOnly) continue;
    const named = stmt.importClause?.namedBindings;
    if (!named || !ts.isNamedImports(named)) continue;
    for (const el of named.elements) {
      if (el.isTypeOnly) continue;
      const imported = (el.propertyName ?? el.name).text;
      if (imported === "commands" || imported === "events") {
        aliases.set(el.name.text, imported);
      }
    }
  }
  return aliases;
}

/**
 * 列出一组源文件里每一处真实调用点。
 * @param {{ rel: string, text: string }[]} files
 * @returns {{ rel: string, line: number, kind: "commands" | "events", name: string }[]}
 */
export function collectIpcCallSites(ts, files) {
  const sites = [];
  for (const { rel, text } of files) {
    const sf = parseSource(ts, rel, text);
    const aliases = bindingAliases(ts, sf);
    if (aliases.size === 0) continue;
    const add = (node, kind, name) => {
      const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
      sites.push({ rel, line, kind, name });
    };

    const visit = (node) => {
      if (ts.isPropertyAccessExpression(node) && ts.isIdentifier(node.expression)) {
        const target = aliases.get(node.expression.text);
        if (target) add(node, target, node.name.text);
      } else if (
        ts.isElementAccessExpression(node) &&
        ts.isIdentifier(node.expression) &&
        ts.isStringLiteralLike(node.argumentExpression)
      ) {
        const target = aliases.get(node.expression.text);
        if (target) add(node, target, node.argumentExpression.text);
      } else if (
        ts.isVariableDeclaration(node) &&
        node.initializer &&
        ts.isIdentifier(node.initializer) &&
        ts.isObjectBindingPattern(node.name)
      ) {
        const target = aliases.get(node.initializer.text);
        if (target) {
          for (const el of node.name.elements) {
            const key = el.propertyName ?? el.name;
            if (ts.isIdentifier(key)) add(el, target, key.text);
          }
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(sf);
  }
  return sites;
}

/**
 * 统计一组源文件里真实用到的命令和事件。
 * @returns {{ commands: Set<string>, events: Set<string> }}
 */
export function collectIpcUsage(ts, files) {
  const used = { commands: new Set(), events: new Set() };
  for (const site of collectIpcCallSites(ts, files)) used[site.kind].add(site.name);
  return used;
}
