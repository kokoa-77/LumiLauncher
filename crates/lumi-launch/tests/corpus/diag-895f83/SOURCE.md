# 诊断包 895f83：0.9.0 的完整记录，正常进出世界

- 来源：群友提供的 Lumi 诊断包，2026-12-05 生成，启动器 0.9.0
- 授权：2026-12-05 内测群群友同意作为测试样本，脱敏后放进开源仓库
- 脱敏：`scripts/corpus/redact.mjs`。玩家名 → `<player>`，UUID → `<uuid>`，本机路径 → `<path>`（从 `.minecraft`、`.mcl-java` 这类目录开始保留）；启动器写诊断包时已把令牌写成 `<redacted>`、游戏目录写成 `<game-dir>`
- 截取：`game.log` 原 10374 行，保留开头 40 行、结尾 60 行和结局判定标记前后各 2 行；`record.json` 只替换了 Java 路径
- 内容：1.20.1 Forge 47.4.20，308 个模组，Java 17.0.21，退出码 0，进过主菜单和世界；先 `Stopping server` 再 `Stopping!`
- 用途：#18 对照；0.9.0 新字段（`timings`、`jvmArgs`、`classpath`、`proxy`、`logWarnings`）的真实样子
