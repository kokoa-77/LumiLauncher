# 整合包 GT New Horizons 2.9.2（Java 17–26 版）

- 来源：群友提供的 GTNH 官方发布包（MultiMC / Prism 实例格式），原包 754 MB
- 授权：2026-12-05 内测群群友同意作为测试样本，脱敏后放进开源仓库
- 只放清单和文件名：模组 jar、配置、存档、整合包原包一律不入库。`overrides.txt` / `*-tree.txt` 由原包的压缩目录生成，格式见文件第一行
- 脱敏：用 `scripts/corpus/redact.mjs` 检查过，清单里没有需要脱敏的内容，和原包里的文件逐字节一致
- 内容：`mmc-pack.json` 组件为 LWJGL 3.4.3、Minecraft 1.7.10、lwjgl3ify 3.1.0 两个补丁、Forge 10.13.4.1614；`patches/` 是这些组件的版本描述；自带本地库 `libraries/lwjgl3ify-3.1.0-forgePatches.jar`（不入库，见 `pack-tree.txt`）；`minecraft-tree.txt` 列出全部模组文件名
- 用途：MultiMC 格式导入、用 Java 17+ 跑 1.7.10；启动失败的诊断包见 `crates/lumi-launch/tests/corpus/diag-4c0910`
