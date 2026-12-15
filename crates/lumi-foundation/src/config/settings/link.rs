//! 联机设置与自定义中转节点校验。

use std::collections::HashSet;
use std::net::{Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};

/// 联机默认最大允许玩家数（含房主）。
pub const DEFAULT_LINK_MAX_PLAYERS: u8 = 8;
/// 联机允许的最小人数上限。
pub const MIN_LINK_PLAYERS: u8 = 1;
/// 联机允许的最大人数上限。
pub const MAX_LINK_PLAYERS: u8 = 16;
/// 设置允许保存的最大自定义节点数。
pub const MAX_CUSTOM_NODES: usize = 8;
/// 单条节点地址允许的最大字节长度。
pub const MAX_NODE_URL_LEN: usize = 256;

/// 联机公共中转节点的区域策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum LinkNodeRegion {
    /// 自动跟随界面语言：中文使用国内社区节点，英文及其他语言使用国际公共节点
    #[default]
    Auto,
    /// 国际公共节点（不请求国内状态页）
    Global,
    /// 中国大陆社区节点
    ChinaMainland,
}

/// 联机隧道偏好与本机节点列表。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LinkSettings {
    /// 隐私模式：不开启入站监听并禁用主动 P2P（优先于只直连）
    pub privacy_mode: bool,
    /// 只直连模式：不使用公共中转节点，仅尝试直连
    pub direct_only: bool,
    /// 公共中转节点的区域策略（默认跟随界面语言）
    pub node_region: LinkNodeRegion,
    /// 允许加入同一房间的最大人数（1–16，默认 8）
    pub max_players: u8,
    /// 本机自定义中转节点列表（按先后顺序优先使用，最多 8 条；不随偏好文件导出导入）
    pub custom_nodes: Vec<String>,
}

impl Default for LinkSettings {
    fn default() -> Self {
        Self {
            privacy_mode: false,
            direct_only: false,
            node_region: LinkNodeRegion::Auto,
            max_players: DEFAULT_LINK_MAX_PLAYERS,
            custom_nodes: Vec::new(),
        }
    }
}

impl LinkSettings {
    /// 拉回玩家数上限至合法范围并清洗自定义节点列表。
    pub fn normalized(mut self) -> Self {
        self.max_players = self.max_players.clamp(MIN_LINK_PLAYERS, MAX_LINK_PLAYERS);
        self.custom_nodes = sanitize_custom_nodes(&self.custom_nodes);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NodeUrlError {
    #[error("节点地址不能为空")]
    Empty,
    #[error("节点地址超过 256 字符上限")]
    TooLong,
    #[error("节点地址不能以连字符开头")]
    StartsWithDash,
    #[error("节点地址不能包含空白或控制字符")]
    ContainsWhitespaceOrControl,
    #[error("节点地址必须以 tcp://、udp://、ws://、wss:// 或 quic:// 开头")]
    UnsupportedScheme,
    #[error("节点地址格式不正确：{0}")]
    InvalidFormat(&'static str),
}

/// 校验并规范化单条中转节点地址；允许内网与回环地址。
pub fn validate_node_url(raw: &str) -> Result<String, NodeUrlError> {
    if raw.is_empty() {
        return Err(NodeUrlError::Empty);
    }
    if raw.len() > MAX_NODE_URL_LEN {
        return Err(NodeUrlError::TooLong);
    }
    if raw.starts_with('-') {
        return Err(NodeUrlError::StartsWithDash);
    }
    if raw.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return Err(NodeUrlError::ContainsWhitespaceOrControl);
    }

    let Some((scheme_raw, rest)) = raw.split_once("://") else {
        return Err(NodeUrlError::UnsupportedScheme);
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    let allows_path = match scheme.as_str() {
        "tcp" | "udp" | "quic" => false,
        "ws" | "wss" => true,
        _ => return Err(NodeUrlError::UnsupportedScheme),
    };

    if rest.contains('@') || rest.contains('?') || rest.contains('#') {
        return Err(NodeUrlError::InvalidFormat(
            "不允许包含用户信息、查询串或锚点",
        ));
    }

    let (authority, path) = match rest.split_once('/') {
        Some((auth, tail)) => {
            if !allows_path {
                return Err(NodeUrlError::InvalidFormat("该传输协议不支持路径"));
            }
            if !tail
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~/".contains(&b))
            {
                return Err(NodeUrlError::InvalidFormat("WebSocket 路径包含非法字符"));
            }
            (auth, format!("/{tail}"))
        }
        None => (rest, String::new()),
    };

    let (host, port) = parse_host_and_port(authority)?;
    Ok(format!("{scheme}://{host}:{port}{path}"))
}

fn parse_host_and_port(authority: &str) -> Result<(String, u16), NodeUrlError> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ip_raw, after_close)) = after_open.split_once(']') else {
            return Err(NodeUrlError::InvalidFormat("IPv6 地址缺少右括号"));
        };
        let ip: Ipv6Addr = ip_raw
            .parse()
            .map_err(|_| NodeUrlError::InvalidFormat("IPv6 地址无效"))?;
        let Some(port_raw) = after_close.strip_prefix(':') else {
            return Err(NodeUrlError::InvalidFormat("缺少端口号"));
        };
        let port = parse_nonzero_port(port_raw)?;
        return Ok((format!("[{ip}]"), port));
    }

    let Some((host_raw, port_raw)) = authority.rsplit_once(':') else {
        return Err(NodeUrlError::InvalidFormat("缺少端口号"));
    };
    if host_raw.is_empty() || host_raw.contains([':', '[', ']']) {
        return Err(NodeUrlError::InvalidFormat("主机名格式无效"));
    }
    let port = parse_nonzero_port(port_raw)?;
    let norm_host = validate_host(host_raw)?;
    Ok((norm_host, port))
}

fn parse_nonzero_port(port_raw: &str) -> Result<u16, NodeUrlError> {
    if port_raw.is_empty() || !port_raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(NodeUrlError::InvalidFormat("端口号必须为数字"));
    }
    let port: u16 = port_raw
        .parse()
        .map_err(|_| NodeUrlError::InvalidFormat("端口号超出范围"))?;
    if port == 0 {
        return Err(NodeUrlError::InvalidFormat("端口号不能为 0"));
    }
    Ok(port)
}

fn validate_host(host: &str) -> Result<String, NodeUrlError> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(ip.to_string());
    }
    if host.len() > 253 {
        return Err(NodeUrlError::InvalidFormat("域名过长"));
    }
    let valid_labels = host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    });
    if !valid_labels {
        return Err(NodeUrlError::InvalidFormat("主机名不合法"));
    }
    Ok(host.to_ascii_lowercase())
}

/// 过滤并去重用户自定义节点列表，最多保留 8 条。
pub fn sanitize_custom_nodes(nodes: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in nodes {
        let Ok(clean) = validate_node_url(raw) else {
            continue;
        };
        if seen.insert(clean.clone()) {
            out.push(clean);
            if out.len() >= MAX_CUSTOM_NODES {
                break;
            }
        }
    }
    out
}
