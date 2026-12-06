# issue #19：Lightload 的 java agent 没加载上，启动变慢但没崩

- 来源：公开 issue `kokoa-77/LumiLauncher` #19，Lumi 0.8.3；issue 作者已把游戏目录写成 `<game-dir>`，无玩家名；`game.log` 是 issue 正文里贴出的 4 行原样摘录
- 内容：Java 26 启动，Lightload 1.0.1 自己按「名字-版本」拼出不存在的 `lightload-1.0.1.jar`（实际文件叫 `lightload-game-<哈希>.jar`），attach 失败；游戏没崩，启动耗时从 229.9 秒变成 270.2 秒
- 用途：#19：这几行一定进启动记录的 `logWarnings` 和诊断包，不被 25 条上限挤掉
