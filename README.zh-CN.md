<div align="center">
  <img src="docs/screenshots/social-preview.png" alt="Lumi Launcher 微光启动器" width="100%" />

  <h1>Lumi Launcher · 微光</h1>

  <p><strong>独立、轻快、开源的跨平台 Minecraft Java 版启动器</strong><br />
  点亮你的世界 · 打开就有游戏可以点</p>

  <p>
    <a href="README.md">English</a> ·
    <strong>简体中文</strong> ·
    <a href="https://lumilauncher.org/zh/">官方网站</a> ·
    <a href="https://lumilauncher.org/zh/demo">浏览器在线试玩</a> ·
    <a href="https://github.com/kokoa-77/LumiLauncher/releases">版本下载</a>
  </p>

  <p>
    <a href="https://github.com/kokoa-77/LumiLauncher/releases"><img src="https://img.shields.io/github/v/release/kokoa-77/LumiLauncher?include_prereleases&label=release" alt="最新版本" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-0078D6.svg" alt="支持平台" />
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue.svg" alt="开源许可" /></a>
    <a href="https://qm.qq.com/q/vSHOPvOKt2"><img src="https://img.shields.io/badge/QQ%E7%BE%A4-%E5%8A%A0%E5%85%A5-12B7F5?logo=qq&logoColor=white" alt="QQ 群" /></a>
    <a href="https://discord.gg/vrAQ7HwUCw"><img src="https://img.shields.io/badge/Discord-%E5%8A%A0%E5%85%A5-5865F2?logo=discord&logoColor=white" alt="Discord" /></a>
  </p>
</div>

> **独立声明**：Lumi 是独立第三方启动器，**并非 Minecraft 官方产品**，**与 Mojang Studios 及 Microsoft 无隶属关系，亦未获得其认可**。游玩需要合法拥有 Minecraft Java 版游玩权的 Microsoft 正版账户。

## 下载与体验

- **下载客户端**：请仅从 **[官方网站](https://lumilauncher.org/zh/#download)** 或 **[GitHub Releases](https://github.com/kokoa-77/LumiLauncher/releases)** 获取安装版与绿色便携版。
- **零安装试玩**：打开 **[浏览器在线试玩](https://lumilauncher.org/zh/demo)** 即可直接体验界面与交互。

支持 **Windows 10/11**（x64 / ARM64）、**macOS 11+**（Apple Silicon / Intel 通用版）与 **Linux**（x64 / ARM64 AppImage / DEB / RPM），无需手动安装 Java。

<details>
<summary>首次运行系统提示（SmartScreen / Gatekeeper）与完整性校验</summary>

- **Windows SmartScreen**：安装包暂未接入商业代码签名，首次运行点击 **更多信息 → 仍要运行** 即可。
- **macOS Gatekeeper**：拖入「应用程序」后在终端执行一次 `xattr -cr /Applications/Lumi.app`。
- **校验与安全**：每个版本均附带 `SHA256SUMS.txt`，应用内自动更新采用 Ed25519 签名校验。完整认证与安全架构见 [SECURITY.md](SECURITY.md#简体中文)。
</details>

## 核心特点

- **打开直达你的世界**：首页自动呈现最近游玩的世界与服务器，自动生成世界封面、随世界提取主题色并支持 Quick Play 直达。
- **独立隔离与无痛迁移**：支持原地关联官方 / PCL / HMCL 的 `.minecraft` 目录，也支持从 Prism / MultiMC、Modrinth App、CurseForge 与 ATLauncher 导入实例。
- **一站式内容管理**：内置 Modrinth 与 CurseForge 资源发现与更新，支持模组改动时间线一键回滚与本机跨实例同步。
- **离线实用工坊**：内置冲突二分排错、双实例差异比对、键位冲突雷达、坐标种子工具与光影/资源包透视。
- **正版合规与安全设计**：通过 Mojang 白名单的 Microsoft OAuth 2.1 + PKCE 登录、系统原生凭据库隔离、`stdin` 管道交付会话与日志自动脱敏，详见 [SECURITY.md](SECURITY.md#简体中文)。

## 社区与反馈

- **问题与建议**：[GitHub Issues](https://github.com/kokoa-77/LumiLauncher/issues/new/choose) · [Discussions](https://github.com/kokoa-77/LumiLauncher/discussions)
- **玩家交流与动态**：[QQ 群](https://qm.qq.com/q/vSHOPvOKt2) · [QQ 频道](https://pd.qq.com/s/Nr15r3slq) · [开发者 B 站](https://space.bilibili.com/25681030) · [Discord](https://discord.gg/vrAQ7HwUCw)
- **自愿赞助**：[爱发电](https://afdian.com/a/lumilauncher) · **安全报告**：[私密漏洞报告](https://github.com/kokoa-77/LumiLauncher/security/advisories/new) · **联系维护者**：`lumilauncher@outlook.com`

## 从源码构建

需要 [Rust](https://www.rust-lang.org/)（锁定于 [`rust-toolchain.toml`](rust-toolchain.toml)）、[Node.js](https://nodejs.org/) 24+ 与 [pnpm](https://pnpm.io/) 12+。

```powershell
pnpm install --frozen-lockfile
pnpm dev        # 启动桌面开发模式
pnpm check      # 运行 Rust 与前端格式化、静态检查与测试
```

自行编译且未设置 `LUMI_MICROSOFT_CLIENT_ID` 时，Microsoft 登录入口默认关闭，可填入你自己的已获批 Entra AppID 启用。完整说明见 [CONTRIBUTING.md](CONTRIBUTING.md#简体中文) 与 [ARCHITECTURE.md](ARCHITECTURE.md)。

## 开源许可与品牌边界

- **源代码**：采用 **`GPL-3.0-only`** 开源（附第 7 条品牌与名称保护条款），详见 [LICENSE](LICENSE)。
- **品牌与原创视觉资产**：Lumi 名称、图标、自绘插画与宣传封面为 **Copyright © 2026 `kokoa-77` 保留所有权利**，不包含在 GPL-3.0 授权内。Fork 或修改版须更换独立名称、应用 ID、凭据与视觉素材，详见 [TRADEMARK.md](TRADEMARK.md#简体中文)。
