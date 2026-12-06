# 真机样本 s3-loading-user-close：加载进度条走到一半，用户点游戏窗口 × 关掉

- 来源：作者本人 2026-12-06 在 s3 沙盒用开发版（`37d754e`）手点复现，1.20.1 Forge 47.4.28（整合包 FBCMakeMods），37 个模组，Java 17，不涉及他人隐私
- 脱敏：`scripts/corpus/redact.mjs`。玩家名 → `<player>`，UUID → `<uuid>`，本机路径 → `<path>`
- 截取：`game.log` 保留开头 40 行、结尾 60 行和结局判定标记前后各 2 行
- 内容：资源重载进行到一半（最后几行是 `ResourceReload` 的警告）时点 ×，窗口卡了一下后关掉：退出码 0，没进主菜单（`reachedMainMenu: false`），日志没有 `Stopping!`，没有崩溃报告，没有 `Exception in thread`。早期有两行无害的 `[mixin/]` ERROR（`does not specify "minVersion"`），健康的启动里也有
- 用途：#18 补充（阶段 4 D14）：用户主动在加载中关窗口是正常退出，不能因为「没进主菜单、没有 `Stopping!`」记崩溃；和 `diag-4c0910`（同样退出码 0、没进主菜单，但启动期抛了 `Exception in thread`）对照
