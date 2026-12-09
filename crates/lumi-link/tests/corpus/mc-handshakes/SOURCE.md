# 真实样本 mc-handshakes：各版本握手、状态刷新与登录包字节

- 来源：2026-12-07（stage 0 7 份）与 2026-12-09（1.19.2 协议 760 补采 1 份）作者本人用 Lumi 启动各版本并连接本地抓包服务 `127.0.0.1:25600` 抓取
- 脱敏：按原帧偏移将 6 字节真实玩家名等长替换为 `Player`（`506c61796572`），将 16 字节真实 UUID 替换为 `0102030405060708090a0b0c0d0e0f10`；`1.19.2-vanilla-p760.json` 另将聊天签名段中的 8 字节时间戳等长替换为 `0000018b00000000`、294 字节公钥等长替换为 `0xaa`、512 字节签名等长替换为 `0x55`（所有长度字段与包结构保持不变，重解析验证通过）
- 内容与覆盖：
  - `1.8.9-forge-p47.json` / `1.12.2-forge-p340.json`：Forge `\0FML\0` 地址后缀、无 UUID、含 Status 与 0xFE 老式 Ping
  - `1.16.5-fabric-p754.json`：Fabric 1.16.5、无 UUID
  - `1.19.2-vanilla-p760.json`：原版 1.19.2、协议号 760 的 Login Start 带聊天签名数据（8B 时间戳 + 294B 公钥 + 512B 签名）+ `1B has_uuid (0x01) + 16B UUID`，含 Status 与 0xFE 老式 Ping
  - `1.19.4-vanilla-p762.json` / `1.20.1-fabric-p763.json`：协议号 761–763 的 Login Start 带 `1B has_uuid (0x01) + 16B UUID`
  - `1.21.11-neoforge-p774.json` / `26.3-vanilla-p777.json`：协议号 >= 764 的 Login Start 直接跟 `16B UUID`
- 用途：#14 阶段 1 与阶段 3 Minecraft 小包解析、Forge 地址放行与登录名/UUID 校验回归样本
