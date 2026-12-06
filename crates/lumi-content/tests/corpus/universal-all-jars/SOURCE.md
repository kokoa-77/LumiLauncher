# 样本：多端通用 `-all.jar` 的真实元数据（#17）

- 来源：Modrinth 官方下载（2026-12-06，作者同意）。`I18nUpdateMod-3.7.0-all.jar`（49726 字节，SHA-1 `d9c217b569345ae30a5271baa5e9482080c2e41d`）、`kotlinforforge-4.12.0-all.jar`（7442998 字节，SHA-1 `962fdb760409d6d71cbf079235f1ca94e3863a22`）；jar 本体不进仓库
- 摘取：只放元数据文本。I18nUpdateMod 的 `fabric.mod.json` 去掉了作者、联系方式、简介、许可证字段，只留 id、版本、环境、入口、名字；其余是原样的 `META-INF/MANIFEST.MF` 和 modlauncher 服务声明（改成 `.txt` 扩展名）。Kotlin for Forge 摘了顶层 `MANIFEST.MF`、`META-INF/jarjar/metadata.json` 和内嵌 `kffmod-4.12.0.jar` 里的 `META-INF/mods.toml`
- 脱敏：无个人信息
- 内容：两个都是一个 jar 同时挂多个加载器的「通用包」：I18nUpdateMod 有 `fabric.mod.json`，同时带 LaunchWrapper 的 `TweakClass` 和 modlauncher 服务，让 Forge 系也能加载；Kotlin for Forge 本体是 Forge 库，jar-in-jar 里才有 `mods.toml`
- 用途：#17 回归测试：Forge 实例里这类 jar 不能因为 `fabric.mod.json` 报「加载器不匹配」，`fabric.mod.json` 的 Java 范围不能污染 Forge 的选 Java 与预检
- 注意：计划里设想「一个 jar 同时有 `fabric.mod.json` 和 `mods.toml`」，这两个官方 jar 实际都不是；测试用这两份真实元数据，再用代码拼一个同时带两种清单的 jar 补足
