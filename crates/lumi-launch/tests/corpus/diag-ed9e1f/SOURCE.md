# 诊断包 ed9e1f：1.20.1 用了 Java 25

- 来源：群友提供的 Lumi 诊断包，2026-12-02 生成，启动器 0.7.2
- 授权：2026-12-05 内测群群友同意作为测试样本，脱敏后放进开源仓库
- 脱敏：`scripts/corpus/redact.mjs`。玩家名 → `<player>`，UUID → `<uuid>`，本机路径 → `<path>`（从 `.minecraft`、`.mcl-java` 这类目录开始保留）；启动器写诊断包时已把令牌写成 `<redacted>`、游戏目录写成 `<game-dir>`
- 截取：`game.log` 原 1274 行，保留开头 30 行、结尾 150 行和结局判定标记前后各 2 行；`record.json` 原样
- 内容：1.20.1 Fabric 0.15.6，276 个模组，Java 25.0.5.1，退出码 1，崩溃，没进主菜单
- 关键：Mixin 处理时 `ClassNotFoundException: java.lang.String` / `java.lang.AssertionError`，是老版本 Mixin 不支持 Java 25
- 用途：Java 选择。1.20.1 + 老 Fabric 不该选 Java 25；诊断应指向「Java 版本过高」
