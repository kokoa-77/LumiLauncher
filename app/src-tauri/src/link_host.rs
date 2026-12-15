//! 房主联机开房、手动补录局域网端口与关房命令。

use launcher_core::link::easytier::args::TunnelMode;
use launcher_core::link::easytier::nodes::EffectiveNodeRegion;
use launcher_core::link::room::{HostOpenParams, LinkError, LinkErrorCode, LinkSnapshot};
use tauri::State;
use uuid::Uuid;

use crate::error::AppError;
use crate::state::AppState;

pub(crate) fn link_error_to_app_error(err: LinkError) -> AppError {
    AppError::new(err.code.as_str(), err.message)
}

/// 以当前选中正版账号与指定实例开启房主联机房间（支持可选手动传入局域网端口）。
#[tauri::command]
#[specta::specta]
pub async fn link_host_open(
    state: State<'_, AppState>,
    instance_id: String,
    lan_port: Option<u16>,
) -> Result<LinkSnapshot, AppError> {
    if lan_port == Some(0) {
        crate::telemetry::track_feature(&state.telemetry, "link_host_start_err");
        crate::telemetry::record_link_error(
            &state.telemetry,
            "link_host_open",
            LinkErrorCode::LanNotOpen,
        );
        return Err(link_error_to_app_error(LinkError::new(
            LinkErrorCode::LanNotOpen,
        )));
    }
    let account = state
        .accounts
        .store
        .current()
        .ok_or_else(|| AppError::new("auth.no_account", "请先使用 Microsoft 账号登录"))?;
    let instance = crate::game::load_instance(&state, &instance_id)?;
    let instance_dir = instance.game_dir(&state.game())?;
    let link_settings = state.settings.get().link;
    let ui_lang = state
        .ui_language
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let node_region = EffectiveNodeRegion::resolve(link_settings.node_region, &ui_lang);
    let mode = TunnelMode::from_flags(link_settings.privacy_mode, link_settings.direct_only);
    crate::telemetry::track_feature(
        &state.telemetry,
        crate::telemetry::link_mode_feature_key(mode),
    );
    let params = HostOpenParams {
        host_name: account.name,
        instance_id,
        instance_dir,
        instance_config: instance.config,
        lan_port,
        lan_manual: lan_port.is_some(),
        settings: link_settings,
        node_region,
        lumi_version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    match state.link.open_host(params).await {
        Ok(snapshot) => {
            crate::telemetry::track_feature(&state.telemetry, "link_host_start_ok");
            Ok(snapshot)
        }
        Err(err) => {
            crate::telemetry::track_feature(&state.telemetry, "link_host_start_err");
            crate::telemetry::record_link_error(&state.telemetry, "link_host_open", err.code);
            Err(link_error_to_app_error(err))
        }
    }
}

/// 房主手动填入或更新局域网开放端口，并向正版门禁同步模组清单与端口状态。
#[tauri::command]
#[specta::specta]
pub async fn link_host_set_port(
    state: State<'_, AppState>,
    port: u16,
) -> Result<LinkSnapshot, AppError> {
    state
        .link
        .set_host_lan_port(port)
        .await
        .map_err(link_error_to_app_error)
}

/// 关闭房主房间或打断进行中的开房流程，释放门禁监听与 EasyTier 隧道进程。
#[tauri::command]
#[specta::specta]
pub async fn link_host_close(state: State<'_, AppState>) -> Result<LinkSnapshot, AppError> {
    state
        .link
        .close_host()
        .await
        .map_err(link_error_to_app_error)
}

pub(crate) fn parse_kick_uuid(raw: &str) -> Result<Uuid, LinkError> {
    let parsed = Uuid::parse_str(raw.trim())
        .map_err(|_| LinkError::with_message(LinkErrorCode::GateRejected, "玩家标识无效"))?;
    if parsed.is_nil() {
        return Err(LinkError::with_message(
            LinkErrorCode::GateRejected,
            "玩家标识无效",
        ));
    }
    Ok(parsed)
}

/// 房主请出指定正版玩家（作废其通行证、断开全部连接，且在房间关闭前禁止再次加入）。
#[tauri::command]
#[specta::specta]
pub async fn link_kick(state: State<'_, AppState>, uuid: String) -> Result<LinkSnapshot, AppError> {
    let parsed = parse_kick_uuid(&uuid).map_err(link_error_to_app_error)?;
    state
        .link
        .kick_player(parsed)
        .await
        .map_err(link_error_to_app_error)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use launcher_core::config::LinkSettings;
    use launcher_core::instance::{InstanceConfig, LoaderKind, LoaderRef};
    use launcher_core::link::easytier::component::InstalledComponent;
    use launcher_core::link::easytier::nodes::EffectiveNodeRegion;
    use launcher_core::link::easytier::status::PeerStatus;
    use launcher_core::link::gate::auth::BoxFuture;
    use launcher_core::link::gate::frame::GatePlayerInfo;
    use launcher_core::link::gate::guest::{GuestGateError, GuestTerminationReason, WelcomeState};
    use launcher_core::link::manifest::PackManifest;
    use launcher_core::link::mc::status_ping::LanServerStatus;
    use launcher_core::link::room::{
        ComponentCheckError, ComponentChecker, GateBackend, GuestGateConnectRequest,
        GuestGateHandle, HostGateHandle, HostGateStartError, HostGateStartRequest, HostOpenParams,
        LanProber, LinkComponentState, LinkErrorCode, LinkPhase, LinkRole, LocalInstanceManifest,
        LocalPackScanner, RoomMachine, RoomMachineDeps, RoomTimingConfig, SharedHttpClients,
        SystemClock, TunnelBackend, TunnelHandle, TunnelStartRequest,
    };
    use launcher_core::net::build_client;
    use tokio::sync::Notify;
    use uuid::Uuid;

    use crate::link::LinkService;

    struct ConfigurableComponents {
        result: Mutex<Result<InstalledComponent, ComponentCheckError>>,
        delay: Duration,
        entered: Option<Arc<Notify>>,
    }

    impl ConfigurableComponents {
        fn ok() -> Self {
            Self {
                result: Mutex::new(Ok(InstalledComponent {
                    dir: PathBuf::from("fake-et"),
                    core_path: PathBuf::from("fake-et/core"),
                    cli_path: PathBuf::from("fake-et/cli"),
                })),
                delay: Duration::ZERO,
                entered: None,
            }
        }

        fn slow_ok(delay: Duration, entered: Arc<Notify>) -> Self {
            Self {
                result: Mutex::new(Ok(InstalledComponent {
                    dir: PathBuf::from("fake-et"),
                    core_path: PathBuf::from("fake-et/core"),
                    cli_path: PathBuf::from("fake-et/cli"),
                })),
                delay,
                entered: Some(entered),
            }
        }

        fn err(err: ComponentCheckError) -> Self {
            Self {
                result: Mutex::new(Err(err)),
                delay: Duration::ZERO,
                entered: None,
            }
        }
    }

    impl ComponentChecker for ConfigurableComponents {
        fn verify<'a>(&'a self) -> BoxFuture<'a, Result<InstalledComponent, ComponentCheckError>> {
            let res = self.result.lock().unwrap().clone();
            let delay = self.delay;
            let entered = self.entered.clone();
            Box::pin(async move {
                if let Some(notify) = entered {
                    notify.notify_one();
                }
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                res
            })
        }
    }

    struct ToggleProber {
        ok: Arc<AtomicBool>,
    }

    impl LanProber for ToggleProber {
        fn probe<'a>(
            &'a self,
            _port: u16,
            _timeout: Duration,
        ) -> BoxFuture<'a, Result<LanServerStatus, String>> {
            let ok = Arc::clone(&self.ok);
            Box::pin(async move {
                if ok.load(Ordering::Acquire) {
                    Ok(LanServerStatus {
                        protocol_version: 765,
                        version_name: "1.20.4".to_owned(),
                        players_online: 1,
                        players_max: 8,
                        description: "World".to_owned(),
                    })
                } else {
                    Err("connection refused".to_owned())
                }
            })
        }
    }

    struct FakeTunnelHandle {
        stopped: Arc<AtomicBool>,
        forward_port: Option<u16>,
    }

    impl TunnelHandle for FakeTunnelHandle {
        fn rpc_port(&self) -> u16 {
            32000
        }
        fn hostname(&self) -> &str {
            "lumi-test"
        }
        fn forward_port(&self) -> Option<u16> {
            self.forward_port
        }
        fn poll_alive(&mut self) -> Result<bool, String> {
            Ok(true)
        }
        fn query_peers<'a>(&'a self) -> BoxFuture<'a, Result<Vec<PeerStatus>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn query_routes<'a>(&'a self) -> BoxFuture<'a, Result<Vec<PeerStatus>, String>> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn stop(self: Box<Self>) -> BoxFuture<'static, Result<(), String>> {
            Box::pin(async move {
                self.stopped.store(true, Ordering::Relaxed);
                Ok(())
            })
        }
    }

    struct FakeTunnelBackend {
        stopped: Arc<AtomicBool>,
        delay: Duration,
        entered: Option<Arc<Notify>>,
    }

    impl TunnelBackend for FakeTunnelBackend {
        fn start_tunnel<'a>(
            &'a self,
            req: TunnelStartRequest,
        ) -> BoxFuture<'a, Result<Box<dyn TunnelHandle>, String>> {
            let stopped = Arc::clone(&self.stopped);
            let delay = self.delay;
            let entered = self.entered.clone();
            let is_guest = !matches!(
                req.role,
                launcher_core::link::easytier::args::EasyTierRole::Host { .. }
            );
            Box::pin(async move {
                if let Some(notify) = entered {
                    notify.notify_one();
                }
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                Ok(Box::new(FakeTunnelHandle {
                    stopped,
                    forward_port: if is_guest { Some(33000) } else { None },
                }) as Box<dyn TunnelHandle>)
            })
        }
    }

    struct FakeHostGateHandle {
        port: u16,
        players: Arc<Mutex<Vec<GatePlayerInfo>>>,
        kicked: Arc<Mutex<Vec<Uuid>>>,
    }

    impl HostGateHandle for FakeHostGateHandle {
        fn local_port(&self) -> u16 {
            self.port
        }
        fn set_lan_port(&self, _port: Option<u16>) {}
        fn update_manifest(&self, _manifest: PackManifest) {}
        fn players_snapshot(&self) -> Vec<GatePlayerInfo> {
            self.players.lock().unwrap().clone()
        }
        fn kick_player(&self, uuid: Uuid) -> bool {
            let mut players = self.players.lock().unwrap();
            let before = players.len();
            players.retain(|player| player.uuid != uuid);
            if players.len() < before {
                self.kicked.lock().unwrap().push(uuid);
                true
            } else {
                false
            }
        }
        fn shutdown(self: Box<Self>) -> BoxFuture<'static, ()> {
            Box::pin(async {})
        }
    }

    struct FakeGuestGateHandle;

    impl GuestGateHandle for FakeGuestGateHandle {
        fn local_proxy_port(&self) -> u16 {
            25570
        }
        fn set_rpc_port(&self, _port: u16) {}
        fn welcome_state(&self) -> WelcomeState {
            WelcomeState {
                host_name: "Host".to_owned(),
                host_et_hostname: Some("lumi-host".to_owned()),
                manifest: PackManifest {
                    game_version: "1.20.4".to_owned(),
                    protocol_version: Some(765),
                    loader: None,
                    mods: Vec::new(),
                },
                players: Vec::new(),
                host_away: false,
            }
        }
        fn termination_reason(&self) -> Option<GuestTerminationReason> {
            None
        }
        fn is_control_alive(&self) -> bool {
            true
        }
        fn reconnect<'a>(
            &'a self,
            _cancel: &'a tokio_util::sync::CancellationToken,
        ) -> BoxFuture<'a, Result<WelcomeState, GuestGateError>> {
            Box::pin(async { Err(GuestGateError::RoomClosed) })
        }
        fn leave(self: Box<Self>) -> BoxFuture<'static, ()> {
            Box::pin(async {})
        }
    }

    struct FakeGateBackend {
        players: Arc<Mutex<Vec<GatePlayerInfo>>>,
        kicked: Arc<Mutex<Vec<Uuid>>>,
    }

    impl FakeGateBackend {
        fn empty() -> Self {
            Self {
                players: Arc::new(Mutex::new(Vec::new())),
                kicked: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl GateBackend for FakeGateBackend {
        fn start_host<'a>(
            &'a self,
            request: HostGateStartRequest,
        ) -> BoxFuture<'a, Result<Box<dyn HostGateHandle>, HostGateStartError>> {
            let players = Arc::clone(&self.players);
            let kicked = Arc::clone(&self.kicked);
            Box::pin(async move {
                Ok(Box::new(FakeHostGateHandle {
                    port: request.gate_port,
                    players,
                    kicked,
                }) as Box<dyn HostGateHandle>)
            })
        }
        fn connect_guest<'a>(
            &'a self,
            _req: GuestGateConnectRequest,
        ) -> BoxFuture<'a, Result<Box<dyn GuestGateHandle>, GuestGateError>> {
            Box::pin(async { Ok(Box::new(FakeGuestGateHandle) as Box<dyn GuestGateHandle>) })
        }
    }

    struct FakeScanner;

    impl LocalPackScanner for FakeScanner {
        fn scan_local_manifests<'a>(
            &'a self,
            _target_game_version: &'a str,
            _target_loader_kind: Option<LoaderKind>,
        ) -> BoxFuture<'a, Vec<LocalInstanceManifest>> {
            Box::pin(async { Vec::new() })
        }
        fn build_host_manifest<'a>(
            &'a self,
            _dir: &'a Path,
            config: &'a InstanceConfig,
            protocol_version: Option<i32>,
        ) -> BoxFuture<'a, Result<PackManifest, String>> {
            Box::pin(async move {
                Ok(PackManifest {
                    game_version: config.game_version.clone(),
                    protocol_version,
                    loader: config.loader.clone(),
                    mods: Vec::new(),
                })
            })
        }
    }

    struct DummyJoiner;

    impl launcher_core::link::gate::guest::SessionJoiner for DummyJoiner {
        fn identity(&self) -> launcher_core::link::gate::guest::GuestJoinIdentity {
            launcher_core::link::gate::guest::GuestJoinIdentity {
                uuid: Uuid::nil(),
                name: "Guest".to_owned(),
            }
        }

        fn join<'a>(
            &'a self,
            _room_binding: &'a launcher_core::link::code::GateBinding,
            _host_nonce: &'a launcher_core::link::gate::frame::Nonce32,
            _guest_nonce: &'a launcher_core::link::gate::frame::Nonce32,
            _cancel: &'a tokio_util::sync::CancellationToken,
        ) -> BoxFuture<'a, Result<(), launcher_core::auth::session_server::SessionServerError>>
        {
            Box::pin(async { Ok(()) })
        }
    }

    fn host_params(lan_port: Option<u16>) -> HostOpenParams {
        HostOpenParams {
            host_name: "HostPlayer".to_owned(),
            instance_id: "inst-1".to_owned(),
            instance_dir: PathBuf::from("inst-1"),
            instance_config: InstanceConfig::new(
                "TestPack",
                "1.20.4",
                Some(LoaderRef {
                    kind: LoaderKind::Fabric,
                    version: "0.15.11".to_owned(),
                }),
            ),
            lan_port,
            lan_manual: lan_port.is_some(),
            settings: LinkSettings::default(),
            node_region: EffectiveNodeRegion::Global,
            lumi_version: "0.9.4".to_owned(),
        }
    }

    fn build_service(
        data_dir: PathBuf,
        components: Arc<dyn ComponentChecker>,
        probe_ok: Arc<AtomicBool>,
        tunnel_delay: Duration,
        tunnel_entered: Option<Arc<Notify>>,
    ) -> (Arc<LinkService>, Arc<AtomicBool>) {
        let http = build_client().expect("测试 HTTP 客户端初始化");
        let clients = SharedHttpClients::new(http.clone(), http);
        let stopped = Arc::new(AtomicBool::new(false));
        let deps = RoomMachineDeps {
            clock: Arc::new(SystemClock),
            components,
            prober: Arc::new(ToggleProber { ok: probe_ok }),
            tunnel: Arc::new(FakeTunnelBackend {
                stopped: Arc::clone(&stopped),
                delay: tunnel_delay,
                entered: tunnel_entered,
            }),
            gate: Arc::new(FakeGateBackend::empty()),
            scanner: Arc::new(FakeScanner),
            timing: RoomTimingConfig {
                route_wait_timeout: Duration::from_millis(50),
                route_poll_interval: Duration::from_millis(5),
                ..RoomTimingConfig::default()
            },
        };
        let service = Arc::new(LinkService::new_for_test(
            data_dir,
            clients,
            RoomMachine::new(deps),
        ));
        (service, stopped)
    }

    #[tokio::test]
    async fn open_host_composes_component_info_and_advances_revision() {
        let probe_ok = Arc::new(AtomicBool::new(true));
        let (service, _) = build_service(
            PathBuf::from("data"),
            Arc::new(ConfigurableComponents::ok()),
            probe_ok,
            Duration::ZERO,
            None,
        );
        service.update_component(|c| {
            c.state = LinkComponentState::Missing;
        });

        let before_rev = service.snapshot().revision;
        let snap = service
            .open_host(host_params(Some(51234)))
            .await
            .expect("带有效端口开房应成功");

        assert_eq!(snap.role, LinkRole::Host);
        assert_eq!(snap.phase, LinkPhase::Ready);
        assert!(snap.room_code.is_some());
        assert_eq!(snap.component.state, LinkComponentState::Installed);
        assert!(snap.revision > before_rev);
        assert_eq!(service.snapshot().revision, snap.revision);

        service.close_host().await.expect("清理测试房间");
    }

    #[tokio::test]
    async fn close_host_interrupts_inflight_open_host_and_returns_idle() {
        let probe_ok = Arc::new(AtomicBool::new(true));
        let entered = Arc::new(Notify::new());
        let (service, _) = build_service(
            PathBuf::from("data"),
            Arc::new(ConfigurableComponents::slow_ok(
                Duration::from_secs(5),
                Arc::clone(&entered),
            )),
            probe_ok,
            Duration::ZERO,
            None,
        );

        let service_for_open = Arc::clone(&service);
        let open_task =
            tokio::spawn(async move { service_for_open.open_host(host_params(None)).await });

        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .expect("慢开房应及时进入组件校验阶段");

        let close_start = Instant::now();
        let closed = service
            .close_host()
            .await
            .expect("关闭房间应迅速打断在途开房");
        assert!(
            close_start.elapsed() < Duration::from_millis(500),
            "close_host 不应卡等待慢组件校验结束：{:?}",
            close_start.elapsed()
        );
        assert_eq!(closed.role, LinkRole::Idle);
        assert_eq!(closed.phase, LinkPhase::Idle);

        let open_res = tokio::time::timeout(Duration::from_millis(500), open_task)
            .await
            .expect("在途开房任务应退出")
            .expect("任务不应 panic");
        if let Ok(snap) = open_res {
            assert_eq!(snap.role, LinkRole::Idle);
            assert_eq!(snap.phase, LinkPhase::Idle);
        }
        assert_eq!(service.snapshot().role, LinkRole::Idle);
        assert_eq!(service.snapshot().phase, LinkPhase::Idle);
    }

    #[tokio::test]
    async fn set_host_lan_port_transitions_waiting_or_away_to_ready_and_keeps_room_on_probe_failure()
     {
        let probe_ok = Arc::new(AtomicBool::new(true));
        let (service, _) = build_service(
            PathBuf::from("data"),
            Arc::new(ConfigurableComponents::ok()),
            Arc::clone(&probe_ok),
            Duration::ZERO,
            None,
        );

        let waiting = service
            .open_host(host_params(None))
            .await
            .expect("未传端口时开房应进入 WaitingLan");
        assert_eq!(waiting.phase, LinkPhase::WaitingLan);
        let room_code = waiting.room_code.clone().expect("房间码应存在");

        // 设置 0 端口与探活失败均保持原房间在等待态，且返回 LanNotOpen
        let zero_err = service
            .set_host_lan_port(0)
            .await
            .expect_err("端口 0 应拒绝");
        assert_eq!(zero_err.code, LinkErrorCode::LanNotOpen);

        probe_ok.store(false, Ordering::Release);
        let probe_err = service
            .set_host_lan_port(51234)
            .await
            .expect_err("探活失败应返回 LanNotOpen");
        assert_eq!(probe_err.code, LinkErrorCode::LanNotOpen);
        assert_eq!(service.snapshot().role, LinkRole::Host);
        assert_eq!(service.snapshot().phase, LinkPhase::WaitingLan);
        assert_eq!(
            service.snapshot().room_code.as_deref(),
            Some(room_code.as_str())
        );

        // 手动补填有效端口后立即切到 Ready
        probe_ok.store(true, Ordering::Release);
        let ready = service
            .set_host_lan_port(51234)
            .await
            .expect("有效端口应切换至 Ready");
        assert_eq!(ready.phase, LinkPhase::Ready);
        assert_eq!(ready.lan_offer.as_ref().map(|o| o.port), Some(51234));
        assert_eq!(ready.lan_offer.as_ref().map(|o| o.manual), Some(true));

        // 切入 HostAway 后再手动填入新端口也能恢复 Ready 且房间码不变
        service.observe_game_state("inst-1", &launcher_core::launch::GameState::MainMenu);
        for _ in 0..30 {
            if service.snapshot().phase == LinkPhase::HostAway {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(service.snapshot().phase, LinkPhase::HostAway);

        let recovered = service
            .set_host_lan_port(51235)
            .await
            .expect("HostAway 手动填新端口应恢复 Ready");
        assert_eq!(recovered.phase, LinkPhase::Ready);
        assert_eq!(recovered.lan_offer.as_ref().map(|o| o.port), Some(51235));
        assert_eq!(recovered.room_code.as_deref(), Some(room_code.as_str()));

        service.close_host().await.expect("清理测试房间");
    }

    #[tokio::test]
    async fn close_host_rejects_guest_role() {
        // 先构造只用虚假隧道做不到访客直通的纯状态机场景，测试以实际访客房间为准
        // 通过直连本地虚拟隧道与门禁打开访客状态
        let http = build_client().expect("测试 HTTP 客户端初始化");
        let clients = SharedHttpClients::new(http.clone(), http);
        let stopped = Arc::new(AtomicBool::new(false));
        struct GuestRouteTunnelHandle(Arc<AtomicBool>);
        impl TunnelHandle for GuestRouteTunnelHandle {
            fn rpc_port(&self) -> u16 {
                32000
            }
            fn hostname(&self) -> &str {
                "lumi-guest"
            }
            fn forward_port(&self) -> Option<u16> {
                Some(33000)
            }
            fn poll_alive(&mut self) -> Result<bool, String> {
                Ok(true)
            }
            fn query_peers<'a>(&'a self) -> BoxFuture<'a, Result<Vec<PeerStatus>, String>> {
                Box::pin(async { Ok(Vec::new()) })
            }
            fn query_routes<'a>(&'a self) -> BoxFuture<'a, Result<Vec<PeerStatus>, String>> {
                Box::pin(async {
                    Ok(vec![
                        PeerStatus {
                            hostname: "lumi-local".to_owned(),
                            ipv4: Some("10.126.126.2".to_owned()),
                            connection:
                                launcher_core::link::easytier::status::ConnectionKind::Local,
                            latency_ms: None,
                            hops: Some(0),
                            tunnel_proto: None,
                            next_hop_hostname: Some("Local".to_owned()),
                        },
                        PeerStatus {
                            hostname: "lumi-host".to_owned(),
                            ipv4: Some("10.126.126.1".to_owned()),
                            connection:
                                launcher_core::link::easytier::status::ConnectionKind::Direct,
                            latency_ms: Some(12),
                            hops: Some(1),
                            tunnel_proto: Some("tcp".to_owned()),
                            next_hop_hostname: None,
                        },
                    ])
                })
            }
            fn stop(self: Box<Self>) -> BoxFuture<'static, Result<(), String>> {
                Box::pin(async move {
                    self.0.store(true, Ordering::Relaxed);
                    Ok(())
                })
            }
        }
        struct GuestRouteTunnelBackend(Arc<AtomicBool>);
        impl TunnelBackend for GuestRouteTunnelBackend {
            fn start_tunnel<'a>(
                &'a self,
                _req: TunnelStartRequest,
            ) -> BoxFuture<'a, Result<Box<dyn TunnelHandle>, String>> {
                let stopped = Arc::clone(&self.0);
                Box::pin(async move {
                    Ok(Box::new(GuestRouteTunnelHandle(stopped)) as Box<dyn TunnelHandle>)
                })
            }
        }

        let deps = RoomMachineDeps {
            clock: Arc::new(SystemClock),
            components: Arc::new(ConfigurableComponents::ok()),
            prober: Arc::new(ToggleProber {
                ok: Arc::new(AtomicBool::new(true)),
            }),
            tunnel: Arc::new(GuestRouteTunnelBackend(Arc::clone(&stopped))),
            gate: Arc::new(FakeGateBackend::empty()),
            scanner: Arc::new(FakeScanner),
            timing: RoomTimingConfig::default(),
        };
        let mut machine = RoomMachine::new(deps);
        let code = launcher_core::link::code::RoomCode::generate(41000)
            .expect("生成测试房间码")
            .format();
        machine
            .join_guest(launcher_core::link::room::GuestJoinParams {
                room_code: code,
                account_uuid: Uuid::new_v4(),
                account_name: "GuestPlayer".to_owned(),
                settings: LinkSettings::default(),
                node_region: EffectiveNodeRegion::Global,
                lumi_version: "0.9.4".to_owned(),
                joiner: Arc::new(DummyJoiner),
            })
            .await
            .expect("进入测试访客房间");
        let service = LinkService::new_for_test(PathBuf::from("data"), clients, machine);

        let err = service
            .close_host()
            .await
            .expect_err("访客状态下调用 close_host 应被拒绝");
        assert_eq!(err.code, LinkErrorCode::GateRejected);
        assert_eq!(service.snapshot().role, LinkRole::Guest);
        assert!(!stopped.load(Ordering::Relaxed));

        let kick_err = service
            .kick_player(Uuid::new_v4())
            .await
            .expect_err("访客状态下调用 kick_player 应被拒绝");
        assert_eq!(kick_err.code, LinkErrorCode::GateRejected);

        service.shutdown(Duration::from_secs(1)).await;
    }

    #[tokio::test]
    async fn open_host_component_error_refreshes_component_state() {
        let dir = tempfile::tempdir().expect("创建临时数据目录");
        let probe_ok = Arc::new(AtomicBool::new(true));
        let (service, _) = build_service(
            dir.path().to_path_buf(),
            Arc::new(ConfigurableComponents::err(ComponentCheckError::Missing)),
            probe_ok,
            Duration::ZERO,
            None,
        );
        service.update_component(|c| {
            c.state = LinkComponentState::Installed;
        });

        let err = service
            .open_host(host_params(None))
            .await
            .expect_err("缺少组件时开房应失败");
        assert_eq!(err.code, LinkErrorCode::ComponentMissing);
        assert_eq!(
            service.snapshot().component.state,
            LinkComponentState::Missing
        );
    }

    #[tokio::test]
    async fn kick_player_validates_uuid_role_and_removes_member_immediately() {
        assert_eq!(
            super::parse_kick_uuid("not-a-uuid").unwrap_err().code,
            LinkErrorCode::GateRejected
        );
        assert_eq!(
            super::parse_kick_uuid(&Uuid::nil().to_string())
                .unwrap_err()
                .code,
            LinkErrorCode::GateRejected
        );
        let target_uuid = Uuid::new_v4();
        assert_eq!(
            super::parse_kick_uuid(&format!(" {} ", target_uuid)).expect("合法 UUID 应通过"),
            target_uuid
        );

        let players = Arc::new(Mutex::new(vec![GatePlayerInfo {
            uuid: target_uuid,
            name: "GuestAlice".to_owned(),
            et_hostname: "lumi-alice".to_owned(),
            online: true,
        }]));
        let kicked = Arc::new(Mutex::new(Vec::new()));
        let http = build_client().expect("测试 HTTP 客户端初始化");
        let clients = SharedHttpClients::new(http.clone(), http);
        let deps = RoomMachineDeps {
            clock: Arc::new(SystemClock),
            components: Arc::new(ConfigurableComponents::ok()),
            prober: Arc::new(ToggleProber {
                ok: Arc::new(AtomicBool::new(true)),
            }),
            tunnel: Arc::new(FakeTunnelBackend {
                stopped: Arc::new(AtomicBool::new(false)),
                delay: Duration::ZERO,
                entered: None,
            }),
            gate: Arc::new(FakeGateBackend {
                players: Arc::clone(&players),
                kicked: Arc::clone(&kicked),
            }),
            scanner: Arc::new(FakeScanner),
            timing: RoomTimingConfig {
                status_poll_interval: Duration::ZERO,
                ..RoomTimingConfig::default()
            },
        };
        let service =
            LinkService::new_for_test(PathBuf::from("data"), clients, RoomMachine::new(deps));

        let idle_err = service
            .kick_player(target_uuid)
            .await
            .expect_err("空闲态不应允许踢人");
        assert_eq!(idle_err.code, LinkErrorCode::GateRejected);

        service
            .open_host(host_params(Some(51234)))
            .await
            .expect("测试开房成功");
        service.spawn_ticker();

        // 等待一轮轮询将 GuestAlice 合并进快照，再调用 kick_player
        for _ in 0..50 {
            if service.snapshot().players.len() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert_eq!(service.snapshot().players.len(), 1);

        let before_rev = service.snapshot().revision;
        let after_kick = service
            .kick_player(target_uuid)
            .await
            .expect("房主踢人应成功");
        assert!(after_kick.players.is_empty());
        assert!(after_kick.revision > before_rev);
        assert_eq!(kicked.lock().unwrap().as_slice(), &[target_uuid]);

        service.close_host().await.expect("清理测试房间");
    }
}
