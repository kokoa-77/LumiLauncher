// 吞错计数：只许减不许加（和超长文件棘轮一个用法）。
// Rust：非测试代码里的 `let _ =`（丢掉 Result 不记日志）。
// 前端：空 `catch`（含只有注释的）和 `.catch(() => undefined / null / {} / ({}))` 这类什么都不做的兜底。
// 计数按文件记进 code-health-baseline.json；某个文件比基线多就报错，比基线少就提示收紧基线。

import { parseSource } from "./ipc-usage.mjs";
import { rustProductionCode } from "./rust-source.mjs";

export function countRustSwallows(rel, text) {
  const code = rustProductionCode(rel, text);
  return [...code.matchAll(/\blet\s+_\s*(?::[^=]+)?=(?!=)/g)].length;
}

function isNoopHandler(ts, fn) {
  if (!ts.isArrowFunction(fn) && !ts.isFunctionExpression(fn)) return false;
  let body = fn.body;
  if (ts.isBlock(body)) return body.statements.length === 0;
  while (ts.isParenthesizedExpression(body)) body = body.expression;
  if (body.kind === ts.SyntaxKind.NullKeyword) return true;
  if (ts.isIdentifier(body) && body.text === "undefined") return true;
  if (ts.isVoidExpression(body) && ts.isNumericLiteral(body.expression)) return true;
  if (ts.isObjectLiteralExpression(body) && body.properties.length === 0) return true;
  return false;
}

/** 前端一个文件里吞错的地方：`{ line, kind }`。 */
export function findTsSwallows(ts, rel, text) {
  const sf = parseSource(ts, rel, text);
  const out = [];
  const at = (node) => sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
  const visit = (node) => {
    if (ts.isCatchClause(node) && node.block.statements.length === 0) {
      out.push({ line: at(node), kind: "空 catch" });
    } else if (
      ts.isCallExpression(node) &&
      ts.isPropertyAccessExpression(node.expression) &&
      node.expression.name.text === "catch" &&
      node.arguments.length === 1 &&
      isNoopHandler(ts, node.arguments[0])
    ) {
      out.push({ line: at(node.arguments[0]), kind: ".catch 什么都不做" });
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return out;
}

/**
 * 和基线比。
 * @param {Record<string, number>} current 文件 → 现在的个数（0 的不记）
 * @param {Record<string, number>} baseline 文件 → 基线个数
 * @returns {{ grew: string[], shrunk: string[] }}
 */
export function compareSwallows(current, baseline) {
  const grew = [];
  const shrunk = [];
  for (const [rel, n] of Object.entries(current)) {
    const cap = baseline[rel] ?? 0;
    if (n > cap) grew.push(`${rel}: ${n} > 基线 ${cap}`);
  }
  for (const [rel, cap] of Object.entries(baseline)) {
    if ((current[rel] ?? 0) < cap) shrunk.push(rel);
  }
  return { grew, shrunk };
}
