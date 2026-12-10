//! 纯逻辑联机房间生命周期状态机（不直接创建进程、套接字或读写磁盘）。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use lumi_instance::{InstanceConfig, LoaderKind};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::helpers::{
    RouteWaitOutcome, bind_host_gate_with_retry, map_component_error, map_guest_gate_error,
    mark_host_away_fields, merge_players, race_cancel, random_tunnel_identity, restart_tunnel_once,
    stop_tunnel_logged, wait_for_guest_host_route,
};
use super::types::{
    ComponentChecker, GameLifecycleEvent, GateBackend, GuestGateConnectRequest, GuestGateHandle,
    GuestJoinParams, HostGateHandle, HostOpenParams, LanOffer, LanProber, LinkClock,
    LinkComponentInfo, LinkEndReason, LinkError, LinkErrorCode, LinkPhase, LinkRole, LinkSnapshot,
    LocalPackScanner, RoomTimingConfig, TunnelBackend, TunnelHandle, TunnelStartRequest,
};
use crate::code::{RoomCode, RoomSecrets};
use crate::easytier::args::{EasyTierRole, TunnelMode};
use crate::easytier::component::InstalledComponent;
use crate::easytier::status::PeerStatus;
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
    EnterError(LinkError, Option<LinkEndReason>),
    CloseToIdle(Option<LinkEndReason>),
}

pub(super) struct HostRuntime {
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
    pub(super) gate: Option<Box<dyn HostGateHandle>>,
    pub(super) lan_port: Option<u16>,
    tunnel_restarts: u32,
    pub(super) consecutive_probe_failures: u32,
    last_lan_probe_at: Instant,
    last_status_poll_at: Instant,
    last_peers: Vec<PeerStatus>,
    pub(super) away_since: Option<Instant>,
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
    snapshot_tx: watch::Sender<LinkSnapshot>,
    runtime: ActiveRuntime,
}

impl RoomMachine {
    pub fn new(deps: RoomMachineDeps) -> Self {
        let snapshot = LinkSnapshot::default();
        let (snapshot_tx, _) = watch::channel(snapshot.clone());
        Self {
            deps,
            snapshot,
            snapshot_tx,
            runtime: ActiveRuntime::None,
        }
    }

    /// 订阅房间状态快照变化（无锁 `watch` 通道，供应用壳推送与前端读取）。
    pub fn subscribe(&self) -> watch::Receiver<LinkSnapshot> {
        self.snapshot_tx.subscribe()
    }

    /// 返回当前房间状态只读快照。
    pub fn snapshot(&self) -> LinkSnapshot {
        self.snapshot.clone()
    }

    /// 当前是否正处于房主或访客活跃状态（不包含空闲或已报错停机状态）。
    pub fn is_active(&self) -> bool {
        !matches!(self.snapshot.role, LinkRole::Idle)
    }

    fn commit_snapshot(&mut self) {
        self.snapshot.revision = self.snapshot.revision.saturating_add(1);
        drop(self.snapshot_tx.send_replace(self.snapshot.clone()));
    }

    fn publish_transient_stage(
        &mut self,
        role: LinkRole,
        phase: LinkPhase,
        lan_offer: Option<LanOffer>,
    ) {
        self.snapshot = LinkSnapshot {
            role,
            phase,
            lan_offer,
            revision: self.snapshot.revision,
            ..LinkSnapshot::default()
        };
        self.commit_snapshot();
    }

    fn reset_cancelled_to_idle(&mut self) -> LinkSnapshot {
        self.snapshot = LinkSnapshot {
            revision: self.snapshot.revision,
            ..LinkSnapshot::default()
        };
        self.commit_snapshot();
        self.snapshot()
    }

    /// 以房主身份开启新房间（组件校验 → 端口探测 → 门禁端口最多重试 16 次 → 启动隧道）。
    pub async fn open_host(&mut self, params: HostOpenParams) -> Result<LinkSnapshot, LinkError> {
        self.open_host_cancellable(params, &CancellationToken::new())
            .await
    }

    /// 可取消的房主开房流程：实时发布中间阶段快照；取消时立即回滚清理并回到干净 `Idle`。
    pub async fn open_host_cancellable(
        &mut self,
        params: HostOpenParams,
        cancel: &CancellationToken,
    ) -> Result<LinkSnapshot, LinkError> {
        if self.is_active() {
            return Err(LinkError::with_message(
                LinkErrorCode::GateRejected,
                "当前已在联机房间中，请先退出当前房间",
            ));
        }

        let cached_offer = self
            .snapshot
            .lan_offer
            .as_ref()
            .filter(|offer| offer.instance_id == params.instance_id)
            .cloned();
        let settings = params.settings.normalized();
        let tunnel_mode = TunnelMode::from_flags(settings.privacy_mode, settings.direct_only);

        self.publish_transient_stage(
            LinkRole::Host,
            LinkPhase::CheckingComponent,
            cached_offer.clone(),
        );
        let Some(component_res) = race_cancel(cancel, self.deps.components.verify()).await else {
            return Ok(self.reset_cancelled_to_idle());
        };
        let component = match component_res {
            Ok(component) => component,
            Err(err) => return Err(self.fail_to_error(map_component_error(err))),
        };

        let (candidate_lan, lan_manual) = match params.lan_port {
            Some(port) => (Some(port), params.lan_manual),
            None => match cached_offer.as_ref() {
                Some(offer) => (Some(offer.port), offer.manual),
                None => (None, false),
            },
        };
        let verified_lan = match candidate_lan {
            Some(port) => {
                let Some(probe_res) = race_cancel(
                    cancel,
                    self.deps
                        .prober
                        .probe(port, self.deps.timing.lan_probe_timeout),
                )
                .await
                else {
                    return Ok(self.reset_cancelled_to_idle());
                };
                match probe_res {
                    Ok(status) => Some((port, status.protocol_version, lan_manual)),
                    Err(_) if params.lan_port.is_some() && params.lan_manual => {
                        return Err(self.fail_to_error(LinkError::new(LinkErrorCode::LanNotOpen)));
                    }
                    Err(_) => None,
                }
            }
            None => None,
        };

        let initial_proto = verified_lan.map(|(_, proto, _)| proto);
        let Some(manifest_res) = race_cancel(
            cancel,
            self.deps.scanner.build_host_manifest(
                &params.instance_dir,
                &params.instance_config,
                initial_proto,
            ),
        )
        .await
        else {
            return Ok(self.reset_cancelled_to_idle());
        };
        let manifest = match manifest_res {
            Ok(manifest) => manifest,
            Err(err) => {
                return Err(self.fail_to_error(LinkError::with_message(
                    LinkErrorCode::TunnelFailed,
                    format!("生成房主模组清单失败：{err}"),
                )));
            }
        };

        if cancel.is_cancelled() {
            return Ok(self.reset_cancelled_to_idle());
        }
        let lan_offer = verified_lan.map(|(port, proto, manual)| LanOffer {
            instance_id: params.instance_id.clone(),
            port,
            protocol_version: Some(proto),
            manual,
        });
        self.publish_transient_stage(LinkRole::Host, LinkPhase::StartingTunnel, lan_offer.clone());

        let (room_code, secrets, gate) = match bind_host_gate_with_retry(
            &*self.deps.gate,
            self.deps.timing.max_gate_port_retries,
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

        if cancel.is_cancelled() {
            gate.shutdown().await;
            return Ok(self.reset_cancelled_to_idle());
        }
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
        if cancel.is_cancelled() {
            stop_tunnel_logged(tunnel).await;
            gate.shutdown().await;
            return Ok(self.reset_cancelled_to_idle());
        }

        let now = self.deps.clock.now();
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
            last_end: None,
            host_away_remaining_secs: None,
            component: LinkComponentInfo::default(),
            revision: self.snapshot.revision,
        };
        self.commit_snapshot();
        Ok(self.snapshot())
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
        self.commit_snapshot();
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
            self.commit_snapshot();
        }
        Ok(self.snapshot())
    }

    /// 以访客身份通过房间码加入联机房间（绝不在访客快照保留房间码）。
    pub async fn join_guest(&mut self, params: GuestJoinParams) -> Result<LinkSnapshot, LinkError> {
        self.join_guest_cancellable(params, &CancellationToken::new())
            .await
    }

    /// 可取消的访客入房流程：实时发布中间阶段快照；取消时停止已启资源并干净回到 `Idle`。
    pub async fn join_guest_cancellable(
        &mut self,
        params: GuestJoinParams,
        cancel: &CancellationToken,
    ) -> Result<LinkSnapshot, LinkError> {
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

        self.publish_transient_stage(LinkRole::Guest, LinkPhase::CheckingComponent, None);
        let Some(component_res) = race_cancel(cancel, self.deps.components.verify()).await else {
            return Ok(self.reset_cancelled_to_idle());
        };
        let component = match component_res {
            Ok(component) => component,
            Err(err) => return Err(self.fail_to_error(map_component_error(err))),
        };

        let secrets = room_code.derive_secrets();
        let (machine_id, hostname) = match random_tunnel_identity() {
            Ok(identity) => identity,
            Err(err) => return Err(self.fail_to_error(err)),
        };
        if cancel.is_cancelled() {
            return Ok(self.reset_cancelled_to_idle());
        }
        self.publish_transient_stage(LinkRole::Guest, LinkPhase::StartingTunnel, None);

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
        if cancel.is_cancelled() {
            stop_tunnel_logged(tunnel).await;
            return Ok(self.reset_cancelled_to_idle());
        }

        let Some(forward_port) = tunnel.forward_port() else {
            stop_tunnel_logged(tunnel).await;
            return Err(self.fail_to_error(LinkError::new(LinkErrorCode::TunnelFailed)));
        };

        match wait_for_guest_host_route(tunnel.as_ref(), tunnel_mode, &self.deps.timing, cancel)
            .await
        {
            RouteWaitOutcome::Ready => {}
            RouteWaitOutcome::Cancelled => {
                stop_tunnel_logged(tunnel).await;
                return Ok(self.reset_cancelled_to_idle());
            }
            RouteWaitOutcome::Failed(err) => {
                stop_tunnel_logged(tunnel).await;
                return Err(self.fail_to_error(err));
            }
        }

        self.publish_transient_stage(LinkRole::Guest, LinkPhase::ConnectingGate, None);
        let connect_req = GuestGateConnectRequest {
            forward_port,
            room_binding: secrets.gate_binding.clone(),
            et_hostname: hostname.clone(),
            lumi_version: params.lumi_version,
            cli_path: component.cli_path.clone(),
            rpc_port: tunnel.rpc_port(),
            joiner: params.joiner,
            cancel: cancel.clone(),
        };
        let gate = match self.deps.gate.connect_guest(connect_req).await {
            Ok(gate) => {
                if cancel.is_cancelled() {
                    gate.leave().await;
                    stop_tunnel_logged(tunnel).await;
                    return Ok(self.reset_cancelled_to_idle());
                }
                gate
            }
            Err(GuestGateError::Cancelled) => {
                stop_tunnel_logged(tunnel).await;
                return Ok(self.reset_cancelled_to_idle());
            }
            Err(err) => {
                stop_tunnel_logged(tunnel).await;
                return Err(self.fail_to_error(map_guest_gate_error(&err)));
            }
        };

        let welcome = gate.welcome_state();
        let host_loader_kind = welcome.manifest.loader.as_ref().map(|l| l.kind);
        let Some(local_manifests) = race_cancel(
            cancel,
            self.deps
                .scanner
                .scan_local_manifests(&welcome.manifest.game_version, host_loader_kind),
        )
        .await
        else {
            gate.leave().await;
            stop_tunnel_logged(tunnel).await;
            return Ok(self.reset_cancelled_to_idle());
        };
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
            last_end: None,
            host_away_remaining_secs: None,
            component: LinkComponentInfo::default(),
            revision: self.snapshot.revision,
        };
        self.commit_snapshot();
        Ok(self.snapshot())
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
        if self.snapshot.phase == LinkPhase::ConnectingGate {
            return Err(LinkError::new(LinkErrorCode::HostUnreachable));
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
                self.commit_snapshot();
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
                    self.close_with_reason(Some(LinkEndReason::HostGameExited))
                        .await;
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
                self.commit_snapshot();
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
        self.commit_snapshot();
    }

    /// 定期推进房主/访客后台探活、对端延迟合并、10 分钟超时与断线自动恢复。
    pub async fn tick(&mut self) -> bool {
        self.tick_cancellable(&CancellationToken::new()).await
    }

    /// 可协同取消的状态机周期步进：长耗时网络/探活等待可由 `cancel` 即时打断且不破坏房间状态。
    pub async fn tick_cancellable(&mut self, cancel: &CancellationToken) -> bool {
        let now = self.deps.clock.now();
        let mut runtime = std::mem::replace(&mut self.runtime, ActiveRuntime::None);
        let action = match runtime {
            ActiveRuntime::None => {
                self.runtime = runtime;
                return false;
            }
            ActiveRuntime::Host(ref mut host) => self.tick_host(host, now, cancel).await,
            ActiveRuntime::Guest(ref mut guest) => self.tick_guest(guest, now, cancel).await,
        };
        self.runtime = runtime;

        match action {
            RuntimeTickAction::Continue { changed } => {
                if changed {
                    self.commit_snapshot();
                }
                changed
            }
            RuntimeTickAction::EnterError(err, end_reason) => {
                self.teardown_runtime().await;
                let _recorded = self.fail_to_error_with_end(err, end_reason);
                true
            }
            RuntimeTickAction::CloseToIdle(end_reason) => {
                self.close_with_reason(end_reason).await;
                true
            }
        }
    }

    async fn tick_host(
        &mut self,
        host: &mut HostRuntime,
        now: Instant,
        cancel: &CancellationToken,
    ) -> RuntimeTickAction {
        let mut changed = false;
        let tunnel_alive = host
            .tunnel
            .as_mut()
            .and_then(|t| t.poll_alive().ok())
            .unwrap_or(false);
        if !tunnel_alive {
            if cancel.is_cancelled() {
                return RuntimeTickAction::Continue { changed };
            }
            let req = host.tunnel_request();
            match restart_tunnel_once(
                &mut host.tunnel,
                &mut host.tunnel_restarts,
                self.deps.timing.max_tunnel_restarts,
                req,
                &*self.deps.tunnel,
                &*self.deps.components,
            )
            .await
            {
                Ok(restarted) => changed |= restarted,
                Err(err) => {
                    return RuntimeTickAction::EnterError(err, Some(LinkEndReason::TunnelFailed));
                }
            }
        }

        if self.snapshot.phase == LinkPhase::HostAway
            && let Some(away_since) = host.away_since
        {
            let elapsed = now.saturating_duration_since(away_since);
            if elapsed >= self.deps.timing.host_away_timeout {
                return RuntimeTickAction::EnterError(
                    LinkError::new(LinkErrorCode::HostAway),
                    Some(LinkEndReason::HostAwayTimeout),
                );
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
            let Some(probe_res) = race_cancel(
                cancel,
                self.deps
                    .prober
                    .probe(port, self.deps.timing.lan_probe_timeout),
            )
            .await
            else {
                return RuntimeTickAction::Continue { changed };
            };
            host.last_lan_probe_at = now;
            match probe_res {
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

        if !cancel.is_cancelled()
            && now.saturating_duration_since(host.last_status_poll_at)
                >= self.deps.timing.status_poll_interval
        {
            let gate_players = host
                .gate
                .as_ref()
                .map(|g| g.players_snapshot())
                .unwrap_or_default();
            if let Some(ref tunnel) = host.tunnel {
                let Some(peers_res) = race_cancel(cancel, tunnel.query_peers()).await else {
                    return RuntimeTickAction::Continue { changed };
                };
                if let Ok(peers) = peers_res {
                    host.last_peers = peers;
                }
            }
            host.last_status_poll_at = now;
            let merged = merge_players(&gate_players, &host.last_peers, None);
            if self.snapshot.players != merged {
                self.snapshot.players = merged;
                changed = true;
            }
        }

        RuntimeTickAction::Continue { changed }
    }

    async fn tick_guest(
        &mut self,
        guest: &mut GuestRuntime,
        now: Instant,
        cancel: &CancellationToken,
    ) -> RuntimeTickAction {
        let mut changed = false;
        let tunnel_alive = guest
            .tunnel
            .as_mut()
            .and_then(|t| t.poll_alive().ok())
            .unwrap_or(false);
        if !tunnel_alive {
            if cancel.is_cancelled() {
                return RuntimeTickAction::Continue { changed };
            }
            let req = guest.tunnel_request();
            match restart_tunnel_once(
                &mut guest.tunnel,
                &mut guest.tunnel_restarts,
                self.deps.timing.max_tunnel_restarts,
                req,
                &*self.deps.tunnel,
                &*self.deps.components,
            )
            .await
            {
                Ok(restarted) => {
                    if restarted && let (Some(tunnel), Some(gate)) = (&guest.tunnel, &guest.gate) {
                        gate.set_rpc_port(tunnel.rpc_port());
                    }
                    changed |= restarted;
                }
                Err(err) => {
                    return RuntimeTickAction::EnterError(err, Some(LinkEndReason::TunnelFailed));
                }
            }
        }

        let Some(ref gate) = guest.gate else {
            return RuntimeTickAction::EnterError(
                LinkError::new(LinkErrorCode::TunnelFailed),
                Some(LinkEndReason::TunnelFailed),
            );
        };
        match gate.termination_reason() {
            Some(GuestTerminationReason::Kicked) => {
                return RuntimeTickAction::EnterError(
                    LinkError::new(LinkErrorCode::Kicked),
                    Some(LinkEndReason::Kicked),
                );
            }
            Some(GuestTerminationReason::RoomClosed) => {
                return RuntimeTickAction::CloseToIdle(Some(LinkEndReason::RoomClosed));
            }
            None => {}
        }

        if !gate.is_control_alive() {
            if self.snapshot.phase != LinkPhase::ConnectingGate {
                self.snapshot.phase = LinkPhase::ConnectingGate;
                changed = true;
            }
            if !cancel.is_cancelled()
                && guest.last_reconnect_at.is_none_or(|t| {
                    now.saturating_duration_since(t) >= self.deps.timing.reconnect_cooldown
                })
            {
                guest.last_reconnect_at = Some(now);
                match gate.reconnect(cancel).await {
                    Ok(welcome) => {
                        changed |= self.apply_guest_welcome(
                            &welcome,
                            &[],
                            guest.bound_account_uuid,
                            gate.is_control_alive(),
                        );
                    }
                    Err(GuestGateError::Cancelled) => {
                        guest.last_reconnect_at = None;
                        return RuntimeTickAction::Continue { changed };
                    }
                    Err(GuestGateError::Kicked(_)) => {
                        return RuntimeTickAction::EnterError(
                            LinkError::new(LinkErrorCode::Kicked),
                            Some(LinkEndReason::Kicked),
                        );
                    }
                    Err(GuestGateError::RoomClosed) => {
                        return RuntimeTickAction::CloseToIdle(Some(LinkEndReason::RoomClosed));
                    }
                    Err(GuestGateError::AuthSessionInvalid) => {
                        return RuntimeTickAction::EnterError(
                            LinkError::new(LinkErrorCode::NotGenuine),
                            None,
                        );
                    }
                    Err(err) => {
                        tracing::debug!(%err, "访客控制连接重连暂未成功，等待下一次重试");
                    }
                }
            }
        }

        if !cancel.is_cancelled()
            && now.saturating_duration_since(guest.last_status_poll_at)
                >= self.deps.timing.status_poll_interval
        {
            let welcome = gate.welcome_state();
            let peers = match guest.tunnel {
                Some(ref tunnel) => {
                    let Some(peers_res) = race_cancel(cancel, tunnel.query_peers()).await else {
                        return RuntimeTickAction::Continue { changed };
                    };
                    peers_res.unwrap_or_default()
                }
                None => Vec::new(),
            };
            guest.last_status_poll_at = now;
            changed |= self.apply_guest_welcome(
                &welcome,
                &peers,
                guest.bound_account_uuid,
                gate.is_control_alive(),
            );
        }

        RuntimeTickAction::Continue { changed }
    }

    fn apply_guest_welcome(
        &mut self,
        welcome: &WelcomeState,
        peers: &[PeerStatus],
        local_uuid: Uuid,
        control_alive: bool,
    ) -> bool {
        let mut changed = false;
        let next_phase = if !control_alive {
            LinkPhase::ConnectingGate
        } else if welcome.host_away {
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

    /// 清除上次房间被动结束的提示标记（界面确认或关闭提示条后调用）。
    pub fn clear_end_reason(&mut self) -> bool {
        if self.snapshot.last_end.take().is_some() {
            self.commit_snapshot();
            true
        } else {
            false
        }
    }

    /// 主动关闭或离开当前房间并释放全部隧道与门禁资源。
    pub async fn close(&mut self) -> LinkSnapshot {
        self.close_with_reason(None).await
    }

    async fn close_with_reason(&mut self, end_reason: Option<LinkEndReason>) -> LinkSnapshot {
        self.teardown_runtime().await;
        self.snapshot = LinkSnapshot {
            last_end: end_reason,
            revision: self.snapshot.revision,
            ..LinkSnapshot::default()
        };
        self.commit_snapshot();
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
        self.fail_to_error_with_end(error, None)
    }

    fn fail_to_error_with_end(
        &mut self,
        error: LinkError,
        end_reason: Option<LinkEndReason>,
    ) -> LinkError {
        self.snapshot = LinkSnapshot {
            role: LinkRole::Idle,
            phase: LinkPhase::Error,
            error: Some(error.clone()),
            last_end: end_reason,
            revision: self.snapshot.revision,
            ..LinkSnapshot::default()
        };
        self.commit_snapshot();
        error
    }
}
