//! 纯逻辑联机房间生命周期状态机（不直接创建进程、套接字或读写磁盘）。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use lumi_instance::{InstanceConfig, LoaderKind};
use uuid::Uuid;

use super::types::{
    ComponentCheckError, ComponentChecker, GameLifecycleEvent, GateBackend,
    GuestGateConnectRequest, GuestGateHandle, GuestJoinParams, HostGateHandle, HostGateStartError,
    HostGateStartRequest, HostOpenParams, LanOffer, LanProber, LinkClock, LinkError, LinkErrorCode,
    LinkPhase, LinkPlayer, LinkRole, LinkSnapshot, LocalPackScanner, RoomTimingConfig,
    TunnelBackend, TunnelHandle, TunnelStartRequest,
};
use crate::code::{GATE_PORT_BASE, GATE_PORT_COUNT, RoomCode, RoomSecrets};
use crate::easytier::args::{EasyTierRole, TunnelMode};
use crate::easytier::component::InstalledComponent;
use crate::easytier::status::{
    ConnectionKind, HostRouteError, PeerStatus, find_peer_by_hostname, verify_guest_host_route,
};
use crate::gate::frame::{GatePlayerInfo, GateRejectCode};
use crate::gate::guest::{GuestGateError, GuestTerminationReason, WelcomeState};
use crate::lan::detect_lan_port;
use crate::manifest::select_best_instance;

/// 构造 [`RoomMachine`] 所需的全部可注入依赖。
pub struct RoomMachineDeps {
    pub clock: Arc<dyn LinkClock>,
    pub components: Arc<dyn ComponentChecker>,
    pub prober: Arc<dyn LanProber>,
    pub tunnel: Arc<dyn TunnelBackend>,
    pub gate: Arc<dyn GateBackend>,
    pub scanner: Arc<dyn LocalPackScanner>,
    pub timing: RoomTimingConfig,
}

enum ActiveRuntime {
    None,
    Host(Box<HostRuntime>),
    Guest(Box<GuestRuntime>),
}

enum RuntimeTickAction {
    Continue { changed: bool },
    EnterError(LinkError),
    CloseToIdle,
}

struct HostRuntime {
    component: InstalledComponent,
    secrets: RoomSecrets,
    gate_port: u16,
    machine_id: String,
    hostname: String,
    tunnel_mode: TunnelMode,
    custom_nodes: Vec<String>,
    instance_id: String,
    instance_dir: PathBuf,
    instance_config: InstanceConfig,
    tunnel: Option<Box<dyn TunnelHandle>>,
    gate: Option<Box<dyn HostGateHandle>>,
    lan_port: Option<u16>,
    tunnel_restarts: u32,
    consecutive_probe_failures: u32,
    last_lan_probe_at: Instant,
    last_status_poll_at: Instant,
    last_peers: Vec<PeerStatus>,
    away_since: Option<Instant>,
}

impl HostRuntime {
    fn tunnel_request(&self) -> TunnelStartRequest {
        TunnelStartRequest {
            component: self.component.clone(),
            role: EasyTierRole::Host {
                gate_port: self.gate_port,
            },
            mode: self.tunnel_mode,
            network_name: self.secrets.network_name.clone(),
            network_secret: self.secrets.network_secret.clone(),
            machine_id: self.machine_id.clone(),
            hostname: self.hostname.clone(),
            custom_nodes: self.custom_nodes.clone(),
        }
    }
}

struct GuestRuntime {
    component: InstalledComponent,
    room_code: RoomCode,
    secrets: RoomSecrets,
    machine_id: String,
    hostname: String,
    tunnel_mode: TunnelMode,
    custom_nodes: Vec<String>,
    forward_port: u16,
    bound_account_uuid: Uuid,
    bound_account_name: String,
    tunnel: Option<Box<dyn TunnelHandle>>,
    gate: Option<Box<dyn GuestGateHandle>>,
    tunnel_restarts: u32,
    last_status_poll_at: Instant,
    last_reconnect_at: Option<Instant>,
}

impl GuestRuntime {
    fn tunnel_request(&self) -> TunnelStartRequest {
        TunnelStartRequest {
            component: self.component.clone(),
            role: EasyTierRole::Guest {
                local_forward_port: self.forward_port,
                host_gate_port: self.room_code.gate_port(),
            },
            mode: self.tunnel_mode,
            network_name: self.secrets.network_name.clone(),
            network_secret: self.secrets.network_secret.clone(),
            machine_id: self.machine_id.clone(),
            hostname: self.hostname.clone(),
            custom_nodes: self.custom_nodes.clone(),
        }
    }
}

/// 联机房间核心状态机（房主 / 访客全生命周期收敛入口）。
pub struct RoomMachine {
    deps: RoomMachineDeps,
    snapshot: LinkSnapshot,
    runtime: ActiveRuntime,
}

impl RoomMachine {
    pub fn new(deps: RoomMachineDeps) -> Self {
        Self {
            deps,
            snapshot: LinkSnapshot::default(),
            runtime: ActiveRuntime::None,
        }
    }

    /// 返回当前房间状态只读快照。
    pub fn snapshot(&self) -> LinkSnapshot {
        self.snapshot.clone()
    }

    /// 当前是否正处于房主或访客活跃状态（不包含空闲或已报错停机状态）。
    pub fn is_active(&self) -> bool {
        !matches!(self.snapshot.role, LinkRole::Idle)
    }

    /// 以房主身份开启新房间（组件校验 → 端口探测 → 门禁端口最多重试 16 次 → 启动隧道）。
    pub async fn open_host(&mut self, params: HostOpenParams) -> Result<LinkSnapshot, LinkError> {
        if self.is_active() {
            return Err(LinkError::with_message(
                LinkErrorCode::GateRejected,
                "当前已在联机房间中，请先退出当前房间",
            ));
        }

        let settings = params.settings.normalized();
        let tunnel_mode = TunnelMode::from_flags(settings.privacy_mode, settings.direct_only);
        let component = match self.deps.components.verify().await {
            Ok(component) => component,
            Err(err) => return Err(self.fail_to_error(map_component_error(err))),
        };

        let cached_lan = self
            .snapshot
            .lan_offer
            .as_ref()
            .filter(|offer| offer.instance_id == params.instance_id)
            .map(|offer| (offer.port, offer.manual));
        let (candidate_lan, lan_manual) = match params.lan_port {
            Some(port) => (Some(port), params.lan_manual),
            None => match cached_lan {
                Some((port, manual)) => (Some(port), manual),
                None => (None, false),
            },
        };
        let verified_lan = match candidate_lan {
            Some(port) => match self
                .deps
                .prober
                .probe(port, self.deps.timing.lan_probe_timeout)
                .await
            {
                Ok(status) => Some((port, status.protocol_version, lan_manual)),
                Err(_) if params.lan_port.is_some() && params.lan_manual => {
                    return Err(self.fail_to_error(LinkError::new(LinkErrorCode::LanNotOpen)));
                }
                Err(_) => None,
            },
            None => None,
        };

        let initial_proto = verified_lan.map(|(_, proto, _)| proto);
        let manifest = match self
            .deps
            .scanner
            .build_host_manifest(&params.instance_dir, &params.instance_config, initial_proto)
            .await
        {
            Ok(manifest) => manifest,
            Err(err) => {
                return Err(self.fail_to_error(LinkError::with_message(
                    LinkErrorCode::TunnelFailed,
                    format!("生成房主模组清单失败：{err}"),
                )));
            }
        };

        let (room_code, secrets, gate) = match self
            .bind_host_gate_with_retry(
                &params.host_name,
                manifest.clone(),
                verified_lan.map(|(port, _, _)| port),
                settings.max_players.into(),
            )
            .await
        {
            Ok(bound) => bound,
            Err(err) => return Err(self.fail_to_error(err)),
        };

        let (machine_id, hostname) = match random_tunnel_identity() {
            Ok(identity) => identity,
            Err(err) => {
                gate.shutdown().await;
                return Err(self.fail_to_error(err));
            }
        };
        let gate_port = room_code.gate_port();
        let request = TunnelStartRequest {
            component: component.clone(),
            role: EasyTierRole::Host { gate_port },
            mode: tunnel_mode,
            network_name: secrets.network_name.clone(),
            network_secret: secrets.network_secret.clone(),
            machine_id: machine_id.clone(),
            hostname: hostname.clone(),
            custom_nodes: settings.custom_nodes.clone(),
        };

        let tunnel = match self.deps.tunnel.start_tunnel(request).await {
            Ok(tunnel) => tunnel,
            Err(err) => {
                gate.shutdown().await;
                return Err(self.fail_to_error(LinkError::with_message(
                    LinkErrorCode::TunnelFailed,
                    format!("启动联机网络失败：{err}"),
                )));
            }
        };

        let now = self.deps.clock.now();
        let lan_offer = verified_lan.map(|(port, proto, manual)| LanOffer {
            instance_id: params.instance_id.clone(),
            port,
            protocol_version: Some(proto),
            manual,
        });
        let phase = if lan_offer.is_some() {
            LinkPhase::Ready
        } else {
            LinkPhase::WaitingLan
        };

        self.runtime = ActiveRuntime::Host(Box::new(HostRuntime {
            component,
            secrets,
            gate_port,
            machine_id,
            hostname,
            tunnel_mode,
            custom_nodes: settings.custom_nodes,
            instance_id: params.instance_id.clone(),
            instance_dir: params.instance_dir,
            instance_config: params.instance_config,
            tunnel: Some(tunnel),
            gate: Some(gate),
            lan_port: lan_offer.as_ref().map(|o| o.port),
            tunnel_restarts: 0,
            consecutive_probe_failures: 0,
            last_lan_probe_at: now,
            last_status_poll_at: now,
            last_peers: Vec::new(),
            away_since: None,
        }));

        self.snapshot = LinkSnapshot {
            role: LinkRole::Host,
            phase,
            room_code: Some(room_code.format()),
            lan_offer,
            host_name: Some(params.host_name),
            host_instance_id: Some(params.instance_id),
            players: Vec::new(),
            manifest: Some(manifest),
            matched_instance: None,
            local_proxy_port: None,
            bound_account_uuid: None,
            bound_account_name: None,
            tunnel_mode,
            error: None,
            host_away_remaining_secs: None,
            revision: self.snapshot.revision.saturating_add(1),
        };
        Ok(self.snapshot())
    }

    async fn bind_host_gate_with_retry(
        &self,
        host_name: &str,
        manifest: crate::manifest::PackManifest,
        lan_port: Option<u16>,
        max_players: u32,
    ) -> Result<(RoomCode, RoomSecrets, Box<dyn HostGateHandle>), LinkError> {
        let start_offset = random_port_offset()?;
        let retries = self.deps.timing.max_gate_port_retries.max(1);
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
            match self.deps.gate.start_host(req).await {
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

    /// 房主手动或通过接口设置局域网端口。探活失败时保持房间继续等待并返回 `link.lanNotOpen`。
    pub async fn set_host_lan_port(
        &mut self,
        port: u16,
        manual: bool,
    ) -> Result<LinkSnapshot, LinkError> {
        if !matches!(self.runtime, ActiveRuntime::Host(_)) {
            return Err(LinkError::new(LinkErrorCode::LanNotOpen));
        }
        self.activate_host_lan(port, manual).await?;
        Ok(self.snapshot())
    }

    async fn activate_host_lan(&mut self, port: u16, manual: bool) -> Result<(), LinkError> {
        let status = self
            .deps
            .prober
            .probe(port, self.deps.timing.lan_probe_timeout)
            .await
            .map_err(|_| LinkError::new(LinkErrorCode::LanNotOpen))?;

        let ActiveRuntime::Host(ref mut host) = self.runtime else {
            return Err(LinkError::new(LinkErrorCode::LanNotOpen));
        };

        if let Ok(manifest) = self
            .deps
            .scanner
            .build_host_manifest(
                &host.instance_dir,
                &host.instance_config,
                Some(status.protocol_version),
            )
            .await
        {
            if let Some(ref gate) = host.gate {
                gate.update_manifest(manifest.clone());
            }
            self.snapshot.manifest = Some(manifest);
        }
        if let Some(ref gate) = host.gate {
            gate.set_lan_port(Some(port));
        }

        host.lan_port = Some(port);
        host.consecutive_probe_failures = 0;
        host.away_since = None;
        host.last_lan_probe_at = self.deps.clock.now();

        self.snapshot.lan_offer = Some(LanOffer {
            instance_id: host.instance_id.clone(),
            port,
            protocol_version: Some(status.protocol_version),
            manual,
        });
        self.snapshot.phase = LinkPhase::Ready;
        self.snapshot.error = None;
        self.snapshot.host_away_remaining_secs = None;
        self.snapshot.revision = self.snapshot.revision.saturating_add(1);
        Ok(())
    }

    /// 房主踢出指定玩家并作废其通行证。
    pub async fn kick_player(&mut self, uuid: Uuid) -> Result<LinkSnapshot, LinkError> {
        let ActiveRuntime::Host(ref mut host) = self.runtime else {
            return Err(LinkError::with_message(
                LinkErrorCode::GateRejected,
                "只有房主可以请出玩家",
            ));
        };
        let Some(ref gate) = host.gate else {
            return Err(LinkError::new(LinkErrorCode::TunnelFailed));
        };
        if gate.kick_player(uuid) {
            let gate_players = gate.players_snapshot();
            self.snapshot.players = merge_players(&gate_players, &host.last_peers, None);
            self.snapshot.revision = self.snapshot.revision.saturating_add(1);
        }
        Ok(self.snapshot())
    }

    /// 以访客身份通过房间码加入联机房间（绝不在访客快照保留房间码）。
    pub async fn join_guest(&mut self, params: GuestJoinParams) -> Result<LinkSnapshot, LinkError> {
        if self.is_active() {
            return Err(LinkError::with_message(
                LinkErrorCode::GateRejected,
                "当前已在联机房间中，请先退出当前房间",
            ));
        }

        let room_code = match RoomCode::parse(&params.room_code) {
            Ok(code) => code,
            Err(_) => return Err(self.fail_to_error(LinkError::new(LinkErrorCode::CodeInvalid))),
        };
        let settings = params.settings.normalized();
        let tunnel_mode = TunnelMode::from_flags(settings.privacy_mode, settings.direct_only);

        let component = match self.deps.components.verify().await {
            Ok(component) => component,
            Err(err) => return Err(self.fail_to_error(map_component_error(err))),
        };

        let secrets = room_code.derive_secrets();
        let (machine_id, hostname) = match random_tunnel_identity() {
            Ok(identity) => identity,
            Err(err) => return Err(self.fail_to_error(err)),
        };
        let request = TunnelStartRequest {
            component: component.clone(),
            role: EasyTierRole::Guest {
                local_forward_port: 0,
                host_gate_port: room_code.gate_port(),
            },
            mode: tunnel_mode,
            network_name: secrets.network_name.clone(),
            network_secret: secrets.network_secret.clone(),
            machine_id: machine_id.clone(),
            hostname: hostname.clone(),
            custom_nodes: settings.custom_nodes.clone(),
        };

        let tunnel = match self.deps.tunnel.start_tunnel(request).await {
            Ok(tunnel) => tunnel,
            Err(err) => {
                return Err(self.fail_to_error(LinkError::with_message(
                    LinkErrorCode::TunnelFailed,
                    format!("启动联机网络失败：{err}"),
                )));
            }
        };

        let Some(forward_port) = tunnel.forward_port() else {
            stop_tunnel_logged(tunnel).await;
            return Err(self.fail_to_error(LinkError::new(LinkErrorCode::TunnelFailed)));
        };

        if let Err(err) = self
            .wait_for_guest_host_route(tunnel.as_ref(), tunnel_mode)
            .await
        {
            stop_tunnel_logged(tunnel).await;
            return Err(self.fail_to_error(err));
        }

        let connect_req = GuestGateConnectRequest {
            forward_port,
            room_binding: secrets.gate_binding.clone(),
            et_hostname: hostname.clone(),
            lumi_version: params.lumi_version,
            cli_path: component.cli_path.clone(),
            rpc_port: tunnel.rpc_port(),
            joiner: params.joiner,
        };
        let gate = match self.deps.gate.connect_guest(connect_req).await {
            Ok(gate) => gate,
            Err(err) => {
                stop_tunnel_logged(tunnel).await;
                return Err(self.fail_to_error(map_guest_gate_error(&err)));
            }
        };

        let welcome = gate.welcome_state();
        let host_loader_kind = welcome.manifest.loader.as_ref().map(|l| l.kind);
        let local_manifests = self
            .deps
            .scanner
            .scan_local_manifests(&welcome.manifest.game_version, host_loader_kind)
            .await;
        let candidates: Vec<(String, crate::manifest::PackManifest)> = local_manifests
            .into_iter()
            .map(|item| (item.instance_id, item.manifest))
            .collect();
        let matched = select_best_instance(&welcome.manifest, &candidates);
        let players = merge_players(&welcome.players, &[], Some(params.account_uuid));
        let local_proxy_port = gate.local_proxy_port();
        let phase = if welcome.host_away {
            LinkPhase::HostAway
        } else {
            LinkPhase::Ready
        };

        self.runtime = ActiveRuntime::Guest(Box::new(GuestRuntime {
            component,
            room_code,
            secrets,
            machine_id,
            hostname,
            tunnel_mode,
            custom_nodes: settings.custom_nodes,
            forward_port,
            bound_account_uuid: params.account_uuid,
            bound_account_name: params.account_name.clone(),
            tunnel: Some(tunnel),
            gate: Some(gate),
            tunnel_restarts: 0,
            last_status_poll_at: self.deps.clock.now(),
            last_reconnect_at: None,
        }));

        self.snapshot = LinkSnapshot {
            role: LinkRole::Guest,
            phase,
            room_code: None,
            lan_offer: None,
            host_name: Some(welcome.host_name),
            host_instance_id: None,
            players,
            manifest: Some(welcome.manifest),
            matched_instance: matched,
            local_proxy_port: Some(local_proxy_port),
            bound_account_uuid: Some(params.account_uuid.to_string()),
            bound_account_name: Some(params.account_name),
            tunnel_mode,
            error: None,
            host_away_remaining_secs: None,
            revision: self.snapshot.revision.saturating_add(1),
        };
        Ok(self.snapshot())
    }

    async fn wait_for_guest_host_route(
        &self,
        tunnel: &dyn TunnelHandle,
        mode: TunnelMode,
    ) -> Result<(), LinkError> {
        let start = tokio::time::Instant::now();
        loop {
            if let Ok(routes) = tunnel.query_routes().await {
                match verify_guest_host_route(&routes, tunnel.hostname(), None) {
                    Ok(_) => return Ok(()),
                    Err(
                        HostRouteError::SelfClaimedHostIp { .. }
                        | HostRouteError::AmbiguousHostIp { .. },
                    ) => {
                        return Err(LinkError::new(LinkErrorCode::HostUnreachable));
                    }
                    Err(
                        HostRouteError::HostNotFound | HostRouteError::UnexpectedHostNode { .. },
                    ) => {}
                }
            }
            if tokio::time::Instant::now().saturating_duration_since(start)
                >= self.deps.timing.route_wait_timeout
            {
                let code = if mode == TunnelMode::DirectOnly {
                    LinkErrorCode::DirectFailed
                } else {
                    LinkErrorCode::HostUnreachable
                };
                return Err(LinkError::new(code));
            }
            tokio::time::sleep(self.deps.timing.route_poll_interval).await;
        }
    }

    /// 访客点击「开始游戏」前校验：房主未离开、当前账号与入房绑定一致、实例版本与加载器种类一致。
    pub fn validate_guest_play(
        &self,
        current_account_uuid: Uuid,
        target_game_version: &str,
        target_loader_kind: Option<LoaderKind>,
    ) -> Result<u16, LinkError> {
        let ActiveRuntime::Guest(ref guest) = self.runtime else {
            return Err(LinkError::new(LinkErrorCode::HostUnreachable));
        };
        if self.snapshot.phase == LinkPhase::HostAway {
            return Err(LinkError::new(LinkErrorCode::HostAway));
        }
        if guest.bound_account_uuid != current_account_uuid {
            return Err(LinkError::with_message(
                LinkErrorCode::AccountChanged,
                format!(
                    "当前选中的账号和加入房间时绑定的不是同一个，请切回「{}」或使用当前账号重新加入。",
                    guest.bound_account_name
                ),
            ));
        }
        let Some(ref gate) = guest.gate else {
            return Err(LinkError::new(LinkErrorCode::TunnelFailed));
        };
        let welcome = gate.welcome_state();
        if welcome.host_away {
            return Err(LinkError::new(LinkErrorCode::HostAway));
        }
        let host_loader = welcome.manifest.loader.as_ref().map(|l| l.kind);
        if welcome.manifest.game_version != target_game_version || host_loader != target_loader_kind
        {
            return Err(LinkError::new(LinkErrorCode::VersionMismatch));
        }
        Ok(gate.local_proxy_port())
    }

    /// 消费游戏日志正文：房主实例匹配时切就绪；空闲态识别到局域网开放行时提前记录 `lan_offer`。
    pub async fn on_game_log(&mut self, instance_id: &str, message: &str) -> bool {
        let Some(port) = detect_lan_port(message) else {
            return false;
        };
        match self.runtime {
            ActiveRuntime::Host(ref host) if host.instance_id == instance_id => {
                self.activate_host_lan(port, false).await.is_ok()
            }
            ActiveRuntime::None => {
                let Ok(status) = self
                    .deps
                    .prober
                    .probe(port, self.deps.timing.lan_probe_timeout)
                    .await
                else {
                    return false;
                };
                self.snapshot.lan_offer = Some(LanOffer {
                    instance_id: instance_id.to_owned(),
                    port,
                    protocol_version: Some(status.protocol_version),
                    manual: false,
                });
                self.snapshot.revision = self.snapshot.revision.saturating_add(1);
                true
            }
            _ => false,
        }
    }

    /// 消费游戏生命周期事件：房主退主菜单入 `HostAway`、房主退出即关房、访客退出留在房间、空闲态清空过期 `lan_offer`。
    pub async fn on_game_event(&mut self, instance_id: &str, event: GameLifecycleEvent) -> bool {
        match self.runtime {
            ActiveRuntime::Host(ref host) if host.instance_id == instance_id => match event {
                GameLifecycleEvent::Exited => {
                    self.close().await;
                    true
                }
                GameLifecycleEvent::MainMenu => {
                    if self.snapshot.phase == LinkPhase::Ready {
                        self.enter_host_away();
                        true
                    } else {
                        false
                    }
                }
            },
            ActiveRuntime::None
                if self
                    .snapshot
                    .lan_offer
                    .as_ref()
                    .is_some_and(|offer| offer.instance_id == instance_id) =>
            {
                self.snapshot.lan_offer = None;
                self.snapshot.revision = self.snapshot.revision.saturating_add(1);
                true
            }
            _ => false,
        }
    }

    fn enter_host_away(&mut self) {
        let ActiveRuntime::Host(ref mut host) = self.runtime else {
            return;
        };
        mark_host_away_fields(
            host,
            &mut self.snapshot,
            self.deps.clock.now(),
            self.deps.timing.host_away_timeout,
        );
        self.snapshot.revision = self.snapshot.revision.saturating_add(1);
    }

    /// 定期推进房主/访客后台探活、对端延迟合并、10 分钟超时与断线自动恢复。
    pub async fn tick(&mut self) -> bool {
        let now = self.deps.clock.now();
        let mut runtime = std::mem::replace(&mut self.runtime, ActiveRuntime::None);
        let action = match runtime {
            ActiveRuntime::None => {
                self.runtime = runtime;
                return false;
            }
            ActiveRuntime::Host(ref mut host) => self.tick_host(host, now).await,
            ActiveRuntime::Guest(ref mut guest) => self.tick_guest(guest, now).await,
        };
        self.runtime = runtime;

        match action {
            RuntimeTickAction::Continue { changed } => {
                if changed {
                    self.snapshot.revision = self.snapshot.revision.saturating_add(1);
                }
                changed
            }
            RuntimeTickAction::EnterError(err) => {
                self.teardown_runtime().await;
                let _recorded = self.fail_to_error(err);
                true
            }
            RuntimeTickAction::CloseToIdle => {
                self.close().await;
                true
            }
        }
    }

    async fn tick_host(&mut self, host: &mut HostRuntime, now: Instant) -> RuntimeTickAction {
        let mut changed = false;
        let tunnel_alive = host
            .tunnel
            .as_mut()
            .and_then(|t| t.poll_alive().ok())
            .unwrap_or(false);
        if !tunnel_alive {
            let req = host.tunnel_request();
            match restart_tunnel_once(
                &mut host.tunnel,
                &mut host.tunnel_restarts,
                self.deps.timing.max_tunnel_restarts,
                req,
                &*self.deps.tunnel,
            )
            .await
            {
                Ok(restarted) => changed |= restarted,
                Err(err) => return RuntimeTickAction::EnterError(err),
            }
        }

        if self.snapshot.phase == LinkPhase::HostAway
            && let Some(away_since) = host.away_since
        {
            let elapsed = now.saturating_duration_since(away_since);
            if elapsed >= self.deps.timing.host_away_timeout {
                return RuntimeTickAction::EnterError(LinkError::new(LinkErrorCode::HostAway));
            }
            let remaining = self
                .deps
                .timing
                .host_away_timeout
                .saturating_sub(elapsed)
                .as_secs() as u32;
            if self.snapshot.host_away_remaining_secs != Some(remaining) {
                self.snapshot.host_away_remaining_secs = Some(remaining);
                changed = true;
            }
        }

        if self.snapshot.phase == LinkPhase::Ready
            && let Some(port) = host.lan_port
            && now.saturating_duration_since(host.last_lan_probe_at)
                >= self.deps.timing.lan_probe_interval
        {
            host.last_lan_probe_at = now;
            match self
                .deps
                .prober
                .probe(port, self.deps.timing.lan_probe_timeout)
                .await
            {
                Ok(status) => {
                    host.consecutive_probe_failures = 0;
                    if let Some(ref mut offer) = self.snapshot.lan_offer
                        && offer.protocol_version != Some(status.protocol_version)
                    {
                        offer.protocol_version = Some(status.protocol_version);
                        changed = true;
                    }
                }
                Err(_) => {
                    host.consecutive_probe_failures += 1;
                    if host.consecutive_probe_failures >= 2 {
                        mark_host_away_fields(
                            host,
                            &mut self.snapshot,
                            now,
                            self.deps.timing.host_away_timeout,
                        );
                        changed = true;
                    }
                }
            }
        }

        if now.saturating_duration_since(host.last_status_poll_at)
            >= self.deps.timing.status_poll_interval
        {
            host.last_status_poll_at = now;
            let gate_players = host
                .gate
                .as_ref()
                .map(|g| g.players_snapshot())
                .unwrap_or_default();
            if let Some(ref tunnel) = host.tunnel
                && let Ok(peers) = tunnel.query_peers().await
            {
                host.last_peers = peers;
            }
            let merged = merge_players(&gate_players, &host.last_peers, None);
            if self.snapshot.players != merged {
                self.snapshot.players = merged;
                changed = true;
            }
        }

        RuntimeTickAction::Continue { changed }
    }

    async fn tick_guest(&mut self, guest: &mut GuestRuntime, now: Instant) -> RuntimeTickAction {
        let mut changed = false;
        let tunnel_alive = guest
            .tunnel
            .as_mut()
            .and_then(|t| t.poll_alive().ok())
            .unwrap_or(false);
        if !tunnel_alive {
            let req = guest.tunnel_request();
            match restart_tunnel_once(
                &mut guest.tunnel,
                &mut guest.tunnel_restarts,
                self.deps.timing.max_tunnel_restarts,
                req,
                &*self.deps.tunnel,
            )
            .await
            {
                Ok(restarted) => {
                    if restarted && let (Some(tunnel), Some(gate)) = (&guest.tunnel, &guest.gate) {
                        gate.set_rpc_port(tunnel.rpc_port());
                    }
                    changed |= restarted;
                }
                Err(err) => return RuntimeTickAction::EnterError(err),
            }
        }

        let Some(ref gate) = guest.gate else {
            return RuntimeTickAction::EnterError(LinkError::new(LinkErrorCode::TunnelFailed));
        };
        match gate.termination_reason() {
            Some(GuestTerminationReason::Kicked) => {
                return RuntimeTickAction::EnterError(LinkError::new(LinkErrorCode::Kicked));
            }
            Some(GuestTerminationReason::RoomClosed) => {
                return RuntimeTickAction::CloseToIdle;
            }
            None => {}
        }

        if !gate.is_control_alive()
            && guest.last_reconnect_at.is_none_or(|t| {
                now.saturating_duration_since(t) >= self.deps.timing.reconnect_cooldown
            })
        {
            guest.last_reconnect_at = Some(now);
            match gate.reconnect().await {
                Ok(welcome) => {
                    changed |= self.apply_guest_welcome(&welcome, &[], guest.bound_account_uuid);
                }
                Err(GuestGateError::Kicked(_)) => {
                    return RuntimeTickAction::EnterError(LinkError::new(LinkErrorCode::Kicked));
                }
                Err(GuestGateError::RoomClosed) => {
                    return RuntimeTickAction::CloseToIdle;
                }
                Err(GuestGateError::AuthSessionInvalid) => {
                    return RuntimeTickAction::EnterError(LinkError::new(
                        LinkErrorCode::NotGenuine,
                    ));
                }
                Err(err) => {
                    tracing::debug!(%err, "访客控制连接重连暂未成功，等待下一次重试");
                }
            }
        }

        if now.saturating_duration_since(guest.last_status_poll_at)
            >= self.deps.timing.status_poll_interval
        {
            guest.last_status_poll_at = now;
            let welcome = gate.welcome_state();
            let peers = match guest.tunnel {
                Some(ref tunnel) => tunnel.query_peers().await.unwrap_or_default(),
                None => Vec::new(),
            };
            changed |= self.apply_guest_welcome(&welcome, &peers, guest.bound_account_uuid);
        }

        RuntimeTickAction::Continue { changed }
    }

    fn apply_guest_welcome(
        &mut self,
        welcome: &WelcomeState,
        peers: &[PeerStatus],
        local_uuid: Uuid,
    ) -> bool {
        let mut changed = false;
        let next_phase = if welcome.host_away {
            LinkPhase::HostAway
        } else {
            LinkPhase::Ready
        };
        if self.snapshot.phase != next_phase {
            self.snapshot.phase = next_phase;
            changed = true;
        }
        if self.snapshot.manifest.as_ref() != Some(&welcome.manifest) {
            self.snapshot.manifest = Some(welcome.manifest.clone());
            changed = true;
        }
        let next_players = merge_players(&welcome.players, peers, Some(local_uuid));
        if self.snapshot.players != next_players {
            self.snapshot.players = next_players;
            changed = true;
        }
        changed
    }

    /// 主动关闭或离开当前房间并释放全部隧道与门禁资源。
    pub async fn close(&mut self) -> LinkSnapshot {
        self.teardown_runtime().await;
        self.snapshot = LinkSnapshot {
            revision: self.snapshot.revision.saturating_add(1),
            ..LinkSnapshot::default()
        };
        self.snapshot()
    }

    async fn teardown_runtime(&mut self) {
        match std::mem::replace(&mut self.runtime, ActiveRuntime::None) {
            ActiveRuntime::None => {}
            ActiveRuntime::Host(mut host) => {
                if let Some(gate) = host.gate.take() {
                    gate.shutdown().await;
                }
                if let Some(tunnel) = host.tunnel.take() {
                    stop_tunnel_logged(tunnel).await;
                }
            }
            ActiveRuntime::Guest(mut guest) => {
                if let Some(gate) = guest.gate.take() {
                    gate.leave().await;
                }
                if let Some(tunnel) = guest.tunnel.take() {
                    stop_tunnel_logged(tunnel).await;
                }
            }
        }
    }

    fn fail_to_error(&mut self, error: LinkError) -> LinkError {
        self.snapshot = LinkSnapshot {
            role: LinkRole::Idle,
            phase: LinkPhase::Error,
            error: Some(error.clone()),
            revision: self.snapshot.revision.saturating_add(1),
            ..LinkSnapshot::default()
        };
        error
    }
}

async fn restart_tunnel_once(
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

fn mark_host_away_fields(
    host: &mut HostRuntime,
    snapshot: &mut LinkSnapshot,
    now: Instant,
    away_timeout: std::time::Duration,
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

async fn stop_tunnel_logged(tunnel: Box<dyn TunnelHandle>) {
    if let Err(err) = tunnel.stop().await {
        tracing::warn!(%err, "停止 EasyTier 隧道进程失败");
    }
}

fn random_port_offset() -> Result<u16, LinkError> {
    let mut bytes = [0u8; 2];
    getrandom::fill(&mut bytes).map_err(|err| {
        LinkError::with_message(
            LinkErrorCode::TunnelFailed,
            format!("生成随机端口失败：{err}"),
        )
    })?;
    Ok(u16::from_le_bytes(bytes) % GATE_PORT_COUNT)
}

fn random_tunnel_identity() -> Result<(String, String), LinkError> {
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

fn map_component_error(err: ComponentCheckError) -> LinkError {
    match err {
        ComponentCheckError::Missing => LinkError::new(LinkErrorCode::ComponentMissing),
        ComponentCheckError::Corrupt(detail) => LinkError::with_message(
            LinkErrorCode::ComponentCorrupt,
            format!("联机组件文件校验未通过（{detail}），请重新下载组件后重试。"),
        ),
    }
}

fn map_guest_gate_error(err: &GuestGateError) -> LinkError {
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

fn merge_players(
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
