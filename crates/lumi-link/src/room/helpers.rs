//! 状态机底层纯辅助与错误/玩家状态映射函数（保持 `machine.rs` 专注于状态迁移本身）。

use std::time::{Duration, Instant};

use uuid::Uuid;

use super::machine::HostRuntime;
use super::types::{
    ComponentCheckError, LinkError, LinkErrorCode, LinkPhase, LinkPlayer, LinkSnapshot,
    TunnelBackend, TunnelHandle, TunnelStartRequest,
};
use crate::code::GATE_PORT_COUNT;
use crate::easytier::status::{ConnectionKind, PeerStatus, find_peer_by_hostname};
use crate::gate::frame::{GatePlayerInfo, GateRejectCode};
use crate::gate::guest::GuestGateError;

pub(super) async fn restart_tunnel_once(
    tunnel: &mut Option<Box<dyn TunnelHandle>>,
    restarts: &mut u32,
    max_restarts: u32,
    req: TunnelStartRequest,
    backend: &dyn TunnelBackend,
) -> Result<bool, LinkError> {
    if let Some(old) = tunnel.take() {
        stop_tunnel_logged(old).await;
    }
    if *restarts >= max_restarts {
        return Err(LinkError::new(LinkErrorCode::TunnelFailed));
    }
    *restarts += 1;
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
