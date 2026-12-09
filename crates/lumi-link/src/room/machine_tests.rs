use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lumi_auth::session_server::SessionServerError;
use lumi_foundation::config::LinkSettings;
use lumi_instance::{InstanceConfig, LoaderKind, LoaderRef};
use uuid::Uuid;

use super::machine::{RoomMachine, RoomMachineDeps};
use super::types::{
    ComponentCheckError, ComponentChecker, GameLifecycleEvent, GateBackend,
    GuestGateConnectRequest, GuestGateHandle, GuestJoinParams, HostGateHandle, HostGateStartError,
    HostGateStartRequest, HostOpenParams, LanProber, LinkClock, LinkErrorCode, LinkPhase, LinkRole,
    LocalInstanceManifest, LocalPackScanner, RoomTimingConfig, TunnelBackend, TunnelHandle,
    TunnelStartRequest,
};
use crate::code::{GATE_PORT_BASE, GateBinding, RoomCode};
use crate::easytier::component::InstalledComponent;
use crate::easytier::status::{ConnectionKind, PeerStatus};
use crate::gate::auth::BoxFuture;
use crate::gate::frame::{GatePlayerInfo, GateRejectCode, Nonce32};
use crate::gate::guest::{
    GuestGateError, GuestJoinIdentity, GuestTerminationReason, SessionJoiner, WelcomeState,
};
use crate::manifest::{ModEntry, PackManifest};
use crate::mc::status_ping::LanServerStatus;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct FakeClock {
    now: Mutex<Instant>,
}

impl FakeClock {
    fn new() -> Self {
        Self {
            now: Mutex::new(Instant::now()),
        }
    }

    fn advance(&self, delta: Duration) {
        *lock(&self.now) += delta;
    }
}

impl LinkClock for FakeClock {
    fn now(&self) -> Instant {
        *lock(&self.now)
    }
}

struct FakeComponentChecker {
    result: Mutex<Result<InstalledComponent, ComponentCheckError>>,
}

impl FakeComponentChecker {
    fn ok() -> Self {
        Self {
            result: Mutex::new(Ok(InstalledComponent {
                dir: PathBuf::from("fake-easytier"),
                core_path: PathBuf::from("fake-easytier/easytier-core"),
                cli_path: PathBuf::from("fake-easytier/easytier-cli"),
            })),
        }
    }

    fn err(err: ComponentCheckError) -> Self {
        Self {
            result: Mutex::new(Err(err)),
        }
    }
}

impl ComponentChecker for FakeComponentChecker {
    fn verify(&self) -> Result<InstalledComponent, ComponentCheckError> {
        self.result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

struct FakeLanProber {
    responses: Mutex<VecDeque<Result<LanServerStatus, String>>>,
    fallback: Mutex<Result<LanServerStatus, String>>,
}

impl FakeLanProber {
    fn always_ok(protocol_version: i32) -> Self {
        Self {
            responses: Mutex::new(VecDeque::new()),
            fallback: Mutex::new(Ok(sample_lan_status(protocol_version))),
        }
    }

    fn push_result(&self, res: Result<LanServerStatus, String>) {
        lock(&self.responses).push_back(res);
    }

    fn set_fallback(&self, res: Result<LanServerStatus, String>) {
        *lock(&self.fallback) = res;
    }
}

impl LanProber for FakeLanProber {
    fn probe<'a>(
        &'a self,
        _port: u16,
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<LanServerStatus, String>> {
        Box::pin(async move {
            let next = lock(&self.responses).pop_front();
            match next {
                Some(res) => res,
                None => lock(&self.fallback).clone(),
            }
        })
    }
}

struct FakeTunnelState {
    alive: AtomicBool,
    peers: Mutex<Vec<PeerStatus>>,
    routes: Mutex<Vec<PeerStatus>>,
    stopped: AtomicBool,
}

impl FakeTunnelState {
    fn new() -> Self {
        Self {
            alive: AtomicBool::new(true),
            peers: Mutex::new(Vec::new()),
            routes: Mutex::new(Vec::new()),
            stopped: AtomicBool::new(false),
        }
    }
}

struct FakeTunnelHandle {
    rpc_port: u16,
    hostname: String,
    forward_port: Option<u16>,
    state: Arc<FakeTunnelState>,
}

impl TunnelHandle for FakeTunnelHandle {
    fn rpc_port(&self) -> u16 {
        self.rpc_port
    }

    fn hostname(&self) -> &str {
        &self.hostname
    }

    fn forward_port(&self) -> Option<u16> {
        self.forward_port
    }

    fn poll_alive(&mut self) -> Result<bool, String> {
        Ok(self.state.alive.load(Ordering::Relaxed))
    }

    fn query_peers<'a>(&'a self) -> BoxFuture<'a, Result<Vec<PeerStatus>, String>> {
        Box::pin(async move { Ok(lock(&self.state.peers).clone()) })
    }

    fn query_routes<'a>(&'a self) -> BoxFuture<'a, Result<Vec<PeerStatus>, String>> {
        Box::pin(async move { Ok(lock(&self.state.routes).clone()) })
    }

    fn stop(self: Box<Self>) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async move {
            self.state.stopped.store(true, Ordering::Relaxed);
            Ok(())
        })
    }
}

struct FakeTunnelBackend {
    start_results: Mutex<VecDeque<Result<Arc<FakeTunnelState>, String>>>,
    started_requests: Mutex<Vec<TunnelStartRequest>>,
    last_state: Mutex<Option<Arc<FakeTunnelState>>>,
}

impl FakeTunnelBackend {
    fn new() -> Self {
        Self {
            start_results: Mutex::new(VecDeque::new()),
            started_requests: Mutex::new(Vec::new()),
            last_state: Mutex::new(None),
        }
    }

    fn push_fail(&self, msg: &str) {
        lock(&self.start_results).push_back(Err(msg.to_owned()));
    }

    fn push_state(&self, state: Arc<FakeTunnelState>) {
        lock(&self.start_results).push_back(Ok(state));
    }

    fn active_state(&self) -> Option<Arc<FakeTunnelState>> {
        self.last_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn start_count(&self) -> usize {
        self.started_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}

impl TunnelBackend for FakeTunnelBackend {
    fn start_tunnel<'a>(
        &'a self,
        request: TunnelStartRequest,
    ) -> BoxFuture<'a, Result<Box<dyn TunnelHandle>, String>> {
        Box::pin(async move {
            let forward_port = match request.role {
                crate::easytier::args::EasyTierRole::Host { .. } => None,
                crate::easytier::args::EasyTierRole::Guest {
                    local_forward_port, ..
                } => Some(if local_forward_port == 0 {
                    49100
                } else {
                    local_forward_port
                }),
            };
            let hostname = request.hostname.clone();
            self.started_requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(request);

            let queued = self
                .start_results
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front();
            let state = match queued {
                Some(Err(err)) => return Err(err),
                Some(Ok(state)) => state,
                None => Arc::new(FakeTunnelState::new()),
            };
            *self.last_state.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&state));
            Ok(Box::new(FakeTunnelHandle {
                rpc_port: 31888,
                hostname,
                forward_port,
                state,
            }) as Box<dyn TunnelHandle>)
        })
    }
}

struct FakeHostGateState {
    port: u16,
    lan_port: Mutex<Option<u16>>,
    players: Mutex<Vec<GatePlayerInfo>>,
    kicked: Mutex<Vec<Uuid>>,
    shutdown_called: AtomicBool,
}

struct FakeHostGateHandle {
    state: Arc<FakeHostGateState>,
}

impl HostGateHandle for FakeHostGateHandle {
    fn local_port(&self) -> u16 {
        self.state.port
    }

    fn set_lan_port(&self, port: Option<u16>) {
        *self
            .state
            .lan_port
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = port;
    }

    fn update_manifest(&self, _manifest: PackManifest) {}

    fn players_snapshot(&self) -> Vec<GatePlayerInfo> {
        self.state
            .players
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn kick_player(&self, uuid: Uuid) -> bool {
        let mut players = self.state.players.lock().unwrap_or_else(|e| e.into_inner());
        let before = players.len();
        players.retain(|p| p.uuid != uuid);
        if players.len() != before {
            self.state
                .kicked
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(uuid);
            true
        } else {
            false
        }
    }

    fn shutdown(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            self.state.shutdown_called.store(true, Ordering::Relaxed);
        })
    }
}

struct FakeGuestGateState {
    proxy_port: AtomicU16,
    welcome: Mutex<WelcomeState>,
    termination: Mutex<Option<GuestTerminationReason>>,
    control_alive: AtomicBool,
    reconnect_calls: AtomicU32,
    reconnect_result: Mutex<Option<Result<WelcomeState, GuestGateError>>>,
    left: AtomicBool,
}

impl FakeGuestGateState {
    fn new(welcome: WelcomeState) -> Self {
        Self {
            proxy_port: AtomicU16::new(50123),
            welcome: Mutex::new(welcome),
            termination: Mutex::new(None),
            control_alive: AtomicBool::new(true),
            reconnect_calls: AtomicU32::new(0),
            reconnect_result: Mutex::new(None),
            left: AtomicBool::new(false),
        }
    }
}

struct FakeGuestGateHandle {
    state: Arc<FakeGuestGateState>,
}

impl GuestGateHandle for FakeGuestGateHandle {
    fn local_proxy_port(&self) -> u16 {
        self.state.proxy_port.load(Ordering::Relaxed)
    }

    fn welcome_state(&self) -> WelcomeState {
        self.state
            .welcome
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn termination_reason(&self) -> Option<GuestTerminationReason> {
        *self
            .state
            .termination
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    fn is_control_alive(&self) -> bool {
        self.state.control_alive.load(Ordering::Relaxed)
    }

    fn reconnect<'a>(&'a self) -> BoxFuture<'a, Result<WelcomeState, GuestGateError>> {
        Box::pin(async move {
            self.state.reconnect_calls.fetch_add(1, Ordering::Relaxed);
            if let Some(custom) = self
                .state
                .reconnect_result
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                if let Ok(ref welcome) = custom {
                    *self.state.welcome.lock().unwrap_or_else(|e| e.into_inner()) = welcome.clone();
                    self.state.control_alive.store(true, Ordering::Relaxed);
                }
                return custom;
            }
            self.state.control_alive.store(true, Ordering::Relaxed);
            Ok(self.welcome_state())
        })
    }

    fn leave(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            self.state.left.store(true, Ordering::Relaxed);
        })
    }
}

struct FakeGateBackend {
    host_bind_failures_remaining: AtomicU16,
    last_host: Mutex<Option<Arc<FakeHostGateState>>>,
    guest_connect_result: Mutex<Option<Result<Arc<FakeGuestGateState>, GuestGateError>>>,
    last_guest: Mutex<Option<Arc<FakeGuestGateState>>>,
}

impl FakeGateBackend {
    fn new() -> Self {
        Self {
            host_bind_failures_remaining: AtomicU16::new(0),
            last_host: Mutex::new(None),
            guest_connect_result: Mutex::new(None),
            last_guest: Mutex::new(None),
        }
    }

    fn set_host_bind_failures(&self, count: u16) {
        self.host_bind_failures_remaining
            .store(count, Ordering::Relaxed);
    }

    fn set_guest_error(&self, err: GuestGateError) {
        *self
            .guest_connect_result
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Err(err));
    }

    fn set_guest_state(&self, state: Arc<FakeGuestGateState>) {
        *self
            .guest_connect_result
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(Ok(state));
    }
}

impl GateBackend for FakeGateBackend {
    fn start_host<'a>(
        &'a self,
        request: HostGateStartRequest,
    ) -> BoxFuture<'a, Result<Box<dyn HostGateHandle>, HostGateStartError>> {
        Box::pin(async move {
            let rem = self.host_bind_failures_remaining.load(Ordering::Relaxed);
            if rem > 0 {
                self.host_bind_failures_remaining
                    .store(rem - 1, Ordering::Relaxed);
                return Err(HostGateStartError::BindInUse(request.gate_port));
            }
            let state = Arc::new(FakeHostGateState {
                port: request.gate_port,
                lan_port: Mutex::new(request.lan_port),
                players: Mutex::new(Vec::new()),
                kicked: Mutex::new(Vec::new()),
                shutdown_called: AtomicBool::new(false),
            });
            *self.last_host.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&state));
            Ok(Box::new(FakeHostGateHandle { state }) as Box<dyn HostGateHandle>)
        })
    }

    fn connect_guest<'a>(
        &'a self,
        _request: GuestGateConnectRequest,
    ) -> BoxFuture<'a, Result<Box<dyn GuestGateHandle>, GuestGateError>> {
        Box::pin(async move {
            let custom = self
                .guest_connect_result
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            let state = match custom {
                Some(Err(err)) => return Err(err),
                Some(Ok(state)) => state,
                None => Arc::new(FakeGuestGateState::new(sample_welcome())),
            };
            *self.last_guest.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&state));
            Ok(Box::new(FakeGuestGateHandle { state }) as Box<dyn GuestGateHandle>)
        })
    }
}

struct FakePackScanner {
    local: Mutex<Vec<LocalInstanceManifest>>,
}

impl FakePackScanner {
    fn new(local: Vec<LocalInstanceManifest>) -> Self {
        Self {
            local: Mutex::new(local),
        }
    }
}

impl LocalPackScanner for FakePackScanner {
    fn scan_local_manifests<'a>(&'a self) -> BoxFuture<'a, Vec<LocalInstanceManifest>> {
        Box::pin(async move { self.local.lock().unwrap_or_else(|e| e.into_inner()).clone() })
    }

    fn build_host_manifest<'a>(
        &'a self,
        _instance_dir: &'a Path,
        config: &'a InstanceConfig,
        protocol_version: Option<i32>,
    ) -> BoxFuture<'a, Result<PackManifest, String>> {
        Box::pin(async move {
            Ok(PackManifest {
                game_version: config.game_version.clone(),
                protocol_version,
                loader: config.loader.clone(),
                mods: vec![sample_mod("sodium-fabric-0.5.8.jar", "sha1-sodium")],
            })
        })
    }
}

struct DummySessionJoiner;

impl SessionJoiner for DummySessionJoiner {
    fn identity(&self) -> GuestJoinIdentity {
        GuestJoinIdentity {
            uuid: Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888),
            name: "GuestPlayer".to_owned(),
        }
    }

    fn join<'a>(
        &'a self,
        _room_binding: &'a GateBinding,
        _host_nonce: &'a Nonce32,
        _guest_nonce: &'a Nonce32,
        _cancel: &'a tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'a, Result<(), SessionServerError>> {
        Box::pin(async { Ok(()) })
    }
}

fn sample_lan_status(protocol_version: i32) -> LanServerStatus {
    LanServerStatus {
        protocol_version,
        version_name: "1.20.4".to_owned(),
        players_online: 1,
        players_max: 8,
        description: "Local World".to_owned(),
    }
}

fn sample_mod(file_name: &str, sha1: &str) -> ModEntry {
    ModEntry {
        file_name: file_name.to_owned(),
        sha1: sha1.to_owned(),
        size: 1024.0,
        modrinth_project_id: None,
        curseforge_project_id: None,
        version_number: Some("1.0.0".to_owned()),
    }
}

fn sample_manifest() -> PackManifest {
    PackManifest {
        game_version: "1.20.4".to_owned(),
        protocol_version: Some(765),
        loader: Some(LoaderRef {
            kind: LoaderKind::Fabric,
            version: "0.15.11".to_owned(),
        }),
        mods: vec![sample_mod("sodium-fabric-0.5.8.jar", "sha1-sodium")],
    }
}

fn sample_welcome() -> WelcomeState {
    WelcomeState {
        host_name: "HostPlayer".to_owned(),
        manifest: sample_manifest(),
        players: Vec::new(),
        host_away: false,
        host_et_hostname: Some("lumi-host01".to_owned()),
    }
}

fn host_route_peer() -> PeerStatus {
    PeerStatus {
        hostname: "lumi-host01".to_owned(),
        ipv4: Some("10.126.126.1".to_owned()),
        connection: ConnectionKind::Direct,
        latency_ms: Some(18),
        hops: Some(1),
        tunnel_proto: Some("tcp".to_owned()),
        next_hop_hostname: Some("lumi-host01".to_owned()),
    }
}

struct Harness {
    clock: Arc<FakeClock>,
    prober: Arc<FakeLanProber>,
    tunnel: Arc<FakeTunnelBackend>,
    gate: Arc<FakeGateBackend>,
}

fn build_default_machine() -> (RoomMachine, Harness) {
    build_machine(
        Arc::new(FakeComponentChecker::ok()),
        Arc::new(FakePackScanner::new(Vec::new())),
    )
}

fn build_machine(
    components: Arc<dyn ComponentChecker>,
    scanner: Arc<dyn LocalPackScanner>,
) -> (RoomMachine, Harness) {
    let clock = Arc::new(FakeClock::new());
    let prober = Arc::new(FakeLanProber::always_ok(765));
    let tunnel = Arc::new(FakeTunnelBackend::new());
    let gate = Arc::new(FakeGateBackend::new());
    let timing = RoomTimingConfig {
        lan_probe_interval: Duration::from_secs(10),
        lan_probe_timeout: Duration::from_millis(50),
        status_poll_interval: Duration::from_secs(2),
        host_away_timeout: Duration::from_secs(600),
        route_wait_timeout: Duration::from_millis(40),
        route_poll_interval: Duration::from_millis(5),
        reconnect_cooldown: Duration::from_secs(3),
        max_gate_port_retries: 16,
        max_tunnel_restarts: 1,
    };
    let deps = RoomMachineDeps {
        clock: Arc::clone(&clock) as Arc<dyn LinkClock>,
        components,
        prober: Arc::clone(&prober) as Arc<dyn LanProber>,
        tunnel: Arc::clone(&tunnel) as Arc<dyn TunnelBackend>,
        gate: Arc::clone(&gate) as Arc<dyn GateBackend>,
        scanner,
        timing,
    };
    (
        RoomMachine::new(deps),
        Harness {
            clock,
            prober,
            tunnel,
            gate,
        },
    )
}

fn host_params() -> HostOpenParams {
    HostOpenParams {
        host_name: "HostPlayer".to_owned(),
        instance_id: "inst-host".to_owned(),
        instance_dir: PathBuf::from("inst-host"),
        instance_config: InstanceConfig::new(
            "HostPack",
            "1.20.4",
            Some(LoaderRef {
                kind: LoaderKind::Fabric,
                version: "0.15.11".to_owned(),
            }),
        ),
        lan_port: None,
        lan_manual: false,
        settings: LinkSettings::default(),
        lumi_version: "0.9.4".to_owned(),
    }
}

fn guest_params(room_code: String, settings: LinkSettings) -> GuestJoinParams {
    GuestJoinParams {
        room_code,
        account_uuid: Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888),
        account_name: "GuestPlayer".to_owned(),
        settings,
        lumi_version: "0.9.4".to_owned(),
        joiner: Arc::new(DummySessionJoiner),
    }
}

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
    lock(&t_state.routes).push(host_route_peer());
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
