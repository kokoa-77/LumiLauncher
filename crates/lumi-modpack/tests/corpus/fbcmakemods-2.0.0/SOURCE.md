# 整合包 FBCMakeMods-Forge 2.0.0：群友导入卡在 Forge 安装的那个包

- 来源：群友提供的整合包（PCL 导出的 Modrinth 格式），原包 962 MB
- 授权：2026-12-05 内测群群友同意作为测试样本，脱敏后放进开源仓库
- 只放清单和文件名：模组 jar、配置、存档、整合包原包一律不入库。`overrides.txt` / `*-tree.txt` 由原包的压缩目录生成，格式见文件第一行
- 脱敏：用 `scripts/corpus/redact.mjs` 检查过，清单里没有需要脱敏的内容，和原包里的文件逐字节一致
- 内容：1.20.1 Forge 47.4.28；`modrinth.index.json` 的 `files` 为空，37 个模组全在 `overrides/mods`；文件名带中文方括号前缀和 emoji（`[玉 🔍] Jade…`）；Forge 包里混了一个 `…-neoforge.jar`；overrides 里还有 812 个存档文件、2940 个 tacz 文件
- 用途：群友问题二（2026-12-05：导入时 Forge 安装器和它的 `.sha1` 下载失败）的输入；导入计划解析
