import assert from "node:assert/strict";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { collectIpcCallSites, loadTypeScript } from "../lib/ipc-usage.mjs";
import { rustProductionCode } from "../lib/rust-source.mjs";
import { checkSettingsEntry } from "../lib/settings-entry.mjs";

const ts = loadTypeScript(join(dirname(fileURLToPath(import.meta.url)), "..", ".."));

test("别的 Rust 文件直接 state.settings.update(...) 会报错", () => {
  const out = checkSettingsEntry(
    [
      {
        rel: "app/src-tauri/src/appearance.rs",
        text: `pub fn set_theme(state: &AppState) {
    let _ = state.settings.update(|s| { s.appearance.theme = Theme::Dark; Ok::<_, E>(()) });
}`,
      },
    ],
    [],
  );
  assert.equal(out.length, 1);
  assert.match(out[0], /appearance\.rs:2 .*update/);
});

test("直接写 settings.json 文件会报错", () => {
  const out = checkSettingsEntry(
    [
      {
        rel: "crates/lumi-instance/src/x.rs",
        text: `fn f(dir: &Path) { write_json_atomic(&dir.join("settings.json"), &v); }`,
      },
    ],
    [],
  );
  assert.equal(out.length, 1);
  assert.match(out[0], /settings\.json/);
});

test("统一入口、注释、测试模块、测试文件里不报", () => {
  const out = checkSettingsEntry(
    [
      { rel: "app/src-tauri/src/settings.rs", text: `fn u(s: &AppState) { s.settings.update(|_| Ok(())); }` },
      {
        rel: "app/src-tauri/src/other.rs",
        text: `// 以前这里写过 state.settings.update(...)，见 "settings.json"
fn ok() {}
#[cfg(test)]
mod tests {
    #[test]
    fn t() { let s = "{"; store.settings.patch(&v); std::fs::write(d.join("settings.json"), "{}"); }
}`,
      },
      { rel: "app/src-tauri/src/downloads_tests.rs", text: `fn t() { settings.patch(&v); }` },
    ],
    [],
  );
  assert.deepEqual(out, []);
});

test("测试模块后面的正式代码照样查", () => {
  const code = rustProductionCode(
    "a.rs",
    `#[cfg(test)]
mod tests { fn t() { let c = '}'; let s = "}}"; } }
fn real() { state.settings.patch(&v); }`,
  );
  assert.match(code, /state\.settings\.patch/);
  assert.doesNotMatch(code, /let c/);
});

test("前端在 stores/app.ts 之外直接调 settingsPatch 会报错", () => {
  const sites = collectIpcCallSites(ts, [
    {
      rel: "app/src/stores/app.ts",
      text: `import { commands } from "@/lib/bindings";\nexport const p = () => commands.settingsPatch("{}");`,
    },
    {
      rel: "app/src/components/settings/AppearanceSettings.tsx",
      text: `import { commands } from "@/lib/bindings";\nexport const X = () => <b onClick={() => commands.settingsPatch("{}")} />;`,
    },
  ]);
  const out = checkSettingsEntry([], sites);
  assert.equal(out.length, 1);
  assert.match(out[0], /AppearanceSettings\.tsx:2 .*settingsPatch/);
});

test("原始字符串、字节原始字符串里的大括号不打乱测试模块的范围", () => {
  const code = rustProductionCode(
    "a.rs",
    `#[cfg(test)]
mod tests { const A: &str = r#"{"a": 1"#; const B: &[u8] = br"{{"; }
fn real() { state.settings.update(f); }`,
  );
  assert.match(code, /state\.settings\.update/);
});
