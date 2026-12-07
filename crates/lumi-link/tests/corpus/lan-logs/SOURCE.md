# 真实样本 lan-logs：各版本局域网开放与退回标题画面日志

- 来源：2026-12-07 作者本人于本地沙盒用 Lumi 开发版实测收集，覆盖 1.8.9 Forge、1.12.2 Forge、1.16.5 Fabric、1.20.1 Fabric、1.20.1 Fabric 整合包（意外农场）、1.21.11 NeoForge、26.3 原版
- 脱敏：玩家名 → `<player>`，UUID → `<uuid>`，盘符绝对路径 → `<path>`，截取启动标记及两次开局域网与退回标题画面上下文
- 内容与发现：
  - 1.8.9 / 1.12.2 Forge：日志正文为 `Started on <port>`（1.12.2 Forge 带日志器前缀 `[net.minecraft.server.integrated.IntegratedServer]: Started on <port>`）
  - 1.16.5 Fabric / 1.20.1 Fabric / 1.20.1 整合包 / 1.21.11 NeoForge：日志正文为 `Started serving on <port>`
  - 26.3 原版：日志正文改版为 `Published LAN server on port <port>`（重要实测新发现）
  - 所有版本退回标题画面均包含 `Stopping singleplayer server` 与 `Stopping server`
- 用途：#13 阶段 1 局域网日志识别与阶段 4 会话状态切换的真实测试样本
