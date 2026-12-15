//! 应用壳联机服务生命周期管理（状态机托管、零开销日志识别、命令暴露、事件推送与退出关闭）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use launcher_core::instance::LoaderKind;
use launcher_core::launch::GameState;
use launcher_core::link::easytier::component::{ComponentError, component_dir, verify_component};
use launcher_core::link::easytier::process::cleanup_stale_process;
use launcher_core::link::easytier::status::ConnectionKind;
use launcher_core::link::lan::detect_lan_port;
use launcher_core::link::room::{
    GameLifecycleEvent, GuestJoinParams, HostOpenParams, LanOffer, LinkComponentInfo,
    LinkComponentState, LinkEndReason, LinkError, LinkErrorCode, LinkPhase, LinkRole, LinkSnapshot,
    RealLocalPackScanner, RoomMachine, SharedHttpClients,
};
use launcher_core::net::{HttpClient, telemetry::TelemetryClient};
use launcher_core::paths::GameDir;
use tokio::sync::{Mutex as AsyncMutex, Notify, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// 托管联机房间状态机与 EasyTier 后台周期任务的应用壳服务。
pub struct LinkService {
    data_dir: PathBuf,
    clients: SharedHttpClients,
    machine: Arc<AsyncMutex<RoomMachine>>,
    snapshot_rx: watch::Receiver<LinkSnapshot>,
    diagnostics: Arc<Mutex<Vec<String>>>,
    component: Arc<Mutex<LinkComponentInfo>>,
    component_rev: Arc<AtomicU32>,
    component_notify: Arc<Notify>,
    tick_notify: Arc<Notify>,
    tick_cancel: Arc<Mutex<CancellationToken>>,
    op_cancel: Arc<Mutex<CancellationToken>>,
    import_watch_cancel: Arc<Mutex<CancellationToken>>,
    pending_ops: Arc<AtomicUsize>,
    join_preparing: Arc<AtomicBool>,
    shutdown_flag: Arc<AtomicBool>,
    ticker_started: AtomicBool,
    emitter_started: AtomicBool,
    ticker_done: Arc<watch::Sender<bool>>,
    avatars: Arc<crate::link_avatar::LinkAvatarCache>,
    telemetry: Option<Arc<TelemetryClient>>,
}

#[derive(PartialEq, Eq)]
struct LinkKeyState {
    role: LinkRole,
    phase: LinkPhase,
    room_code: Option<String>,
    lan_offer: Option<LanOffer>,
    local_proxy_port: Option<u16>,
    players_presence: Vec<(String, bool)>,
    error: Option<LinkError>,
    last_end: Option<LinkEndReason>,
    component_state: LinkComponentState,
    watching_import: bool,
    import_notice: Option<String>,
}

impl LinkKeyState {
    fn from_snapshot(snap: &LinkSnapshot) -> Self {
        Self {
            role: snap.role,
            phase: snap.phase,
            room_code: snap.room_code.clone(),
            lan_offer: snap.lan_offer.clone(),
            local_proxy_port: snap.local_proxy_port,
            players_presence: snap
                .players
                .iter()
                .map(|p| (p.uuid.clone(), p.online))
                .collect(),
            error: snap.error.clone(),
            last_end: snap.last_end,
            component_state: snap.component.state,
            watching_import: snap.component.watching_import,
            import_notice: snap.component.import_notice.clone(),
        }
    }
}

/// 访客加入房间前置正版认证阶段并发占位守卫（释放时自动清除标记）。
#[derive(Debug)]
pub(crate) struct GuestJoinAuthGuard {
    flag: Arc<AtomicBool>,
}

impl Drop for GuestJoinAuthGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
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
        telemetry: Option<Arc<TelemetryClient>>,
    ) -> Self {
        let clients = SharedHttpClients::new(client, auth_client);
        let scanner = Arc::new(RealLocalPackScanner::new(Arc::new(move || {
            game_dir.lock().unwrap_or_else(|e| e.into_inner()).clone()
        })));
        let machine = RoomMachine::new_production(data_dir.clone(), clients.clone(), scanner);
        Self::from_parts(data_dir, clients, machine, telemetry)
    }

    fn from_parts(
        data_dir: PathBuf,
        clients: SharedHttpClients,
        machine: RoomMachine,
        telemetry: Option<Arc<TelemetryClient>>,
    ) -> Self {
        let snapshot_rx = machine.subscribe();
        let diagnostics = machine.diagnostics_buffer();
        let (ticker_done, _) = watch::channel(false);
        Self {
            data_dir,
            clients,
            machine: Arc::new(AsyncMutex::new(machine)),
            snapshot_rx,
            diagnostics,
            component: Arc::new(Mutex::new(LinkComponentInfo::for_current_platform())),
            component_rev: Arc::new(AtomicU32::new(0)),
            component_notify: Arc::new(Notify::new()),
            tick_notify: Arc::new(Notify::new()),
            tick_cancel: Arc::new(Mutex::new(CancellationToken::new())),
            op_cancel: Arc::new(Mutex::new(CancellationToken::new())),
            import_watch_cancel: Arc::new(Mutex::new(CancellationToken::new())),
            pending_ops: Arc::new(AtomicUsize::new(0)),
            join_preparing: Arc::new(AtomicBool::new(false)),
            shutdown_flag: Arc::new(AtomicBool::new(false)),
            ticker_started: AtomicBool::new(false),
            emitter_started: AtomicBool::new(false),
            ticker_done: Arc::new(ticker_done),
            avatars: Arc::new(crate::link_avatar::LinkAvatarCache::new()),
            telemetry,
        }
    }

    #[cfg(test)]
    pub(crate) fn new_for_test(
        data_dir: PathBuf,
        clients: SharedHttpClients,
        machine: RoomMachine,
    ) -> Self {
        Self::from_parts(data_dir, clients, machine, None)
    }

    pub(crate) fn compose_snapshot(&self, base: &LinkSnapshot) -> LinkSnapshot {
        compose_snapshot_parts(base, &self.component, &self.component_rev)
    }

    /// 无锁读取当前联机状态快照（合并组件元数据且不等待状态机异步锁）。
    pub fn snapshot(&self) -> LinkSnapshot {
        self.compose_snapshot(&self.snapshot_rx.borrow())
    }

    /// 无锁导出经过全面脱敏的联机诊断摘要（供异常面板一键复制排查）。
    pub fn format_diagnostics(
        &self,
        app_version: &str,
        is_portable: bool,
        settings: &launcher_core::config::LinkSettings,
    ) -> String {
        let normalized = settings.clone().normalized();
        let mode = launcher_core::link::easytier::args::TunnelMode::from_flags(
            normalized.privacy_mode,
            normalized.direct_only,
        );
        let snap = self.snapshot();
        let diag_lines = self
            .diagnostics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let mut lines = vec![
            format!(
                "Lumi Link Diagnostics | v{app_version} | {} {} | portable={is_portable}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
            format!(
                "Component: {:?} v{} | Settings: mode={mode:?} privacy={} directOnly={} nodeRegion={:?} maxPlayers={} customNodes={}",
                snap.component.state,
                snap.component.version,
                normalized.privacy_mode,
                normalized.direct_only,
                normalized.node_region,
                normalized.max_players,
                normalized.custom_nodes.len()
            ),
            format!(
                "State: role={:?} phase={:?} lastEnd={:?} players={} rev={}",
                snap.role,
                snap.phase,
                snap.last_end,
                snap.players.len(),
                snap.revision
            ),
        ];

        if let Some(ref err) = snap.error {
            lines.push(format!("Error: {} - {}", err.code.as_str(), err.message));
        }
        lines.push("Recent events & EasyTier logs:".to_owned());
        if diag_lines.is_empty() {
            lines.push("  (none)".to_owned());
        } else {
            let start = diag_lines.len().saturating_sub(35);
            for entry in &diag_lines[start..] {
                lines.push(format!("  {entry}"));
            }
        }

        let joined = lines.join("\n");
        launcher_core::redact::sanitize_diagnostic_text(
            &joined,
            &launcher_core::redact::SanitizeOptions::default(),
        )
    }

    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// 通过有界内存缓存按正版 UUID 拉取 Mojang 官方玩家皮肤（未命中且失败时返回 `None`）。
    pub(crate) async fn resolve_player_avatar(&self, uuid: Uuid) -> Option<String> {
        let client = self.clients.auth();
        self.avatars
            .get_or_fetch(uuid, || {
                launcher_core::auth::skin::fetch_official_player_skin_data_url(&client, uuid)
            })
            .await
    }

    /// 更新当前组件安装与认领状态并触发前端增量推送。
    pub(crate) fn update_component(&self, mutate: impl FnOnce(&mut LinkComponentInfo)) {
        apply_component_update(
            &self.component,
            &self.component_rev,
            &self.component_notify,
            mutate,
        );
    }

    /// 重新检查磁盘上的 EasyTier 组件完整性并同步更新快照（已安装时清理认领等待提示）。
    pub(crate) async fn refresh_component_state(&self) -> LinkComponentState {
        refresh_component_parts(
            &self.data_dir,
            &self.component,
            &self.component_rev,
            &self.component_notify,
        )
        .await
    }

    /// 替换并返回全新的手动认领目录监听取消令牌，先中止上一轮监听。
    pub(crate) fn replace_import_watch_token(&self) -> CancellationToken {
        let next = CancellationToken::new();
        let child = next.clone();
        let previous = {
            let mut guard = self
                .import_watch_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *guard, next)
        };
        previous.cancel();
        child
    }

    /// 取消进行中的下载目录自动监测，并更新快照标记。
    pub(crate) fn cancel_import_watch(&self) {
        self.import_watch_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel();
        self.update_component(|info| {
            info.watching_import = false;
        });
    }

    pub(crate) fn replace_op_token(&self) -> CancellationToken {
        let next = CancellationToken::new();
        if self.shutdown_flag.load(Ordering::Acquire) {
            next.cancel();
        }
        let child = next.clone();
        let previous = {
            let mut guard = self.op_cancel.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::replace(&mut *guard, next)
        };
        previous.cancel();
        child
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

    /// 启动时后台检查本机 EasyTier 组件完整性，同步更新到快照。
    pub fn spawn_component_check(&self) {
        let data_dir = self.data_dir.clone();
        let component = Arc::clone(&self.component);
        let component_rev = Arc::clone(&self.component_rev);
        let component_notify = Arc::clone(&self.component_notify);
        spawn_task(async move {
            let state = inspect_component_state(&data_dir).await;
            apply_component_update(&component, &component_rev, &component_notify, |info| {
                info.state = state;
            });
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
        let data_dir = self.data_dir.clone();
        let component = Arc::clone(&self.component);
        let component_rev = Arc::clone(&self.component_rev);
        let component_notify = Arc::clone(&self.component_notify);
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
                let changed = guard.tick_cancellable(&token).await;
                // 隧道重启前复核组件没通过时，和开房、入房失败一样刷新组件状态，界面才会马上出现重新下载
                let component_failed = changed
                    && guard.snapshot().error.as_ref().is_some_and(|err| {
                        matches!(
                            err.code,
                            LinkErrorCode::ComponentMissing | LinkErrorCode::ComponentCorrupt
                        )
                    });
                drop(guard);
                if changed {
                    tracing::trace!("联机状态机定期轮询已更新快照");
                }
                if component_failed {
                    let refreshed = refresh_component_parts(
                        &data_dir,
                        &component,
                        &component_rev,
                        &component_notify,
                    )
                    .await;
                    tracing::debug!(?refreshed, "隧道重启前组件复核失败后已同步刷新组件状态");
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

    /// 以房主身份开启联机房间（支持在途被取消并同步刷新组件状态）。
    pub(crate) async fn open_host(
        &self,
        params: HostOpenParams,
    ) -> Result<LinkSnapshot, LinkError> {
        if self.snapshot_rx.borrow().role != LinkRole::Idle {
            return Err(LinkError::with_message(
                LinkErrorCode::GateRejected,
                "当前已在联机房间中，请先退出当前房间",
            ));
        }
        if self.join_preparing.load(Ordering::Acquire) {
            return Err(LinkError::with_message(
                LinkErrorCode::GateRejected,
                "当前正在加入联机房间，请稍候或先取消",
            ));
        }
        let op_guard = OpPriorityGuard::begin(self);
        let result = {
            let mut guard = self.machine.lock().await;
            if guard.is_active() {
                Err(LinkError::with_message(
                    LinkErrorCode::GateRejected,
                    "当前已在联机房间中，请先退出当前房间",
                ))
            } else if self.join_preparing.load(Ordering::Acquire) {
                Err(LinkError::with_message(
                    LinkErrorCode::GateRejected,
                    "当前正在加入联机房间，请稍候或先取消",
                ))
            } else {
                let token = self.replace_op_token();
                guard.open_host_cancellable(params, &token).await
            }
        };
        drop(op_guard);

        match result {
            Ok(base) => {
                if base.role == LinkRole::Host {
                    self.update_component(|info| {
                        info.state = LinkComponentState::Installed;
                        info.watching_import = false;
                        info.import_notice = None;
                    });
                }
                Ok(self.compose_snapshot(&base))
            }
            Err(err) => {
                if matches!(
                    err.code,
                    LinkErrorCode::ComponentMissing | LinkErrorCode::ComponentCorrupt
                ) {
                    let refreshed = self.refresh_component_state().await;
                    tracing::debug!(
                        ?refreshed,
                        code = err.code.as_str(),
                        "开房组件校验失败后已同步刷新组件状态"
                    );
                }
                Err(err)
            }
        }
    }

    /// 房主手动填入或修改局域网端口，保留原房间并在探活成功时切为 `Ready`。
    pub(crate) async fn set_host_lan_port(&self, port: u16) -> Result<LinkSnapshot, LinkError> {
        if port == 0 {
            return Err(LinkError::new(LinkErrorCode::LanNotOpen));
        }
        let op_guard = OpPriorityGuard::begin(self);
        let result = {
            let mut guard = self.machine.lock().await;
            guard.set_host_lan_port(port, true).await
        };
        drop(op_guard);
        result.map(|base| self.compose_snapshot(&base))
    }

    /// 房主请出指定访客：立即作废通行证、切断连接，并在房间关闭前禁止再度入房。
    pub(crate) async fn kick_player(&self, uuid: Uuid) -> Result<LinkSnapshot, LinkError> {
        if self.snapshot_rx.borrow().role != LinkRole::Host {
            return Err(LinkError::with_message(
                LinkErrorCode::GateRejected,
                "只有房主可以请出玩家",
            ));
        }
        let op_guard = OpPriorityGuard::begin(self);
        let result = {
            let mut guard = self.machine.lock().await;
            guard.kick_player(uuid).await
        };
        drop(op_guard);
        result.map(|base| self.compose_snapshot(&base))
    }

    /// 校验访客是否具备通过指定实例启动并直连本地代理端口的全部前置条件。
    pub(crate) async fn validate_guest_play(
        &self,
        current_account_uuid: Uuid,
        target_game_version: &str,
        target_loader_kind: Option<LoaderKind>,
    ) -> Result<u16, LinkError> {
        let op_guard = OpPriorityGuard::begin(self);
        let result = {
            let guard = self.machine.lock().await;
            guard.validate_guest_play(
                current_account_uuid,
                target_game_version,
                target_loader_kind,
            )
        };
        drop(op_guard);
        result
    }

    /// 关闭房主联机房间或打断在途开房流程（访客态拒绝调用）。
    pub(crate) async fn close_host(&self) -> Result<LinkSnapshot, LinkError> {
        if self.snapshot_rx.borrow().role == LinkRole::Guest {
            return Err(LinkError::with_message(
                LinkErrorCode::GateRejected,
                "当前以访客身份在房间中，请使用离开房间退出",
            ));
        }
        self.cancel_all_inflight();
        let op_guard = OpPriorityGuard::begin(self);
        let result = {
            let mut guard = self.machine.lock().await;
            if guard.snapshot().role == LinkRole::Guest {
                Err(LinkError::with_message(
                    LinkErrorCode::GateRejected,
                    "当前以访客身份在房间中，请使用离开房间退出",
                ))
            } else {
                Ok(guard.close().await)
            }
        };
        drop(op_guard);
        result.map(|base| self.compose_snapshot(&base))
    }

    /// 抢占访客入房认证阶段并发权，并返回关联的可取消令牌。
    pub(crate) fn begin_guest_join_auth(
        &self,
    ) -> Result<(GuestJoinAuthGuard, CancellationToken), LinkError> {
        if self.snapshot_rx.borrow().role != LinkRole::Idle {
            return Err(LinkError::with_message(
                LinkErrorCode::GateRejected,
                "当前已在联机房间中，请先退出当前房间",
            ));
        }
        if self
            .join_preparing
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(LinkError::with_message(
                LinkErrorCode::GateRejected,
                "正在加入联机房间，请稍候",
            ));
        }
        let guard = GuestJoinAuthGuard {
            flag: Arc::clone(&self.join_preparing),
        };
        let token = self.replace_op_token();
        Ok((guard, token))
    }

    /// 使用既有取消令牌推进访客入房流程（支持认证与连接途中随时被取消，失败时同步刷新组件状态）。
    pub(crate) async fn join_guest_with_token(
        &self,
        params: GuestJoinParams,
        token: CancellationToken,
    ) -> Result<LinkSnapshot, LinkError> {
        if token.is_cancelled() {
            return Ok(self.snapshot());
        }
        if self.snapshot_rx.borrow().role != LinkRole::Idle {
            return Err(LinkError::with_message(
                LinkErrorCode::GateRejected,
                "当前已在联机房间中，请先退出当前房间",
            ));
        }
        let op_guard = OpPriorityGuard::begin(self);
        let result = {
            let mut guard = self.machine.lock().await;
            if guard.is_active() {
                Err(LinkError::with_message(
                    LinkErrorCode::GateRejected,
                    "当前已在联机房间中，请先退出当前房间",
                ))
            } else if token.is_cancelled() {
                Ok(guard.snapshot())
            } else {
                guard.join_guest_cancellable(params, &token).await
            }
        };
        drop(op_guard);

        match result {
            Ok(base) => {
                if base.role == LinkRole::Guest {
                    self.update_component(|info| {
                        info.state = LinkComponentState::Installed;
                        info.watching_import = false;
                        info.import_notice = None;
                    });
                }
                Ok(self.compose_snapshot(&base))
            }
            Err(err) => {
                if matches!(
                    err.code,
                    LinkErrorCode::ComponentMissing | LinkErrorCode::ComponentCorrupt
                ) {
                    let refreshed = self.refresh_component_state().await;
                    tracing::debug!(
                        ?refreshed,
                        code = err.code.as_str(),
                        "访客入房组件校验失败后已同步刷新组件状态"
                    );
                }
                Err(err)
            }
        }
    }

    /// 离开当前访客房间或立即打断在途入房（房主态拒绝误操作）。
    pub(crate) async fn leave_guest(&self) -> Result<LinkSnapshot, LinkError> {
        if self.snapshot_rx.borrow().role == LinkRole::Host {
            return Err(LinkError::with_message(
                LinkErrorCode::GateRejected,
                "当前以房主身份在房间中，请使用关闭房间退出",
            ));
        }
        self.cancel_all_inflight();
        let op_guard = OpPriorityGuard::begin(self);
        let result = {
            let mut guard = self.machine.lock().await;
            if guard.snapshot().role == LinkRole::Host {
                Err(LinkError::with_message(
                    LinkErrorCode::GateRejected,
                    "当前以房主身份在房间中，请使用关闭房间退出",
                ))
            } else {
                Ok(guard.close().await)
            }
        };
        drop(op_guard);
        result.map(|base| self.compose_snapshot(&base))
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
        self.cancel_import_watch();
        self.tick_notify.notify_one();
        self.component_notify.notify_one();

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
        let component = Arc::clone(&self.component);
        let component_rev = Arc::clone(&self.component_rev);
        let component_notify = Arc::clone(&self.component_notify);
        let shutdown_flag = Arc::clone(&self.shutdown_flag);
        let telemetry = self.telemetry.clone();
        spawn_task(async move {
            let mut last_emit: Option<Instant> = None;
            let mut last_key: Option<LinkKeyState> = None;
            let mut reported_direct = false;
            let mut reported_relay = false;
            let mut last_error_code: Option<LinkErrorCode> = None;
            loop {
                let wait_ok = tokio::select! {
                    changed = rx.changed() => changed.is_ok(),
                    _ = component_notify.notified() => true,
                };
                if !wait_ok || shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                let mut snap =
                    compose_snapshot_parts(&rx.borrow_and_update(), &component, &component_rev);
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
                            snap = compose_snapshot_parts(
                                &rx.borrow_and_update(),
                                &component,
                                &component_rev,
                            );
                            break;
                        }
                        changed = rx.changed() => {
                            if changed.is_err() {
                                return;
                            }
                            snap = compose_snapshot_parts(
                                &rx.borrow_and_update(),
                                &component,
                                &component_rev,
                            );
                        }
                        _ = component_notify.notified() => {
                            snap = compose_snapshot_parts(
                                &rx.borrow_and_update(),
                                &component,
                                &component_rev,
                            );
                        }
                    }
                }
                if shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                if let Some(ref telemetry) = telemetry {
                    if snap.role == LinkRole::Idle {
                        reported_direct = false;
                        reported_relay = false;
                    } else {
                        for player in snap.players.iter().filter(|p| p.online) {
                            let Some(key) =
                                crate::telemetry::link_conn_feature_key(player.connection)
                            else {
                                continue;
                            };
                            let seen = match player.connection {
                                ConnectionKind::Direct => &mut reported_direct,
                                ConnectionKind::Relay => &mut reported_relay,
                                ConnectionKind::Local | ConnectionKind::Unknown => continue,
                            };
                            if !*seen {
                                *seen = true;
                                crate::telemetry::track_feature(telemetry, key);
                            }
                        }
                    }
                    match snap.error.as_ref() {
                        Some(err) if last_error_code != Some(err.code) => {
                            last_error_code = Some(err.code);
                            crate::telemetry::record_link_error(
                                telemetry,
                                "link_runtime",
                                err.code,
                            );
                        }
                        None => {
                            last_error_code = None;
                        }
                        _ => {}
                    }
                }
                last_key = Some(LinkKeyState::from_snapshot(&snap));
                last_emit = Some(Instant::now());
                crate::events::emit(&handle, crate::events::LinkUpdated(snap));
            }
        });
    }
}

fn compose_snapshot_parts(
    base: &LinkSnapshot,
    component: &Mutex<LinkComponentInfo>,
    component_rev: &AtomicU32,
) -> LinkSnapshot {
    let mut snap = base.clone();
    snap.component = component.lock().unwrap_or_else(|e| e.into_inner()).clone();
    snap.revision = snap
        .revision
        .saturating_add(component_rev.load(Ordering::Acquire));
    snap
}

fn apply_component_update(
    component: &Mutex<LinkComponentInfo>,
    component_rev: &AtomicU32,
    component_notify: &Notify,
    mutate: impl FnOnce(&mut LinkComponentInfo),
) {
    let changed = {
        let mut guard = component.lock().unwrap_or_else(|e| e.into_inner());
        let before = guard.clone();
        mutate(&mut guard);
        *guard != before
    };
    if changed {
        component_rev.fetch_add(1, Ordering::AcqRel);
        component_notify.notify_one();
    }
}

/// 重新检查磁盘上的组件并写回组件状态（已安装时顺带清掉认领等待提示）。
async fn refresh_component_parts(
    data_dir: &Path,
    component: &Mutex<LinkComponentInfo>,
    component_rev: &AtomicU32,
    component_notify: &Notify,
) -> LinkComponentState {
    let state = inspect_component_state(data_dir).await;
    apply_component_update(component, component_rev, component_notify, |info| {
        info.state = state;
        if state == LinkComponentState::Installed {
            info.watching_import = false;
            info.import_notice = None;
        }
    });
    state
}

/// 传入应用数据根目录 `data_dir`（`verify_component` 内部会自行拼接 `components/easytier`）。
pub(crate) async fn inspect_component_state(data_dir: &Path) -> LinkComponentState {
    match verify_component(data_dir).await {
        Ok(_) => LinkComponentState::Installed,
        Err(ComponentError::UnsupportedPlatform { .. }) => LinkComponentState::Unsupported,
        Err(ComponentError::Missing(_)) => LinkComponentState::Missing,
        Err(ComponentError::Corrupt(_)) => LinkComponentState::Corrupt,
        Err(err) => {
            tracing::warn!(%err, "检查联机组件状态失败");
            LinkComponentState::Corrupt
        }
    }
}

/// 无锁获取当前联机状态快照（供前端挂载及窗口回到前台时对账）。
#[tauri::command]
#[specta::specta]
pub fn link_status(state: tauri::State<'_, crate::state::AppState>) -> LinkSnapshot {
    state.link.snapshot()
}

/// 无锁导出经过全面脱敏的联机诊断信息文本（绝不含房间码、密钥、本机用户名路径或公网 IP）。
#[tauri::command]
#[specta::specta]
pub fn link_diagnostics(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::state::AppState>,
) -> String {
    let version = app.package_info().version.to_string();
    let link_settings = state.settings.get().link;
    state
        .link
        .format_diagnostics(&version, state.is_portable, &link_settings)
}

fn spawn_task(fut: impl std::future::Future<Output = ()> + Send + 'static) {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
    } else {
        tauri::async_runtime::spawn(fut);
    }
}

#[cfg(test)]
#[cfg(test)]
#[path = "link_tests.rs"]
mod tests;
