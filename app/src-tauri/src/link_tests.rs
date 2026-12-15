use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use launcher_core::config::LinkSettings;
use launcher_core::instance::{InstanceConfig, LoaderKind, LoaderRef};
use launcher_core::link::code::RoomSecrets;
use launcher_core::link::easytier::component::InstalledComponent;
use launcher_core::link::easytier::status::PeerStatus;
use launcher_core::link::gate::auth::BoxFuture;
use launcher_core::link::gate::frame::GatePlayerInfo;
use launcher_core::link::gate::guest::{GuestGateError, GuestTerminationReason, WelcomeState};
use launcher_core::link::manifest::PackManifest;
use launcher_core::link::mc::status_ping::LanServerStatus;
use launcher_core::link::room::{
    ComponentCheckError, ComponentChecker, GateBackend, GuestGateConnectRequest, GuestGateHandle,
    HostGateHandle, HostGateStartError, HostGateStartRequest, HostOpenParams, LanProber, LinkPhase,
    LinkRole, LocalInstanceManifest, LocalPackScanner, RoomMachine, RoomMachineDeps,
    RoomTimingConfig, SharedHttpClients, SystemClock, TunnelBackend, TunnelHandle,
    TunnelStartRequest,
};
use launcher_core::net::build_client;
use uuid::Uuid;

use super::*;

struct TestComponents {
    corrupt: Arc<AtomicBool>,
}
impl ComponentChecker for TestComponents {
    fn verify<'a>(&'a self) -> BoxFuture<'a, Result<InstalledComponent, ComponentCheckError>> {
        let corrupt = self.corrupt.load(Ordering::Relaxed);
        Box::pin(async move {
            if corrupt {
                return Err(ComponentCheckError::Corrupt("sha256 mismatch".to_owned()));
            }
            Ok(InstalledComponent {
                dir: PathBuf::from("fake-et"),
                core_path: PathBuf::from("fake-et/core"),
                cli_path: PathBuf::from("fake-et/cli"),
            })
        })
    }
}

struct TestProber;
impl LanProber for TestProber {
    fn probe<'a>(
        &'a self,
        _port: u16,
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<LanServerStatus, String>> {
        Box::pin(async {
            Ok(LanServerStatus {
                protocol_version: 765,
                version_name: "1.20.4".to_owned(),
                players_online: 1,
                players_max: 8,
                description: "World".to_owned(),
            })
        })
    }
}

struct TestTunnelHandle {
    stopped: Arc<AtomicBool>,
    crashed: Arc<AtomicBool>,
}
impl TunnelHandle for TestTunnelHandle {
    fn rpc_port(&self) -> u16 {
        32000
    }
    fn hostname(&self) -> &str {
        "lumi-test"
    }
    fn forward_port(&self) -> Option<u16> {
        None
    }
    fn poll_alive(&mut self) -> Result<bool, String> {
        Ok(!self.crashed.load(Ordering::Relaxed))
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

struct TestTunnelBackend {
    stopped: Arc<AtomicBool>,
    crashed: Arc<AtomicBool>,
}
impl TunnelBackend for TestTunnelBackend {
    fn start_tunnel<'a>(
        &'a self,
        _req: TunnelStartRequest,
    ) -> BoxFuture<'a, Result<Box<dyn TunnelHandle>, String>> {
        let stopped = Arc::clone(&self.stopped);
        let crashed = Arc::clone(&self.crashed);
        Box::pin(async move {
            Ok(Box::new(TestTunnelHandle { stopped, crashed }) as Box<dyn TunnelHandle>)
        })
    }
}

struct TestHostGateHandle(u16);
impl HostGateHandle for TestHostGateHandle {
    fn local_port(&self) -> u16 {
        self.0
    }
    fn set_lan_port(&self, _port: Option<u16>) {}
    fn update_manifest(&self, _manifest: PackManifest) {}
    fn players_snapshot(&self) -> Vec<GatePlayerInfo> {
        Vec::new()
    }
    fn kick_player(&self, _uuid: Uuid) -> bool {
        false
    }
    fn shutdown(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }
}

struct DummyGuestGateHandle;
impl GuestGateHandle for DummyGuestGateHandle {
    fn local_proxy_port(&self) -> u16 {
        0
    }
    fn set_rpc_port(&self, _port: u16) {}
    fn welcome_state(&self) -> WelcomeState {
        unreachable!("not used in LinkService host tests")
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

struct TestGateBackend;
impl GateBackend for TestGateBackend {
    fn start_host<'a>(
        &'a self,
        request: HostGateStartRequest,
    ) -> BoxFuture<'a, Result<Box<dyn HostGateHandle>, HostGateStartError>> {
        Box::pin(async move {
            Ok(Box::new(TestHostGateHandle(request.gate_port)) as Box<dyn HostGateHandle>)
        })
    }
    fn connect_guest<'a>(
        &'a self,
        _req: GuestGateConnectRequest,
    ) -> BoxFuture<'a, Result<Box<dyn GuestGateHandle>, GuestGateError>> {
        Box::pin(async { Ok(Box::new(DummyGuestGateHandle) as Box<dyn GuestGateHandle>) })
    }
}

struct TestScanner;
impl LocalPackScanner for TestScanner {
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

fn build_test_service() -> (LinkService, Arc<AtomicBool>) {
    let faults = build_test_service_with_faults();
    (faults.service, faults.stopped)
}

/// 测试用的联机服务，外加三个开关：隧道停过、组件哈希不对、隧道崩溃。
struct FaultyService {
    service: LinkService,
    stopped: Arc<AtomicBool>,
    corrupt: Arc<AtomicBool>,
    crashed: Arc<AtomicBool>,
}

fn build_test_service_with_faults() -> FaultyService {
    let http = build_client().expect("测试 HTTP 客户端初始化");
    let clients = SharedHttpClients::new(http.clone(), http);
    let stopped = Arc::new(AtomicBool::new(false));
    let corrupt = Arc::new(AtomicBool::new(false));
    let crashed = Arc::new(AtomicBool::new(false));
    let deps = RoomMachineDeps {
        clock: Arc::new(SystemClock),
        components: Arc::new(TestComponents {
            corrupt: Arc::clone(&corrupt),
        }),
        prober: Arc::new(TestProber),
        tunnel: Arc::new(TestTunnelBackend {
            stopped: Arc::clone(&stopped),
            crashed: Arc::clone(&crashed),
        }),
        gate: Arc::new(TestGateBackend),
        scanner: Arc::new(TestScanner),
        timing: RoomTimingConfig::default(),
    };
    let _keep_type_import: Option<RoomSecrets> = None;
    let service =
        LinkService::from_parts(PathBuf::from("data"), clients, RoomMachine::new(deps), None);
    FaultyService {
        service,
        stopped,
        corrupt,
        crashed,
    }
}

async fn open_test_host(service: &LinkService) {
    let params = HostOpenParams {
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
        lan_port: None,
        lan_manual: false,
        settings: LinkSettings::default(),
        node_region: launcher_core::link::easytier::nodes::EffectiveNodeRegion::Global,
        lumi_version: "0.9.4".to_owned(),
    };
    service
        .machine
        .lock()
        .await
        .open_host(params)
        .await
        .expect("测试开房成功");
}

#[tokio::test]
async fn observes_lan_logs_main_menu_exit_and_shuts_down_within_timeout() {
    let (service, stopped) = build_test_service();
    service.spawn_ticker();

    // 普通日志与聊天行均忽略，不修改快照
    service.observe_game_log("inst-1", "Loading resources...");
    service.observe_game_log("inst-1", "[CHAT] Started on port 25565");
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(service.machine.lock().await.snapshot().lan_offer.is_none());

    // 空闲态捕获真实局域网开放日志 -> 写入 lan_offer
    service.observe_game_log("inst-1", "Started serving on 51234");
    for _ in 0..20 {
        if service
            .machine
            .lock()
            .await
            .snapshot()
            .lan_offer
            .as_ref()
            .is_some_and(|o| o.port == 51234)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        service
            .machine
            .lock()
            .await
            .snapshot()
            .lan_offer
            .map(|o| o.port),
        Some(51234)
    );

    // 开房后自动就绪，进入主菜单切 HostAway，进程退出即自动关房
    open_test_host(&service).await;
    assert_eq!(
        service.machine.lock().await.snapshot().phase,
        LinkPhase::Ready
    );

    service.observe_game_state("inst-1", &GameState::MainMenu);
    for _ in 0..20 {
        if service.machine.lock().await.snapshot().phase == LinkPhase::HostAway {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        service.machine.lock().await.snapshot().phase,
        LinkPhase::HostAway
    );

    service.observe_game_exit("inst-1");
    for _ in 0..20 {
        if service.machine.lock().await.snapshot().role == LinkRole::Idle {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(service.machine.lock().await.snapshot().role, LinkRole::Idle);
    assert!(stopped.load(Ordering::Relaxed));

    // 再次开房后测试 shutdown(2s) 能优雅关闭正在运行的房间和后台轮询协程
    stopped.store(false, Ordering::Relaxed);
    open_test_host(&service).await;
    service.shutdown(Duration::from_secs(2)).await;
    assert_eq!(service.machine.lock().await.snapshot().role, LinkRole::Idle);
    assert!(stopped.load(Ordering::Relaxed));
}

struct SlowProber {
    slow: Arc<AtomicBool>,
    entered: Arc<Notify>,
}
impl LanProber for SlowProber {
    fn probe<'a>(
        &'a self,
        _port: u16,
        _timeout: Duration,
    ) -> BoxFuture<'a, Result<LanServerStatus, String>> {
        let slow = Arc::clone(&self.slow);
        let entered = Arc::clone(&self.entered);
        Box::pin(async move {
            if slow.load(Ordering::Acquire) {
                entered.notify_one();
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Ok(LanServerStatus {
                protocol_version: 765,
                version_name: "1.20.4".to_owned(),
                players_online: 1,
                players_max: 8,
                description: "World".to_owned(),
            })
        })
    }
}

#[tokio::test]
async fn snapshot_reads_stay_lock_free_and_ops_interrupt_slow_tick_promptly() {
    let http = build_client().expect("测试 HTTP 客户端初始化");
    let clients = SharedHttpClients::new(http.clone(), http);
    let stopped = Arc::new(AtomicBool::new(false));
    let slow = Arc::new(AtomicBool::new(false));
    let probe_entered = Arc::new(Notify::new());

    let deps = RoomMachineDeps {
        clock: Arc::new(SystemClock),
        components: Arc::new(TestComponents {
            corrupt: Arc::new(AtomicBool::new(false)),
        }),
        prober: Arc::new(SlowProber {
            slow: Arc::clone(&slow),
            entered: Arc::clone(&probe_entered),
        }),
        tunnel: Arc::new(TestTunnelBackend {
            stopped: Arc::clone(&stopped),
            crashed: Arc::new(AtomicBool::new(false)),
        }),
        gate: Arc::new(TestGateBackend),
        scanner: Arc::new(TestScanner),
        timing: RoomTimingConfig {
            lan_probe_interval: Duration::from_millis(10),
            status_poll_interval: Duration::from_secs(60),
            ..RoomTimingConfig::default()
        },
    };
    let service =
        LinkService::from_parts(PathBuf::from("data"), clients, RoomMachine::new(deps), None);
    open_test_host(&service).await;
    assert!(
        service
            .machine
            .lock()
            .await
            .on_game_log("inst-1", "Started serving on 51234")
            .await
    );

    slow.store(true, Ordering::Release);
    service.spawn_ticker();

    // 等待后台 ticker 真正进入 5 秒慢探活并占住 machine 锁
    tokio::time::timeout(Duration::from_secs(3), probe_entered.notified())
        .await
        .expect("后台 ticker 应按时进入探活");
    assert!(
        service.machine.try_lock().is_err(),
        "慢探活期间 machine 互斥锁应已被占用"
    );

    // 1. 慢探活占锁期间，通过 watch 通道无锁读快照必须在 50ms 内返回
    let read_start = std::time::Instant::now();
    let snap = service.snapshot_rx.borrow().clone();
    assert!(read_start.elapsed() < Duration::from_millis(50));
    assert_eq!(snap.phase, LinkPhase::Ready);

    // 2. 游戏切回主菜单应通过 OpPriorityGuard 立即打断慢 tick 并抢到锁切入 HostAway
    let op_start = std::time::Instant::now();
    service.observe_game_state("inst-1", &GameState::MainMenu);
    let mut rx = service.snapshot_rx.clone();
    tokio::time::timeout(Duration::from_millis(300), async {
        loop {
            if rx.borrow().phase == LinkPhase::HostAway {
                break;
            }
            if rx.changed().await.is_err() {
                break;
            }
        }
    })
    .await
    .expect("业务操作应即时打断慢 tick 切到 HostAway");
    assert!(op_start.elapsed() < Duration::from_millis(300));

    // 3. 重新就绪并再次进入慢探活后，shutdown(2s) 必须立刻打断慢 tick 退出，不卡满 2 秒
    slow.store(false, Ordering::Release);
    assert!(
        service
            .machine
            .lock()
            .await
            .on_game_log("inst-1", "Started serving on 51234")
            .await
    );
    slow.store(true, Ordering::Release);
    service.tick_notify.notify_one();
    tokio::time::timeout(Duration::from_secs(3), probe_entered.notified())
        .await
        .expect("重新进入慢探活");

    let stop_start = std::time::Instant::now();
    service.shutdown(Duration::from_secs(2)).await;
    assert!(stop_start.elapsed() < Duration::from_millis(300));
    assert_eq!(service.snapshot_rx.borrow().role, LinkRole::Idle);
    assert!(stopped.load(Ordering::Relaxed));
}

#[tokio::test]
async fn idle_shutdown_exits_promptly_without_losing_wakeup() {
    for _ in 0..8 {
        let (service, _) = build_test_service();
        service.spawn_ticker();
        tokio::task::yield_now().await;
        let start = std::time::Instant::now();
        service.shutdown(Duration::from_secs(2)).await;
        assert!(
            start.elapsed() < Duration::from_millis(150),
            "空闲态 shutdown 不应丢唤醒并白等 2 秒超时"
        );
    }
}

#[tokio::test]
async fn snapshot_command_helper_reads_latest_state_even_while_machine_locked() {
    let (service, _) = build_test_service();
    assert!(
        service
            .machine
            .lock()
            .await
            .on_game_log("inst-1", "Started serving on 51234")
            .await
    );
    open_test_host(&service).await;

    let locked = service.machine.lock().await;
    assert!(service.machine.try_lock().is_err());

    let start = std::time::Instant::now();
    let snap = service.snapshot();
    assert!(start.elapsed() < Duration::from_millis(20));
    assert_eq!(snap.role, LinkRole::Host);
    assert_eq!(snap.phase, LinkPhase::Ready);
    assert!(snap.room_code.is_some());

    drop(locked);
    service.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn update_component_reads_lock_free_and_advances_revision_while_machine_locked() {
    let (service, _) = build_test_service();
    let locked = service.machine.lock().await;
    assert!(service.machine.try_lock().is_err());

    let before = service.snapshot();
    let start = std::time::Instant::now();
    service.update_component(|c| {
        c.state = LinkComponentState::Installed;
        c.watching_import = true;
        c.import_notice = Some("已导入压缩包".to_owned());
    });
    let after = service.snapshot();
    assert!(start.elapsed() < Duration::from_millis(20));
    assert_eq!(after.component.state, LinkComponentState::Installed);
    assert!(after.component.watching_import);
    assert_eq!(
        after.component.import_notice.as_deref(),
        Some("已导入压缩包")
    );
    assert!(after.revision > before.revision);

    drop(locked);
    service.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn ticker_refreshes_component_state_when_restart_recheck_fails() {
    let faults = build_test_service_with_faults();
    let service = &faults.service;
    service.update_component(|c| c.state = LinkComponentState::Installed);
    open_test_host(service).await;
    service.spawn_ticker();

    // 开房以后组件文件被换掉，隧道又崩了：重启前复核不通过，组件状态要马上刷新，界面才会出现重新下载
    faults.corrupt.store(true, Ordering::Relaxed);
    faults.crashed.store(true, Ordering::Relaxed);
    service.tick_notify.notify_one();
    for _ in 0..60 {
        if service.snapshot().component.state != LinkComponentState::Installed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let snap = service.snapshot();
    assert_eq!(
        snap.error.as_ref().map(|e| e.code),
        Some(LinkErrorCode::ComponentCorrupt)
    );
    assert_ne!(snap.component.state, LinkComponentState::Installed);
    service.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn format_diagnostics_exports_summary_and_redacts_secrets_and_paths() {
    let (service, _) = build_test_service();
    {
        let mut guard = service
            .diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.push("route_wait: ready in 120ms".to_owned());
        guard.push(
            r"leak LUMI-ABCD-EFGH-JKMN-PQRS from 203.0.113.42 in C:\Users\Alice\secret.txt"
                .to_owned(),
        );
    }

    let settings = LinkSettings {
        privacy_mode: true,
        direct_only: false,
        node_region: launcher_core::config::LinkNodeRegion::Auto,
        max_players: 6,
        custom_nodes: vec!["tcp://203.0.113.88:11010".to_owned()],
    };
    let report = service.format_diagnostics("0.10.2", false, &settings);

    assert!(report.contains("Lumi Link Diagnostics | v0.10.2"));
    assert!(report.contains("mode=Privacy"));
    assert!(report.contains("nodeRegion=Auto"));
    assert!(report.contains("customNodes=1"));
    assert!(report.contains("route_wait: ready in 120ms"));
    assert!(!report.contains("LUMI-ABCD-EFGH-JKMN-PQRS"));
    assert!(!report.contains("203.0.113.42"));
    assert!(!report.contains("203.0.113.88"));
    assert!(!report.contains("Alice"));
    service.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test]
async fn inspect_component_state_checks_single_components_easytier_subdir() {
    use launcher_core::link::easytier::component::{TargetPlatform, package_spec_for};

    let Ok(platform) = TargetPlatform::current() else {
        return;
    };
    let spec = package_spec_for(platform);
    let data_dir = tempfile::tempdir().unwrap();
    let comp_dir = component_dir(data_dir.path());
    std::fs::create_dir_all(&comp_dir).unwrap();

    // 目录为空 -> Missing
    assert_eq!(
        inspect_component_state(data_dir.path()).await,
        LinkComponentState::Missing
    );

    // 在 `<data_dir>/components/easytier/` 下放入必需文件 -> 应能定位到文件并判为 Corrupt，不能因双拼路径误判为 Missing
    for retained in spec.retained_files {
        std::fs::write(comp_dir.join(retained.file_name), b"dummy").unwrap();
    }
    assert_eq!(
        inspect_component_state(data_dir.path()).await,
        LinkComponentState::Corrupt
    );
}
