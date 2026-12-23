//! 日志脱敏：日志会被用户贴到 QQ 群、贴吧、GitHub，一次泄漏就是一个账号。
//! 所有写进日志和诊断包的文本都要经过 [`redact`] / [`sanitize_diagnostic_text`]；
//! token 类的值用 [`Secret`] 包起来，即使被 `{:?}` 打印也只会显示 `<redacted>`。

use std::borrow::Cow;
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::sync::LazyLock;

use regex::{Captures, Regex};

pub const MASK: &str = "<redacted>";

struct Rule {
    pattern: Regex,
    replacement: &'static str,
}

#[allow(clippy::expect_used)] // 规则是写死的常量，单元测试覆盖了每一条，编译失败只可能是开发时写错
static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |pattern: &str, replacement: &'static str| Rule {
        pattern: Regex::new(pattern).expect("脱敏规则必须是合法正则"),
        replacement,
    };
    vec![
        // JSON 字段："accessToken": "xxx" / "identityToken": "xxx" / "RpsTicket": "xxx" / "network_secret": "xxx"
        rule(
            r#"(?i)("(?:access_?token|refresh_?token|id_?token|identity_?token|rps_?ticket|user_?tokens|code_?verifier|client_?secret|password|api[-_]?key|x-api-key|authorization|xuid|et_network_secret|network_?secret)"\s*:\s*")(?:\\.|[^"\\])*(")"#,
            "${1}<redacted>${2}",
        ),
        // 查询参数或表单：access_token=xxx / code=xxx / state=xxx / code_verifier=xxx
        rule(
            r"(?i)(^|[?&\s])(access_?token|refresh_?token|id_?token|code_?verifier|client_?secret|password|api[-_]?key|code|state)=([^&\s]+)",
            "${1}${2}=<redacted>",
        ),
        // 请求头：Authorization: Bearer xxx / x-api-key: xxx
        rule(
            r"(?i)\b(authorization[^\S\r\n]*:[^\S\r\n]*)[^\r\n]+",
            "${1}<redacted>",
        ),
        rule(r"(?i)\b(x-api-key\s*:\s*)\S+", "${1}<redacted>"),
        rule(r"(?i)\b(bearer\s+)[A-Za-z0-9._~+/=-]+", "${1}<redacted>"),
        // Xbox XBL3.0 票据：XBL3.0 x=uhs;token
        rule(r#"(?i)\b(XBL3\.0\s+x=)[^\s"']+"#, "${1}<redacted>"),
        // 启动参数：--accessToken xxx / --session xxx / --network-secret xxx
        rule(
            r#"(?i)(--(?:access_?token|session|xuid|client_?secret|network[-_]?secret)["']?(?:\s*[,=]\s*|\s+))(?:"(?:\\.|[^"\\])*"|'[^']*'|[^,\s\]]+)"#,
            "${1}<redacted>",
        ),
        // 环境变量赋值：ET_NETWORK_SECRET=xxx
        rule(
            r#"(?i)\b(ET_NETWORK_SECRET\s*=\s*)(?:"(?:\\.|[^"\\])*"|'[^']*'|[^\s,;\]})"'`]+)"#,
            "${1}<redacted>",
        ),
        // 联机房间码：LUMI-XXXX-XXXX-XXXX-XXXX（不误伤 8 位节点 ID 如 lumi-ab12cd34）
        rule(
            r"(?i)\bLUMI-[0-9A-Z]{4}-[0-9A-Z]{4}-[0-9A-Z]{4}-[0-9A-Z]{4}\b",
            "<redacted>",
        ),
        // 任意位置的 JWT（三段 base64url）
        rule(
            r"\beyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}",
            "<redacted-jwt>",
        ),
    ]
});

/// 常量时间字节序列比对，避免凭据或 OAuth `state` 比较时泄漏长度外的时序特征。
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        let lhs = a.get(i).copied().unwrap_or(0);
        let rhs = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(lhs ^ rhs);
    }
    diff == 0
}

/// 把文本里的敏感值替换成 `<redacted>`。没有命中时不分配新字符串。
pub fn redact(text: &str) -> Cow<'_, str> {
    let mut current: Cow<'_, str> = Cow::Borrowed(text);
    for rule in RULES.iter() {
        if rule.pattern.is_match(&current) {
            current = Cow::Owned(
                rule.pattern
                    .replace_all(&current, rule.replacement)
                    .into_owned(),
            );
        }
    }
    current
}

#[allow(clippy::expect_used)]
static HOME_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:[A-Za-z]:[\\/]Users[\\/][^\\/]+|/(?:Users|home)/[^/]+)")
        .expect("用户主目录正则必须有效")
});

#[allow(clippy::expect_used)]
static EMBEDDED_WIN_ESCAPED_HOME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)[A-Za-z]:\\\\Users\\\\[^\\/\r\n"'\s]+"#).expect("JSON 转义主目录正则必须有效")
});

#[allow(clippy::expect_used)]
static EMBEDDED_WIN_HOME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)[A-Za-z]:[\\/]Users[\\/][^\\/\r\n"'\s]+"#)
        .expect("Windows 嵌入主目录正则必须有效")
});

#[allow(clippy::expect_used)]
static EMBEDDED_UNIX_HOME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(^|[\s"'(=,:;])/(?:Users|home)/[^/\r\n"'\s]+"#)
        .expect("Unix 嵌入主目录正则必须有效")
});

#[allow(clippy::expect_used)]
static SENSITIVE_JVM_PROP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(-D(?:https?\.proxyPassword|socksProxyPassword|https?\.proxyUser|java\.net\.socks\.(?:username|password)|user\.home|user\.name|[A-Za-z0-9._-]*(?:token|secret|password|api[-_]?key)[A-Za-z0-9._-]*)=)(\S+)"#,
    )
    .expect("敏感 JVM -D 属性正则必须有效")
});

#[allow(clippy::expect_used)]
static PROXY_HOST_JVM_PROP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(-D(?:https?\.proxyHost|socksProxyHost)=)([^\s]+)")
        .expect("代理主机 JVM -D 属性正则必须有效")
});

#[allow(clippy::expect_used)]
static URL_USERINFO_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b([a-z][a-z0-9+.\-]*://)([^\s/@]+@)").expect("URL 凭据正则必须有效")
});

#[allow(clippy::expect_used)]
static CONNECTING_SERVER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(Connecting to |Can't ping |Failed to connect to )([^\s,:\r\n]+)")
        .expect("联机日志服务器地址正则必须有效")
});

#[allow(clippy::expect_used)]
static IPV4_WITH_PORT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(\d{1,3}(?:\.\d{1,3}){3}):(\d{1,5})\b").expect("带端口 IPv4 正则必须有效")
});

#[allow(clippy::expect_used)]
static INET_SLASH_IPV4_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(^|[\s(\[,=:])/(\d{1,3}(?:\.\d{1,3}){3})($|[:\s)\],;])")
        .expect("InetAddress 斜杠 IPv4 正则必须有效")
});

#[allow(clippy::expect_used)]
static URL_IPV4_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b([a-z][a-z0-9+.\-]*://)(\d{1,3}(?:\.\d{1,3}){3})\b")
        .expect("无端口 URL IPv4 正则必须有效")
});

#[allow(clippy::expect_used)]
static CIDR_IPV4_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(\d{1,3}(?:\.\d{1,3}){3})/(\d{1,2})\b").expect("CIDR IPv4 正则必须有效")
});

#[allow(clippy::expect_used)]
static CONTEXT_IPV4_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)\b((?:[a-z0-9_]*_)?(?:ipv4|ip|host|addr|address|remote|peer|proxy|server|endpoint|socket|cidr)|connected to|resolved|from)(["']?\s*[:=]\s*["']?|\s+)(\d{1,3}(?:\.\d{1,3}){3})\b"#,
    )
    .expect("网络上下文 IPv4 正则必须有效")
});

#[allow(clippy::expect_used)]
static RFC1918_192_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b192\.168\.\d{1,3}\.\d{1,3}\b").expect("192.168 私网段正则必须有效")
});

#[allow(clippy::expect_used)]
static RFC1918_10_172_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:10\.\d{1,3}\.\d{1,3}\.\d{1,3}|172\.(?:1[6-9]|2\d|3[01])\.\d{1,3}\.\d{1,3})\b")
        .expect("10/172 私网段正则必须有效")
});

#[allow(clippy::expect_used)]
static HS_ERR_ENV_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?im)^([ \t]*(?:USERNAME|USER|LOGNAME|COMPUTERNAME|USERDOMAIN|USERDOMAIN_ROAMINGPROFILE)[ \t]*=[ \t]*)([^\r\n]+)",
    )
    .expect("hs_err 环境变量脱敏正则必须有效")
});

#[allow(clippy::expect_used)]
static IPV6_CANDIDATE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"\[([0-9A-Fa-f:]{2,}(?:%[A-Za-z0-9_.\-]+)?)\]|(^|[\s=(,:;"'])([0-9A-Fa-f]{0,4}:[0-9A-Fa-f:]*:[0-9A-Fa-f:.]{0,15}(?:%[A-Za-z0-9_.\-]+)?)"#,
    )
    .expect("IPv6 候选正则必须有效")
});

/// 脱敏文件系统路径：隐藏当前用户目录前缀（替换为 `<USER_HOME>`），避免日志泄漏系统用户名。
pub fn redact_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    redact_path_str(&raw)
}

/// 脱敏任意路径字符串：优先剥离环境变量中的真实 `USERPROFILE`/`HOME`，再兜底匹配标准用户目录格式。
pub fn redact_path_str(raw: &str) -> String {
    let replaced: Cow<'_, str> = {
        let mut out: Option<String> = None;
        for var in ["USERPROFILE", "HOME"] {
            if let Ok(home) = std::env::var(var) {
                let home_trimmed = home.trim_end_matches(['/', '\\']);
                if home_trimmed.is_empty() {
                    continue;
                }
                let matches_prefix = if cfg!(windows) {
                    raw.len() >= home_trimmed.len()
                        && raw
                            .get(..home_trimmed.len())
                            .is_some_and(|p| p.eq_ignore_ascii_case(home_trimmed))
                } else {
                    raw.starts_with(home_trimmed)
                };
                if matches_prefix {
                    let rest = &raw[home_trimmed.len()..];
                    if rest.is_empty() || rest.starts_with(['\\', '/']) {
                        out = Some(format!("<USER_HOME>{rest}"));
                        break;
                    }
                }
            }
        }
        match out {
            Some(s) => Cow::Owned(s),
            None => HOME_PATH_RE.replace(raw, "<USER_HOME>"),
        }
    };
    redact(&replaced).into_owned()
}

/// 统一诊断与日志分享脱敏选项。
#[derive(Debug, Default, Clone, Copy)]
pub struct SanitizeOptions<'a> {
    pub game_dir: Option<&'a Path>,
    pub home_dir: Option<&'a Path>,
    pub server_address: Option<&'a str>,
    pub strip_chat: bool,
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split('%')
        .next()
        .unwrap_or("");
    trimmed.eq_ignore_ascii_case("localhost")
        || trimmed
            .parse::<Ipv4Addr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
        || trimmed
            .parse::<Ipv6Addr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
}

fn is_non_loopback_ipv4(raw: &str) -> bool {
    raw.parse::<Ipv4Addr>()
        .is_ok_and(|ip| !ip.is_loopback() && !ip.is_unspecified())
}

fn is_non_loopback_ipv6(raw: &str) -> bool {
    let no_zone = raw.split('%').next().unwrap_or(raw);
    if no_zone.matches(':').count() < 2 {
        return false;
    }
    no_zone
        .parse::<Ipv6Addr>()
        .is_ok_and(|ip| !ip.is_loopback() && !ip.is_unspecified())
}

fn replace_path_variants(text: &mut String, path: &Path, mask: &str) {
    let Some(raw) = path.to_str().map(str::trim).filter(|p| !p.is_empty()) else {
        return;
    };
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return;
    }
    let slash = trimmed.replace('\\', "/");
    let escaped = trimmed.replace('\\', "\\\\");
    for variant in [escaped.as_str(), trimmed, slash.as_str()] {
        if !variant.is_empty() && text.contains(variant) {
            *text = text.replace(variant, mask);
        }
    }
}

/// 对诊断文本与导出日志执行全量脱敏（供 `diagnostics` 与 `mclo.gs` 共用）：
/// - 令牌 / JWT / Header / 查询参数 / XBL3.0；
/// - 敏感 `-D` JVM 属性与非回环代理主机；
/// - URL `user:pass@` 凭据；
/// - 实例目录、环境变量主目录及嵌入式 Windows/macOS/Linux 主目录路径（含 `/` 与 JSON `\\`）；
/// - 手动联机服务器地址与联机日志中的非回环主机；
/// - 网络上下文中的非回环 IPv4 与任意非回环 IPv6（绝不误伤 `Java 26.0.2.1` 等四段版本号）。
pub fn sanitize_diagnostic_text(text: &str, opts: &SanitizeOptions<'_>) -> String {
    let mut out = redact(text).into_owned();

    if opts.strip_chat && out.contains("[CHAT]") {
        out = out
            .lines()
            .filter(|line| !line.contains("[CHAT]"))
            .collect::<Vec<_>>()
            .join("\n");
    }

    if SENSITIVE_JVM_PROP_RE.is_match(&out) {
        out = SENSITIVE_JVM_PROP_RE
            .replace_all(&out, "${1}<redacted>")
            .into_owned();
    }
    if PROXY_HOST_JVM_PROP_RE.is_match(&out) {
        out = PROXY_HOST_JVM_PROP_RE
            .replace_all(&out, |caps: &Captures<'_>| {
                if is_loopback_host(&caps[2]) {
                    caps[0].to_owned()
                } else {
                    format!("{}<redacted-host>", &caps[1])
                }
            })
            .into_owned();
    }
    if URL_USERINFO_RE.is_match(&out) {
        out = URL_USERINFO_RE
            .replace_all(&out, "${1}<redacted>@")
            .into_owned();
    }

    if let Some(dir) = opts.game_dir {
        replace_path_variants(&mut out, dir, "<game-dir>");
    }
    if let Some(home) = opts.home_dir {
        replace_path_variants(&mut out, home, "<USER_HOME>");
    }
    for var in ["USERPROFILE", "HOME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                replace_path_variants(&mut out, Path::new(trimmed), "<USER_HOME>");
            }
        }
    }

    if EMBEDDED_WIN_ESCAPED_HOME_RE.is_match(&out) {
        out = EMBEDDED_WIN_ESCAPED_HOME_RE
            .replace_all(&out, "<USER_HOME>")
            .into_owned();
    }
    if EMBEDDED_WIN_HOME_RE.is_match(&out) {
        out = EMBEDDED_WIN_HOME_RE
            .replace_all(&out, "<USER_HOME>")
            .into_owned();
    }
    if EMBEDDED_UNIX_HOME_RE.is_match(&out) {
        out = EMBEDDED_UNIX_HOME_RE
            .replace_all(&out, "${1}<USER_HOME>")
            .into_owned();
    }

    if let Some(server) = opts.server_address.map(str::trim).filter(|s| !s.is_empty())
        && !is_loopback_host(server)
    {
        out = out.replace(server, "<server>");
        if let Some((host, _port)) = server.rsplit_once(':')
            && !host.is_empty()
            && !is_loopback_host(host)
        {
            out = out.replace(host, "<server>");
        }
    }

    if CONNECTING_SERVER_RE.is_match(&out) {
        out = CONNECTING_SERVER_RE
            .replace_all(&out, |caps: &Captures<'_>| {
                if is_loopback_host(&caps[2]) {
                    caps[0].to_owned()
                } else {
                    format!("{}<server>", &caps[1])
                }
            })
            .into_owned();
    }

    if IPV4_WITH_PORT_RE.is_match(&out) {
        out = IPV4_WITH_PORT_RE
            .replace_all(&out, |caps: &Captures<'_>| {
                if is_non_loopback_ipv4(&caps[1]) {
                    format!("<redacted-ip>:{}", &caps[2])
                } else {
                    caps[0].to_owned()
                }
            })
            .into_owned();
    }
    if INET_SLASH_IPV4_RE.is_match(&out) {
        out = INET_SLASH_IPV4_RE
            .replace_all(&out, |caps: &Captures<'_>| {
                if is_non_loopback_ipv4(&caps[2]) {
                    format!("{}/<redacted-ip>{}", &caps[1], &caps[3])
                } else {
                    caps[0].to_owned()
                }
            })
            .into_owned();
    }
    if URL_IPV4_RE.is_match(&out) {
        out = URL_IPV4_RE
            .replace_all(&out, |caps: &Captures<'_>| {
                if is_non_loopback_ipv4(&caps[2]) {
                    format!("{}<redacted-ip>", &caps[1])
                } else {
                    caps[0].to_owned()
                }
            })
            .into_owned();
    }
    if CIDR_IPV4_RE.is_match(&out) {
        out = CIDR_IPV4_RE
            .replace_all(&out, |caps: &Captures<'_>| {
                if caps[2].parse::<u8>().is_ok_and(|prefix| prefix <= 32)
                    && is_non_loopback_ipv4(&caps[1])
                {
                    format!("<redacted-ip>/{}", &caps[2])
                } else {
                    caps[0].to_owned()
                }
            })
            .into_owned();
    }
    if CONTEXT_IPV4_RE.is_match(&out) {
        out = CONTEXT_IPV4_RE
            .replace_all(&out, |caps: &Captures<'_>| {
                if is_non_loopback_ipv4(&caps[3]) {
                    format!("{}{}<redacted-ip>", &caps[1], &caps[2])
                } else {
                    caps[0].to_owned()
                }
            })
            .into_owned();
    }
    if HS_ERR_ENV_RE.is_match(&out) {
        out = HS_ERR_ENV_RE
            .replace_all(&out, "${1}<redacted>")
            .into_owned();
    }
    if RFC1918_192_RE.is_match(&out) {
        out = RFC1918_192_RE
            .replace_all(&out, "<redacted-ip>")
            .into_owned();
    }
    if RFC1918_10_172_RE.is_match(&out) {
        out = RFC1918_10_172_RE
            .replace_all(&out, |caps: &Captures<'_>| {
                if is_non_loopback_ipv4(&caps[0]) {
                    "<redacted-ip>".to_owned()
                } else {
                    caps[0].to_owned()
                }
            })
            .into_owned();
    }
    if IPV6_CANDIDATE_RE.is_match(&out) {
        out = IPV6_CANDIDATE_RE
            .replace_all(&out, |caps: &Captures<'_>| {
                if let Some(bracketed) = caps.get(1) {
                    if is_non_loopback_ipv6(bracketed.as_str()) {
                        "[<redacted-ip>]".to_owned()
                    } else {
                        caps[0].to_owned()
                    }
                } else if let (Some(prefix), Some(bare)) = (caps.get(2), caps.get(3)) {
                    if is_non_loopback_ipv6(bare.as_str()) {
                        format!("{}<redacted-ip>", prefix.as_str())
                    } else {
                        caps[0].to_owned()
                    }
                } else {
                    caps[0].to_owned()
                }
            })
            .into_owned();
    }

    out
}

/// 分享到公共渠道（如 mclo.gs）或导出诊断包时的统一日志脱敏入口（自动剔除 `[CHAT]`）。
pub fn sanitize_shared_log(
    text: &str,
    game_dir: Option<&Path>,
    home_dir: Option<&Path>,
    server: Option<&str>,
) -> String {
    sanitize_diagnostic_text(
        text,
        &SanitizeOptions {
            game_dir,
            home_dir,
            server_address: server,
            strip_chat: true,
        },
    )
}

/// 对将要写入启动记录或诊断包的 JVM 参数列表执行统一脱敏。
pub fn redact_jvm_args(
    args: &[String],
    game_dir: Option<&Path>,
    home_dir: Option<&Path>,
) -> Vec<String> {
    let opts = SanitizeOptions {
        game_dir,
        home_dir,
        server_address: None,
        strip_chat: false,
    };
    args.iter()
        .map(|arg| sanitize_diagnostic_text(arg, &opts))
        .collect()
}

#[allow(clippy::expect_used)]
static TELEMETRY_EXTRA_RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |pattern: &str, replacement: &'static str| Rule {
        pattern: Regex::new(pattern).expect("遥测脱敏规则必须是合法正则"),
        replacement,
    };
    vec![
        // 标准 UUID（防止设备磁盘 UUID / 玩家 UUID 混入摘要）
        rule(
            r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b",
            "<redacted-uuid>",
        ),
        // 邮箱地址
        rule(
            r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b",
            "<redacted-email>",
        ),
        // 联机房间码（例如 LUMI-ABCD-EFGH-1234）
        rule(
            r"(?i)\bLUMI-[A-Z0-9]{4}(?:-[A-Z0-9]{4})+\b",
            "<redacted-room>",
        ),
        // 联机网络密钥、门禁通行证与环境变量赋值
        rule(r"(?i)\b(ET_NETWORK_SECRET\s*[:=]\s*)\S+", "${1}<redacted>"),
        rule(
            r#"(?i)("(?:network_?secret|pass_?token|gate_?token|room_?code|player_?name|player|username|email|uuid|xuid|account_?id|account|profile|proxy_?url)"\s*:\s*")(?:\\.|[^"\\])*(")"#,
            "${1}<redacted>${2}",
        ),
        rule(
            r#"(?i)(^|[?&\s,])(network_?secret|pass_?token|gate_?token|room_?code|player_?name|player|username|email|uuid|account|profile|proxy_?url|proxy)\s*([:=])\s*(?:"(?:\\.|[^"\\])*"|'[^']*'|[^\s,;\]"&]+)"#,
            "${1}${2}${3}<redacted>",
        ),
        // Minecraft 启动参数里的用户名与 UUID
        rule(
            r#"(?i)(--(?:username|uuid)["']?(?:\s*[,=]\s*|\s+))(?:"(?:\\.|[^"\\])*"|'[^']*'|[^,\s\]]+)"#,
            "${1}<redacted>",
        ),
        // 兜底剩余 Windows 盘符绝对路径（用户主目录已先在 sanitize_diagnostic_text 变为 <USER_HOME>）
        rule(
            r#"(^|[\s"'(=,:;\[\]])[A-Za-z]:[\\/][^\s"'<>]+"#,
            "${1}<path>",
        ),
    ]
});

/// 遥测字段统一脱敏并截断为单行文本（禁止凭据、房间码、UUID、邮箱、盘符路径、IP、聊天行）。
pub fn sanitize_telemetry_text(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut current = sanitize_diagnostic_text(
        text,
        &SanitizeOptions {
            strip_chat: true,
            ..Default::default()
        },
    );
    for rule in TELEMETRY_EXTRA_RULES.iter() {
        if rule.pattern.is_match(&current) {
            current = rule
                .pattern
                .replace_all(&current, rule.replacement)
                .into_owned();
        }
    }
    let collapsed = current.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(max_chars).collect()
}

/// 敏感值的包装。`Debug` 和 `Display` 都只显示 `<redacted>`，真实值必须显式调用 `expose`。
#[derive(Clone, Default)]
pub struct Secret<T>(T);

impl<T> Secret<T> {
    pub fn new(value: T) -> Self {
        Self(value)
    }

    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T: AsRef<str>> Secret<T> {
    pub fn eq_constant_time(&self, other: &str) -> bool {
        constant_time_eq(self.0.as_ref().as_bytes(), other.as_bytes())
    }
}

impl<T> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(MASK)
    }
}

impl<T> fmt::Display for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(MASK)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_json_token_fields() {
        let input = r#"{"accessToken": "abc123", "refresh_token":"r-456", "name": "Steve"}"#;
        let out = redact(input);
        assert!(!out.contains("abc123") && !out.contains("r-456"));
        assert!(out.contains(r#""name": "Steve""#));
    }

    #[test]
    fn masks_query_parameters_and_headers() {
        let out = redact(
            "GET /x?access_token=SECRET&page=2 Authorization: Bearer SECRET2 x-api-key: K3Y",
        );
        for leaked in ["SECRET", "SECRET2", "K3Y"] {
            assert!(!out.contains(leaked), "泄漏了 {leaked}：{out}");
        }
        assert!(out.contains("page=2"));
    }

    #[test]
    fn masks_minecraft_access_token_argument() {
        let out = redact(
            "java -cp x net.minecraft.client.main.Main --username Steve --accessToken eyXYZ --version 1.21.1",
        );
        assert!(!out.contains("eyXYZ"));
        assert!(out.contains("--username Steve"));
        assert!(out.contains("--version 1.21.1"));
    }

    #[test]
    fn masks_bare_jwts() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";
        let text = format!("token was {jwt} ok");
        let out = redact(&text);
        assert!(!out.contains(jwt));
        assert!(out.contains("<redacted-jwt>"));
    }

    #[test]
    fn leaves_ordinary_text_untouched_without_allocating() {
        let text = "正在下载 NeoForge 21.1.77，共 132 个文件";
        assert!(matches!(redact(text), Cow::Borrowed(_)));
    }

    #[test]
    fn secret_never_prints_its_value() {
        let secret = Secret::new("super-secret".to_owned());
        assert_eq!(format!("{secret:?} {secret}"), "<redacted> <redacted>");
        assert_eq!(secret.expose(), "super-secret");
        assert!(secret.eq_constant_time("super-secret"));
        assert!(!secret.eq_constant_time("super-secre"));
        assert!(!secret.eq_constant_time("super-secret2"));
    }

    #[test]
    fn masks_legacy_session_oauth_and_xbox_tickets() {
        let legacy = redact("java -jar mc.jar --username Steve --session SESS123 --version 1.5.2");
        assert!(!legacy.contains("SESS123"));
        assert!(legacy.contains("--username Steve"));

        let oauth = redact("code=MY_AUTH_CODE&state=MY_STATE&code_verifier=MY_VERIFIER&ok=1");
        assert!(!oauth.contains("MY_AUTH_CODE"));
        assert!(!oauth.contains("MY_STATE"));
        assert!(!oauth.contains("MY_VERIFIER"));
        assert!(oauth.contains("ok=1"));

        let xbox = redact(
            r#"{"identityToken":"XBL3.0 x=12345;BIGTOKEN","RpsTicket":"d=MSA_TOK"} XBL3.0 x=999;BARE"#,
        );
        assert!(!xbox.contains("BIGTOKEN"));
        assert!(!xbox.contains("MSA_TOK"));
        assert!(!xbox.contains("BARE"));
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }

    #[test]
    fn masks_user_home_paths_across_platforms() {
        let win_home = concat!("C", r":\Users\Alice\AppData\Roaming\.minecraft\java.exe");
        assert_eq!(
            redact_path(Path::new(win_home)),
            r"<USER_HOME>\AppData\Roaming\.minecraft\java.exe"
        );
        assert_eq!(
            redact_path(Path::new("/Users/Alice/Library/Application Support/lumi")),
            "<USER_HOME>/Library/Application Support/lumi"
        );
        assert_eq!(
            redact_path(Path::new("/home/Alice/.local/share/lumi")),
            "<USER_HOME>/.local/share/lumi"
        );
        let non_home = concat!("D", r":\Games\Minecraft\java.exe");
        assert_eq!(
            redact_path(Path::new(non_home)),
            r"D:\Games\Minecraft\java.exe"
        );
    }

    #[test]
    fn sanitizes_embedded_paths_network_ips_and_preserves_dotted_versions() {
        let raw = concat!(
            "Java 26.0.2.1 Forge 14.23.5.2860 OS 10.0.22631.1\n",
            "WinBack=C",
            r":\Users\Alice\AppData\.minecraft",
            "\nWinFwd=C:/Users/Bob/Lumi/mods\n",
            r#"WinEsc="C:\\Users\\Steve\\java.exe""#,
            "\nMac=/Users/Player/Library/lumi Linux=/home/User/.minecraft\n",
            "Connecting to play.example-smp.net, 25565\n",
            "Connecting to 203.0.113.45, 25565\n",
            "Failed peer=198.51.100.77 socket=/203.0.113.99:443 ipv6=[2001:db8::42]:25565 bare=2001:db8:1::9\n",
            "Local loopback 127.0.0.1:7890 and [::1]:1080 and 192.168.50.12\n",
            "[12:34:56] [Render thread/INFO]: Loaded 42 mods\n",
            "[12:34:57] [Render thread/INFO]: [CHAT] secret chat line\n",
            "-Dhttp.proxyHost=proxy.corp.example -Dhttp.proxyPassword=pw123 -Dhttps.proxyHost=127.0.0.1\n",
        );
        let out = sanitize_shared_log(raw, None, None, Some("mc.custom.host:25565"));

        // 版本号与时间戳绝不被误伤
        assert!(out.contains("Java 26.0.2.1"), "{out}");
        assert!(out.contains("Forge 14.23.5.2860"), "{out}");
        assert!(out.contains("OS 10.0.22631.1"), "{out}");
        assert!(out.contains("[12:34:56]"), "{out}");

        // 三端主目录脱敏（含反斜杠、正斜杠、双反斜杠）
        for leaked in ["Alice", "Bob", "Steve", "Player", "User"] {
            assert!(!out.contains(leaked), "泄漏了用户名 {leaked}：{out}");
        }
        assert!(out.contains("<USER_HOME>"));

        // 非回环 IPv4 / IPv6 / 手动联机主机 / 代理凭据脱敏，回环保留
        for leaked in [
            "play.example-smp.net",
            "203.0.113.45",
            "198.51.100.77",
            "203.0.113.99",
            "2001:db8::42",
            "2001:db8:1::9",
            "192.168.50.12",
            "secret chat line",
            "proxy.corp.example",
            "pw123",
        ] {
            assert!(!out.contains(leaked), "泄漏了敏感项 {leaked}：{out}");
        }
        assert!(out.contains("127.0.0.1:7890"), "{out}");
        assert!(out.contains("[::1]:1080"), "{out}");
        assert!(out.contains("-Dhttps.proxyHost=127.0.0.1"), "{out}");
        assert!(out.contains("-Dhttp.proxyHost=<redacted-host>"), "{out}");
    }

    #[test]
    fn redacts_link_room_codes_easytier_secrets_and_ip_formats() {
        assert!(
            matches!(
                redact("纯中文日志正常启动 2.6.4-8428a89d lumi-h-f71cc0f1"),
                Cow::Borrowed(_)
            ),
            "无敏感内容时 redact 不应分配新字符串"
        );

        let room_and_secrets = concat!(
            "share LUMI-AB3D-EF4G-H5JK-M6NP lower=lumi-wx7y-9z2k-m3np-q4rs\n",
            "keep host=lumi-ab12cd34 id=lumi-h-f71cc0f1 name=lumi-pc-host short=LUMI-1234\n",
            "ET_NETWORK_SECRET=RoomSecretAlpha99 ET_NETWORK_SECRET=\"QuotedSecretBeta\"\n",
            r#"{"ET_NETWORK_SECRET": "JsonSecret1", "network_secret": "JsonSecret2"}"#,
            "\nargs=[\"--network-secret\", \"ArgSecret4\"] --network-secret CliSecret1 --network-secret=CliSecret2 --network-secret \"CliSecret3\"\n",
        );
        let redacted = redact(room_and_secrets);
        for leaked in [
            "AB3D-EF4G-H5JK-M6NP",
            "wx7y-9z2k-m3np-q4rs",
            "RoomSecretAlpha99",
            "QuotedSecretBeta",
            "JsonSecret1",
            "JsonSecret2",
            "CliSecret1",
            "CliSecret2",
            "CliSecret3",
            "ArgSecret4",
        ] {
            assert!(
                !redacted.contains(leaked),
                "泄漏了联机敏感值 {leaked}：{redacted}"
            );
        }
        for preserved in [
            "lumi-ab12cd34",
            "lumi-h-f71cc0f1",
            "lumi-pc-host",
            "LUMI-1234",
        ] {
            assert!(
                redacted.contains(preserved),
                "误伤了非敏感标识符 {preserved}：{redacted}"
            );
        }

        let ip_raw = concat!(
            "node=tcp://183.230.36.171:11010 noports=tcp://183.230.36.172\n",
            "cidr=183.230.36.173/24 virtual=10.126.126.2/24\n",
            r#"{"ipv4": "198.51.100.14", "next_hop_ipv4": "198.51.100.15", "ipv6": "2001:db8::1", "version": "1.2.3.4"}"#,
            "\npublic_ip=\"203.0.113.8\" stun_ip=203.0.113.9\n",
            "keep loopback 127.0.0.1:11010 [::1]:11010 2.6.4-8428a89d 1.21.4 [12:34:56]\n",
        );
        let sanitized = sanitize_diagnostic_text(ip_raw, &SanitizeOptions::default());
        for leaked in [
            "183.230.36.171",
            "183.230.36.172",
            "183.230.36.173",
            "10.126.126.2",
            "198.51.100.14",
            "198.51.100.15",
            "2001:db8::1",
            "203.0.113.8",
            "203.0.113.9",
        ] {
            assert!(
                !sanitized.contains(leaked),
                "泄漏了公网或隧道 IP {leaked}：{sanitized}"
            );
        }
        for preserved in [
            "127.0.0.1:11010",
            "[::1]:11010",
            "2.6.4-8428a89d",
            "1.21.4",
            r#""version": "1.2.3.4""#,
            "[12:34:56]",
        ] {
            assert!(
                sanitized.contains(preserved),
                "误伤了回环或版本号/时间 {preserved}：{sanitized}"
            );
        }
    }

    #[test]
    fn telemetry_sanitization_strips_secrets_pii_paths_and_truncates() {
        let raw = concat!(
            "Error launching:\n",
            "room=LUMI-ABCD-EFGH-1234 ET_NETWORK_SECRET=net_secret_val\n",
            "player=SteveMC uuid=550e8400-e29b-41d4-a716-446655440000 alice@example.com\n",
            "bare=11111111-2222-3333-4444-555555555555\n",
            "--username Steve --accessToken SECRET_MC x-api-key: CF_SECRET\n",
            "XBL3.0 x=123;XBOX_SECRET eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig12345\n",
            r"Path1=C:\Users\Alice\AppData\Roaming\.minecraft Path2=E:\Games\Lumi\mod.jar",
            "\nProxy=http://user:pw123@proxy.corp.example:7890 peer=192.168.1.42\n",
            "[12:00:00] [Render thread/INFO]: [CHAT] private chat message\n",
        );
        let out = sanitize_telemetry_text(raw, 1024);
        for leaked in [
            "LUMI-ABCD-EFGH-1234",
            "net_secret_val",
            "550e8400-e29b-41d4-a716-446655440000",
            "11111111-2222-3333-4444-555555555555",
            "alice@example.com",
            "SteveMC",
            "Steve",
            "SECRET_MC",
            "CF_SECRET",
            "XBOX_SECRET",
            "sig12345",
            "Alice",
            "Games",
            "user:pw123",
            "proxy.corp.example",
            "192.168.1.42",
            "private chat message",
        ] {
            assert!(
                !out.contains(leaked),
                "遥测脱敏漏掉了敏感值 {leaked}：{out}"
            );
        }
        assert!(out.contains("<redacted-room>"), "{out}");
        assert!(out.contains("<redacted-uuid>"), "{out}");
        assert!(out.contains("<redacted-email>"), "{out}");
        assert!(out.contains("<USER_HOME>"), "{out}");
        assert!(!out.contains('\n'));

        let long_zh = "测试".repeat(200);
        let truncated = sanitize_telemetry_text(&long_zh, 256);
        assert_eq!(truncated.chars().count(), 256);
    }

    #[test]
    fn sanitizes_hs_err_env_vars_and_rfc1918_10_172_without_breaking_versions() {
        let raw = concat!(
            "OS: Windows 10.0.22631.4, Java 26.0.2.1\n",
            "Host: Intel(R) Core(TM) i7\n",
            "USERNAME=Alice\n",
            "  USER = bob\n",
            "LOGNAME=bob\n",
            "COMPUTERNAME=WORK-PC\n",
            "USERDOMAIN=CORP\n",
            "USERDOMAIN_ROAMINGPROFILE=CORP\n",
            "node=10.0.1.5 alt=172.16.8.9 end=172.31.255.1\n",
        );
        let out = sanitize_diagnostic_text(raw, &SanitizeOptions::default());
        for leaked in [
            "Alice",
            "bob",
            "WORK-PC",
            "CORP",
            "10.0.1.5",
            "172.16.8.9",
            "172.31.255.1",
        ] {
            assert!(!out.contains(leaked), "hs_err 脱敏漏掉 {leaked}：{out}");
        }
        for kept in [
            "Windows 10.0.22631.4",
            "Java 26.0.2.1",
            "Host: Intel(R) Core(TM) i7",
            "USERNAME=<redacted>",
            "COMPUTERNAME=<redacted>",
            "USERDOMAIN=<redacted>",
        ] {
            assert!(out.contains(kept), "误伤非敏感文本 {kept}：{out}");
        }
    }
}
