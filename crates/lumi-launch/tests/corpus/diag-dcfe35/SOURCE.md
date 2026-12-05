# 诊断包 dcfe35：挂载的 PCL 目录里 NeoForge 实例崩溃，崩溃报告文件名乱码

- 来源：群友提供的 Lumi 诊断包，2026-12-02 生成，启动器 0.8.1
- 授权：2026-12-05 内测群群友同意作为测试样本，脱敏后放进开源仓库
- 脱敏：`scripts/corpus/redact.mjs`。玩家名 → `<player>`，UUID → `<uuid>`，本机路径 → `<path>`（从 `.minecraft`、`.mcl-java` 这类目录开始保留）；启动器写诊断包时已把令牌写成 `<redacted>`、游戏目录写成 `<game-dir>`
- 截取：`game.log` 原 5340 行，保留开头 30 行、结尾 80 行和结局判定标记前后各 2 行；`crash-report.txt` 原 64 KB，保留开头 150 行、结尾 30 行；`record.json` 原样
- 内容：1.21.1 NeoForge 21.1.244，75 个模组（启用 50），Java 21.0.7，退出码 -1，崩溃，没进主菜单；实例在挂上的 PCL 目录里
- 关键：InventoryProfilesNext 渲染时 `ExceptionInInitializerError`；崩溃报告里带中文方括号前缀的模组文件名被 URL 编码后变成乱码（`%5B…%5D`）
- 用途：#20 乱码文件名；崩溃报告里定位出事的模组
