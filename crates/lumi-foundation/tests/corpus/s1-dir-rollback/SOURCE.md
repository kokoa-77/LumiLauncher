# 问题一复现：引导里换游戏目录后，改主题把目录冲回默认

- 来源：2026-12-05 在本机 s1 沙盒里按群友的步骤手点首次引导（启动器 0.9.0，`1ddaacf`），后台每 150 毫秒看一次 `settings.json`，每变一次存一份快照
- 授权：开发者自己的沙盒数据，没有玩家信息
- 步骤：引导第 2 步换游戏目录到 `MCS\.minecraft2` → 跳过登录 → 第 3 步外观改成深色 → 进首页
- 文件：
  - `settings-1-dir-changed.json`：换完目录那一刻写下的设置（`game.directory` 是新目录，主题还是 `system`）
  - `settings-2-theme-changed.json`：10 秒后改主题写下的设置（主题变成 `dark`，`game.directory` 变回 `null`）
- 脱敏：`scripts/corpus/redact.mjs`，沙盒的盘符路径换成 `<path>`；为了看得出是哪个目录，手动保留了 `\MCS\.minecraft2` 这一段。第二份没有要脱敏的字符串，原样保留（所以 `accentHue` 还写作 `245.0`）
- 两份只差两处：主题和游戏目录。第二份就是 bug 的结果：外观页拿着进引导时读到的旧设置整份保存，盖掉了刚换的目录
- 用途：阶段 1 问题一的回归测试（`lumi-foundation` 设置补丁、前端 `stores/app` 的保存）
