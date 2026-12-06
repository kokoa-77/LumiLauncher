# 真机样本 s3-menu-close：进主菜单后点游戏窗口 ×

- 来源：作者本人 2026-12-06 在 s3 沙盒用开发版（`f5c7341`）手点复现，1.20.1 Forge 47.4.28（整合包 FBCMakeMods），37 个模组，Java 17，不涉及他人隐私
- 脱敏：`scripts/corpus/redact.mjs`。玩家名 → `<player>`，UUID → `<uuid>`，本机路径 → `<path>`
- 截取：`game.log` 保留开头 40 行、结尾 60 行和结局判定标记前后各 2 行；`record.json` 原样（脱敏后）
- 内容：日志有 `Sound engine started`、`Game took`、`Stopping!`，退出码 0，记录为正常退出（`reachedMainMenu: true`）
- 用途：#18 的正常样本：进过主菜单、有 `Stopping!`、退出码 0，必须判正常退出。注意：这台机器上点 × 的退出码是 0，群友 0.8.3 上看到的是 1，两种退出码规则都要覆盖
