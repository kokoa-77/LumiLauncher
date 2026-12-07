# EasyTier 社区节点状态页真实测试样本

- 抓取日期：2026-12-07
- 状态页清单来源：`https://info.qtet.cn/uptime/api/status-page/easytier`
- 心跳状态来源：`https://info.qtet.cn/uptime/api/status-page/heartbeat/easytier`
- 后端系统：Uptime Kuma 公开状态页 API（清单与心跳为两个独立接口，通过监控项 `id` 关联）

## 文件清单与裁剪说明

1. `status-page.json`
   - 保留 `publicGroupList` 各分组的 `id`、`name` 与 `monitorList` 每项的 `id`、`name`、`type`（协议与中转说明位于 `name` 字符串中）。
   - 已去除界面配置（`config`、`incident`、页脚/主题文本等）。

2. `heartbeat.json`
   - 保留 `heartbeatList` 中每个监控项最近 2 条记录的 `status`（`1` 在线 / `0` 离线）、`time`、`ping`，以及 `uptimeList` 中的 `*_24`（24 小时在线率）。
   - 已去除冗长的历史时序点与内部消息字段。

## 用途

用于验证 `lumi_link::easytier::nodes` 的真实数据解析逻辑：
- 仅筛选「社区公共节点」类分组（排除「EasyTier相关网站」与「社区公共web控制台」）；
- 仅保留在线（最新心跳 `status == 1`）、明确标注「可中转」（排除「禁中转」和「限速中转 / 中转限速」）且协议为 `tcp://` 或 `udp://` 的地址；
- 所有候选地址均需通过 `validate_node_url` 安全校验。
