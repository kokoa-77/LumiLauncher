# 真实样本 easytier-cli-status：EasyTier v2.6.4 状态输出

- 来源：2026-12-07 阶段 0 实测，官方 EasyTier v2.6.4 Windows 版 `easytier-cli -o json peer / route` 真实输出
- 脱敏：将公共中继节点原始主机名替换为 `PublicServer_RelayA/B/C`，移动端默认主机名替换为 `lumi-mobile-guest`，不含公网 IP 与本机路径
- 内容：
  - `peer-p2p-local.json` / `peer-p2p-mobile.json`：直连态（`cost: "p2p"`）的 peer JSON，含延迟与隧道协议（`tcp` / `udp`）
  - `peer-relay-local.json` / `peer-relay-mobile.json`：隐私中转态（`cost: "relay(2)"`）的 peer JSON，延迟为字符串小数如 `"87.00"`
  - `route-p2p-mobile.json` / `route-relay-mobile.json`：对应手机 5G 流量跨网测试时的 `route` 路由表输出
- 用途：#8 阶段 2 解析 `easytier-cli -o json` 提取直连/中转方式与延迟毫秒的回归测试样本
