# 真机样本 s3-end-game：进主菜单后点启动器的「结束游戏」

- 来源：作者本人 2026-12-06 在 s3 沙盒用开发版（`f5c7341`）手点复现，1.20.1 Forge 47.4.28（整合包 FBCMakeMods），37 个模组，Java 17，不涉及他人隐私
- 脱敏：`scripts/corpus/redact.mjs`。玩家名 → `<player>`，UUID → `<uuid>`，本机路径 → `<path>`
- 截取：`game.log` 保留开头 40 行、结尾 60 行和结局判定标记前后各 2 行；`record.json` 原样（脱敏后）
- 内容：日志有 `Sound engine started`、`Game took`，没有 `Stopping!`，退出码 1，记录为已停止（`outcome: stopped`）
- 用途：#18：用户主动结束的一路，不看退出码，一直是「已停止」，不能被改坏
