# 诊断包 4c0910：GTNH 没启动起来，却被记成正常退出

- 来源：群友提供的 Lumi 诊断包，2026-12-03 生成，启动器 0.8.2
- 授权：2026-12-05 内测群群友同意作为测试样本，脱敏后放进开源仓库
- 脱敏：`scripts/corpus/redact.mjs`。玩家名 → `<player>`，UUID → `<uuid>`，本机路径 → `<path>`（从 `.minecraft`、`.mcl-java` 这类目录开始保留）；启动器写诊断包时已把令牌写成 `<redacted>`、游戏目录写成 `<game-dir>`
- 截取：`game.log` 原 1305 行，保留开头 40 行、结尾 120 行和结局判定标记前后各 2 行；`record.json` 原样
- 内容：GT New Horizons 2.9.2，1.7.10 Forge 10.13.4.1614（LWJGL3 + RetroFuturaBootstrap），243 个模组，Java 21，退出码 0，记录为正常退出，没进主菜单
- 关键：启动阶段 `RFB-Main` 线程抛出 `NoSuchMethodError`（commons-io `BoundedInputStream$Builder`），游戏根本没起来
- 用途：#18 的反例。退出码 0 但没进过主菜单、启动期有致命异常，应判失败而不是正常退出。整合包本身见 `crates/lumi-modpack/tests/corpus/gtnh-2.9.2`
