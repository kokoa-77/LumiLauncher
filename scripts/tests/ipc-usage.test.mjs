// node --test scripts/tests
import assert from "node:assert/strict";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { collectIpcUsage, loadTypeScript, parseBindings } from "../lib/ipc-usage.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const ts = loadTypeScript(root);

const BINDINGS = `
export const commands = {
	settingsGet: () => typedError<Settings, AppError>(__TAURI_INVOKE("settings_get")),
	jobsCancel: (id: string) => typedError<null, AppError>(__TAURI_INVOKE("jobs_cancel", { id })),
};
export const events = {
	jobUpdated: makeEvent<JobUpdated, JobUpdated>("job-updated"),
	backupAsk: makeEvent<BackupAsk, BackupAsk>("backup-ask"),
};
`;

test("parseBindings 取出命令和事件", () => {
  const b = parseBindings(BINDINGS);
  assert.deepEqual(b.commands, [
    { fnName: "settingsGet", cmdName: "settings_get" },
    { fnName: "jobsCancel", cmdName: "jobs_cancel" },
  ]);
  assert.deepEqual(b.events, ["jobUpdated", "backupAsk"]);
});

test("只在注释、字符串、别的标识符里出现的命令不算用上", () => {
  const used = collectIpcUsage(ts, [
    {
      rel: "app/src/a.ts",
      text: `import { commands } from "@/lib/bindings";
// 以前在这里调 commands.jobsCancel(id)
const label = "jobsCancel";
const jobsCancelLabel = 1;
export const s = commands.settingsGet();`,
    },
  ]);
  assert.deepEqual([...used.commands], ["settingsGet"]);
});

test("没从 bindings 导入的同名对象不算", () => {
  const used = collectIpcUsage(ts, [
    {
      rel: "app/src/b.ts",
      text: `const commands = { jobsCancel() {} };
commands.jobsCancel();`,
    },
  ]);
  assert.equal(used.commands.size, 0);
});

test("改名导入、方括号、解构、tsx 里的事件订阅都算", () => {
  const used = collectIpcUsage(ts, [
    {
      rel: "app/src/c.tsx",
      text: `import { commands as c, events } from "./bindings";
const { jobsCancel } = c;
export function X() {
  void c["settingsGet"]();
  return <div onClick={() => events.backupAsk.listen(() => {})} />;
}`,
    },
  ]);
  assert.deepEqual([...used.commands].sort(), ["jobsCancel", "settingsGet"]);
  assert.deepEqual([...used.events], ["backupAsk"]);
});

test("只导入了类型的文件不算用上", () => {
  const used = collectIpcUsage(ts, [
    {
      rel: "app/src/d.ts",
      text: `import { type commands } from "@/lib/bindings";
export type T = typeof commands.jobsCancel;`,
    },
  ]);
  assert.equal(used.commands.size, 0);
});
