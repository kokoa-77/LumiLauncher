# 真机样本 s3-loading-close：加载进度条还没走完时点游戏窗口 ×

- 来源：作者本人 2026-12-06 在 s3 沙盒用开发版（`f5c7341`）手点复现，1.20.1 Forge 47.4.28（整合包 FBCMakeMods），37 个模组，Java 17，不涉及他人隐私
- 脱敏：`scripts/corpus/redact.mjs`。玩家名 → `<player>`，UUID → `<uuid>`，本机路径 → `<path>`
- 截取：`game.log` 保留开头 40 行、结尾 60 行和结局判定标记前后各 2 行；`record.json` 原样（脱敏后）
- 内容：出过窗口（`spawnToWindowMs` 有值）但没进主菜单（`reachedMainMenu: false`），日志没有 `Stopping!`，没有崩溃报告，退出码 -805306369（0xCFFFFFFF），当前记录为崩溃
- 用途：#18 拍板 1：没进主菜单、没有 `Stopping!` 的退出记「崩溃」（现状已是崩溃，规则改后不能变）；注意这是用户主动关窗，退出码非 0，也是这一类
