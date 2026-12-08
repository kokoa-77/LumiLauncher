use serde::{Deserialize, Serialize};

use super::{
    DEFAULT_CONCURRENCY, DEFAULT_DISK_WRITERS, DEFAULT_METERED_LIMIT_KIB,
    DEFAULT_SEGMENTS_PER_FILE, Platform,
};

/// 下载源策略（固定直连官方源 `OfficialOnly`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum DownloadSourcePolicy {
    #[default]
    OfficialOnly,
    Auto,
    MirrorFirst,
}

/// 并发调度模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ConcurrencyMode {
    #[default]
    Auto,
    Manual,
}

/// 大文件分段模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum SegmentMode {
    #[default]
    Auto,
    Aggressive,
    Off,
}

/// 并发磁盘写入调度模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum DiskWriteMode {
    #[default]
    Auto,
    Manual,
}

/// 计费网络保护策略
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum MeteredPolicy {
    #[default]
    Warn,
    Throttle,
    Allow,
}

pub(super) fn default_true() -> bool {
    true
}

fn default_segments_per_file() -> u8 {
    DEFAULT_SEGMENTS_PER_FILE
}

fn default_disk_writers() -> u8 {
    DEFAULT_DISK_WRITERS
}

fn default_metered_limit_kib() -> u32 {
    DEFAULT_METERED_LIMIT_KIB
}

/// 校验用户输入的公网 HTTPS 地址（用于 `custom_doh_url` / `custom_mirror_root` 三道闸第一道静态防 SSRF）。
///
/// 规则：
/// - 必须以 `https://` 开头，总长 <= 512，不含空白、控制字符、userinfo (`@`)、`?`、`#`；
/// - 不允许显式非 443 端口；
/// - 拒绝单标签主机名、`localhost`、`.local/.lan/.internal/.arpa/.home.arpa`；
/// - 若主机是 IP 字面量，仅允许严格全局单播地址（解包 IPv4-mapped IPv6 `::ffff:0:0/96` 后校验）。
pub fn validate_public_https_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed.len() > 512
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let rest = trimmed
        .get(..8)
        .filter(|s| s.eq_ignore_ascii_case("https://"))
        .map(|_| &trimmed[8..])?;
    let (authority, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty()
        || authority.contains('@')
        || trimmed.contains('?')
        || trimmed.contains('#')
    {
        return None;
    }

    let host_raw = if authority.starts_with('[') {
        let end = authority.find(']')?;
        let port_part = &authority[end + 1..];
        if !port_part.is_empty() && port_part != ":443" {
            return None;
        }
        &authority[1..end]
    } else if let Some((h, port)) = authority.rsplit_once(':') {
        if port != "443" {
            return None;
        }
        h
    } else {
        authority
    };

    let host = host_raw.trim().to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if !is_strictly_global_unicast(ip) {
            return None;
        }
        let formatted_host = if ip.is_ipv6() {
            format!("[{ip}]")
        } else {
            ip.to_string()
        };
        return Some(format!("https://{formatted_host}{path_part}"));
    }

    if host == "localhost"
        || !host.contains('.')
        || host.ends_with(".local")
        || host.ends_with(".lan")
        || host.ends_with(".internal")
        || host.ends_with(".arpa")
        || host.ends_with(".home.arpa")
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
    {
        return None;
    }
    Some(format!("https://{host}{path_part}"))
}

fn is_strictly_global_unicast(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_public_ipv4(v4),
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_public_ipv4(mapped);
            }
            let seg0 = v6.segments()[0];
            !v6.is_unspecified()
                && !v6.is_loopback()
                && !v6.is_multicast()
                && (seg0 & 0xfe00) != 0xfc00 // ULA fc00::/7
                && (seg0 & 0xffc0) != 0xfe80 // Link-local fe80::/10
                && (seg0 & 0xffc0) != 0xfec0 // Deprecated site-local fec0::/10
        }
    }
}

fn is_public_ipv4(v4: std::net::Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    !v4.is_unspecified()
        && !v4.is_loopback()
        && !v4.is_private()
        && !v4.is_link_local()
        && !v4.is_multicast()
        && !v4.is_broadcast()
        && !(a == 100 && (64..=127).contains(&b)) // CGNAT 100.64.0.0/10
        && !(a == 192 && b == 0 && c == 0) // IETF Protocol Assignments
        && !(a == 192 && b == 0 && c == 2) // TEST-NET-1
        && !(a == 198 && (18..=19).contains(&b)) // Benchmarking / Clash Fake-IP 198.18.0.0/15
        && !(a == 198 && b == 51 && c == 100) // TEST-NET-2
        && !(a == 203 && b == 0 && c == 113) // TEST-NET-3
        && a < 224
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct DownloadSettings {
    /// 用 DoH 解析下载域名，防 DNS 污染和劫持（不承诺提速）。问不到时自动退回系统 DNS（`net::doh`）。
    pub doh_enabled: bool,
    pub max_concurrency: u32,
    /// 补件时在下载文件夹里认领的文件：`true` 移进内容仓库（下载文件夹不留），
    /// `false`（默认）复制一份，原文件不动。拖进窗口、手动选的文件始终复制。
    #[serde(default)]
    pub move_claimed_files: bool,
    /// 首选平台：同一个项目两个平台都有时，资源中心显示、安装都先用它
    pub preferred_platform: Platform,
    /// 自动装前置：关掉后只装点的那个，前置自己装
    pub auto_dependencies: bool,
    /// 下载时附加已知中文名：有已知中文项目名时，为新下载资源的文件名添加中文前缀（默认开）
    pub append_chinese_name_on_download: bool,
    /// 更新时保留本地前后缀：更新和切换版本时只替换已知的原工件文件名（默认开）
    pub preserve_local_affixes_on_update: bool,
    /// 补件时盯着的文件夹；空 = 系统的「下载」文件夹。只由后端的「选择文件夹」窗口写入
    pub claim_folder: Option<String>,
    /// 网络代理设置：跟随系统 / 直连 / 自定义 HTTP 或 SOCKS5
    pub proxy: ProxySettings,

    // ── 扩展下载配置字段（均带 #[serde(default)] 保持向后兼容）──
    #[serde(default)]
    pub source_policy: DownloadSourcePolicy,
    #[serde(default)]
    pub concurrency_mode: ConcurrencyMode,
    #[serde(default)]
    pub segment_mode: SegmentMode,
    #[serde(default = "default_segments_per_file")]
    pub max_segments_per_file: u8,
    #[serde(default)]
    pub disk_write_mode: DiskWriteMode,
    #[serde(default = "default_disk_writers")]
    pub max_disk_writers: u8,
    /// 全局下载限速（KiB/s，0 = 不限速），TokenBucket 实时热生效
    #[serde(default)]
    pub speed_limit_kib_per_sec: u32,
    #[serde(default)]
    pub metered_policy: MeteredPolicy,
    #[serde(default = "default_metered_limit_kib")]
    pub metered_speed_limit_kib_per_sec: u32,
    /// 零字节本地内容水合开关（仅强哈希文件生效，只读不改外部目录）
    #[serde(default = "default_true")]
    pub local_reuse_enabled: bool,
    /// 可选自定义 RFC 8484 公网 HTTPS DoH 地址（受三道闸防 SSRF）
    #[serde(default)]
    pub custom_doh_url: Option<String>,
    /// 用户自定义的公网 HTTPS 下载端点（受三道闸防 SSRF；仅在开启社区兼容编译特性时生效）
    #[serde(default)]
    pub custom_mirror_root: Option<String>,
    /// Modrinth 官方连败应急回退开关（默认关；CurseForge 永远直连）
    #[serde(default)]
    pub modrinth_fallback_mirror: bool,
}

impl Default for DownloadSettings {
    fn default() -> Self {
        Self {
            doh_enabled: true,
            max_concurrency: DEFAULT_CONCURRENCY,
            move_claimed_files: false,
            preferred_platform: Platform::Modrinth,
            auto_dependencies: true,
            append_chinese_name_on_download: true,
            preserve_local_affixes_on_update: true,
            claim_folder: None,
            proxy: ProxySettings::default(),
            source_policy: DownloadSourcePolicy::OfficialOnly,
            concurrency_mode: ConcurrencyMode::Auto,
            segment_mode: SegmentMode::Auto,
            max_segments_per_file: DEFAULT_SEGMENTS_PER_FILE,
            disk_write_mode: DiskWriteMode::Auto,
            max_disk_writers: DEFAULT_DISK_WRITERS,
            speed_limit_kib_per_sec: 0,
            metered_policy: MeteredPolicy::Warn,
            metered_speed_limit_kib_per_sec: DEFAULT_METERED_LIMIT_KIB,
            local_reuse_enabled: true,
            custom_doh_url: None,
            custom_mirror_root: None,
            modrinth_fallback_mirror: false,
        }
    }
}

/// 网络代理模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ProxyMode {
    /// 跟随 Windows 系统代理
    #[default]
    System,
    /// 不使用代理，直连目标服务器
    Direct,
    /// 手动指定代理协议、主机与端口
    Custom,
}

/// 自定义代理协议
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ProxyScheme {
    #[default]
    Http,
    Socks5,
}

/// 代理配置
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ProxySettings {
    pub mode: ProxyMode,
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
}

impl Default for ProxySettings {
    fn default() -> Self {
        Self {
            mode: ProxyMode::System,
            scheme: ProxyScheme::Http,
            host: "127.0.0.1".to_owned(),
            port: 7890,
        }
    }
}

impl ProxySettings {
    pub fn normalized(mut self) -> Self {
        let cleaned: String = self
            .host
            .trim()
            .chars()
            .filter(|c| !c.is_whitespace() && !c.is_control())
            .take(255)
            .collect();
        self.host = cleaned;
        if self.port == 0 {
            self.port = 7890;
        }
        self
    }

    /// 自定义模式下返回给 reqwest 使用的代理 URL；主机为空或含非法字符时返回 None。
    pub fn custom_url(&self) -> Option<String> {
        if self.mode != ProxyMode::Custom {
            return None;
        }
        let host = self.host.trim();
        if host.is_empty()
            || self.port == 0
            || host.contains("://")
            || host.contains('/')
            || host.contains('@')
            || host.contains('?')
            || host.contains('#')
        {
            return None;
        }
        let scheme = match self.scheme {
            ProxyScheme::Http => "http",
            ProxyScheme::Socks5 => "socks5h",
        };
        let formatted_host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.to_owned()
        };
        Some(format!("{scheme}://{formatted_host}:{}", self.port))
    }
}
