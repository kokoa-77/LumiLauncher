// 事件订阅必须能取消：`events.xxx.listen(...)` 返回的取消函数（或它的 Promise）必须被留下
// （赋给变量、放进数组、作为参数传出去、`return`）。写成单独一句、`void events.xxx.listen(...)`、
// `await events.xxx.listen(...)` 单独一句，或者只接一个 `.catch(...)` 就丢掉，都报错。
// 丢掉以后组件卸载、窗口重载时监听还挂着，同一个事件会被处理两遍。

import { bindingAliases, parseSource } from "./ipc-usage.mjs";

function isEventListenCall(ts, node, aliases) {
  if (!ts.isCallExpression(node)) return false;
  const callee = node.expression;
  if (!ts.isPropertyAccessExpression(callee) || callee.name.text !== "listen") return false;
  const target = callee.expression;
  return (
    ts.isPropertyAccessExpression(target) &&
    ts.isIdentifier(target.expression) &&
    aliases.get(target.expression.text) === "events"
  );
}

/** 往外跳过「不保留值」的包装：括号、await、void、`.catch(...)`。 */
function outermostDiscarding(ts, node) {
  let cur = node;
  for (;;) {
    const p = cur.parent;
    if (!p) return cur;
    if (ts.isParenthesizedExpression(p) || ts.isAwaitExpression(p) || ts.isVoidExpression(p)) {
      cur = p;
    } else if (
      ts.isPropertyAccessExpression(p) &&
      p.expression === cur &&
      p.name.text === "catch" &&
      p.parent &&
      ts.isCallExpression(p.parent) &&
      p.parent.expression === p
    ) {
      cur = p.parent;
    } else {
      return cur;
    }
  }
}

/** @returns {{ line: number, name: string }[]} 丢掉返回值的订阅 */
export function findDroppedListens(ts, rel, text) {
  const sf = parseSource(ts, rel, text);
  const aliases = bindingAliases(ts, sf);
  if (![...aliases.values()].includes("events")) return [];
  const out = [];
  const visit = (node) => {
    if (isEventListenCall(ts, node, aliases)) {
      const outer = outermostDiscarding(ts, node);
      if (outer.parent && ts.isExpressionStatement(outer.parent)) {
        const line = sf.getLineAndCharacterOfPosition(node.getStart(sf)).line + 1;
        out.push({ line, name: node.expression.expression.name.text });
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return out;
}
