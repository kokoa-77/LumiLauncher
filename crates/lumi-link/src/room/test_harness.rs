use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lumi_auth::session_server::SessionServerError;
use lumi_foundation::config::LinkSettings;
use lumi_instance::{InstanceConfig, LoaderKind, LoaderRef};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::machine::{RoomMachine, RoomMachineDeps};
use super::types::{
    ComponentCheckError, ComponentChecker, GateBackend, GuestGateConnectRequest, GuestGateHandle,
    GuestJoinParams, HostGateHandle, HostGateStartError, HostGateStartRequest, HostOpenParams,
    LanProber, LinkClock, LocalInstanceManifest, LocalPackScanner, RoomTimingConfig, TunnelBackend,
    TunnelHandle, TunnelStartRequest,
};
use crate::code::GateBinding;
use crate::easytier::component::InstalledComponent;
use crate::easytier::nodes::EffectiveNodeRegion;
use crate::easytier::status::{ConnectionKind, HostRouteError, PeerStatus};
use crate::gate::auth::BoxFuture;
use crate::gate::frame::{GatePlayerInfo, Nonce32};
use crate::gate::guest::{
    GuestGateError, GuestJoinIdentity, GuestTerminationReason, SessionJoiner, WelcomeState,
};
use crate::manifest::{ModEntry, PackManifest};
use crate::mc::status_ping::LanServerStatus;

pub(super) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) struct FakeClock {
    pub(super) now: Mutex<Instant>,
}

impl FakeClock {
    pub(super) fn new() -> Self {
        Self {
            now: Mutex::new(Instant::now()),
        }
    }

    pub(super) fn advance(&self, delta: Duration) {
        *lock(&self.now) += delta;
    }
}

impl LinkClock for FakeClock {
    fn now(&self) -> Instant {
        *lock(&self.now)
    }
}

pub(super) struct FakeComponentChecker {
    pub(super) result: Mutex<Result<InstalledComponent, ComponentCheckError>>,
    pub(super) verify_delay: Mutex<Option<Duration>>,
}

impl FakeComponentChecker {
    pub(super) fn ok() -> Self {
        Self {
            result: Mutex::new(Ok(InstalledComponent {
                dir: PathBuf::from("fake-easytier"),
                core_path: PathBuf::from("fake-easytier/easytier-core"),
                cli_path: PathBuf::from("fake-easytier/easytier-cli"),
            })),
            verify_delay: Mutex::new(None),
        }
    }

    pub(super) fn err(err: ComponentCheckError) -> Self {
        Self {
            result: Mutex::new(Err(err)),
            verify_delay: Mutex::new(None),
        }
    }
}

impl ComponentChecker for FakeComponentChecker {
    fn verify<'a>(&'a self) -> BoxFuture<'a, Result<InstalledComponent, ComponentCheckError>> {
        let delay = *lock(&self.verify_delay);
        let res = self
            .result
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Box::pin(async move {
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
            }
            res
        })
    }
}

pub(super) struct FakeLanProber {
    pub(super) responses: Mutex<VecDeque<Result<LanServerStatus, String>>>,
    pub(super) fallback: Mutex<Result<LanServerStatus, String>>,
    pub(super) probe_delay: Mutex<Option<Duration>>,
}

impl FakeLanProber {
    pub(super) fn always_ok(protocol_version: i32) -> Self {
        Self {
            responses: Mutex::new(VecDeque::new()),
            fallback: Mutex::new(Ok(sample_lan_status(protocol_version))),
            probe_delay: Mutex::new(None),
        }
    }

    pub(super) fn push_result(&self, res: Result<LanServerStatus, String>) {
        lock(&self.responses).push_back(res);
    }

    pub(super) fn set_fallback(&self, res: Result<LanServerStatus, String>) {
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
            let delay = *lock(&self.probe_delay);
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
            }
            let next = lock(&self.responses).pop_front();
            match next {
                Some(res) => res,
                None => lock(&self.fallback).clone(),
            }
        })
    }
}

pub(super) struct FakeTunnelState {
    pub(super) alive: AtomicBool,
    pub(super) peers: Mutex<Vec<PeerStatus>>,
    pub(super) routes: Mutex<Vec<PeerStatus>>,
    pub(super) routes_sequence: Mutex<VecDeque<Vec<PeerStatus>>>,
    pub(super) logs: Mutex<Vec<String>>,
    pub(super) stopped: AtomicBool,
    pub(super) rpc_port: AtomicU16,
    pub(super) peers_delay: Mutex<Option<Duration>>,
}

impl FakeTunnelState {
    pub(super) fn new() -> Self {
        Self {
            alive: AtomicBool::new(true),
            peers: Mutex::new(Vec::new()),
            routes: Mutex::new(Vec::new()),
            routes_sequence: Mutex::new(VecDeque::new()),
            logs: Mutex::new(Vec::new()),
            stopped: AtomicBool::new(false),
            rpc_port: AtomicU16::new(0),
            peers_delay: Mutex::new(None),
        }
    }
}

pub(super) struct FakeTunnelHandle {
    pub(super) rpc_port: u16,
    pub(super) hostname: String,
    pub(super) forward_port: Option<u16>,
    pub(super) state: Arc<FakeTunnelState>,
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
        Box::pin(async move {
            let delay = *lock(&self.state.peers_delay);
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
            }
            Ok(lock(&self.state.peers).clone())
        })
    }

    fn query_routes<'a>(&'a self) -> BoxFuture<'a, Result<Vec<PeerStatus>, String>> {
        Box::pin(async move {
            if let Some(next_step) = lock(&self.state.routes_sequence).pop_front() {
                return Ok(next_step);
            }
            Ok(lock(&self.state.routes).clone())
        })
    }

    fn recent_logs(&self) -> Vec<String> {
        lock(&self.state.logs).clone()
    }

    fn stop(self: Box<Self>) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async move {
            self.state.stopped.store(true, Ordering::Relaxed);
            Ok(())
        })
    }
}

pub(super) struct FakeTunnelBackend {
    pub(super) next_rpc_port: AtomicU16,
    pub(super) latest_rpc_port: Arc<AtomicU16>,
    pub(super) start_results: Mutex<VecDeque<Result<Arc<FakeTunnelState>, String>>>,
    pub(super) started_requests: Mutex<Vec<TunnelStartRequest>>,
    pub(super) last_state: Mutex<Option<Arc<FakeTunnelState>>>,
    pub(super) start_delay: Mutex<Option<Duration>>,
}

impl FakeTunnelBackend {
    pub(super) fn new() -> Self {
        Self {
            next_rpc_port: AtomicU16::new(31888),
            latest_rpc_port: Arc::new(AtomicU16::new(0)),
            start_results: Mutex::new(VecDeque::new()),
            started_requests: Mutex::new(Vec::new()),
            last_state: Mutex::new(None),
            start_delay: Mutex::new(None),
        }
    }

    pub(super) fn push_fail(&self, msg: &str) {
        lock(&self.start_results).push_back(Err(msg.to_owned()));
    }

    pub(super) fn push_state(&self, state: Arc<FakeTunnelState>) {
        lock(&self.start_results).push_back(Ok(state));
    }

    pub(super) fn active_state(&self) -> Option<Arc<FakeTunnelState>> {
        self.last_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn start_count(&self) -> usize {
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
            let delay = *lock(&self.start_delay);
            if let Some(d) = delay {
                tokio::time::sleep(d).await;
            }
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
            let rpc_port = self.next_rpc_port.fetch_add(1, Ordering::Relaxed);
            state.rpc_port.store(rpc_port, Ordering::Relaxed);
            self.latest_rpc_port.store(rpc_port, Ordering::Relaxed);
            *self.last_state.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&state));
            Ok(Box::new(FakeTunnelHandle {
                rpc_port,
                hostname,
                forward_port,
                state,
            }) as Box<dyn TunnelHandle>)
        })
    }
}

pub(super) struct FakeHostGateState {
    pub(super) port: u16,
    pub(super) lan_port: Mutex<Option<u16>>,
    pub(super) players: Mutex<Vec<GatePlayerInfo>>,
    pub(super) kicked: Mutex<Vec<Uuid>>,
    pub(super) shutdown_called: AtomicBool,
}

pub(super) struct FakeHostGateHandle {
    pub(super) state: Arc<FakeHostGateState>,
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

pub(super) struct FakeGuestGateState {
    pub(super) proxy_port: AtomicU16,
    pub(super) guard_rpc_port: AtomicU16,
    pub(super) expected_tunnel_rpc_port: Mutex<Option<Arc<AtomicU16>>>,
    pub(super) welcome: Mutex<WelcomeState>,
    pub(super) termination: Mutex<Option<GuestTerminationReason>>,
    pub(super) control_alive: AtomicBool,
    pub(super) reconnect_calls: AtomicU32,
    pub(super) reconnect_result: Mutex<Option<Result<WelcomeState, GuestGateError>>>,
    pub(super) reconnect_delay: Mutex<Option<Duration>>,
    pub(super) left: AtomicBool,
}

impl FakeGuestGateState {
    pub(super) fn new(welcome: WelcomeState) -> Self {
        Self {
            proxy_port: AtomicU16::new(50123),
            guard_rpc_port: AtomicU16::new(0),
            expected_tunnel_rpc_port: Mutex::new(None),
            welcome: Mutex::new(welcome),
            termination: Mutex::new(None),
            control_alive: AtomicBool::new(true),
            reconnect_calls: AtomicU32::new(0),
            reconnect_result: Mutex::new(None),
            reconnect_delay: Mutex::new(None),
            left: AtomicBool::new(false),
        }
    }

    pub(super) fn require_live_rpc_port(&self, live_port: Arc<AtomicU16>) {
        *self
            .expected_tunnel_rpc_port
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(live_port);
    }
}

pub(super) struct FakeGuestGateHandle {
    pub(super) state: Arc<FakeGuestGateState>,
}

impl GuestGateHandle for FakeGuestGateHandle {
    fn local_proxy_port(&self) -> u16 {
        self.state.proxy_port.load(Ordering::Relaxed)
    }

    fn set_rpc_port(&self, port: u16) {
        self.state.guard_rpc_port.store(port, Ordering::Relaxed);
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

    fn reconnect<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<WelcomeState, GuestGateError>> {
        Box::pin(async move {
            let delay = *lock(&self.state.reconnect_delay);
            if let Some(d) = delay {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Err(GuestGateError::Cancelled),
                    () = tokio::time::sleep(d) => {}
                }
            }
            self.state.reconnect_calls.fetch_add(1, Ordering::Relaxed);
            if let Some(expected) = self
                .state
                .expected_tunnel_rpc_port
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                let live = expected.load(Ordering::Relaxed);
                let current = self.state.guard_rpc_port.load(Ordering::Relaxed);
                if live != current {
                    return Err(GuestGateError::HostRoute(HostRouteError::HostNotFound));
                }
            }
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

pub(super) struct FakeGateBackend {
    pub(super) host_bind_failures_remaining: AtomicU16,
    pub(super) last_host: Mutex<Option<Arc<FakeHostGateState>>>,
    pub(super) guest_connect_results:
        Mutex<VecDeque<Result<Arc<FakeGuestGateState>, GuestGateError>>>,
    pub(super) guest_connect_calls: AtomicU32,
    pub(super) last_guest: Mutex<Option<Arc<FakeGuestGateState>>>,
    pub(super) connect_delay: Mutex<Option<Duration>>,
}

impl FakeGateBackend {
    pub(super) fn new() -> Self {
        Self {
            host_bind_failures_remaining: AtomicU16::new(0),
            last_host: Mutex::new(None),
            guest_connect_results: Mutex::new(VecDeque::new()),
            guest_connect_calls: AtomicU32::new(0),
            last_guest: Mutex::new(None),
            connect_delay: Mutex::new(None),
        }
    }

    pub(super) fn set_host_bind_failures(&self, count: u16) {
        self.host_bind_failures_remaining
            .store(count, Ordering::Relaxed);
    }

    pub(super) fn set_guest_error(&self, err: GuestGateError) {
        let mut queue = lock(&self.guest_connect_results);
        queue.clear();
        queue.push_back(Err(err));
    }

    pub(super) fn set_guest_state(&self, state: Arc<FakeGuestGateState>) {
        let mut queue = lock(&self.guest_connect_results);
        queue.clear();
        queue.push_back(Ok(state));
    }

    pub(super) fn push_guest_result(&self, res: Result<Arc<FakeGuestGateState>, GuestGateError>) {
        lock(&self.guest_connect_results).push_back(res);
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
        request: GuestGateConnectRequest,
    ) -> BoxFuture<'a, Result<Box<dyn GuestGateHandle>, GuestGateError>> {
        Box::pin(async move {
            let delay = *lock(&self.connect_delay);
            if let Some(d) = delay {
                tokio::select! {
                    biased;
                    () = request.cancel.cancelled() => return Err(GuestGateError::Cancelled),
                    () = tokio::time::sleep(d) => {}
                }
            }
            self.guest_connect_calls.fetch_add(1, Ordering::Relaxed);
            let custom = lock(&self.guest_connect_results).pop_front();
            let state = match custom {
                Some(Err(err)) => return Err(err),
                Some(Ok(state)) => state,
                None => Arc::new(FakeGuestGateState::new(sample_welcome())),
            };
            state
                .guard_rpc_port
                .store(request.rpc_port, Ordering::Relaxed);
            *self.last_guest.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&state));
            Ok(Box::new(FakeGuestGateHandle { state }) as Box<dyn GuestGateHandle>)
        })
    }
}

pub(super) struct FakePackScanner {
    pub(super) local: Mutex<Vec<LocalInstanceManifest>>,
}

impl FakePackScanner {
    pub(super) fn new(local: Vec<LocalInstanceManifest>) -> Self {
        Self {
            local: Mutex::new(local),
        }
    }
}

impl LocalPackScanner for FakePackScanner {
    fn scan_local_manifests<'a>(
        &'a self,
        target_game_version: &'a str,
        target_loader_kind: Option<LoaderKind>,
    ) -> BoxFuture<'a, Vec<LocalInstanceManifest>> {
        let expected_version = target_game_version.to_owned();
        Box::pin(async move {
            self.local
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .filter(|item| {
                    item.manifest.game_version == expected_version
                        && item.manifest.loader.as_ref().map(|l| l.kind) == target_loader_kind
                })
                .cloned()
                .collect()
        })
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

pub(super) struct DummySessionJoiner;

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

pub(super) fn sample_lan_status(protocol_version: i32) -> LanServerStatus {
    LanServerStatus {
        protocol_version,
        version_name: "1.20.4".to_owned(),
        players_online: 1,
        players_max: 8,
        description: "Local World".to_owned(),
    }
}

pub(super) fn sample_mod(file_name: &str, sha1: &str) -> ModEntry {
    ModEntry {
        file_name: file_name.to_owned(),
        sha1: sha1.to_owned(),
        size: 1024.0,
        modrinth_project_id: None,
        curseforge_project_id: None,
        version_number: Some("1.0.0".to_owned()),
    }
}

pub(super) fn sample_manifest() -> PackManifest {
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

pub(super) fn sample_welcome() -> WelcomeState {
    WelcomeState {
        host_name: "HostPlayer".to_owned(),
        manifest: sample_manifest(),
        players: Vec::new(),
        host_away: false,
        host_et_hostname: Some("lumi-host01".to_owned()),
    }
}

pub(super) fn local_guest_route_peer() -> PeerStatus {
    PeerStatus {
        hostname: "lumi-local".to_owned(),
        ipv4: Some("10.126.126.2".to_owned()),
        connection: ConnectionKind::Local,
        latency_ms: None,
        hops: Some(0),
        tunnel_proto: None,
        next_hop_hostname: Some("Local".to_owned()),
    }
}

pub(super) fn host_route_peer() -> PeerStatus {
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

pub(super) struct Harness {
    pub(super) clock: Arc<FakeClock>,
    pub(super) prober: Arc<FakeLanProber>,
    pub(super) tunnel: Arc<FakeTunnelBackend>,
    pub(super) gate: Arc<FakeGateBackend>,
}

pub(super) fn build_default_machine() -> (RoomMachine, Harness) {
    build_machine(
        Arc::new(FakeComponentChecker::ok()),
        Arc::new(FakePackScanner::new(Vec::new())),
    )
}

pub(super) fn build_machine(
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
        route_wait_timeout: Duration::from_millis(100),
        route_poll_interval: Duration::from_millis(5),
        self_claimed_grace: Duration::from_millis(20),
        guest_gate_connect_retries: 2,
        guest_gate_retry_delay: Duration::from_millis(5),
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

pub(super) fn host_params() -> HostOpenParams {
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
        node_region: EffectiveNodeRegion::Global,
        lumi_version: "0.9.4".to_owned(),
    }
}

pub(super) fn guest_params(room_code: String, settings: LinkSettings) -> GuestJoinParams {
    GuestJoinParams {
        room_code,
        account_uuid: Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888),
        account_name: "GuestPlayer".to_owned(),
        settings,
        node_region: EffectiveNodeRegion::Global,
        lumi_version: "0.9.4".to_owned(),
        joiner: Arc::new(DummySessionJoiner),
    }
}
