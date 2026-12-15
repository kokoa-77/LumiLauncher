//! EasyTier 社区节点状态页拉取、解析与 1 小时内存缓存。
//!
//! 仅筛选状态页中「社区公共节点」分组内同时满足以下条件的节点：
//! 1. 心跳最新状态为在线（`status == 1`）；
//! 2. 描述中明确标注「可中转」，且不含「禁中转」「不可中转」「限速」；
//! 3. 协议为 `tcp://` 或 `udp://`，且地址通过 [`crate::easytier::args::validate_node_url`] 校验。

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

use lumi_foundation::config::LinkNodeRegion;
use lumi_net::HttpClient;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::args::validate_node_url;

/// Uptime Kuma EasyTier 社区节点清单接口
pub const COMMUNITY_STATUS_PAGE_URL: &str = "https://info.qtet.cn/uptime/api/status-page/easytier";
/// Uptime Kuma EasyTier 社区节点心跳接口
pub const COMMUNITY_HEARTBEAT_URL: &str =
    "https://info.qtet.cn/uptime/api/status-page/heartbeat/easytier";
/// 拉取节点列表的总超时时间（5 秒）
pub const NODE_FETCH_TIMEOUT: Duration = Duration::from_secs(5);
/// 单个状态页 JSON 响应的最大允许字节数（256 KiB）
pub const MAX_STATUS_PAGE_BYTES: usize = 256 * 1024;
/// 节点列表内存缓存有效期（1 小时）
pub const NODE_CACHE_TTL: Duration = Duration::from_secs(3600);

/// 2026-12-08 经 EasyTier v2.6.4 `--disable-p2p --no-listener` 强制中转实测通过的社区公共节点兜底表（按实测延迟升序）
pub const FALLBACK_COMMUNITY_NODES: &[&str] = &[
    "tcp://easytier.weiai.org.cn:11010",
    "tcp://183.230.36.171:11010",
    "tcp://225284.xyz:11010",
];

/// EasyTier 官方国际公共节点（英文及海外环境默认使用，不访问国内状态页或 `.cn` 域名）
pub const GLOBAL_COMMUNITY_NODES: &[&str] = &[
    "tcp://public.easytier.top:11010",
    "udp://public.easytier.top:11010",
];

/// 联机隧道实际生效的公共中转节点区域
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EffectiveNodeRegion {
    /// 国际公共节点（默认，不请求国内状态页）
    #[default]
    Global,
    /// 中国大陆社区公共节点优选与兜底
    ChinaMainland,
}

impl EffectiveNodeRegion {
    /// 按设置的区域策略与当前界面语言解析实际生效的公共节点池
    pub fn resolve(region: LinkNodeRegion, ui_language: &str) -> Self {
        match region {
            LinkNodeRegion::Global => Self::Global,
            LinkNodeRegion::ChinaMainland => Self::ChinaMainland,
            LinkNodeRegion::Auto => {
                if ui_language.trim().to_ascii_lowercase().starts_with("zh") {
                    Self::ChinaMainland
                } else {
                    Self::Global
                }
            }
        }
    }
}

/// 返回经实测验证的社区公共节点兜底地址列表
pub fn fallback_community_node_urls() -> Vec<String> {
    FALLBACK_COMMUNITY_NODES
        .iter()
        .map(|url| (*url).to_owned())
        .collect()
}

/// 返回国际公共中转节点地址列表
pub fn global_community_node_urls() -> Vec<String> {
    GLOBAL_COMMUNITY_NODES
        .iter()
        .map(|url| (*url).to_owned())
        .collect()
}

/// 允许用于联机的传输协议
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeProtocol {
    Tcp,
    Udp,
}

impl NodeProtocol {
    /// 返回标准小写协议名
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

/// 经状态页校验筛选后的可用社区节点
#[derive(Debug, Clone, PartialEq)]
pub struct CommunityNode {
    /// 状态页监控项 ID
    pub id: u64,
    /// 原始监控项名称（含节点备注）
    pub name: String,
    /// 经 `validate_node_url` 校验后的标准连接地址（`tcp://...` 或 `udp://...`）
    pub url: String,
    /// 传输协议
    pub protocol: NodeProtocol,
    /// 最近一次心跳延迟（毫秒）
    pub latency_ms: Option<u32>,
    /// 最近 24 小时在线率（`0.0..=1.0`）
    pub uptime_24h: Option<f64>,
}

/// 社区节点拉取与解析错误
#[derive(Debug, Error)]
pub enum NodeFetchError {
    #[error("请求社区节点状态页失败：{0}")]
    Http(String),
    #[error("社区节点状态页返回异常状态码：{0}")]
    HttpStatus(u16),
    #[error("社区节点状态页响应超过大小上限（{limit} 字节）")]
    ResponseTooLarge { limit: usize },
    #[error("请求社区节点状态页超时")]
    Timeout,
    #[error("解析社区节点状态页 JSON 失败：{0}")]
    Json(String),
}

#[derive(Debug, Clone)]
struct CachedSnapshot {
    nodes: Vec<CommunityNode>,
    fetched_at: Instant,
}

/// 社区节点 1 小时内存缓存
#[derive(Debug, Clone)]
pub struct CommunityNodeCache {
    ttl: Duration,
    snapshot: Option<CachedSnapshot>,
}

impl Default for CommunityNodeCache {
    fn default() -> Self {
        Self::new(NODE_CACHE_TTL)
    }
}

impl CommunityNodeCache {
    /// 创建指定过期时长的节点缓存
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            snapshot: None,
        }
    }

    /// 若缓存未过期则返回节点切片，否则返回 `None`
    pub fn get_fresh_at(&self, now: Instant) -> Option<&[CommunityNode]> {
        let snapshot = self.snapshot.as_ref()?;
        if now.saturating_duration_since(snapshot.fetched_at) < self.ttl {
            Some(&snapshot.nodes)
        } else {
            None
        }
    }

    /// 写入最新拉取到的节点列表并记录时间戳
    pub fn store_at(&mut self, nodes: Vec<CommunityNode>, now: Instant) {
        self.snapshot = Some(CachedSnapshot {
            nodes,
            fetched_at: now,
        });
    }

    /// 清空当前缓存
    pub fn clear(&mut self) {
        self.snapshot = None;
    }

    /// 优先返回有效缓存；缓存缺失或过期时并发拉取状态页并更新缓存
    pub async fn fetch_or_cached_at(
        &mut self,
        client: &HttpClient,
        status_page_url: &str,
        heartbeat_url: &str,
        timeout: Duration,
        max_bytes: usize,
        now: Instant,
    ) -> Result<Vec<CommunityNode>, NodeFetchError> {
        if let Some(cached) = self.get_fresh_at(now) {
            return Ok(cached.to_vec());
        }

        let nodes =
            fetch_community_nodes_from(client, status_page_url, heartbeat_url, timeout, max_bytes)
                .await?;
        self.store_at(nodes.clone(), now);
        Ok(nodes)
    }

    /// 使用默认官网状态页地址、5 秒超时与 256 KiB 限制拉取或读取缓存
    pub async fn fetch_or_cached(
        &mut self,
        client: &HttpClient,
    ) -> Result<Vec<CommunityNode>, NodeFetchError> {
        self.fetch_or_cached_at(
            client,
            COMMUNITY_STATUS_PAGE_URL,
            COMMUNITY_HEARTBEAT_URL,
            NODE_FETCH_TIMEOUT,
            MAX_STATUS_PAGE_BYTES,
            Instant::now(),
        )
        .await
    }

    /// 优先返回在线（或缓存中）的社区节点地址列表；拉取失败或结果为空时回退实测兜底表且不污染缓存
    pub async fn resolve_node_urls_at(
        &mut self,
        client: &HttpClient,
        status_page_url: &str,
        heartbeat_url: &str,
        timeout: Duration,
        max_bytes: usize,
        now: Instant,
    ) -> Vec<String> {
        match self
            .fetch_or_cached_at(
                client,
                status_page_url,
                heartbeat_url,
                timeout,
                max_bytes,
                now,
            )
            .await
        {
            Ok(nodes) if !nodes.is_empty() => nodes.into_iter().map(|n| n.url).collect(),
            Ok(_) => fallback_community_node_urls(),
            Err(err) => {
                tracing::warn!(%err, "拉取社区公共节点失败，已回退内置实测兜底列表");
                fallback_community_node_urls()
            }
        }
    }

    /// 使用默认状态页地址解析可用社区节点地址列表，失败或空列表时回退实测兜底表
    pub async fn resolve_node_urls(&mut self, client: &HttpClient) -> Vec<String> {
        self.resolve_node_urls_at(
            client,
            COMMUNITY_STATUS_PAGE_URL,
            COMMUNITY_HEARTBEAT_URL,
            NODE_FETCH_TIMEOUT,
            MAX_STATUS_PAGE_BYTES,
            Instant::now(),
        )
        .await
    }

    /// 按生效区域解析可用公共中转节点列表：国际区域直接使用国际公共节点，不发起国内状态页请求
    pub async fn resolve_node_urls_for_region(
        &mut self,
        client: &HttpClient,
        region: EffectiveNodeRegion,
    ) -> Vec<String> {
        match region {
            EffectiveNodeRegion::Global => global_community_node_urls(),
            EffectiveNodeRegion::ChinaMainland => self.resolve_node_urls(client).await,
        }
    }
}

/// 解析状态页与心跳 JSON，筛选在线、可中转的 `tcp://` / `udp://` 公共节点
pub fn parse_community_nodes(
    status_page_json: &str,
    heartbeat_json: &str,
) -> Result<Vec<CommunityNode>, NodeFetchError> {
    let status_page: StatusPagePayload = serde_json::from_str(status_page_json)
        .map_err(|err| NodeFetchError::Json(format!("状态页清单格式无效：{err}")))?;
    let heartbeat: HeartbeatPayload = serde_json::from_str(heartbeat_json)
        .map_err(|err| NodeFetchError::Json(format!("状态页心跳格式无效：{err}")))?;

    let mut seen_urls = HashSet::new();
    let mut nodes = Vec::new();

    for group in status_page.public_group_list {
        if !is_public_node_group(&group.name) {
            continue;
        }

        for monitor in group.monitor_list {
            if !is_unrestricted_relay(&monitor.name) {
                continue;
            }
            let Some((protocol, url)) = extract_supported_node_url(&monitor.name) else {
                continue;
            };

            let id_key = monitor.id.to_string();
            let Some(latest) = heartbeat
                .heartbeat_list
                .get(&id_key)
                .and_then(|list| list.last())
            else {
                continue;
            };
            if latest.status != 1 {
                continue;
            }
            if !seen_urls.insert(url.clone()) {
                continue;
            }

            let latency_ms = latest.ping.and_then(ping_to_latency_ms);
            let uptime_24h = heartbeat
                .uptime_list
                .get(&format!("{id_key}_24"))
                .copied()
                .filter(|v| v.is_finite());

            nodes.push(CommunityNode {
                id: monitor.id,
                name: monitor.name,
                url,
                protocol,
                latency_ms,
                uptime_24h,
            });
        }
    }

    Ok(nodes)
}

/// 通过 `lumi-net` 客户端拉取官方社区节点列表（超时 5 秒、单响应上限 256 KiB）
pub async fn fetch_community_nodes(
    client: &HttpClient,
) -> Result<Vec<CommunityNode>, NodeFetchError> {
    fetch_community_nodes_from(
        client,
        COMMUNITY_STATUS_PAGE_URL,
        COMMUNITY_HEARTBEAT_URL,
        NODE_FETCH_TIMEOUT,
        MAX_STATUS_PAGE_BYTES,
    )
    .await
}

/// 从指定接口拉取并解析社区节点列表
pub async fn fetch_community_nodes_from(
    client: &HttpClient,
    status_page_url: &str,
    heartbeat_url: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<Vec<CommunityNode>, NodeFetchError> {
    let fetch_pair = async {
        tokio::try_join!(
            fetch_text_with_limit(client, status_page_url, timeout, max_bytes),
            fetch_text_with_limit(client, heartbeat_url, timeout, max_bytes),
        )
    };

    let (status_json, heartbeat_json) = tokio::time::timeout(timeout, fetch_pair)
        .await
        .map_err(|_| NodeFetchError::Timeout)??;

    parse_community_nodes(&status_json, &heartbeat_json)
}

async fn fetch_text_with_limit(
    client: &HttpClient,
    url: &str,
    timeout: Duration,
    max_bytes: usize,
) -> Result<String, NodeFetchError> {
    let mut response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .map_err(map_reqwest_error)?;

    let status = response.status();
    if !status.is_success() {
        return Err(NodeFetchError::HttpStatus(status.as_u16()));
    }

    if let Some(content_len) = response.content_length()
        && content_len > max_bytes as u64
    {
        return Err(NodeFetchError::ResponseTooLarge { limit: max_bytes });
    }

    let initial_cap = response
        .content_length()
        .and_then(|len| usize::try_from(len).ok())
        .map(|len| len.min(max_bytes))
        .unwrap_or(0);
    let mut buf = Vec::with_capacity(initial_cap);

    while let Some(chunk) = response.chunk().await.map_err(map_reqwest_error)? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(NodeFetchError::ResponseTooLarge { limit: max_bytes });
        }
        buf.extend_from_slice(&chunk);
    }

    String::from_utf8(buf).map_err(|err| NodeFetchError::Json(format!("响应非有效 UTF-8：{err}")))
}

fn map_reqwest_error(err: reqwest::Error) -> NodeFetchError {
    if err.is_timeout() {
        NodeFetchError::Timeout
    } else {
        NodeFetchError::Http(err.to_string())
    }
}

fn is_public_node_group(group_name: &str) -> bool {
    group_name.contains("公共节点")
}

fn is_unrestricted_relay(raw_name: &str) -> bool {
    raw_name.contains("可中转")
        && !raw_name.contains("禁中转")
        && !raw_name.contains("不可中转")
        && !raw_name.contains("限速")
}

fn extract_supported_node_url(raw_name: &str) -> Option<(NodeProtocol, String)> {
    let mut rest = raw_name.trim_start();
    while let Some(after_open) = rest.strip_prefix('[') {
        let close_idx = after_open.find(']')?;
        rest = after_open[close_idx + 1..].trim_start();
    }

    let end_idx = rest
        .char_indices()
        .find(|(_, ch)| ch.is_whitespace() || matches!(ch, '（' | '(' | '['))
        .map(|(idx, _)| idx)
        .unwrap_or(rest.len());
    let candidate = rest[..end_idx].trim();

    let protocol = if candidate
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("tcp://"))
    {
        NodeProtocol::Tcp
    } else if candidate
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("udp://"))
    {
        NodeProtocol::Udp
    } else {
        return None;
    };

    let validated = validate_node_url(candidate).ok()?;
    if !is_public_community_url(&validated) {
        return None;
    }
    Some((protocol, validated))
}

fn is_public_community_url(validated: &str) -> bool {
    let Some((_, authority)) = validated.split_once("://") else {
        return false;
    };
    let host = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ip_raw, _)) = after_open.split_once(']') else {
            return false;
        };
        ip_raw
    } else if let Some((h, _)) = authority.rsplit_once(':') {
        h
    } else {
        return false;
    };

    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_public_ip(ip);
    }

    let lower = host.to_ascii_lowercase();
    lower.contains('.')
        && lower != "localhost"
        && !lower.ends_with(".localhost")
        && !lower.ends_with(".local")
        && !lower.ends_with(".lan")
        && !lower.ends_with(".internal")
        && !lower.ends_with(".arpa")
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    let is_cgnat = o[0] == 100 && (64..=127).contains(&o[1]);
    !(v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_multicast()
        || is_cgnat)
}

fn is_public_ipv6(v6: Ipv6Addr) -> bool {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    !(v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        || v6.is_unique_local()
        || v6.is_unicast_link_local())
}

fn ping_to_latency_ms(ping: f64) -> Option<u32> {
    if ping.is_finite() && ping >= 0.0 && ping <= u32::MAX as f64 {
        Some(ping.round() as u32)
    } else {
        None
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusPagePayload {
    #[serde(default)]
    public_group_list: Vec<StatusGroup>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatusGroup {
    #[serde(default)]
    name: String,
    #[serde(default)]
    monitor_list: Vec<StatusMonitor>,
}

#[derive(Debug, Deserialize)]
struct StatusMonitor {
    id: u64,
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HeartbeatPayload {
    #[serde(default)]
    heartbeat_list: HashMap<String, Vec<HeartbeatEntry>>,
    #[serde(default)]
    uptime_list: HashMap<String, f64>,
}

#[derive(Debug, Deserialize)]
struct HeartbeatEntry {
    status: i32,
    #[serde(default)]
    ping: Option<f64>,
}

#[cfg(test)]
#[path = "nodes_tests.rs"]
mod tests;
