<div align="center">
  <img src="docs/screenshots/social-preview.png" alt="Lumi Launcher" width="100%" />

  <h1>Lumi Launcher</h1>

  <p><strong>An independent, open-source cross-platform Minecraft: Java Edition launcher.</strong><br />
  Open the launcher and jump straight back into your world.</p>

  <p>
    <strong>English</strong> ·
    <a href="README.zh-CN.md">简体中文</a> ·
    <a href="https://lumilauncher.org">Website</a> ·
    <a href="https://lumilauncher.org/demo">Live Demo</a> ·
    <a href="https://github.com/kokoa-77/LumiLauncher/releases">Releases</a>
  </p>

  <p>
    <a href="https://github.com/kokoa-77/LumiLauncher/releases"><img src="https://img.shields.io/github/v/release/kokoa-77/LumiLauncher?include_prereleases&label=release" alt="Release" /></a>
    <img src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-0078D6.svg" alt="Platform" />
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--only-blue.svg" alt="License" /></a>
    <a href="https://discord.gg/vrAQ7HwUCw"><img src="https://img.shields.io/badge/Discord-Join-5865F2?logo=discord&logoColor=white" alt="Discord" /></a>
    <a href="https://qm.qq.com/q/vSHOPvOKt2"><img src="https://img.shields.io/badge/QQ%20Group-Join-12B7F5?logo=qq&logoColor=white" alt="QQ Group" /></a>
  </p>
</div>

> **Disclaimer:** Lumi is an independent third-party launcher and is **NOT AN OFFICIAL MINECRAFT PRODUCT**, **NOT APPROVED BY OR ASSOCIATED WITH MOJANG STUDIOS OR MICROSOFT**. A valid Microsoft account with Minecraft: Java Edition entitlement is required.

## Download & Try

- **Install or Portable:** Download from the **[Official Website](https://lumilauncher.org/#download)** or **[GitHub Releases](https://github.com/kokoa-77/LumiLauncher/releases)** (the only official sources).
- **Try Without Installing:** Explore the interface directly in your browser with the **[Live Demo](https://lumilauncher.org/demo)**.

Supports **Windows 10/11** (x64 / ARM64), **macOS 11+** (Universal), and **Linux** (x64 / ARM64 AppImage / DEB / RPM). Java is detected or downloaded automatically.

<details>
<summary>First-run warnings (SmartScreen / Gatekeeper) & checksum verification</summary>

- **Windows SmartScreen:** Builds are not code-signed yet — click **More info → Run anyway** on first launch.
- **macOS Gatekeeper:** After dragging `Lumi.app` to Applications, run `xattr -cr /Applications/Lumi.app` once.
- **Integrity:** Verify downloads against `SHA256SUMS.txt` on the release page. Automatic updates are Ed25519 signed. See [SECURITY.md](SECURITY.md) for authentication, credential vaulting, and `stdin` session-pipe details.
</details>

## What It Does

- **Jump Straight Back In** — Opens on your recent world or server with automatic world covers, per-world accent colors, and Quick Play.
- **Isolated Instances & Easy Migration** — Link existing `.minecraft` / PCL / HMCL folders in place, or import from Prism / MultiMC, Modrinth App, CurseForge, and ATLauncher.
- **Unified Content Management** — Install and update mods, modpacks, shaders, resource packs, and worlds from Modrinth & CurseForge, with one-click rollback and local instance sync.
- **Offline Lab Tools** — Built-in mod conflict bisect, instance diff, keybind conflict radar, seed/coord tools, and shader/pack inspection.
- **Official & Secure by Design** — Mojang-allowlisted Microsoft OAuth 2.1 + PKCE sign-in, OS native credential vault, `stdin` session delivery, and redacted logs. See [SECURITY.md](SECURITY.md).

## Community & Support

- **Bugs & Feature Requests:** [GitHub Issues](https://github.com/kokoa-77/LumiLauncher/issues/new/choose) · [Discussions](https://github.com/kokoa-77/LumiLauncher/discussions)
- **Chat & Updates:** [Discord](https://discord.gg/vrAQ7HwUCw) · [QQ Group](https://qm.qq.com/q/vSHOPvOKt2) · [QQ Channel](https://pd.qq.com/s/Nr15r3slq) · [Bilibili](https://space.bilibili.com/25681030)
- **Sponsor (Voluntary):** [afdian](https://afdian.com/a/lumilauncher) · **Security:** [Private Advisory](https://github.com/kokoa-77/LumiLauncher/security/advisories/new) · **Contact:** `lumilauncher@outlook.com`

## Building from Source

Requires [Rust](https://www.rust-lang.org/) (pinned in [`rust-toolchain.toml`](rust-toolchain.toml)), [Node.js](https://nodejs.org/) 24+, and [pnpm](https://pnpm.io/) 12+.

```powershell
pnpm install --frozen-lockfile
pnpm dev        # Run desktop app in dev mode
pnpm check      # Run Rust + frontend lint, typecheck, and tests
```

Custom source builds without `LUMI_MICROSOFT_CLIENT_ID` keep Microsoft sign-in disabled until you supply your own approved Entra AppID. See [CONTRIBUTING.md](CONTRIBUTING.md) and [ARCHITECTURE.md](ARCHITECTURE.md) for details.

## License & Brand

- **Source Code:** Licensed under **`GPL-3.0-only`** with Section 7 brand protection terms. See [LICENSE](LICENSE).
- **Brand & Original Artwork:** The Lumi names, icons, illustrations, and banners are **Copyright © 2026 `kokoa-77` — All Rights Reserved** and are not licensed under GPL-3.0. Forks and modified builds must use their own name, app ID, credentials, and artwork — see [TRADEMARK.md](TRADEMARK.md).
