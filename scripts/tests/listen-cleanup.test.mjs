import assert from "node:assert/strict";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { loadTypeScript } from "../lib/ipc-usage.mjs";
import { findDroppedListens } from "../lib/listen-cleanup.mjs";

const ts = loadTypeScript(join(dirname(fileURLToPath(import.meta.url)), "..", ".."));

test("丢掉 listen 返回值的写法都报错", () => {
  const found = findDroppedListens(
    ts,
    "app/src/a.ts",
    `import { events } from "@/lib/bindings";
events.jobUpdated.listen(() => {});
void events.backupAsk.listen(() => {});
async function f() {
  await events.sessionUpdated.listen(() => {});
}
events.gameLogBatch.listen(() => {}).catch((e) => console.warn(e));`,
  );
  assert.deepEqual(
    found.map((f) => [f.line, f.name]),
    [
      [2, "jobUpdated"],
      [3, "backupAsk"],
      [5, "sessionUpdated"],
      [7, "gameLogBatch"],
    ],
  );
});

test("留下返回值的写法不报", () => {
  const found = findDroppedListens(
    ts,
    "app/src/b.tsx",
    `import { events as ev } from "./bindings";
const a = ev.jobUpdated.listen(() => {});
const list = [ev.backupAsk.listen(() => {})];
export const g = () => ev.sessionUpdated.listen(() => {});
async function h() { return await ev.gameLogBatch.listen(() => {}); }
let u; u = ev.instancesChanged.listen(() => {});
ev.windowRestored.listen(() => {}).then((stop) => { u = stop; });
const other = { listen() {} };
other.listen();`,
  );
  assert.deepEqual(found, []);
});
