# 诊断包 4e8e61：1.8.9 Forge + OptiFine 正常进出世界

- 来源：群友提供的 Lumi 诊断包，2026-12-05 生成，启动器 0.9.0
- 授权：2026-12-05 内测群群友同意作为测试样本，脱敏后放进开源仓库
- 脱敏：`scripts/corpus/redact.mjs`。玩家名 → `<player>`，UUID → `<uuid>`，本机路径 → `<path>`（从 `.minecraft`、`.mcl-java` 这类目录开始保留）；启动器写诊断包时已把令牌写成 `<redacted>`、游戏目录写成 `<game-dir>`
- 截取：`game.log` 原 632 行，保留开头 120 行、结尾 80 行、结局判定标记和含 LiteLoader / OptiFine / tweak 的行前后各 2 行；`record.json` 只替换了 Java 路径
- 内容：1.8.9 Forge 11.15.1.1902，6 个模组（含 OptiFine HD U M5，`auxiliaryLoaders` 记为 OptiFine），Java 1.8.0_51，退出码 0，进过世界
- 用途：#15 OptiFine 与 Forge 共存的正常对照；老版本日志格式（`Client thread`）下的结局判定
