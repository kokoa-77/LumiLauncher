//! 状态机底层纯辅助与错误/玩家状态映射函数（保持 `machine.rs` 专注于状态迁移本身）。

use std::future::Future;
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::machine::HostRuntime;
use super::types::{
    ComponentCheckError, ComponentChecker, GateBackend, HostGateHandle, HostGateStartError,
    HostGateStartRequest, LinkError, LinkErrorCode, LinkPhase, LinkPlayer, LinkSnapshot,
    RoomTimingConfig, TunnelBackend, TunnelHandle, TunnelStartRequest,
};
use crate::code::{GATE_PORT_BASE, GATE_PORT_COUNT, RoomCode, RoomSecrets};
use crate::easytier::args::TunnelMode;
use crate::easytier::status::{
    ConnectionKind, HostRouteError, PeerStatus, find_peer_by_hostname, verify_guest_host_route,
};
use crate::gate::frame::{GatePlayerInfo, GateRejectCode};
use crate::gate::guest::GuestGateError;
use crate::manifest::PackManifest;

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
    tunnel: &dyn TunnelHandle,
    mode: TunnelMode,
    timing: &RoomTimingConfig,
    cancel: &CancellationToken,
) -> RouteWaitOutcome {
    let start = tokio::time::Instant::now();
    loop {
        let Some(routes_res) = race_cancel(cancel, tunnel.query_routes()).await else {
            return RouteWaitOutcome::Cancelled;
        };
        if let Ok(routes) = routes_res {
            match verify_guest_host_route(&routes, tunnel.hostname(), None) {
                Ok(_) => return RouteWaitOutcome::Ready,
                Err(
                    HostRouteError::SelfClaimedHostIp { .. }
                    | HostRouteError::AmbiguousHostIp { .. },
                ) => {
                    return RouteWaitOutcome::Failed(LinkError::new(
                        LinkErrorCode::HostUnreachable,
                    ));
                }
                Err(HostRouteError::HostNotFound | HostRouteError::UnexpectedHostNode { .. }) => {}
            }
        }
        if tokio::time::Instant::now().saturating_duration_since(start) >= timing.route_wait_timeout
        {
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
