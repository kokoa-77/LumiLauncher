# issue #16：OptiFine 放在 `mods/<游戏版本>/` 里，模组列表看不到

- 来源：公开 issue `kokoa-77/LumiLauncher` #16，Lumi 0.8.3；无个人信息
- 内容：同一个 1.8.9 实例、同样 6 个 jar，OptiFine 放在 `mods/` 根目录时诊断包里有 6 个，放在 `mods/1.8.9/` 时只有 5 个；Forge 自己两种位置都扫（`Also searching ...\mods\1.8.9 for mods`）。`layout.txt` 是 issue 里的两种放法
- 用途：#16：OptiFine 放在 `mods/1.8.9/` 时，模组清单、模组页、启动记录都是 6 个
