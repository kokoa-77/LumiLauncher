// 设置只能走统一入口（阶段 1 收好的那一个）。
// 后端：改设置只许经 `app/src-tauri/src/settings.rs` 的 `update` / `update_with`（它负责发 `settings-changed` 事件和副作用）；
// 启动期界面还没起来时 `installer.rs` 直接在锁里改一次。别处直接调 `SettingsStore` 的 `update` / `patch`，
// 或者直接碰 `settings.json` 这个文件，都算违规。
// 前端：`settingsPatch` 只许在 `stores/app.ts`（它比较版本号、合并到 store），`settingsImport` 只许在导入按钮那里。
// 群友问题一就是「同一件事有两个写入方」：别的页面绕过统一入口写设置，回滚了刚改的游戏目录。

import { lineOf, rustProductionCode } from "./rust-source.mjs";

/** 后端白名单：文件（或目录前缀）→ 原因。 */
export const RUST_SETTINGS_WRITERS = {
  "app/src-tauri/src/settings.rs": "统一入口：在锁里改、发 settings-changed、做副作用",
  "app/src-tauri/src/installer.rs": "启动期写安装时选的游戏目录：界面还没起来，不发事件",
  "crates/lumi-foundation/src/config/settings/": "SettingsStore 自己",
};

/** 允许出现 `"settings.json"` 文件名的地方（只是打开 / 读，不直接写文件）→ 原因。 */
export const RUST_SETTINGS_FILE_OPENERS = {
  "app/src-tauri/src/lib.rs": "启动时打开 SettingsStore",
  "crates/cli/src/main.rs": "命令行工具只读打印设置",
  "crates/lumi-foundation/src/config/settings/": "SettingsStore 自己",
};

/** 前端：命令名 → 允许调用的文件和原因。 */
export const TS_SETTINGS_WRITERS = {
  settingsPatch: {
    file: "app/src/stores/app.ts",
    why: "统一入口：比较版本号、合并到 store",
  },
  settingsImport: {
    file: "app/src/components/settings/WorldSettings.tsx",
    why: "导入按钮；后端走的也是统一入口",
  },
};

function allowed(map, rel) {
  return Object.keys(map).some((key) => (key.endsWith("/") ? rel.startsWith(key) : rel === key));
}

/**
 * @param {{ rel: string, text: string }[]} rustFiles
 * @param {{ rel: string, line: number, kind: string, name: string }[]} tsSites 前端真实调用点
 * @returns {string[]} 违规说明
 */
export function checkSettingsEntry(rustFiles, tsSites) {
  const out = [];
  for (const { rel, text } of rustFiles) {
    if (!allowed(RUST_SETTINGS_WRITERS, rel)) {
      const code = rustProductionCode(rel, text);
      for (const m of code.matchAll(/\bsettings\s*(?:\(\s*\))?\s*\.\s*(update|patch)\s*\(/g)) {
        out.push(
          `${rel}:${lineOf(code, m.index)} 直接调用设置的 ${m[1]}()：改设置走 crate::settings::update`,
        );
      }
    }
    if (!allowed(RUST_SETTINGS_FILE_OPENERS, rel)) {
      const code = rustProductionCode(rel, text, { keepStrings: true });
      for (const m of code.matchAll(/"settings\.json"/g)) {
        out.push(`${rel}:${lineOf(code, m.index)} 直接碰 settings.json：改设置走 crate::settings::update`);
      }
    }
  }
  for (const site of tsSites) {
    if (site.kind !== "commands") continue;
    const rule = TS_SETTINGS_WRITERS[site.name];
    if (rule && site.rel !== rule.file) {
      out.push(`${site.rel}:${site.line} 直接调用 commands.${site.name}：只许在 ${rule.file}`);
    }
  }
  return out;
}
