//! 解析 `easytier-cli -o json peer / route` 输出，提取各节点的直连/中转方式与毫秒延迟。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use lumi_foundation::redact::{SanitizeOptions, sanitize_diagnostic_text};
use lumi_platform::process::hidden_command;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt};

use super::args::{CliSubcommand, EasyTierArgsError, HOST_VIRTUAL_IP, build_cli_args};

/// `easytier-cli` 状态查询默认超时时间。
pub const DEFAULT_CLI_QUERY_TIMEOUT: Duration = Duration::from_secs(3);
/// `easytier-cli` 输出流最大读取字节上限（256 KiB）。
pub const MAX_CLI_OUTPUT_BYTES: usize = 256 * 1024;

/// 访客校验房主虚拟 IP（`10.126.126.1`）路由归属时的错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HostRouteError {
    #[error(
        "本机节点（{local_hostname}）分到了房主虚拟地址 10.126.126.1，已阻止连回自身，请重试加入或等待房主重连"
    )]
    SelfClaimedHostIp { local_hostname: String },
    #[error("本机尚未分配联机虚拟地址，正在等待隧道初始化完成")]
    LocalIpPending,
    #[error("路由表中未找到持有 10.126.126.1 的房主节点，请稍候重试")]
    HostNotFound,
    #[error(
        "路由表中存在多个远端节点同时持有 10.126.126.1（{}），无法确定房主节点",
        .hostnames.join("、")
    )]
    AmbiguousHostIp { hostnames: Vec<String> },
    #[error("10.126.126.1 对应的节点名异常（{hostname}），已拒绝端口转发")]
    UnexpectedHostNode { hostname: String },
}

/// 调用 `easytier-cli` 查询状态时的错误。
#[derive(Debug, Error)]
pub enum CliQueryError {
    #[error(transparent)]
    Args(#[from] EasyTierArgsError),
    #[error("启动 easytier-cli 查询进程失败：{0}")]
    Spawn(#[source] std::io::Error),
    #[error("查询 easytier-cli 状态超时")]
    Timeout,
    #[error("easytier-cli 返回异常退出码（{code:?}）")]
    NonZeroExit { code: Option<i32> },
    #[error("easytier-cli 输出超过 {limit} 字节上限")]
    OutputTooLarge { limit: usize },
    #[error("easytier-cli 输出不是合法 UTF-8")]
    OutputNotUtf8,
    #[error(transparent)]
    Parse(#[from] StatusParseError),
}

/// 与联机节点的传输连接方式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ConnectionKind {
    /// 本机自身节点
    Local,
    /// P2P 打洞或直连
    Direct,
    /// 经公共/自定义节点中转
    Relay,
    /// 暂未识别状态
    Unknown,
}

/// 单个节点的精简隧道状态
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PeerStatus {
    pub hostname: String,
    pub ipv4: Option<String>,
    pub connection: ConnectionKind,
    pub latency_ms: Option<u32>,
    pub hops: Option<u32>,
    pub tunnel_proto: Option<String>,
    pub next_hop_hostname: Option<String>,
}

/// 解析 `easytier-cli -o json` 输出时的错误
#[derive(Debug, Error)]
pub enum StatusParseError {
    #[error("解析 EasyTier 状态 JSON 失败：{0}")]
    Json(#[from] serde_json::Error),
}

/// 解析 `easytier-cli -o json peer` 输出
pub fn parse_peer_json(json: &str) -> Result<Vec<PeerStatus>, StatusParseError> {
    let rows: Vec<RawPeerRow> = serde_json::from_str(json)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let (connection, hops) = parse_peer_cost(&row.cost);
            let latency_ms = if connection == ConnectionKind::Local {
                None
            } else {
                parse_latency_str(&row.lat_ms)
            };
            PeerStatus {
                hostname: row.hostname.trim().to_owned(),
                ipv4: parse_ipv4_field(&row.ipv4),
                connection,
                latency_ms,
                hops,
                tunnel_proto: normalize_optional_token(&row.tunnel_proto)
                    .map(|s| s.to_ascii_lowercase()),
                next_hop_hostname: None,
            }
        })
        .collect())
}

/// 解析 `easytier-cli -o json route` 输出
pub fn parse_route_json(json: &str) -> Result<Vec<PeerStatus>, StatusParseError> {
    let rows: Vec<RawRouteRow> = serde_json::from_str(json)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let next_hop_hostname = normalize_optional_token(&row.next_hop_hostname);
            let (connection, hops) = parse_route_kind(row.path_len, next_hop_hostname.as_deref());
            let latency_ms = if connection == ConnectionKind::Local {
                None
            } else {
                parse_route_latency(row.path_latency, row.next_hop_lat)
            };
            PeerStatus {
                hostname: row.hostname.trim().to_owned(),
                ipv4: parse_ipv4_field(&row.ipv4),
                connection,
                latency_ms,
                hops,
                tunnel_proto: None,
                next_hop_hostname,
            }
        })
        .collect())
}

/// 按 `hostname` 合并 `peer` 与 `route` 结果，用路由表补齐下一跳与缺省跳数/延迟
pub fn merge_peer_and_route(peers: &[PeerStatus], routes: &[PeerStatus]) -> Vec<PeerStatus> {
    let route_by_host: HashMap<&str, &PeerStatus> = routes
        .iter()
        .map(|route| (route.hostname.as_str(), route))
        .collect();
    let mut seen_hosts = HashSet::new();
    let mut merged = Vec::with_capacity(peers.len() + routes.len());

    for peer in peers {
        seen_hosts.insert(peer.hostname.as_str());
        let mut item = peer.clone();
        if let Some(route) = route_by_host.get(peer.hostname.as_str()) {
            if item.ipv4.is_none() {
                item.ipv4.clone_from(&route.ipv4);
            }
            if item.connection == ConnectionKind::Unknown {
                item.connection = route.connection;
            }
            if item.latency_ms.is_none() {
                item.latency_ms = route.latency_ms;
            }
            if item.hops.is_none() {
                item.hops = route.hops;
            }
            if item.next_hop_hostname.is_none() {
                item.next_hop_hostname.clone_from(&route.next_hop_hostname);
            }
        }
        merged.push(item);
    }

    for route in routes {
        if seen_hosts.insert(route.hostname.as_str()) {
            merged.push(route.clone());
        }
    }

    merged
}

/// 按主机名查找对应节点状态
pub fn find_peer_by_hostname<'a>(
    peers: &'a [PeerStatus],
    hostname: &str,
) -> Option<&'a PeerStatus> {
    peers.iter().find(|peer| peer.hostname == hostname)
}

/// 访客开启端口转发或建立门禁连接前，校验 `10.126.126.1` 在路由表中的真实归属：
/// 绝不允许本机分到该地址（防止端口转发打回自己），且远端房主节点必须唯一且主机名合法。
pub fn verify_guest_host_route(
    routes: &[PeerStatus],
    local_hostname: &str,
    expected_host_hostname: Option<&str>,
) -> Result<PeerStatus, HostRouteError> {
    let is_local = |r: &PeerStatus| {
        r.connection == ConnectionKind::Local
            || (!local_hostname.is_empty() && r.hostname == local_hostname)
    };

    if let Some(self_claim) = routes
        .iter()
        .find(|r| is_local(r) && r.ipv4.as_deref() == Some(HOST_VIRTUAL_IP))
    {
        let local_name = if self_claim.hostname.is_empty() {
            local_hostname.to_owned()
        } else {
            self_claim.hostname.clone()
        };
        return Err(HostRouteError::SelfClaimedHostIp {
            local_hostname: local_name,
        });
    }

    let host_candidates: Vec<&PeerStatus> = routes
        .iter()
        .filter(|r| !is_local(r) && r.ipv4.as_deref() == Some(HOST_VIRTUAL_IP))
        .collect();

    let host_peer = match host_candidates.as_slice() {
        [] => return Err(HostRouteError::HostNotFound),
        [host_peer] => {
            if !is_valid_lumi_hostname(&host_peer.hostname) {
                return Err(HostRouteError::UnexpectedHostNode {
                    hostname: host_peer.hostname.clone(),
                });
            }
            if let Some(expected) = expected_host_hostname
                && host_peer.hostname != expected
            {
                return Err(HostRouteError::UnexpectedHostNode {
                    hostname: host_peer.hostname.clone(),
                });
            }
            (*host_peer).clone()
        }
        many => {
            return Err(HostRouteError::AmbiguousHostIp {
                hostnames: many.iter().map(|p| p.hostname.clone()).collect(),
            });
        }
    };

    let local_has_ip = routes
        .iter()
        .any(|r| is_local(r) && r.ipv4.as_deref().is_some_and(|ip| !ip.trim().is_empty()));
    if !local_has_ip {
        return Err(HostRouteError::LocalIpPending);
    }

    Ok(host_peer)
}

fn is_valid_lumi_hostname(hostname: &str) -> bool {
    hostname.starts_with("lumi-")
        && hostname.len() > "lumi-".len()
        && !hostname
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
}

/// 调用 `easytier-cli -o json route` 获取并解析当前隧道路由表。
pub async fn query_cli_routes(
    cli_path: &Path,
    rpc_port: u16,
    timeout: Duration,
) -> Result<Vec<PeerStatus>, CliQueryError> {
    let json = run_cli_json(cli_path, rpc_port, CliSubcommand::Route, timeout).await?;
    Ok(parse_route_json(&json)?)
}

/// 调用 `easytier-cli -o json peer` 获取并解析当前隧道对端表。
pub async fn query_cli_peers(
    cli_path: &Path,
    rpc_port: u16,
    timeout: Duration,
) -> Result<Vec<PeerStatus>, CliQueryError> {
    let json = run_cli_json(cli_path, rpc_port, CliSubcommand::Peer, timeout).await?;
    Ok(parse_peer_json(&json)?)
}

async fn run_cli_json(
    cli_path: &Path,
    rpc_port: u16,
    subcommand: CliSubcommand,
    timeout: Duration,
) -> Result<String, CliQueryError> {
    let args = build_cli_args(rpc_port, subcommand)?;
    let mut command = hidden_command(cli_path);
    command
        .args(&args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().map_err(CliQueryError::Spawn)?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let wait_res = tokio::time::timeout(timeout, async {
        let out_fut = read_bounded_stream(stdout, MAX_CLI_OUTPUT_BYTES);
        let err_fut = read_bounded_stream(stderr, MAX_CLI_OUTPUT_BYTES);
        let (out_res, err_res, status_res) = tokio::join!(out_fut, err_fut, child.wait());
        (out_res, err_res, status_res)
    })
    .await;

    let (out_res, err_res, status_res) = match wait_res {
        Ok(tuple) => tuple,
        Err(_) => {
            if let Err(err) = child.start_kill() {
                tracing::debug!(%err, "easytier-cli 查询超时后终止进程失败或已退出");
            }
            return Err(CliQueryError::Timeout);
        }
    };

    let status = status_res.map_err(CliQueryError::Spawn)?;
    let stderr_bytes = err_res.unwrap_or_default();
    if !status.success() {
        let sanitized = sanitize_diagnostic_text(
            &String::from_utf8_lossy(&stderr_bytes),
            &SanitizeOptions::default(),
        );
        tracing::warn!(
            code = ?status.code(),
            stderr = %sanitized,
            "easytier-cli 状态查询失败"
        );
        return Err(CliQueryError::NonZeroExit {
            code: status.code(),
        });
    }

    let stdout_bytes = out_res?;
    String::from_utf8(stdout_bytes).map_err(|_| CliQueryError::OutputNotUtf8)
}

async fn read_bounded_stream<R: AsyncRead + Unpin>(
    stream: Option<R>,
    limit: usize,
) -> Result<Vec<u8>, CliQueryError> {
    let Some(mut reader) = stream else {
        return Ok(Vec::new());
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = reader
            .read(&mut chunk)
            .await
            .map_err(CliQueryError::Spawn)?;
        if n == 0 {
            return Ok(buf);
        }
        if buf.len().saturating_add(n) > limit {
            return Err(CliQueryError::OutputTooLarge { limit });
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn parse_peer_cost(cost: &str) -> (ConnectionKind, Option<u32>) {
    let trimmed = cost.trim();
    if trimmed.eq_ignore_ascii_case("local") {
        return (ConnectionKind::Local, Some(0));
    }
    if trimmed.eq_ignore_ascii_case("p2p") {
        return (ConnectionKind::Direct, Some(1));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "relay" {
        return (ConnectionKind::Relay, None);
    }
    if let Some(inner) = lower
        .strip_prefix("relay(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        return (ConnectionKind::Relay, inner.trim().parse::<u32>().ok());
    }
    (ConnectionKind::Unknown, None)
}

fn parse_route_kind(
    path_len: Option<u32>,
    next_hop_hostname: Option<&str>,
) -> (ConnectionKind, Option<u32>) {
    match path_len {
        Some(0) => (ConnectionKind::Local, Some(0)),
        Some(1) => (ConnectionKind::Direct, Some(1)),
        Some(hops) => (ConnectionKind::Relay, Some(hops)),
        None => match next_hop_hostname {
            Some(hop) if hop.eq_ignore_ascii_case("local") => (ConnectionKind::Local, Some(0)),
            Some(hop) if hop.eq_ignore_ascii_case("direct") => (ConnectionKind::Direct, Some(1)),
            Some(_) => (ConnectionKind::Relay, None),
            None => (ConnectionKind::Unknown, None),
        },
    }
}

fn parse_latency_str(raw: &str) -> Option<u32> {
    let token = normalize_optional_token(raw)?;
    let ms = token.parse::<f64>().ok()?;
    round_non_negative_ms(ms)
}

fn parse_route_latency(path_latency: Option<i64>, next_hop_lat: Option<f64>) -> Option<u32> {
    if let Some(ms) = path_latency
        && ms > 0
    {
        return u32::try_from(ms).ok();
    }
    if let Some(hop_ms) = next_hop_lat.and_then(round_non_negative_ms)
        && hop_ms > 0
    {
        return Some(hop_ms);
    }
    if path_latency == Some(0) {
        return Some(0);
    }
    None
}

fn round_non_negative_ms(value: f64) -> Option<u32> {
    if value.is_finite() && value >= 0.0 && value <= u32::MAX as f64 {
        Some(value.round() as u32)
    } else {
        None
    }
}

fn parse_ipv4_field(raw: &str) -> Option<String> {
    let token = normalize_optional_token(raw)?;
    let ip_only = token.split('/').next().unwrap_or(&token).trim();
    if ip_only.is_empty() {
        None
    } else {
        Some(ip_only.to_owned())
    }
}

fn normalize_optional_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "-" {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

#[derive(Debug, Deserialize)]
struct RawPeerRow {
    #[serde(default)]
    ipv4: String,
    #[serde(default)]
    hostname: String,
    #[serde(default)]
    cost: String,
    #[serde(default)]
    lat_ms: String,
    #[serde(default)]
    tunnel_proto: String,
}

#[derive(Debug, Deserialize)]
struct RawRouteRow {
    #[serde(default)]
    ipv4: String,
    #[serde(default)]
    hostname: String,
    #[serde(default)]
    next_hop_hostname: String,
    #[serde(default)]
    next_hop_lat: Option<f64>,
    #[serde(default)]
    path_len: Option<u32>,
    #[serde(default)]
    path_latency: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER_P2P_LOCAL: &str =
        include_str!("../../tests/corpus/easytier-cli-status/peer-p2p-local.json");
    const PEER_P2P_MOBILE: &str =
        include_str!("../../tests/corpus/easytier-cli-status/peer-p2p-mobile.json");
    const PEER_RELAY_LOCAL: &str =
        include_str!("../../tests/corpus/easytier-cli-status/peer-relay-local.json");
    const PEER_RELAY_MOBILE: &str =
        include_str!("../../tests/corpus/easytier-cli-status/peer-relay-mobile.json");
    const ROUTE_P2P_MOBILE: &str =
        include_str!("../../tests/corpus/easytier-cli-status/route-p2p-mobile.json");
    const ROUTE_RELAY_MOBILE: &str =
        include_str!("../../tests/corpus/easytier-cli-status/route-relay-mobile.json");

    #[test]
    fn parses_all_four_real_peer_corpus_samples() {
        let p2p_local = parse_peer_json(PEER_P2P_LOCAL).expect("peer-p2p-local 解析必须成功");
        assert_eq!(p2p_local.len(), 5);
        let self_node =
            find_peer_by_hostname(&p2p_local, "lumi-g-c5ba0754").expect("应包含本机节点");
        assert_eq!(self_node.connection, ConnectionKind::Local);
        assert_eq!(self_node.latency_ms, None);
        assert_eq!(self_node.tunnel_proto, None);
        assert_eq!(self_node.ipv4.as_deref(), Some("10.126.126.2"));

        let host_direct =
            find_peer_by_hostname(&p2p_local, "lumi-h-f71cc0f1").expect("应包含房主节点");
        assert_eq!(host_direct.connection, ConnectionKind::Direct);
        assert_eq!(host_direct.latency_ms, Some(0));
        assert_eq!(host_direct.tunnel_proto.as_deref(), Some("tcp"));
        assert_eq!(host_direct.hops, Some(1));

        let p2p_mobile = parse_peer_json(PEER_P2P_MOBILE).expect("peer-p2p-mobile 解析必须成功");
        let mobile_guest =
            find_peer_by_hostname(&p2p_mobile, "lumi-mobile-guest").expect("应包含移动访客");
        assert_eq!(mobile_guest.connection, ConnectionKind::Direct);
        assert_eq!(mobile_guest.latency_ms, Some(75));
        assert_eq!(mobile_guest.tunnel_proto.as_deref(), Some("udp"));

        let relay_local = parse_peer_json(PEER_RELAY_LOCAL).expect("peer-relay-local 解析必须成功");
        let host_relay_local =
            find_peer_by_hostname(&relay_local, "lumi-h-ad64d7f0").expect("应包含中转房主");
        assert_eq!(host_relay_local.connection, ConnectionKind::Relay);
        assert_eq!(host_relay_local.hops, Some(2));
        assert_eq!(host_relay_local.latency_ms, Some(1000));
        assert_eq!(host_relay_local.tunnel_proto, None);

        let relay_mobile =
            parse_peer_json(PEER_RELAY_MOBILE).expect("peer-relay-mobile 解析必须成功");
        let mobile_relay =
            find_peer_by_hostname(&relay_mobile, "lumi-mobile-guest").expect("应包含中转访客");
        assert_eq!(mobile_relay.connection, ConnectionKind::Relay);
        assert_eq!(mobile_relay.hops, Some(2));
        assert_eq!(mobile_relay.latency_ms, Some(87));
        assert_eq!(mobile_relay.ipv4.as_deref(), Some("10.126.126.2"));
    }

    #[test]
    fn parses_real_route_corpus_and_merges_peer_and_route() {
        let route_p2p = parse_route_json(ROUTE_P2P_MOBILE).expect("route-p2p-mobile 解析必须成功");
        let guest_direct =
            find_peer_by_hostname(&route_p2p, "lumi-mobile-guest").expect("应包含直连访客");
        assert_eq!(guest_direct.connection, ConnectionKind::Direct);
        assert_eq!(guest_direct.latency_ms, Some(76));
        assert_eq!(guest_direct.hops, Some(1));
        assert_eq!(guest_direct.next_hop_hostname.as_deref(), Some("DIRECT"));
        assert_eq!(guest_direct.ipv4.as_deref(), Some("10.126.126.2"));

        let peers_relay =
            parse_peer_json(PEER_RELAY_MOBILE).expect("peer-relay-mobile 解析必须成功");
        let routes_relay =
            parse_route_json(ROUTE_RELAY_MOBILE).expect("route-relay-mobile 解析必须成功");
        let merged = merge_peer_and_route(&peers_relay, &routes_relay);
        let guest_relay =
            find_peer_by_hostname(&merged, "lumi-mobile-guest").expect("合并结果应包含访客");
        assert_eq!(guest_relay.connection, ConnectionKind::Relay);
        assert_eq!(guest_relay.latency_ms, Some(87));
        assert_eq!(guest_relay.hops, Some(2));
        assert_eq!(
            guest_relay.next_hop_hostname.as_deref(),
            Some("PublicServer_RelayA")
        );
    }

    #[test]
    fn handles_edge_values_and_invalid_json_safely() {
        assert!(parse_peer_json("{ bad").is_err());
        assert!(parse_route_json("not json").is_err());

        let weird_peer = r#"[
            {
                "ipv4": "",
                "hostname": "odd-peer",
                "cost": "mystery",
                "lat_ms": "-12.5",
                "tunnel_proto": ""
            },
            {
                "ipv4": "10.126.126.9/24",
                "hostname": "relay-unknown-hops",
                "cost": "relay",
                "lat_ms": "NaN",
                "tunnel_proto": "TCP"
            }
        ]"#;
        let peers = parse_peer_json(weird_peer).expect("合法 JSON 边界字段不应报错");
        assert_eq!(peers[0].connection, ConnectionKind::Unknown);
        assert_eq!(peers[0].latency_ms, None);
        assert_eq!(peers[0].ipv4, None);
        assert_eq!(peers[0].tunnel_proto, None);

        assert_eq!(peers[1].connection, ConnectionKind::Relay);
        assert_eq!(peers[1].hops, None);
        assert_eq!(peers[1].latency_ms, None);
        assert_eq!(peers[1].ipv4.as_deref(), Some("10.126.126.9"));
        assert_eq!(peers[1].tunnel_proto.as_deref(), Some("tcp"));

        let route_fallback = r#"[{
            "ipv4": "",
            "hostname": "odd-peer",
            "next_hop_hostname": "PublicServer_RelayB",
            "next_hop_lat": 42.6,
            "path_len": 3,
            "path_latency": 0
        }, {
            "ipv4": "10.126.126.5/24",
            "hostname": "route-only",
            "next_hop_hostname": "DIRECT",
            "next_hop_lat": 11.2,
            "path_len": 1,
            "path_latency": 12
        }]"#;
        let routes = parse_route_json(route_fallback).expect("route 异常延迟回退不应失败");
        let merged = merge_peer_and_route(&peers, &routes);
        let odd = find_peer_by_hostname(&merged, "odd-peer").expect("应保留并补齐 odd-peer");
        assert_eq!(odd.connection, ConnectionKind::Relay);
        assert_eq!(odd.hops, Some(3));
        assert_eq!(odd.latency_ms, Some(43));
        assert_eq!(
            odd.next_hop_hostname.as_deref(),
            Some("PublicServer_RelayB")
        );

        let route_only =
            find_peer_by_hostname(&merged, "route-only").expect("应保留仅出现在路由的节点");
        assert_eq!(route_only.connection, ConnectionKind::Direct);
        assert_eq!(route_only.latency_ms, Some(12));
    }

    #[test]
    fn verifies_host_virtual_ip_route_and_rejects_self_claimed_ip() {
        // 真实访客视角样本（peer-p2p-local）：本机 lumi-g-c5ba0754 持 10.126.126.2，房主 lumi-h-f71cc0f1 持 10.126.126.1
        let real_guest_peers = parse_peer_json(PEER_P2P_LOCAL).unwrap();
        let ok_host = verify_guest_host_route(&real_guest_peers, "lumi-g-c5ba0754", None).unwrap();
        assert_eq!(ok_host.hostname, "lumi-h-f71cc0f1");
        assert_eq!(ok_host.ipv4.as_deref(), Some("10.126.126.1"));

        // 正常访客视角 route 表
        let valid_guest_routes = parse_route_json(
            r#"[
                {"ipv4":"10.126.126.2/24","hostname":"lumi-mobile-guest","next_hop_hostname":"Local","path_len":0,"path_latency":0},
                {"ipv4":"","hostname":"PublicServer_RelayA","next_hop_hostname":"DIRECT","path_len":1,"path_latency":53},
                {"ipv4":"10.126.126.1/24","hostname":"lumi-pc-host","next_hop_hostname":"DIRECT","path_len":1,"path_latency":76}
            ]"#,
        )
        .unwrap();
        let route_host =
            verify_guest_host_route(&valid_guest_routes, "lumi-mobile-guest", None).unwrap();
        assert_eq!(route_host.hostname, "lumi-pc-host");
        assert_eq!(
            verify_guest_host_route(
                &valid_guest_routes,
                "lumi-mobile-guest",
                Some("lumi-pc-host")
            )
            .unwrap()
            .hostname,
            "lumi-pc-host"
        );
        assert_eq!(
            verify_guest_host_route(
                &valid_guest_routes,
                "lumi-mobile-guest",
                Some("lumi-h-other")
            )
            .unwrap_err(),
            HostRouteError::UnexpectedHostNode {
                hostname: "lumi-pc-host".to_owned(),
            }
        );

        // 真实样本 route-p2p-mobile 为房主视角（Local 节点持有 10.126.126.1），访客若看到本机 Local 占了 10.126.126.1 必须立即拦截
        let host_perspective_routes = parse_route_json(ROUTE_P2P_MOBILE).unwrap();
        assert_eq!(
            verify_guest_host_route(&host_perspective_routes, "lumi-pc-host", None).unwrap_err(),
            HostRouteError::SelfClaimedHostIp {
                local_hostname: "lumi-pc-host".to_owned(),
            }
        );

        // 访客先接入中继节点时，自己以 -d 分到 10.126.126.1
        let guest_stole_json = r#"[
            {
                "ipv4": "10.126.126.1/24",
                "hostname": "lumi-g-abcd1234",
                "next_hop_hostname": "Local",
                "path_len": 0,
                "path_latency": 0
            },
            {
                "ipv4": "",
                "hostname": "PublicServer_RelayA",
                "next_hop_hostname": "DIRECT",
                "path_len": 1,
                "path_latency": 40
            },
            {
                "ipv4": "10.126.126.2/24",
                "hostname": "lumi-h-host0001",
                "next_hop_hostname": "PublicServer_RelayA",
                "path_len": 2,
                "path_latency": 80
            }
        ]"#;
        let guest_stole_routes = parse_route_json(guest_stole_json).unwrap();
        assert_eq!(
            verify_guest_host_route(&guest_stole_routes, "lumi-g-abcd1234", None).unwrap_err(),
            HostRouteError::SelfClaimedHostIp {
                local_hostname: "lumi-g-abcd1234".to_owned(),
            }
        );

        // 未发现任何 10.126.126.1 节点
        let no_host_routes = parse_route_json(
            r#"[{"ipv4":"10.126.126.2/24","hostname":"lumi-g-1","next_hop_hostname":"Local","path_len":0}]"#,
        )
        .unwrap();
        assert_eq!(
            verify_guest_host_route(&no_host_routes, "lumi-g-1", None).unwrap_err(),
            HostRouteError::HostNotFound
        );

        // 多个远端节点持有 10.126.126.1（冲突）
        let duplicate_host_routes = parse_route_json(
            r#"[
                {"ipv4":"10.126.126.2/24","hostname":"lumi-g-1","next_hop_hostname":"Local","path_len":0},
                {"ipv4":"10.126.126.1/24","hostname":"lumi-h-a","next_hop_hostname":"DIRECT","path_len":1},
                {"ipv4":"10.126.126.1/24","hostname":"lumi-h-b","next_hop_hostname":"DIRECT","path_len":1}
            ]"#,
        )
        .unwrap();
        assert_eq!(
            verify_guest_host_route(&duplicate_host_routes, "lumi-g-1", None).unwrap_err(),
            HostRouteError::AmbiguousHostIp {
                hostnames: vec!["lumi-h-a".to_owned(), "lumi-h-b".to_owned()],
            }
        );

        // 非 lumi- 开头节点名
        let rogue_routes = parse_route_json(
            r#"[
                {"ipv4":"10.126.126.2/24","hostname":"lumi-g-1","next_hop_hostname":"Local","path_len":0},
                {"ipv4":"10.126.126.1/24","hostname":"other-client","next_hop_hostname":"DIRECT","path_len":1}
            ]"#,
        )
        .unwrap();
        assert_eq!(
            verify_guest_host_route(&rogue_routes, "lumi-g-1", None).unwrap_err(),
            HostRouteError::UnexpectedHostNode {
                hostname: "other-client".to_owned(),
            }
        );

        // 真实复现：路由表已发现房主 10.126.126.1，但本机 Local 行 ipv4 尚为空（等待 DHCP 分配）
        let pending_local_ip_routes = parse_route_json(
            r#"[
                {"ipv4":"","hostname":"lumi-g-repro","next_hop_hostname":"Local","path_len":0,"path_latency":0},
                {"ipv4":"10.126.126.1/24","hostname":"lumi-h-repro","next_hop_hostname":"PublicServer_RelayA","path_len":2,"path_latency":45},
                {"ipv4":"","hostname":"PublicServer_RelayA","next_hop_hostname":"DIRECT","path_len":1,"path_latency":22}
            ]"#,
        )
        .unwrap();
        assert_eq!(
            verify_guest_host_route(&pending_local_ip_routes, "lumi-g-repro", None).unwrap_err(),
            HostRouteError::LocalIpPending
        );

        // 本机分配到 10.126.126.2 后立即通过校验
        let ready_after_dhcp_routes = parse_route_json(
            r#"[
                {"ipv4":"10.126.126.2/24","hostname":"lumi-g-repro","next_hop_hostname":"Local","path_len":0,"path_latency":0},
                {"ipv4":"10.126.126.1/24","hostname":"lumi-h-repro","next_hop_hostname":"PublicServer_RelayA","path_len":2,"path_latency":45}
            ]"#,
        )
        .unwrap();
        let resolved_host =
            verify_guest_host_route(&ready_after_dhcp_routes, "lumi-g-repro", None).unwrap();
        assert_eq!(resolved_host.hostname, "lumi-h-repro");

        // 路由表仅含远端房主、完全缺失本机 Local 行时同样返回 LocalIpPending
        let missing_local_row_routes = parse_route_json(
            r#"[
                {"ipv4":"10.126.126.1/24","hostname":"lumi-h-repro","next_hop_hostname":"DIRECT","path_len":1,"path_latency":20}
            ]"#,
        )
        .unwrap();
        assert_eq!(
            verify_guest_host_route(&missing_local_row_routes, "lumi-g-repro", None).unwrap_err(),
            HostRouteError::LocalIpPending
        );
    }

    #[tokio::test]
    async fn query_cli_routes_validates_rpc_port_before_spawning() {
        let err = query_cli_routes(Path::new("easytier-cli"), 0, DEFAULT_CLI_QUERY_TIMEOUT)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            CliQueryError::Args(EasyTierArgsError::ZeroRpcPort)
        ));
    }
}
