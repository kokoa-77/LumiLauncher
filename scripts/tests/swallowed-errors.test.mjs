import assert from "node:assert/strict";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { loadTypeScript } from "../lib/ipc-usage.mjs";
import { compareSwallows, countRustSwallows, findTsSwallows } from "../lib/swallowed-errors.mjs";

const ts = loadTypeScript(join(dirname(fileURLToPath(import.meta.url)), "..", ".."));

test("Rust：只数正式代码里的 let _ =", () => {
  const n = countRustSwallows(
    "crates/a/src/x.rs",
    `fn f() {
    let _ = std::fs::remove_file(p);
    let _: Result<(), E> = g();
    let _guard = lock();
    if a == b { let _ = 1 == 2; }
    // let _ = 注释里的不算
    let s = "let _ = 字符串里的不算";
}
#[cfg(test)]
mod tests { fn t() { let _ = h(); } }`,
  );
  assert.equal(n, 3);
  assert.equal(countRustSwallows("crates/a/tests/it.rs", "fn t() { let _ = h(); }"), 0);
});

test("前端：空 catch、只有注释的 catch、什么都不做的 .catch 都算", () => {
  const found = findTsSwallows(
    ts,
    "app/src/a.ts",
    `try { a(); } catch {}
try { a(); } catch (e) { /* 没关系 */ }
try { a(); } catch (e) { console.warn(e); }
p.catch(() => undefined);
p.catch(() => null);
p.catch(() => {});
p.catch(() => ({}));
p.catch(function () {});
p.catch((e) => log(e));
p.catch(() => fallback);`,
  );
  assert.deepEqual(
    found.map((f) => f.line),
    [1, 2, 4, 5, 6, 7, 8],
  );
});

test("比基线多一个就报错，少了提示收紧", () => {
  const baseline = { "app/src/a.ts": 2, "app/src/b.ts": 1 };
  assert.deepEqual(compareSwallows({ "app/src/a.ts": 2, "app/src/b.ts": 1 }, baseline), {
    grew: [],
    shrunk: [],
  });
  const r = compareSwallows({ "app/src/a.ts": 3, "app/src/c.tsx": 1 }, baseline);
  assert.equal(r.grew.length, 2);
  assert.match(r.grew[0], /a\.ts: 3 > 基线 2/);
  assert.match(r.grew[1], /c\.tsx: 1 > 基线 0/);
  assert.deepEqual(r.shrunk, ["app/src/b.ts"]);
});
