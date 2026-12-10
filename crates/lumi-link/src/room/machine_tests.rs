use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use lumi_foundation::config::LinkSettings;
use lumi_instance::LoaderKind;
use uuid::Uuid;

use super::test_harness::{
    FakeComponentChecker, FakeGuestGateState, FakePackScanner, FakeTunnelState, Harness,
    build_default_machine, build_machine, guest_params, host_params, host_route_peer,
    local_guest_route_peer, lock, sample_manifest, sample_welcome,
};
use super::types::{
    ComponentCheckError, ComponentChecker, GameLifecycleEvent, LinkEndReason, LinkErrorCode,
    LinkPhase, LinkRole, LocalInstanceManifest,
};
use crate::code::{GATE_PORT_BASE, RoomCode};
use crate::easytier::status::{ConnectionKind, PeerStatus};
use crate::gate::frame::{GatePlayerInfo, GateRejectCode};
use crate::gate::guest::{GuestGateError, GuestTerminationReason};

#[tokio::test]
async fn host_full_lifecycle_detects_lan_polls_players_kicks_and_closes() {
    let (mut machine, h) = build_machine(
        Arc::new(FakeComponentChecker::ok()),
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    let snap = machine.open_host(host_params()).await.expect("开房成功");
    assert_eq!(snap.role, LinkRole::Host);
    assert_eq!(snap.phase, LinkPhase::WaitingLan);
    assert!(snap.room_code.is_some());

    // 收到聊天行不应误判为开放局域网
    assert!(
        !machine
            .on_game_log("inst-host", "[CHAT] Started on port 25566")
            .await
    );
    assert_eq!(machine.snapshot().phase, LinkPhase::WaitingLan);

    // 收到真实局域网开放日志 -> 探活拿到协议号并就绪
    assert!(
        machine
            .on_game_log(
                "inst-host",
                "[net.minecraft.server.integrated.IntegratedServer]: Started serving on 54321"
            )
            .await
    );
    let ready = machine.snapshot();
    assert_eq!(ready.phase, LinkPhase::Ready);
    let offer = ready.lan_offer.expect("应记录局域网信息");
    assert_eq!(offer.port, 54321);
    assert_eq!(offer.protocol_version, Some(765));

    // 状态轮询融合玩家延迟与连接类型
    let guest_uuid = Uuid::from_u128(0xAAAA_BBBB_CCCC_DDDD_EEEE_FFFF_0000_1111);
    let gate_state = lock(&h.gate.last_host).clone().expect("存在房主门禁");
    lock(&gate_state.players).push(GatePlayerInfo {
        uuid: guest_uuid,
        name: "Friend".to_owned(),
        et_hostname: "lumi-friend".to_owned(),
        online: true,
    });
    lock(&h.tunnel.active_state().expect("存在隧道").peers).push(PeerStatus {
        hostname: "lumi-friend".to_owned(),
        ipv4: None,
        connection: ConnectionKind::Direct,
        latency_ms: Some(24),
        hops: Some(1),
        tunnel_proto: Some("udp".to_owned()),
        next_hop_hostname: None,
    });

    h.clock.advance(Duration::from_secs(2));
    assert!(machine.tick().await);
    let players = machine.snapshot().players;
    assert_eq!(players.len(), 1);
    assert_eq!(players[0].connection, ConnectionKind::Direct);
    assert_eq!(players[0].latency_ms, Some(24));

    let after_kick = machine.kick_player(guest_uuid).await.expect("踢人成功");
    assert!(after_kick.players.is_empty());

    let closed = machine.close().await;
    assert_eq!(closed.role, LinkRole::Idle);
    assert_eq!(closed.phase, LinkPhase::Idle);
    assert!(closed.room_code.is_none());
    assert!(gate_state.shutdown_called.load(Ordering::Relaxed));
}

#[tokio::test]
async fn host_port_retries_succeed_on_16th_attempt_and_fail_after_exhaustion() {
    let (mut machine, h) = build_machine(
        Arc::new(FakeComponentChecker::ok()),
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    h.gate.set_host_bind_failures(15);
    let snap = machine
        .open_host(host_params())
        .await
        .expect("第 16 次应绑定成功");
    assert_eq!(snap.phase, LinkPhase::WaitingLan);
    machine.close().await;

    h.gate.set_host_bind_failures(16);
    let err = machine
        .open_host(host_params())
        .await
        .expect_err("16 次全占满应失败");
    assert_eq!(err.code, LinkErrorCode::TunnelFailed);
    assert_eq!(machine.snapshot().phase, LinkPhase::Error);
}

#[tokio::test]
async fn host_away_transitions_recover_and_expire_after_10_minutes() {
    let (mut machine, h) = build_machine(
        Arc::new(FakeComponentChecker::ok()),
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    let open_snap = machine.open_host(host_params()).await.expect("开房成功");
    let original_code = open_snap.room_code.clone().expect("房间码存在");
    assert!(
        machine
            .on_game_log("inst-host", "Started serving on 51000")
            .await
    );
    assert_eq!(machine.snapshot().phase, LinkPhase::Ready);

    // 连续两次探活失败才进 HostAway，单次失败不切换
    h.prober.push_result(Err("timeout 1".to_owned()));
    h.clock.advance(Duration::from_secs(10));
    machine.tick().await;
    assert_eq!(machine.snapshot().phase, LinkPhase::Ready);

    h.prober.push_result(Err("timeout 2".to_owned()));
    h.clock.advance(Duration::from_secs(10));
    assert!(machine.tick().await);
    assert_eq!(machine.snapshot().phase, LinkPhase::HostAway);

    // 重开局域网恢复到 Ready 且房间码保持不变
    assert!(
        machine
            .on_game_log("inst-host", "Started serving on 52000")
            .await
    );
    assert_eq!(machine.snapshot().phase, LinkPhase::Ready);
    assert_eq!(machine.snapshot().room_code.as_ref(), Some(&original_code));

    // 退回主菜单再次进入 HostAway，10 分钟后自动关闭并报 HostAway
    assert!(
        machine
            .on_game_event("inst-host", GameLifecycleEvent::MainMenu)
            .await
    );
    assert_eq!(machine.snapshot().phase, LinkPhase::HostAway);
    h.clock.advance(Duration::from_secs(600));
    assert!(machine.tick().await);
    assert_eq!(machine.snapshot().phase, LinkPhase::Error);
    assert_eq!(
        machine.snapshot().error.as_ref().map(|e| e.code),
        Some(LinkErrorCode::HostAway)
    );
}

#[tokio::test]
async fn game_exit_closes_host_room_but_keeps_guest_in_room() {
    let (mut host, _h) = build_machine(
        Arc::new(FakeComponentChecker::ok()),
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    host.open_host(host_params()).await.expect("开房成功");
    assert!(
        host.on_game_event("inst-host", GameLifecycleEvent::Exited)
            .await
    );
    assert_eq!(host.snapshot().role, LinkRole::Idle);

    let (mut guest, gh) = build_machine(
        Arc::new(FakeComponentChecker::ok()),
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    push_host_route(&gh);

    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    guest
        .join_guest(guest_params(code, LinkSettings::default()))
        .await
        .expect("访客入房成功");
    assert!(
        !guest
            .on_game_event("inst-guest", GameLifecycleEvent::Exited)
            .await
    );
    assert_eq!(guest.snapshot().role, LinkRole::Guest);
    assert_eq!(guest.snapshot().phase, LinkPhase::Ready);
}

#[tokio::test]
async fn tunnel_restarts_once_and_fails_on_second_crash() {
    let (mut machine, h) = build_machine(
        Arc::new(FakeComponentChecker::ok()),
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    let first = Arc::new(FakeTunnelState::new());
    let second = Arc::new(FakeTunnelState::new());
    h.tunnel.push_state(Arc::clone(&first));
    h.tunnel.push_state(Arc::clone(&second));

    machine.open_host(host_params()).await.expect("开房成功");
    assert_eq!(h.tunnel.start_count(), 1);

    // 第一次崩溃自动重启
    first.alive.store(false, Ordering::Relaxed);
    assert!(machine.tick().await);
    assert_eq!(h.tunnel.start_count(), 2);
    assert_eq!(machine.snapshot().role, LinkRole::Host);

    // 第二次崩溃进入 TunnelFailed 错误态
    second.alive.store(false, Ordering::Relaxed);
    assert!(machine.tick().await);
    assert_eq!(machine.snapshot().phase, LinkPhase::Error);
    assert_eq!(
        machine.snapshot().error.as_ref().map(|e| e.code),
        Some(LinkErrorCode::TunnelFailed)
    );
}

#[tokio::test]
async fn host_tunnel_restart_rechecks_component_and_stops_when_corrupt() {
    let components = Arc::new(FakeComponentChecker::ok());
    let (mut machine, h) = build_machine(
        Arc::clone(&components) as Arc<dyn ComponentChecker>,
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    let first = Arc::new(FakeTunnelState::new());
    let second = Arc::new(FakeTunnelState::new());
    h.tunnel.push_state(Arc::clone(&first));
    h.tunnel.push_state(Arc::clone(&second));

    machine.open_host(host_params()).await.expect("开房成功");
    assert_eq!(h.tunnel.start_count(), 1);

    // 开房以后组件文件被换掉：隧道崩溃时不能拿换掉的文件重启
    *lock(&components.result) = Err(ComponentCheckError::Corrupt("sha256 mismatch".to_owned()));
    first.alive.store(false, Ordering::Relaxed);
    assert!(machine.tick().await);

    assert_eq!(h.tunnel.start_count(), 1);
    assert_eq!(machine.snapshot().phase, LinkPhase::Error);
    assert_eq!(
        machine.snapshot().error.as_ref().map(|e| e.code),
        Some(LinkErrorCode::ComponentCorrupt)
    );
}

#[tokio::test]
async fn guest_tunnel_restart_rechecks_component_and_stops_when_corrupt() {
    let components = Arc::new(FakeComponentChecker::ok());
    let (mut machine, h) = build_machine(
        Arc::clone(&components) as Arc<dyn ComponentChecker>,
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    let first_tunnel = Arc::new(FakeTunnelState::new());
    lock(&first_tunnel.routes).extend([local_guest_route_peer(), host_route_peer()]);
    let second_tunnel = Arc::new(FakeTunnelState::new());
    lock(&second_tunnel.routes).extend([local_guest_route_peer(), host_route_peer()]);
    h.tunnel.push_state(Arc::clone(&first_tunnel));
    h.tunnel.push_state(Arc::clone(&second_tunnel));
    let g_state = Arc::new(FakeGuestGateState::new(sample_welcome()));
    h.gate.set_guest_state(Arc::clone(&g_state));

    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    machine
        .join_guest(guest_params(code, LinkSettings::default()))
        .await
        .expect("访客入房成功");
    assert_eq!(h.tunnel.start_count(), 1);

    *lock(&components.result) = Err(ComponentCheckError::Corrupt("sha256 mismatch".to_owned()));
    first_tunnel.alive.store(false, Ordering::Relaxed);
    h.clock.advance(Duration::from_secs(3));
    assert!(machine.tick().await);

    assert_eq!(h.tunnel.start_count(), 1);
    assert_eq!(machine.snapshot().phase, LinkPhase::Error);
    assert_eq!(
        machine.snapshot().error.as_ref().map(|e| e.code),
        Some(LinkErrorCode::ComponentCorrupt)
    );
}

#[tokio::test]
async fn component_lan_port_and_room_code_errors_map_cleanly() {
    let (mut missing, _) = build_machine(
        Arc::new(FakeComponentChecker::err(ComponentCheckError::Missing)),
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    let err = missing
        .open_host(host_params())
        .await
        .expect_err("缺组件应报错");
    assert_eq!(err.code, LinkErrorCode::ComponentMissing);

    let (mut corrupt, _) = build_machine(
        Arc::new(FakeComponentChecker::err(ComponentCheckError::Corrupt(
            "sha256 mismatch".to_owned(),
        ))),
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    let err = corrupt
        .open_host(host_params())
        .await
        .expect_err("损坏组件应报错");
    assert_eq!(err.code, LinkErrorCode::ComponentCorrupt);

    let (mut host, h) = build_default_machine();
    h.tunnel.push_fail("spawn failed");
    let err = host
        .open_host(host_params())
        .await
        .expect_err("隧道启动失败应报 TunnelFailed");
    assert_eq!(err.code, LinkErrorCode::TunnelFailed);

    host.open_host(host_params()).await.expect("开房成功");
    h.prober.set_fallback(Err("connection refused".to_owned()));
    let err = host
        .set_host_lan_port(40000, true)
        .await
        .expect_err("无效手动端口应报 LanNotOpen");
    assert_eq!(err.code, LinkErrorCode::LanNotOpen);

    let err = host
        .join_guest(guest_params(
            "LUMI-BAD!".to_owned(),
            LinkSettings::default(),
        ))
        .await
        .expect_err("当前已是房主应拒绝并或码无效");
    assert_eq!(err.code, LinkErrorCode::GateRejected);
    host.close().await;

    let err = host
        .join_guest(guest_params(
            "LUMI-BAD!".to_owned(),
            LinkSettings::default(),
        ))
        .await
        .expect_err("无效房间码应报 CodeInvalid");
    assert_eq!(err.code, LinkErrorCode::CodeInvalid);
}

#[tokio::test]
async fn guest_route_timeout_distinguishes_direct_only_and_standard() {
    let (mut machine, _) = build_machine(
        Arc::new(FakeComponentChecker::ok()),
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();

    let direct_settings = LinkSettings {
        direct_only: true,
        ..LinkSettings::default()
    };
    let err = machine
        .join_guest(guest_params(code.clone(), direct_settings))
        .await
        .expect_err("只直连超时应报 DirectFailed");
    assert_eq!(err.code, LinkErrorCode::DirectFailed);

    let err = machine
        .join_guest(guest_params(code, LinkSettings::default()))
        .await
        .expect_err("普通超时应报 HostUnreachable");
    assert_eq!(err.code, LinkErrorCode::HostUnreachable);
}

fn push_host_route(h: &Harness) {
    let t_state = Arc::new(FakeTunnelState::new());
    lock(&t_state.routes).extend([local_guest_route_peer(), host_route_peer()]);
    h.tunnel.push_state(t_state);
}

fn rejected(code: GateRejectCode) -> GuestGateError {
    GuestGateError::Rejected {
        code,
        message: String::new(),
    }
}

#[tokio::test]
async fn guest_gate_reject_codes_map_to_corresponding_link_errors() {
    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    let cases = [
        (
            rejected(GateRejectCode::ProtocolMismatch),
            LinkErrorCode::ProtocolMismatch,
        ),
        (
            rejected(GateRejectCode::MojangUnavailable),
            LinkErrorCode::MojangUnavailable,
        ),
        (
            rejected(GateRejectCode::NotGenuine),
            LinkErrorCode::NotGenuine,
        ),
        (rejected(GateRejectCode::RoomFull), LinkErrorCode::RoomFull),
        (rejected(GateRejectCode::Kicked), LinkErrorCode::Kicked),
        (
            rejected(GateRejectCode::GateRejected),
            LinkErrorCode::GateRejected,
        ),
        (
            rejected(GateRejectCode::PassInvalid),
            LinkErrorCode::GateRejected,
        ),
        (rejected(GateRejectCode::HostAway), LinkErrorCode::HostAway),
        (
            GuestGateError::AuthSessionInvalid,
            LinkErrorCode::NotGenuine,
        ),
    ];

    for (gate_err, expected) in cases {
        let (mut machine, h) = build_machine(
            Arc::new(FakeComponentChecker::ok()),
            Arc::new(FakePackScanner::new(Vec::new())),
        );
        push_host_route(&h);
        h.gate.set_guest_error(gate_err);

        let err = machine
            .join_guest(guest_params(code.clone(), LinkSettings::default()))
            .await
            .expect_err("应映射门禁拒绝码");
        assert_eq!(err.code, expected);
    }
}

#[tokio::test]
async fn guest_join_matches_instance_guards_play_reconnects_and_handles_kick_or_close() {
    let scanner = Arc::new(FakePackScanner::new(vec![LocalInstanceManifest {
        instance_id: "inst-match".to_owned(),
        manifest: sample_manifest(),
    }]));
    let (mut machine, h) = build_machine(Arc::new(FakeComponentChecker::ok()), scanner);
    push_host_route(&h);

    let g_state = Arc::new(FakeGuestGateState::new(sample_welcome()));
    h.gate.set_guest_state(Arc::clone(&g_state));

    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    let snap = machine
        .join_guest(guest_params(code, LinkSettings::default()))
        .await
        .expect("访客入房成功");
    assert_eq!(snap.role, LinkRole::Guest);
    assert!(snap.room_code.is_none());
    assert_eq!(
        snap.matched_instance
            .as_ref()
            .map(|m| m.instance_id.as_str()),
        Some("inst-match")
    );
    assert_eq!(snap.local_proxy_port, Some(50123));

    // 角色互斥：访客态不允许再开房
    let mutex_err = machine
        .open_host(host_params())
        .await
        .expect_err("角色应互斥");
    assert_eq!(mutex_err.code, LinkErrorCode::GateRejected);

    // 游玩前校验：正常、切号、版本不匹配、房主离开
    let bound = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);
    assert_eq!(
        machine
            .validate_guest_play(bound, "1.20.4", Some(LoaderKind::Fabric))
            .expect("匹配实例应放行"),
        50123
    );
    assert_eq!(
        machine
            .validate_guest_play(Uuid::from_u128(999), "1.20.4", Some(LoaderKind::Fabric))
            .expect_err("切号应拦截")
            .code,
        LinkErrorCode::AccountChanged
    );
    assert_eq!(
        machine
            .validate_guest_play(bound, "1.19.4", Some(LoaderKind::Fabric))
            .expect_err("版本不一致应拦截")
            .code,
        LinkErrorCode::VersionMismatch
    );
    assert_eq!(
        machine
            .validate_guest_play(bound, "1.20.4", Some(LoaderKind::Forge))
            .expect_err("加载器不一致应拦截")
            .code,
        LinkErrorCode::VersionMismatch
    );

    // 控制连接断线后触发重连
    g_state.control_alive.store(false, Ordering::Relaxed);
    h.clock.advance(Duration::from_secs(3));
    machine.tick().await;
    assert_eq!(g_state.reconnect_calls.load(Ordering::Relaxed), 1);

    // 房主暂停进入 HostAway 后再恢复
    g_state
        .welcome
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .host_away = true;
    h.clock.advance(Duration::from_secs(2));
    assert!(machine.tick().await);
    assert_eq!(machine.snapshot().phase, LinkPhase::HostAway);
    assert_eq!(
        machine
            .validate_guest_play(bound, "1.20.4", Some(LoaderKind::Fabric))
            .expect_err("房主离开时应拦截启动")
            .code,
        LinkErrorCode::HostAway
    );

    // 被房主踢出 -> Error(Kicked)
    *g_state
        .termination
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(GuestTerminationReason::Kicked);
    assert!(machine.tick().await);
    assert_eq!(machine.snapshot().phase, LinkPhase::Error);
    assert_eq!(
        machine.snapshot().error.as_ref().map(|e| e.code),
        Some(LinkErrorCode::Kicked)
    );
}

#[tokio::test]
async fn guest_returns_to_idle_when_host_closes_room() {
    let (mut machine, h) = build_machine(
        Arc::new(FakeComponentChecker::ok()),
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    push_host_route(&h);

    let g_state = Arc::new(FakeGuestGateState::new(sample_welcome()));
    h.gate.set_guest_state(Arc::clone(&g_state));

    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    machine
        .join_guest(guest_params(code, LinkSettings::default()))
        .await
        .expect("访客入房成功");

    *lock(&g_state.termination) = Some(GuestTerminationReason::RoomClosed);
    assert!(machine.tick().await);
    assert_eq!(machine.snapshot().role, LinkRole::Idle);
    assert_eq!(machine.snapshot().phase, LinkPhase::Idle);
    assert!(machine.snapshot().error.is_none());
    assert_eq!(machine.snapshot().last_end, Some(LinkEndReason::RoomClosed));
    assert!(machine.clear_end_reason());
    assert!(machine.snapshot().last_end.is_none());
    assert!(!machine.clear_end_reason());
}

#[tokio::test]
async fn idle_log_records_lan_offer_reuses_on_open_and_clears_on_exit() {
    let (mut machine, _h) = build_default_machine();
    assert!(
        machine
            .on_game_log("inst-host", "Published LAN server on port 44555")
            .await
    );
    assert_eq!(
        machine.snapshot().lan_offer.as_ref().map(|o| o.port),
        Some(44555)
    );

    // 同一实例开房自动沿用已探测到的局域网端口并直达 Ready
    let snap = machine.open_host(host_params()).await.expect("开房成功");
    assert_eq!(snap.phase, LinkPhase::Ready);
    assert_eq!(snap.lan_offer.as_ref().map(|o| o.port), Some(44555));
    machine.close().await;

    // 空闲态记录后若游戏退出或退回主菜单，应清理过期 lan_offer
    assert!(machine.on_game_log("inst-host", "Started on 44556").await);
    assert!(machine.snapshot().lan_offer.is_some());
    assert!(
        machine
            .on_game_event("inst-host", GameLifecycleEvent::Exited)
            .await
    );
    assert!(machine.snapshot().lan_offer.is_none());
}

#[tokio::test]
async fn guest_tunnel_restart_updates_gate_route_guard_rpc_port_and_reconnects() {
    let (mut machine, h) = build_default_machine();
    let first_tunnel = Arc::new(FakeTunnelState::new());
    lock(&first_tunnel.routes).extend([local_guest_route_peer(), host_route_peer()]);
    let second_tunnel = Arc::new(FakeTunnelState::new());
    lock(&second_tunnel.routes).extend([local_guest_route_peer(), host_route_peer()]);
    h.tunnel.push_state(Arc::clone(&first_tunnel));
    h.tunnel.push_state(Arc::clone(&second_tunnel));

    let g_state = Arc::new(FakeGuestGateState::new(sample_welcome()));
    g_state.require_live_rpc_port(Arc::clone(&h.tunnel.latest_rpc_port));
    h.gate.set_guest_state(Arc::clone(&g_state));

    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    machine
        .join_guest(guest_params(code, LinkSettings::default()))
        .await
        .expect("访客入房成功");

    assert_eq!(first_tunnel.rpc_port.load(Ordering::Relaxed), 31888);
    assert_eq!(g_state.guard_rpc_port.load(Ordering::Relaxed), 31888);

    // 访客隧道崩溃并重启后分配新 RPC 端口 31889，且控制连接随之断开
    first_tunnel.alive.store(false, Ordering::Relaxed);
    g_state.control_alive.store(false, Ordering::Relaxed);
    h.clock.advance(Duration::from_secs(3));
    assert!(machine.tick().await);

    assert_eq!(second_tunnel.rpc_port.load(Ordering::Relaxed), 31889);
    assert_eq!(g_state.guard_rpc_port.load(Ordering::Relaxed), 31889);
    assert_eq!(g_state.reconnect_calls.load(Ordering::Relaxed), 1);
    assert!(g_state.control_alive.load(Ordering::Relaxed));
}

#[tokio::test]
async fn guest_reconnect_shows_connecting_gate_without_ready_overwrite_and_records_end_reasons() {
    let (mut machine, h) = build_default_machine();
    push_host_route(&h);
    let g_state = Arc::new(FakeGuestGateState::new(sample_welcome()));
    h.gate.set_guest_state(Arc::clone(&g_state));

    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    machine
        .join_guest(guest_params(code.clone(), LinkSettings::default()))
        .await
        .expect("访客入房成功");
    assert!(machine.snapshot().last_end.is_none());

    // 1. 控制连接首次断开且首次重连失败 -> 切到 ConnectingGate 并拦截开玩
    g_state.control_alive.store(false, Ordering::Relaxed);
    *lock(&g_state.reconnect_result) = Some(Err(GuestGateError::HostUnreachable(
        "dial timeout".to_owned(),
    )));
    h.clock.advance(Duration::from_secs(1));
    assert!(machine.tick().await);
    assert_eq!(machine.snapshot().phase, LinkPhase::ConnectingGate);
    assert_eq!(g_state.reconnect_calls.load(Ordering::Relaxed), 1);

    let bound = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);
    assert_eq!(
        machine
            .validate_guest_play(bound, "1.20.4", Some(LoaderKind::Fabric))
            .expect_err("重连期间应拦截开始游戏")
            .code,
        LinkErrorCode::HostUnreachable
    );

    // 2. 仍在 3 秒冷却期内但触发 2 秒 status poll 时，绝不能被 apply_guest_welcome 覆写回 Ready
    h.clock.advance(Duration::from_secs(1));
    machine.tick().await;
    assert_eq!(g_state.reconnect_calls.load(Ordering::Relaxed), 1);
    assert_eq!(machine.snapshot().phase, LinkPhase::ConnectingGate);

    // 3. 冷却期满后再次重连成功，恢复 Ready
    h.clock.advance(Duration::from_secs(2));
    assert!(machine.tick().await);
    assert_eq!(g_state.reconnect_calls.load(Ordering::Relaxed), 2);
    assert_eq!(machine.snapshot().phase, LinkPhase::Ready);

    // 4. 被踢出记录 Kicked；主动 close 清空 last_end
    *lock(&g_state.termination) = Some(GuestTerminationReason::Kicked);
    assert!(machine.tick().await);
    assert_eq!(machine.snapshot().phase, LinkPhase::Error);
    assert_eq!(machine.snapshot().last_end, Some(LinkEndReason::Kicked));
    assert!(machine.close().await.last_end.is_none());

    // 5. 房主退出游戏记录 HostGameExited；再次开房时清空；HostAway 超时记录 HostAwayTimeout；二次崩隧道记录 TunnelFailed
    machine.open_host(host_params()).await.expect("开房成功");
    assert!(
        machine
            .on_game_event("inst-host", GameLifecycleEvent::Exited)
            .await
    );
    assert_eq!(machine.snapshot().role, LinkRole::Idle);
    assert_eq!(
        machine.snapshot().last_end,
        Some(LinkEndReason::HostGameExited)
    );

    let reopened = machine.open_host(host_params()).await.expect("重新开房");
    assert!(reopened.last_end.is_none());
    assert!(
        machine
            .on_game_log("inst-host", "Started serving on 51200")
            .await
    );
    assert!(
        machine
            .on_game_event("inst-host", GameLifecycleEvent::MainMenu)
            .await
    );
    h.clock.advance(Duration::from_secs(600));
    assert!(machine.tick().await);
    assert_eq!(machine.snapshot().phase, LinkPhase::Error);
    assert_eq!(
        machine.snapshot().last_end,
        Some(LinkEndReason::HostAwayTimeout)
    );

    let first = Arc::new(FakeTunnelState::new());
    let second = Arc::new(FakeTunnelState::new());
    h.tunnel.push_state(Arc::clone(&first));
    h.tunnel.push_state(Arc::clone(&second));
    machine.open_host(host_params()).await.expect("开房成功");
    first.alive.store(false, Ordering::Relaxed);
    assert!(machine.tick().await);
    second.alive.store(false, Ordering::Relaxed);
    assert!(machine.tick().await);
    assert_eq!(machine.snapshot().phase, LinkPhase::Error);
    assert_eq!(
        machine.snapshot().last_end,
        Some(LinkEndReason::TunnelFailed)
    );
}

#[tokio::test]
async fn guest_waits_for_local_dhcp_ip_before_connecting_gate() {
    let (mut machine, h) = build_default_machine();
    let t_state = Arc::new(FakeTunnelState::new());
    // 复现真实竞态：房主 10.126.126.1 已经到路由表，但本机 Local 行 ipv4 仍为空
    lock(&t_state.routes).extend([
        PeerStatus {
            hostname: "lumi-local".to_owned(),
            ipv4: None,
            connection: ConnectionKind::Local,
            latency_ms: None,
            hops: Some(0),
            tunnel_proto: None,
            next_hop_hostname: Some("Local".to_owned()),
        },
        host_route_peer(),
    ]);
    h.tunnel.push_state(Arc::clone(&t_state));

    let delayed_routes = Arc::clone(&t_state);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(18)).await;
        lock(&delayed_routes.routes)[0].ipv4 = Some("10.126.126.2".to_owned());
    });

    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    let snap = machine
        .join_guest(guest_params(code, LinkSettings::default()))
        .await
        .expect("等待本机 DHCP IP 就绪后首次连接门禁必须一次成功");
    assert_eq!(snap.role, LinkRole::Guest);
    assert_eq!(snap.phase, LinkPhase::Ready);
    assert_eq!(h.gate.guest_connect_calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn guest_retries_transient_gate_unreachable_and_succeeds() {
    let (mut machine, h) = build_default_machine();
    push_host_route(&h);
    h.gate
        .push_guest_result(Err(GuestGateError::HostUnreachable("eof 1".to_owned())));
    h.gate
        .push_guest_result(Err(GuestGateError::HostUnreachable("eof 2".to_owned())));
    let ready_state = Arc::new(FakeGuestGateState::new(sample_welcome()));
    h.gate.push_guest_result(Ok(ready_state));

    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    let snap = machine
        .join_guest(guest_params(code.clone(), LinkSettings::default()))
        .await
        .expect("瞬态 EOF 重试第 3 次应入房成功");
    assert_eq!(snap.role, LinkRole::Guest);
    assert_eq!(h.gate.guest_connect_calls.load(Ordering::Relaxed), 3);
    machine.close().await;

    // 确定性拒绝（如满员）绝不能重复重试
    push_host_route(&h);
    h.gate.guest_connect_calls.store(0, Ordering::Relaxed);
    h.gate.set_guest_error(rejected(GateRejectCode::RoomFull));
    let err = machine
        .join_guest(guest_params(code, LinkSettings::default()))
        .await
        .expect_err("满员拒绝应立即失败");
    assert_eq!(err.code, LinkErrorCode::RoomFull);
    assert_eq!(h.gate.guest_connect_calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn guest_fails_fast_when_tunnel_exits_during_route_wait_and_captures_diagnostics() {
    let (mut machine, h) = build_default_machine();
    let t_state = Arc::new(FakeTunnelState::new());
    t_state.alive.store(false, Ordering::Relaxed);
    lock(&t_state.logs).extend([
        "easytier core started".to_owned(),
        "room LUMI-ABCD-EFGH-JKMN-PQRS peer 203.0.113.99 failed".to_owned(),
    ]);
    h.tunnel.push_state(Arc::clone(&t_state));

    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    let err = machine
        .join_guest(guest_params(code, LinkSettings::default()))
        .await
        .expect_err("隧道早退应立刻报错");
    assert_eq!(err.code, LinkErrorCode::TunnelFailed);
    assert!(t_state.stopped.load(Ordering::Relaxed));

    let diag = lock(&machine.diagnostics_buffer()).join("\n");
    assert!(diag.contains("tunnel exited prematurely"));
    assert!(diag.contains("easytier core started"));
    assert!(!diag.contains("LUMI-ABCD-EFGH-JKMN-PQRS"));
    assert!(!diag.contains("203.0.113.99"));
}

#[tokio::test]
async fn guest_tolerates_brief_self_claimed_host_ip_before_failing() {
    let (mut machine, h) = build_default_machine();
    let t_state = Arc::new(FakeTunnelState::new());
    lock(&t_state.routes).push(PeerStatus {
        hostname: "lumi-local".to_owned(),
        ipv4: Some("10.126.126.1".to_owned()),
        connection: ConnectionKind::Local,
        latency_ms: None,
        hops: Some(0),
        tunnel_proto: None,
        next_hop_hostname: Some("Local".to_owned()),
    });
    h.tunnel.push_state(Arc::clone(&t_state));

    // 1. 超过 self_claimed_grace (10ms) 后应失败并记录诊断
    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    let err = machine
        .join_guest(guest_params(code.clone(), LinkSettings::default()))
        .await
        .expect_err("持续占用 10.126.126.1 必须拦停");
    assert_eq!(err.code, LinkErrorCode::HostUnreachable);
    let diag = lock(&machine.diagnostics_buffer()).join("\n");
    assert!(diag.contains("self_claimed_host_ip"));

    // 2. 宽限期内恢复为正常分配（10.126.126.2 + 房主 10.126.126.1）则可成功入房
    let t2 = Arc::new(FakeTunnelState::new());
    lock(&t2.routes).push(PeerStatus {
        hostname: "lumi-local".to_owned(),
        ipv4: Some("10.126.126.1".to_owned()),
        connection: ConnectionKind::Local,
        latency_ms: None,
        hops: Some(0),
        tunnel_proto: None,
        next_hop_hostname: Some("Local".to_owned()),
    });
    h.tunnel.push_state(Arc::clone(&t2));
    let updater = Arc::clone(&t2);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(3)).await;
        let mut routes = lock(&updater.routes);
        routes.clear();
        routes.extend([local_guest_route_peer(), host_route_peer()]);
    });
    let snap = machine
        .join_guest(guest_params(code, LinkSettings::default()))
        .await
        .expect("宽限期内 DHCP 重分配后应顺利入房");
    assert_eq!(snap.role, LinkRole::Guest);
}
