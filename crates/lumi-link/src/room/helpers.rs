//! 状态机底层纯辅助与错误/玩家状态映射函数（保持 `machine.rs` 专注于状态迁移本身）。

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use lumi_foundation::redact::{SanitizeOptions, sanitize_diagnostic_text};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::machine::HostRuntime;
use super::types::{
    ComponentCheckError, ComponentChecker, GateBackend, GuestGateConnectRequest, GuestGateHandle,
    HostGateHandle, HostGateStartError, HostGateStartRequest, HostOpenParams, LanOffer, LanProber,
    LinkError, LinkErrorCode, LinkPhase, LinkPlayer, LinkSnapshot, LocalPackScanner,
    RoomTimingConfig, TunnelBackend, TunnelHandle, TunnelStartRequest,
};
use crate::code::{GATE_PORT_BASE, GATE_PORT_COUNT, RoomCode, RoomSecrets};
use crate::easytier::args::TunnelMode;
use crate::easytier::status::{
    ConnectionKind, HostRouteError, PeerStatus, find_peer_by_hostname, verify_guest_host_route,
};
use crate::gate::frame::{GatePlayerInfo, GateRejectCode};
use crate::gate::guest::{GuestGateError, WelcomeState};
use crate::manifest::{InstanceMatch, PackManifest, select_best_instance};

const MAX_DIAGNOSTIC_LINES: usize = 40;

pub(super) type DiagnosticLog = Arc<Mutex<Vec<String>>>;

pub(super) fn reset_diagnostics(diag: &DiagnosticLog, header: String) {
    let sanitized = sanitize_diagnostic_text(&header, &SanitizeOptions::default());
    let mut guard = diag.lock().unwrap_or_else(PoisonError::into_inner);
    guard.clear();
    guard.push(sanitized);
}

pub(super) fn push_diagnostic(diag: &DiagnosticLog, line: impl AsRef<str>) {
    let sanitized = sanitize_diagnostic_text(line.as_ref(), &SanitizeOptions::default());
    if sanitized.trim().is_empty() {
        return;
    }
    let mut guard = diag.lock().unwrap_or_else(PoisonError::into_inner);
    while guard.len() >= MAX_DIAGNOSTIC_LINES {
        guard.remove(0);
    }
    guard.push(sanitized);
}

pub(super) fn capture_tunnel_logs(
    diag: &DiagnosticLog,
    tunnel: &dyn TunnelHandle,
    max_tail: usize,
) {
    let logs = tunnel.recent_logs();
    if logs.is_empty() || max_tail == 0 {
        return;
    }
    let start = logs.len().saturating_sub(max_tail);
    for line in &logs[start..] {
        push_diagnostic(diag, format!("[easytier] {line}"));
    }
}

pub(super) async fn stop_failed_tunnel_with_logs(
    tunnel: Box<dyn TunnelHandle>,
    diag: &DiagnosticLog,
) {
    capture_tunnel_logs(diag, tunnel.as_ref(), 20);
    stop_tunnel_logged(tunnel).await;
}

pub(super) fn describe_guest_gate_error(err: &GuestGateError) -> String {
    match err {
        GuestGateError::HostRoute(route_err) => format!("route:{route_err}"),
        GuestGateError::Cancelled => "cancelled".to_owned(),
        GuestGateError::HostUnreachable(detail) => format!("host_unreachable:{detail}"),
        GuestGateError::ProtocolMismatch(detail) => format!("protocol_mismatch:{detail}"),
        GuestGateError::AuthSessionInvalid => "auth_session_invalid".to_owned(),
        GuestGateError::MojangUnavailable(detail) => format!("mojang_unavailable:{detail}"),
        GuestGateError::Rejected { code, .. } => format!("rejected:{code:?}"),
        GuestGateError::Kicked(_) => "kicked".to_owned(),
        GuestGateError::RoomClosed => "room_closed".to_owned(),
        GuestGateError::LocalProxyBind(detail) => format!("local_proxy_bind:{detail}"),
        GuestGateError::Protocol(detail) => format!("protocol:{detail}"),
    }
}

fn is_retryable_guest_gate_error(err: &GuestGateError) -> bool {
    matches!(
        err,
        GuestGateError::HostUnreachable(_)
            | GuestGateError::HostRoute(
                HostRouteError::LocalIpPending | HostRouteError::HostNotFound
            )
    )
}

pub(super) async fn connect_guest_gate_with_retry(
    gate: &dyn GateBackend,
    req: GuestGateConnectRequest,
    timing: &RoomTimingConfig,
    diag: &DiagnosticLog,
    cancel: &CancellationToken,
) -> Result<Box<dyn GuestGateHandle>, GuestGateError> {
    let max_attempts = 1_u32.saturating_add(timing.guest_gate_connect_retries);
    for attempt in 1..=max_attempts {
        if cancel.is_cancelled() {
            return Err(GuestGateError::Cancelled);
        }
        match gate.connect_guest(req.clone()).await {
            Ok(handle) => {
                tracing::info!(attempt, "访客门禁连接与正版认证成功");
                push_diagnostic(
                    diag,
                    format!("gate_connect: connected on attempt {attempt}"),
                );
                return Ok(handle);
            }
            Err(GuestGateError::Cancelled) => return Err(GuestGateError::Cancelled),
            Err(err) if is_retryable_guest_gate_error(&err) && attempt < max_attempts => {
                let desc = describe_guest_gate_error(&err);
                let delay_ms = timing.guest_gate_retry_delay.as_millis();
                tracing::warn!(
                    attempt,
                    max_attempts,
                    delay_ms,
                    error = %err,
                    "访客门禁初次连接暂未成功，准备退避重试"
                );
                push_diagnostic(
                    diag,
                    format!(
                        "gate_connect: attempt {attempt}/{max_attempts} failed ({desc}), retrying in {delay_ms}ms"
                    ),
                );
                if race_cancel(cancel, tokio::time::sleep(timing.guest_gate_retry_delay))
                    .await
                    .is_none()
                {
                    return Err(GuestGateError::Cancelled);
                }
            }
            Err(err) => {
                let desc = describe_guest_gate_error(&err);
                tracing::warn!(attempt, max_attempts, error = %err, "访客门禁连接最终失败");
                push_diagnostic(
                    diag,
                    format!("gate_connect: failed after {attempt} attempt(s): {desc}"),
                );
                return Err(err);
            }
        }
    }
    Err(GuestGateError::HostUnreachable(
        "连接房主门禁多次重试后仍未成功".to_owned(),
    ))
}

pub(super) enum HostOpenPrep {
    Ready {
        lan_offer: Option<LanOffer>,
        manifest: PackManifest,
    },
    Cancelled,
    Failed(LinkError),
}

pub(super) async fn prepare_host_open_context(
    prober: &dyn LanProber,
    scanner: &dyn LocalPackScanner,
    params: &HostOpenParams,
    cached_offer: Option<&LanOffer>,
    lan_probe_timeout: Duration,
    cancel: &CancellationToken,
) -> HostOpenPrep {
    let (candidate_lan, lan_manual) = match params.lan_port {
        Some(port) => (Some(port), params.lan_manual),
        None => match cached_offer {
            Some(offer) => (Some(offer.port), offer.manual),
            None => (None, false),
        },
    };
    let verified_lan = match candidate_lan {
        Some(port) => {
            let Some(probe_res) = race_cancel(cancel, prober.probe(port, lan_probe_timeout)).await
            else {
                return HostOpenPrep::Cancelled;
            };
            match probe_res {
                Ok(status) => Some((port, status.protocol_version, lan_manual)),
                Err(_) if params.lan_port.is_some() && params.lan_manual => {
                    return HostOpenPrep::Failed(LinkError::new(LinkErrorCode::LanNotOpen));
                }
                Err(_) => None,
            }
        }
        None => None,
    };

    let initial_proto = verified_lan.map(|(_, proto, _)| proto);
    let Some(manifest_res) = race_cancel(
        cancel,
        scanner.build_host_manifest(&params.instance_dir, &params.instance_config, initial_proto),
    )
    .await
    else {
        return HostOpenPrep::Cancelled;
    };
    let manifest = match manifest_res {
        Ok(manifest) => manifest,
        Err(err) => {
            return HostOpenPrep::Failed(LinkError::with_message(
                LinkErrorCode::TunnelFailed,
                format!("生成房主模组清单失败：{err}"),
            ));
        }
    };
    let lan_offer = verified_lan.map(|(port, proto, manual)| LanOffer {
        instance_id: params.instance_id.clone(),
        port,
        protocol_version: Some(proto),
        manual,
    });
    HostOpenPrep::Ready {
        lan_offer,
        manifest,
    }
}

pub(super) fn apply_guest_welcome_fields(
    snapshot: &mut LinkSnapshot,
    welcome: &WelcomeState,
    peers: &[PeerStatus],
    local_uuid: Uuid,
    control_alive: bool,
) -> bool {
    let mut changed = false;
    let next_phase = if !control_alive {
        LinkPhase::ConnectingGate
    } else if welcome.host_away {
        LinkPhase::HostAway
    } else {
        LinkPhase::Ready
    };
    if snapshot.phase != next_phase {
        snapshot.phase = next_phase;
        changed = true;
    }
    if snapshot.manifest.as_ref() != Some(&welcome.manifest) {
        snapshot.manifest = Some(welcome.manifest.clone());
        changed = true;
    }
    let next_players = merge_players(&welcome.players, peers, Some(local_uuid));
    if snapshot.players != next_players {
        snapshot.players = next_players;
        changed = true;
    }
    changed
}

pub(super) async fn match_guest_instance(
    scanner: &dyn LocalPackScanner,
    manifest: &PackManifest,
    cancel: &CancellationToken,
) -> Option<Option<InstanceMatch>> {
    let host_loader_kind = manifest.loader.as_ref().map(|l| l.kind);
    let local_manifests = race_cancel(
        cancel,
        scanner.scan_local_manifests(&manifest.game_version, host_loader_kind),
    )
    .await?;
    let candidates: Vec<(String, PackManifest)> = local_manifests
        .into_iter()
        .map(|item| (item.instance_id, item.manifest))
        .collect();
    Some(select_best_instance(manifest, &candidates))
}

pub(super) enum RouteWaitOutcome {
    Ready,
    Failed(LinkError),
    Cancelled,
}

pub(super) async fn bind_host_gate_with_retry(
    gate: &dyn GateBackend,
    max_gate_port_retries: u16,
    host_name: &str,
    manifest: PackManifest,
    lan_port: Option<u16>,
    max_players: u32,
) -> Result<(RoomCode, RoomSecrets, Box<dyn HostGateHandle>), LinkError> {
    let start_offset = random_port_offset()?;
    let retries = max_gate_port_retries.max(1);
    for attempt in 0..retries {
        let gate_port = GATE_PORT_BASE + ((start_offset + attempt) % GATE_PORT_COUNT);
        let room_code = RoomCode::generate(gate_port).map_err(|err| {
            LinkError::with_message(
                LinkErrorCode::TunnelFailed,
                format!("生成房间码失败：{err}"),
            )
        })?;
        let secrets = room_code.derive_secrets();
        let req = HostGateStartRequest {
            gate_port,
            room_binding: secrets.gate_binding.clone(),
            host_name: host_name.to_owned(),
            manifest: manifest.clone(),
            lan_port,
            max_players,
        };
        match gate.start_host(req).await {
            Ok(handle) => return Ok((room_code, secrets, handle)),
            Err(HostGateStartError::BindInUse(_)) => continue,
            Err(HostGateStartError::Other(msg)) => {
                return Err(LinkError::with_message(
                    LinkErrorCode::TunnelFailed,
                    format!("启动房间门禁失败：{msg}"),
                ));
            }
        }
    }
    Err(LinkError::with_message(
        LinkErrorCode::TunnelFailed,
        "找不到可用的本地门禁端口，请关闭冲突程序后重试",
    ))
}

pub(super) async fn wait_for_guest_host_route(
    tunnel: &mut dyn TunnelHandle,
    mode: TunnelMode,
    timing: &RoomTimingConfig,
    diag: &DiagnosticLog,
    cancel: &CancellationToken,
) -> RouteWaitOutcome {
    let start = tokio::time::Instant::now();
    let mut polls: u32 = 0;
    let mut last_reason: String;
    let mut self_claimed_since: Option<tokio::time::Instant> = None;

    loop {
        if matches!(tunnel.poll_alive(), Ok(false)) {
            tracing::warn!(polls, "EasyTier 隧道进程在等待房主路由期间已退出");
            push_diagnostic(
                diag,
                format!("route_wait: tunnel exited prematurely after {polls} poll(s)"),
            );
            return RouteWaitOutcome::Failed(LinkError::new(LinkErrorCode::TunnelFailed));
        }

        polls = polls.saturating_add(1);
        let Some(routes_res) = race_cancel(cancel, tunnel.query_routes()).await else {
            return RouteWaitOutcome::Cancelled;
        };
        let now = tokio::time::Instant::now();

        match routes_res {
            Ok(routes) => match verify_guest_host_route(&routes, tunnel.hostname(), None) {
                Ok(host_peer) => {
                    let elapsed_ms = now.saturating_duration_since(start).as_millis();
                    tracing::info!(
                        elapsed_ms,
                        polls,
                        host = %host_peer.hostname,
                        connection = ?host_peer.connection,
                        hops = ?host_peer.hops,
                        latency_ms = ?host_peer.latency_ms,
                        "访客联机路由及本机虚拟地址已就绪"
                    );
                    push_diagnostic(
                        diag,
                        format!(
                            "route_wait: ready in {elapsed_ms}ms (polls={polls}, conn={:?}, hops={:?}, lat={:?}ms)",
                            host_peer.connection, host_peer.hops, host_peer.latency_ms
                        ),
                    );
                    return RouteWaitOutcome::Ready;
                }
                Err(HostRouteError::SelfClaimedHostIp { .. }) => {
                    let claimed_at = *self_claimed_since.get_or_insert(now);
                    let held_ms = now.saturating_duration_since(claimed_at).as_millis();
                    last_reason = format!("self_claimed_host_ip({held_ms}ms)");
                    if now.saturating_duration_since(claimed_at) >= timing.self_claimed_grace {
                        tracing::warn!(held_ms, polls, "访客节点持续占用房主虚拟 IP，终止入房");
                        push_diagnostic(
                            diag,
                            format!("route_wait: failed (self_claimed_host_ip held {held_ms}ms)"),
                        );
                        return RouteWaitOutcome::Failed(LinkError::new(
                            LinkErrorCode::HostUnreachable,
                        ));
                    }
                }
                Err(HostRouteError::AmbiguousHostIp { hostnames }) => {
                    tracing::warn!(
                        count = hostnames.len(),
                        polls,
                        "发现多个远端节点持有 10.126.126.1，拒绝端口转发"
                    );
                    push_diagnostic(
                        diag,
                        format!(
                            "route_wait: failed (ambiguous_host_ip count={})",
                            hostnames.len()
                        ),
                    );
                    return RouteWaitOutcome::Failed(LinkError::new(
                        LinkErrorCode::HostUnreachable,
                    ));
                }
                Err(HostRouteError::LocalIpPending) => {
                    self_claimed_since = None;
                    last_reason = "local_ip_pending".to_owned();
                }
                Err(HostRouteError::HostNotFound) => {
                    self_claimed_since = None;
                    last_reason = "host_not_found".to_owned();
                }
                Err(HostRouteError::UnexpectedHostNode { hostname }) => {
                    self_claimed_since = None;
                    last_reason = format!("unexpected_host_node({hostname})");
                }
            },
            Err(query_err) => {
                last_reason = format!("query_routes_err:{query_err}");
            }
        }

        if tokio::time::Instant::now().saturating_duration_since(start) >= timing.route_wait_timeout
        {
            let elapsed_ms = tokio::time::Instant::now()
                .saturating_duration_since(start)
                .as_millis();
            tracing::warn!(
                elapsed_ms,
                polls,
                %last_reason,
                ?mode,
                "访客等待房主联机路由超时"
            );
            push_diagnostic(
                diag,
                format!(
                    "route_wait: timeout after {elapsed_ms}ms (polls={polls}, last={last_reason})"
                ),
            );
            let code = if mode == TunnelMode::DirectOnly {
                LinkErrorCode::DirectFailed
            } else {
                LinkErrorCode::HostUnreachable
            };
            return RouteWaitOutcome::Failed(LinkError::new(code));
        }
        if race_cancel(cancel, tokio::time::sleep(timing.route_poll_interval))
            .await
            .is_none()
        {
            return RouteWaitOutcome::Cancelled;
        }
    }
}

pub(super) async fn race_cancel<T>(
    cancel: &CancellationToken,
    fut: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => None,
        out = fut => Some(out),
    }
}

pub(super) async fn restart_tunnel_once(
    tunnel: &mut Option<Box<dyn TunnelHandle>>,
    restarts: &mut u32,
    max_restarts: u32,
    req: TunnelStartRequest,
    backend: &dyn TunnelBackend,
    components: &dyn ComponentChecker,
) -> Result<bool, LinkError> {
    if let Some(old) = tunnel.take() {
        stop_tunnel_logged(old).await;
    }
    if *restarts >= max_restarts {
        return Err(LinkError::new(LinkErrorCode::TunnelFailed));
    }
    *restarts += 1;
    // 重启前和开房时一样复核组件：文件被换掉或损坏就不再启动，按组件出错收场。
    components.verify().await.map_err(map_component_error)?;
    match backend.start_tunnel(req).await {
        Ok(next) => {
            *tunnel = Some(next);
            Ok(true)
        }
        Err(err) => Err(LinkError::with_message(
            LinkErrorCode::TunnelFailed,
            format!("联机网络已中断，自动重启失败：{err}"),
        )),
    }
}

pub(super) fn mark_host_away_fields(
    host: &mut HostRuntime,
    snapshot: &mut LinkSnapshot,
    now: Instant,
    away_timeout: Duration,
) {
    if let Some(ref gate) = host.gate {
        gate.set_lan_port(None);
    }
    host.lan_port = None;
    host.consecutive_probe_failures = 0;
    host.away_since = Some(now);
    snapshot.lan_offer = None;
    snapshot.phase = LinkPhase::HostAway;
    snapshot.host_away_remaining_secs = Some(away_timeout.as_secs() as u32);
}

pub(super) async fn stop_tunnel_logged(tunnel: Box<dyn TunnelHandle>) {
    if let Err(err) = tunnel.stop().await {
        tracing::warn!(%err, "停止 EasyTier 隧道进程失败");
    }
}

pub(super) fn random_port_offset() -> Result<u16, LinkError> {
    let mut bytes = [0u8; 2];
    getrandom::fill(&mut bytes).map_err(|err| {
        LinkError::with_message(
            LinkErrorCode::TunnelFailed,
            format!("生成随机端口失败：{err}"),
        )
    })?;
    Ok(u16::from_le_bytes(bytes) % GATE_PORT_COUNT)
}

pub(super) fn random_tunnel_identity() -> Result<(String, String), LinkError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|err| {
        LinkError::with_message(
            LinkErrorCode::TunnelFailed,
            format!("生成随机节点身份失败：{err}"),
        )
    })?;
    let id = Uuid::from_bytes(bytes);
    let short = id.simple().to_string();
    Ok((id.to_string(), format!("lumi-{}", &short[..8])))
}

pub(super) fn map_component_error(err: ComponentCheckError) -> LinkError {
    match err {
        ComponentCheckError::Missing => LinkError::new(LinkErrorCode::ComponentMissing),
        ComponentCheckError::Corrupt(detail) => LinkError::with_message(
            LinkErrorCode::ComponentCorrupt,
            format!("联机组件文件校验未通过（{detail}），请重新下载组件后重试。"),
        ),
    }
}

pub(super) fn map_guest_gate_error(err: &GuestGateError) -> LinkError {
    match err {
        GuestGateError::HostRoute(_)
        | GuestGateError::Cancelled
        | GuestGateError::HostUnreachable(_)
        | GuestGateError::LocalProxyBind(_)
        | GuestGateError::Protocol(_)
        | GuestGateError::RoomClosed => LinkError::new(LinkErrorCode::HostUnreachable),
        GuestGateError::ProtocolMismatch(msg) => {
            LinkError::with_message(LinkErrorCode::ProtocolMismatch, msg.clone())
        }
        GuestGateError::AuthSessionInvalid => LinkError::new(LinkErrorCode::NotGenuine),
        GuestGateError::MojangUnavailable(_) => LinkError::new(LinkErrorCode::MojangUnavailable),
        GuestGateError::Kicked(_) => LinkError::new(LinkErrorCode::Kicked),
        GuestGateError::Rejected { code, .. } => match code {
            GateRejectCode::ProtocolMismatch => LinkError::new(LinkErrorCode::ProtocolMismatch),
            GateRejectCode::NotGenuine => LinkError::new(LinkErrorCode::NotGenuine),
            GateRejectCode::MojangUnavailable => LinkError::new(LinkErrorCode::MojangUnavailable),
            GateRejectCode::GateRejected | GateRejectCode::PassInvalid => {
                LinkError::new(LinkErrorCode::GateRejected)
            }
            GateRejectCode::RoomFull => LinkError::new(LinkErrorCode::RoomFull),
            GateRejectCode::Kicked => LinkError::new(LinkErrorCode::Kicked),
            GateRejectCode::HostAway => LinkError::new(LinkErrorCode::HostAway),
        },
    }
}

pub(super) fn merge_players(
    gate_players: &[GatePlayerInfo],
    peers: &[PeerStatus],
    local_uuid: Option<Uuid>,
) -> Vec<LinkPlayer> {
    gate_players
        .iter()
        .map(|gp| {
            let (connection, latency_ms) = if local_uuid == Some(gp.uuid) {
                (ConnectionKind::Local, None)
            } else if let Some(peer) = find_peer_by_hostname(peers, &gp.et_hostname) {
                (peer.connection, peer.latency_ms)
            } else {
                (ConnectionKind::Unknown, None)
            };
            LinkPlayer {
                name: gp.name.clone(),
                uuid: gp.uuid.to_string(),
                connection,
                latency_ms,
                online: gp.online,
            }
        })
        .collect()
}
