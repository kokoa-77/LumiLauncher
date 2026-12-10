use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use lumi_foundation::config::LinkSettings;
use tokio_util::sync::CancellationToken;

use super::machine::{RoomMachine, RoomMachineDeps};
use super::test_harness::{
    FakeComponentChecker, FakeGateBackend, FakeGuestGateState, FakeLanProber, FakePackScanner,
    FakeTunnelBackend, FakeTunnelState, build_machine, guest_params, host_params, host_route_peer,
    local_guest_route_peer, lock, sample_welcome,
};
use super::types::{
    ComponentChecker, GateBackend, LanProber, LinkClock, LinkPhase, LinkRole, LocalPackScanner,
    RoomTimingConfig, TunnelBackend,
};
use crate::code::{GATE_PORT_BASE, RoomCode};

#[tokio::test]
async fn watch_subscription_publishes_intermediate_phases_for_host_and_guest() {
    let components = Arc::new(FakeComponentChecker::ok());
    *lock(&components.verify_delay) = Some(Duration::from_millis(20));
    let (mut machine, h) = build_machine(
        Arc::clone(&components) as Arc<dyn ComponentChecker>,
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    let mut rx = machine.subscribe();
    let seen = Arc::new(std::sync::Mutex::new(Vec::<(LinkRole, LinkPhase)>::new()));
    let seen_task = Arc::clone(&seen);

    let collector = tokio::spawn(async move {
        while rx.changed().await.is_ok() {
            let snap = rx.borrow_and_update().clone();
            seen_task
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((snap.role, snap.phase));
        }
    });

    // 给异步步骤轻微延迟以让后台订阅者完整观察到阶段迁移
    *lock(&h.tunnel.start_delay) = Some(Duration::from_millis(20));
    machine
        .open_host_cancellable(host_params(), &CancellationToken::new())
        .await
        .expect("房主开房成功");
    tokio::time::sleep(Duration::from_millis(15)).await;

    {
        let phases = lock(&seen);
        assert!(phases.contains(&(LinkRole::Host, LinkPhase::CheckingComponent)));
        assert!(phases.contains(&(LinkRole::Host, LinkPhase::StartingTunnel)));
        assert!(phases.contains(&(LinkRole::Host, LinkPhase::WaitingLan)));
    }

    machine.close().await;
    lock(&seen).clear();

    let t_state = Arc::new(FakeTunnelState::new());
    lock(&t_state.routes).extend([local_guest_route_peer(), host_route_peer()]);
    h.tunnel.push_state(t_state);
    *lock(&h.gate.connect_delay) = Some(Duration::from_millis(20));
    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    machine
        .join_guest_cancellable(
            guest_params(code, LinkSettings::default()),
            &CancellationToken::new(),
        )
        .await
        .expect("访客入房成功");
    tokio::time::sleep(Duration::from_millis(15)).await;

    {
        let phases = lock(&seen);
        assert!(phases.contains(&(LinkRole::Guest, LinkPhase::CheckingComponent)));
        assert!(phases.contains(&(LinkRole::Guest, LinkPhase::StartingTunnel)));
        assert!(phases.contains(&(LinkRole::Guest, LinkPhase::ConnectingGate)));
        assert!(phases.contains(&(LinkRole::Guest, LinkPhase::Ready)));
    }

    drop(machine);
    collector.await.expect("快照收集任务正常退出");
}

#[tokio::test]
async fn cancelling_join_guest_during_route_wait_stops_tunnel_and_resets_idle_quickly() {
    let clock = Arc::new(super::test_harness::FakeClock::new());
    let prober = Arc::new(FakeLanProber::always_ok(765));
    let tunnel = Arc::new(FakeTunnelBackend::new());
    let gate = Arc::new(FakeGateBackend::new());
    let timing = RoomTimingConfig {
        route_wait_timeout: Duration::from_secs(10),
        route_poll_interval: Duration::from_secs(2),
        ..RoomTimingConfig::default()
    };
    let deps = RoomMachineDeps {
        clock: Arc::clone(&clock) as Arc<dyn LinkClock>,
        components: Arc::new(FakeComponentChecker::ok()) as Arc<dyn ComponentChecker>,
        prober: Arc::clone(&prober) as Arc<dyn LanProber>,
        tunnel: Arc::clone(&tunnel) as Arc<dyn TunnelBackend>,
        gate: Arc::clone(&gate) as Arc<dyn GateBackend>,
        scanner: Arc::new(FakePackScanner::new(Vec::new())) as Arc<dyn LocalPackScanner>,
        timing,
    };
    let mut machine = RoomMachine::new(deps);
    let t_state = Arc::new(FakeTunnelState::new());
    tunnel.push_state(Arc::clone(&t_state));

    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        trigger.cancel();
    });

    let start = Instant::now();
    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    let snap = machine
        .join_guest_cancellable(guest_params(code, LinkSettings::default()), &cancel)
        .await
        .expect("主动取消应干净返回 Idle 快照而非 Error");

    assert!(start.elapsed() < Duration::from_millis(250));
    assert_eq!(snap.role, LinkRole::Idle);
    assert_eq!(snap.phase, LinkPhase::Idle);
    assert!(snap.error.is_none());
    assert!(snap.last_end.is_none());
    assert!(t_state.stopped.load(Ordering::Relaxed));
}

#[tokio::test]
async fn cancelling_tick_during_slow_probe_aborts_immediately_without_counting_failure() {
    let (mut machine, h) = build_machine(
        Arc::new(FakeComponentChecker::ok()),
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    machine.open_host(host_params()).await.expect("开房成功");
    assert!(
        machine
            .on_game_log("inst-host", "Started serving on 51000")
            .await
    );
    assert_eq!(machine.snapshot().phase, LinkPhase::Ready);

    // 配置 5 秒慢探活，30ms 后取消 -> 必须瞬间退出且不增加连续失败计数
    *lock(&h.prober.probe_delay) = Some(Duration::from_secs(5));
    h.clock.advance(Duration::from_secs(10));
    let cancel = CancellationToken::new();
    let trigger = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        trigger.cancel();
    });
    let start = Instant::now();
    assert!(!machine.tick_cancellable(&cancel).await);
    assert!(start.elapsed() < Duration::from_millis(200));
    assert_eq!(machine.snapshot().phase, LinkPhase::Ready);

    // 之后仅发生 1 次真探活失败仍应保持 Ready（证明上次取消未计入失败次数）
    *lock(&h.prober.probe_delay) = None;
    h.prober.push_result(Err("single real failure".to_owned()));
    machine.tick().await;
    assert_eq!(machine.snapshot().phase, LinkPhase::Ready);
}

#[tokio::test]
async fn cancelling_tick_during_slow_query_peers_and_slow_reconnect_works_cleanly() {
    let (mut machine, h) = build_machine(
        Arc::new(FakeComponentChecker::ok()),
        Arc::new(FakePackScanner::new(Vec::new())),
    );
    let t_state = Arc::new(FakeTunnelState::new());
    lock(&t_state.routes).extend([local_guest_route_peer(), host_route_peer()]);
    h.tunnel.push_state(Arc::clone(&t_state));

    let g_state = Arc::new(FakeGuestGateState::new(sample_welcome()));
    h.gate.set_guest_state(Arc::clone(&g_state));

    let code = RoomCode::generate(GATE_PORT_BASE).expect("生成码").format();
    machine
        .join_guest(guest_params(code, LinkSettings::default()))
        .await
        .expect("访客入房成功");

    // 1. 慢 query_peers 被取消
    *lock(&t_state.peers_delay) = Some(Duration::from_secs(5));
    h.clock.advance(Duration::from_secs(2));
    let cancel_peers = CancellationToken::new();
    let trigger_peers = cancel_peers.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        trigger_peers.cancel();
    });
    let start_peers = Instant::now();
    assert!(!machine.tick_cancellable(&cancel_peers).await);
    assert!(start_peers.elapsed() < Duration::from_millis(200));
    assert_eq!(machine.snapshot().phase, LinkPhase::Ready);
    *lock(&t_state.peers_delay) = None;

    // 2. 慢 reconnect 被取消 -> 保留 ConnectingGate 且清除冷却以便下次立刻重连
    g_state.control_alive.store(false, Ordering::Relaxed);
    *lock(&g_state.reconnect_delay) = Some(Duration::from_secs(5));
    let cancel_reconn = CancellationToken::new();
    let trigger_reconn = cancel_reconn.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        trigger_reconn.cancel();
    });
    let start_reconn = Instant::now();
    assert!(machine.tick_cancellable(&cancel_reconn).await);
    assert!(start_reconn.elapsed() < Duration::from_millis(200));
    assert_eq!(machine.snapshot().phase, LinkPhase::ConnectingGate);

    // 去掉延迟后无需推进 3 秒时钟即可立刻重连成功
    *lock(&g_state.reconnect_delay) = None;
    assert!(machine.tick_cancellable(&CancellationToken::new()).await);
    assert_eq!(machine.snapshot().phase, LinkPhase::Ready);
}
