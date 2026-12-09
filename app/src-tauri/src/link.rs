//! 应用壳联机服务生命周期管理（状态机托管、零开销日志识别、命令暴露、事件推送与退出关闭）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use launcher_core::launch::GameState;
use launcher_core::link::easytier::component::component_dir;
use launcher_core::link::easytier::process::cleanup_stale_process;
use launcher_core::link::lan::detect_lan_port;
use launcher_core::link::room::{
    GameLifecycleEvent, LanOffer, LinkEndReason, LinkError, LinkPhase, LinkRole, LinkSnapshot,
    RealLocalPackScanner, RoomMachine, SharedHttpClients,
};
use launcher_core::net::HttpClient;
use launcher_core::paths::GameDir;
use tokio::sync::{Mutex as AsyncMutex, Notify, watch};
use tokio_util::sync::CancellationToken;

/// 托管联机房间状态机与 EasyTier 后台周期任务的应用壳服务。
pub struct LinkService {
    data_dir: PathBuf,
    clients: SharedHttpClients,
    machine: Arc<AsyncMutex<RoomMachine>>,
    snapshot_rx: watch::Receiver<LinkSnapshot>,
    tick_notify: Arc<Notify>,
    tick_cancel: Arc<Mutex<CancellationToken>>,
    op_cancel: Arc<Mutex<CancellationToken>>,
    pending_ops: Arc<AtomicUsize>,
    shutdown_flag: Arc<AtomicBool>,
    ticker_started: AtomicBool,
    emitter_started: AtomicBool,
    ticker_done: Arc<watch::Sender<bool>>,
}

#[derive(PartialEq, Eq)]
struct LinkKeyState {
    role: LinkRole,
    phase: LinkPhase,
    room_code: Option<String>,
    lan_offer: Option<LanOffer>,
    local_proxy_port: Option<u16>,
    error: Option<LinkError>,
    last_end: Option<LinkEndReason>,
}

impl LinkKeyState {
    fn from_snapshot(snap: &LinkSnapshot) -> Self {
        Self {
            role: snap.role,
            phase: snap.phase,
            room_code: snap.room_code.clone(),
            lan_offer: snap.lan_offer.clone(),
            local_proxy_port: snap.local_proxy_port,
            error: snap.error.clone(),
            last_end: snap.last_end,
        }
    }
}

struct OpPriorityGuard {
    pending_ops: Arc<AtomicUsize>,
    tick_notify: Arc<Notify>,
}

impl OpPriorityGuard {
    fn begin(service: &LinkService) -> Self {
        service.pending_ops.fetch_add(1, Ordering::AcqRel);
        service.interrupt_tick();
        Self {
            pending_ops: Arc::clone(&service.pending_ops),
            tick_notify: Arc::clone(&service.tick_notify),
        }
    }
}

impl Drop for OpPriorityGuard {
    fn drop(&mut self) {
        self.pending_ops.fetch_sub(1, Ordering::AcqRel);
        self.tick_notify.notify_one();
    }
}

impl LinkService {
    /// 构造生产联机服务（共享应用壳现有 `GameDir` 与双 HTTP 客户端）。
    pub fn new(
        data_dir: PathBuf,
        game_dir: Arc<Mutex<GameDir>>,
        client: HttpClient,
        auth_client: HttpClient,
    ) -> Self {
        let clients = SharedHttpClients::new(client, auth_client);
        let scanner = Arc::new(RealLocalPackScanner::new(Arc::new(move || {
            game_dir.lock().unwrap_or_else(|e| e.into_inner()).clone()
        })));
        let machine = RoomMachine::new_production(data_dir.clone(), clients.clone(), scanner);
        Self::from_parts(data_dir, clients, machine)
    }

    fn from_parts(data_dir: PathBuf, clients: SharedHttpClients, machine: RoomMachine) -> Self {
        let snapshot_rx = machine.subscribe();
        let (ticker_done, _) = watch::channel(false);
        Self {
            data_dir,
            clients,
            machine: Arc::new(AsyncMutex::new(machine)),
            snapshot_rx,
            tick_notify: Arc::new(Notify::new()),
            tick_cancel: Arc::new(Mutex::new(CancellationToken::new())),
            op_cancel: Arc::new(Mutex::new(CancellationToken::new())),
            pending_ops: Arc::new(AtomicUsize::new(0)),
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            ticker_started: AtomicBool::new(false),
            emitter_started: AtomicBool::new(false),
            ticker_done: Arc::new(ticker_done),
        }
    }

    /// 无锁读取当前联机状态快照（不等待状态机异步锁）。
    pub fn snapshot(&self) -> LinkSnapshot {
        self.snapshot_rx.borrow().clone()
    }

    fn interrupt_tick(&self) {
        self.tick_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel();
    }

    fn cancel_all_inflight(&self) {
        self.op_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel();
        self.interrupt_tick();
    }

    /// 启动时后台按 `running.json` 定点清理上次异常退出遗留的组件进程。
    pub fn spawn_startup_cleanup(&self) {
        let dir = component_dir(&self.data_dir);
        spawn_task(async move {
            match cleanup_stale_process(&dir, &dir).await {
                Ok(outcome) => {
                    tracing::debug!(?outcome, "启动时 EasyTier 残留进程检查完成");
                }
                Err(err) => {
                    tracing::warn!(%err, "启动时清理残留 EasyTier 进程失败");
                }
            }
        });
    }

    /// 启动状态机驱动循环：空闲时 0 Hz 零轮询阻塞等待唤醒，活跃态每秒推进一次状态机。
    pub fn spawn_ticker(&self) {
        if self.ticker_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let machine = Arc::clone(&self.machine);
        let snapshot_rx = self.snapshot_rx.clone();
        let tick_notify = Arc::clone(&self.tick_notify);
        let tick_cancel = Arc::clone(&self.tick_cancel);
        let pending_ops = Arc::clone(&self.pending_ops);
        let shutdown_flag = Arc::clone(&self.shutdown_flag);
        let ticker_done = Arc::clone(&self.ticker_done);
        spawn_task(async move {
            struct ExitSignal(Arc<watch::Sender<bool>>);
            impl Drop for ExitSignal {
                fn drop(&mut self) {
                    if let Err(err) = self.0.send(true) {
                        tracing::debug!(%err, "通知联机后台循环停止时通道已关闭");
                    }
                }
            }
            let _signal = ExitSignal(ticker_done);
            loop {
                if shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                let active = !matches!(snapshot_rx.borrow().role, LinkRole::Idle);
                if !active {
                    tick_notify.notified().await;
                    continue;
                }
                tokio::select! {
                    _ = tick_notify.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                if shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                if pending_ops.load(Ordering::Acquire) > 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                }
                let token = CancellationToken::new();
                *tick_cancel.lock().unwrap_or_else(|e| e.into_inner()) = token.clone();
                if shutdown_flag.load(Ordering::Acquire) || pending_ops.load(Ordering::Acquire) > 0
                {
                    token.cancel();
                    continue;
                }
                let mut guard = machine.lock().await;
                if shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                if guard.tick_cancellable(&token).await {
                    tracing::trace!("联机状态机定期轮询已更新快照");
                }
            }
        });
    }

    /// 零锁快路径扫描游戏日志正文，仅当命中局域网开放标记时异步投递给状态机。
    pub fn observe_game_log(&self, instance_id: &str, message: &str) {
        if self.shutdown_flag.load(Ordering::Acquire) || detect_lan_port(message).is_none() {
            return;
        }
        let op_guard = OpPriorityGuard::begin(self);
        let machine = Arc::clone(&self.machine);
        let tick_notify = Arc::clone(&self.tick_notify);
        let instance_id = instance_id.to_owned();
        let message = message.to_owned();
        spawn_task(async move {
            let changed = {
                let mut guard = machine.lock().await;
                guard.on_game_log(&instance_id, &message).await
            };
            drop(op_guard);
            if changed {
                tick_notify.notify_one();
            }
        });
    }

    /// 在游戏进入主菜单时通知状态机（房主切换 `HostAway`，空闲态清除过期提示）。
    pub fn observe_game_state(&self, instance_id: &str, game_state: &GameState) {
        if self.shutdown_flag.load(Ordering::Acquire) || !matches!(game_state, GameState::MainMenu)
        {
            return;
        }
        self.dispatch_game_event(instance_id, GameLifecycleEvent::MainMenu);
    }

    /// 在游戏进程退出时通知状态机（房主自动关房，访客留在房间内）。
    pub fn observe_game_exit(&self, instance_id: &str) {
        if self.shutdown_flag.load(Ordering::Acquire) {
            return;
        }
        self.dispatch_game_event(instance_id, GameLifecycleEvent::Exited);
    }

    fn dispatch_game_event(&self, instance_id: &str, event: GameLifecycleEvent) {
        let op_guard = OpPriorityGuard::begin(self);
        let machine = Arc::clone(&self.machine);
        let tick_notify = Arc::clone(&self.tick_notify);
        let instance_id = instance_id.to_owned();
        spawn_task(async move {
            let changed = {
                let mut guard = machine.lock().await;
                guard.on_game_event(&instance_id, event).await
            };
            drop(op_guard);
            if changed {
                tick_notify.notify_one();
            }
        });
    }

    /// 代理或 DoH 热重载后同步替换普通与认证 HTTP 客户端。
    pub fn update_clients(&self, general: HttpClient, auth: HttpClient) {
        self.clients.update(general, auth);
    }

    /// 系统代理变化时刷新普通 HTTP 客户端。
    pub fn update_general_client(&self, general: HttpClient) {
        self.clients.update_general(general);
    }

    /// 系统代理或热监听变化时刷新认证专用 HTTP 客户端。
    pub fn update_auth_client(&self, auth: HttpClient) {
        self.clients.update_auth(auth);
    }

    /// 退出前关闭联机房间并结束托管子进程，严格在给定超时内返回。
    pub async fn shutdown(&self, timeout: Duration) {
        self.shutdown_flag.store(true, Ordering::Release);
        self.cancel_all_inflight();
        self.tick_notify.notify_one();

        let machine = Arc::clone(&self.machine);
        let ticker_started = self.ticker_started.load(Ordering::Acquire);
        let mut done_rx = self.ticker_done.subscribe();

        let close_future = async move {
            if ticker_started && let Err(err) = done_rx.wait_for(|&stopped| stopped).await {
                tracing::debug!(%err, "等待联机后台循环停止时发生异常");
            }
            let mut guard = machine.lock().await;
            let closed = guard.close().await;
            tracing::debug!(phase = ?closed.phase, "应用退出时已清理联机服务状态");
        };

        if tokio::time::timeout(timeout, close_future).await.is_err() {
            tracing::warn!("退出清理联机服务超时，已放行主程序退出");
        }
    }

    /// 启动快照变化监听：空闲时阻塞在 watch 通道（0 Hz 零唤醒）；关键状态变化立即推送，其余变更最多每秒推一次。
    pub fn spawn_snapshot_emitter(&self, handle: tauri::AppHandle) {
        if self.emitter_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut rx = self.snapshot_rx.clone();
        let shutdown_flag = Arc::clone(&self.shutdown_flag);
        spawn_task(async move {
            let mut last_emit: Option<Instant> = None;
            let mut last_key: Option<LinkKeyState> = None;
            loop {
                if rx.changed().await.is_err() || shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                let mut snap = rx.borrow_and_update().clone();
                loop {
                    if shutdown_flag.load(Ordering::Acquire) {
                        return;
                    }
                    let key = LinkKeyState::from_snapshot(&snap);
                    let throttled = last_key.as_ref() == Some(&key)
                        && last_emit.is_some_and(|at| at.elapsed() < Duration::from_secs(1));
                    if !throttled {
                        break;
                    }
                    let remaining = last_emit
                        .map(|at| Duration::from_secs(1).saturating_sub(at.elapsed()))
                        .unwrap_or(Duration::ZERO);
                    tokio::select! {
                        _ = tokio::time::sleep(remaining) => {
                            snap = rx.borrow_and_update().clone();
                            break;
                        }
                        changed = rx.changed() => {
                            if changed.is_err() {
                                return;
                            }
                            snap = rx.borrow_and_update().clone();
                        }
                    }
                }
                if shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                last_key = Some(LinkKeyState::from_snapshot(&snap));
                last_emit = Some(Instant::now());
                crate::events::emit(&handle, crate::events::LinkUpdated(snap));
            }
        });
    }
}

/// 无锁获取当前联机状态快照（供前端挂载及窗口回到前台时对账）。
#[tauri::command]
#[specta::specta]
pub fn link_status(state: tauri::State<'_, crate::state::AppState>) -> LinkSnapshot {
    state.link.snapshot()
}

fn spawn_task(fut: impl std::future::Future<Output = ()> + Send + 'static) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
    } else {
        tauri::async_runtime::spawn(fut);
    }
}

#[cfg(test)]
mod tests {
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
        ComponentCheckError, ComponentChecker, GateBackend, GuestGateConnectRequest,
        GuestGateHandle, HostGateHandle, HostGateStartError, HostGateStartRequest, HostOpenParams,
        LanProber, LinkPhase, LinkRole, LocalInstanceManifest, LocalPackScanner, RoomMachine,
        RoomMachineDeps, RoomTimingConfig, SharedHttpClients, SystemClock, TunnelBackend,
        TunnelHandle, TunnelStartRequest,
    };
    use launcher_core::net::build_client;
    use uuid::Uuid;

    use super::*;

    struct TestComponents;
    impl ComponentChecker for TestComponents {
        fn verify<'a>(&'a self) -> BoxFuture<'a, Result<InstalledComponent, ComponentCheckError>> {
            Box::pin(async {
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

    struct TestTunnelBackend {
        stopped: Arc<AtomicBool>,
    }
    impl TunnelBackend for TestTunnelBackend {
        fn start_tunnel<'a>(
            &'a self,
            _req: TunnelStartRequest,
        ) -> BoxFuture<'a, Result<Box<dyn TunnelHandle>, String>> {
            let stopped = Arc::clone(&self.stopped);
            Box::pin(
                async move { Ok(Box::new(TestTunnelHandle { stopped }) as Box<dyn TunnelHandle>) },
            )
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
        let http = build_client().expect("测试 HTTP 客户端初始化");
        let clients = SharedHttpClients::new(http.clone(), http);
        let stopped = Arc::new(AtomicBool::new(false));
        let deps = RoomMachineDeps {
            clock: Arc::new(SystemClock),
            components: Arc::new(TestComponents),
            prober: Arc::new(TestProber),
            tunnel: Arc::new(TestTunnelBackend {
                stopped: Arc::clone(&stopped),
            }),
            gate: Arc::new(TestGateBackend),
            scanner: Arc::new(TestScanner),
            timing: RoomTimingConfig::default(),
        };
        let _keep_type_import: Option<RoomSecrets> = None;
        let service =
            LinkService::from_parts(PathBuf::from("data"), clients, RoomMachine::new(deps));
        (service, stopped)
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
            components: Arc::new(TestComponents),
            prober: Arc::new(SlowProber {
                slow: Arc::clone(&slow),
                entered: Arc::clone(&probe_entered),
            }),
            tunnel: Arc::new(TestTunnelBackend {
                stopped: Arc::clone(&stopped),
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
            LinkService::from_parts(PathBuf::from("data"), clients, RoomMachine::new(deps));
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
}
