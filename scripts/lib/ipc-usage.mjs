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

/**
 * 统计一组源文件里真实用到的命令和事件。
 * @param {{ rel: string, text: string }[]} files
 * @returns {{ commands: Set<string>, events: Set<string> }}
 */
export function collectIpcUsage(ts, files) {
  const used = { commands: new Set(), events: new Set() };
  for (const { rel, text } of files) {
    const kind = rel.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS;
    const sf = ts.createSourceFile(rel, text, ts.ScriptTarget.Latest, true, kind);

    // 本文件里 `commands` / `events` 被导入成了什么名字
    const aliases = new Map();
    for (const stmt of sf.statements) {
      if (!ts.isImportDeclaration(stmt)) continue;
      if (!ts.isStringLiteral(stmt.moduleSpecifier)) continue;
      if (!isBindingsModule(stmt.moduleSpecifier.text)) continue;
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
    if (aliases.size === 0) continue;

    const visit = (node) => {
      if (ts.isPropertyAccessExpression(node) && ts.isIdentifier(node.expression)) {
        const target = aliases.get(node.expression.text);
        if (target) used[target].add(node.name.text);
      } else if (
        ts.isElementAccessExpression(node) &&
        ts.isIdentifier(node.expression) &&
        ts.isStringLiteralLike(node.argumentExpression)
      ) {
        const target = aliases.get(node.expression.text);
        if (target) used[target].add(node.argumentExpression.text);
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
            if (ts.isIdentifier(key)) used[target].add(key.text);
          }
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(sf);
  }
  return used;
}
