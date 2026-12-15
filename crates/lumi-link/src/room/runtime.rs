//! 生产环境联机后端适配器（连接真实组件校验、EasyTier 进程、TCP 门禁与本地实例扫描）。

use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use lumi_foundation::paths::GameDir;
use lumi_instance::{InstanceConfig, LoaderKind};
use lumi_net::HttpClient;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::machine::{RoomMachine, RoomMachineDeps};
use super::types::{
    ComponentCheckError, ComponentChecker, GateBackend, GuestGateConnectRequest, GuestGateHandle,
    HostGateHandle, HostGateStartError, HostGateStartRequest, LanProber, LocalInstanceManifest,
    LocalPackScanner, RoomTimingConfig, SystemClock, TunnelBackend, TunnelHandle,
    TunnelStartRequest,
};
use crate::easytier::args::{EasyTierLaunchConfig, EasyTierRole, TunnelMode, build_core_args};
use crate::easytier::component::{
    ComponentError, InstalledComponent, TargetPlatform, component_dir, package_spec_for,
    verify_component_sync,
};
use crate::easytier::nodes::CommunityNodeCache;
use crate::easytier::process::EasyTierProcess;
use crate::easytier::status::{
    DEFAULT_CLI_QUERY_TIMEOUT, PeerStatus, merge_peer_and_route, query_cli_peers, query_cli_routes,
};
use crate::gate::auth::{BoxFuture, GateConfig, GateRegistry, MojangSessionVerifier};
use crate::gate::frame::GatePlayerInfo;
use crate::gate::guest::{
    EasyTierRouteGuard, GuestGateClient, GuestGateConfig, GuestGateError, GuestTerminationReason,
    WelcomeState,
};
use crate::gate::host::{HostGateError, HostGateServer};
use crate::manifest::{PackManifest, build_pack_manifest};
use crate::mc::status_ping::{LanServerStatus, probe_lan_server};

/// 线程安全共享 HTTP 客户端对：区分普通请求与专用于 Mojang 认证的无重定向客户端。
#[derive(Clone)]
pub struct SharedHttpClients {
    general: Arc<RwLock<HttpClient>>,
    auth: Arc<RwLock<HttpClient>>,
}

impl SharedHttpClients {
    pub fn new(general: HttpClient, auth: HttpClient) -> Self {
        Self {
            general: Arc::new(RwLock::new(general)),
            auth: Arc::new(RwLock::new(auth)),
        }
    }

    pub fn update(&self, general: HttpClient, auth: HttpClient) {
        self.update_general(general);
        self.update_auth(auth);
    }

    pub fn update_general(&self, general: HttpClient) {
        *self.general.write().unwrap_or_else(PoisonError::into_inner) = general;
    }

    pub fn update_auth(&self, auth: HttpClient) {
        *self.auth.write().unwrap_or_else(PoisonError::into_inner) = auth;
    }

    pub fn general(&self) -> HttpClient {
        self.general
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn auth(&self) -> HttpClient {
        self.auth
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// 生产组件校验器：启动前复核当前平台组件大小与 SHA-256。
pub struct RealComponentChecker {
    data_dir: PathBuf,
}

impl RealComponentChecker {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl ComponentChecker for RealComponentChecker {
    fn verify<'a>(&'a self) -> BoxFuture<'a, Result<InstalledComponent, ComponentCheckError>> {
        let data_dir = self.data_dir.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let platform = TargetPlatform::current()
                    .map_err(|err| ComponentCheckError::Corrupt(err.to_string()))?;
                let spec = package_spec_for(platform);
                let dir = component_dir(&data_dir);
                verify_component_sync(&dir, spec).map_err(|err| match err {
                    ComponentError::Missing(_) => ComponentCheckError::Missing,
                    other => ComponentCheckError::Corrupt(other.to_string()),
                })
            })
            .await
            .map_err(|err| {
                ComponentCheckError::Corrupt(format!("校验联机组件任务异常中止：{err}"))
            })?
        })
    }
}

/// 生产局域网服务器 Status 探活器。
#[derive(Debug, Default)]
pub struct RealLanProber;

impl LanProber for RealLanProber {
    fn probe<'a>(
        &'a self,
        port: u16,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<LanServerStatus, String>> {
        Box::pin(async move {
            probe_lan_server(port, timeout)
                .await
                .map_err(|err| err.to_string())
        })
    }
}

/// 生产 EasyTier 隧道进程管理器。
pub struct RealTunnelBackend {
    state_dir: PathBuf,
    clients: SharedHttpClients,
    node_cache: Arc<AsyncMutex<CommunityNodeCache>>,
}

impl RealTunnelBackend {
    pub fn new(data_dir: &Path, clients: SharedHttpClients) -> Self {
        Self {
            state_dir: component_dir(data_dir),
            clients,
            node_cache: Arc::new(AsyncMutex::new(CommunityNodeCache::default())),
        }
    }
}

struct RealTunnelHandle {
    process: EasyTierProcess,
    cli_path: PathBuf,
    rpc_port: u16,
    hostname: String,
    forward_port: Option<u16>,
}

impl TunnelHandle for RealTunnelHandle {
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
        self.process
            .try_wait()
            .map(|exit| exit.is_none())
            .map_err(|err| err.to_string())
    }

    fn query_peers<'a>(&'a self) -> BoxFuture<'a, Result<Vec<PeerStatus>, String>> {
        Box::pin(async move {
            let peers = query_cli_peers(&self.cli_path, self.rpc_port, DEFAULT_CLI_QUERY_TIMEOUT)
                .await
                .map_err(|err| err.to_string())?;
            let routes =
                match query_cli_routes(&self.cli_path, self.rpc_port, DEFAULT_CLI_QUERY_TIMEOUT)
                    .await
                {
                    Ok(routes) => routes,
                    Err(err) => {
                        tracing::debug!(%err, "查询 EasyTier 路由表辅助延迟失败");
                        Vec::new()
                    }
                };
            Ok(merge_peer_and_route(&peers, &routes))
        })
    }

    fn query_routes<'a>(&'a self) -> BoxFuture<'a, Result<Vec<PeerStatus>, String>> {
        Box::pin(async move {
            query_cli_routes(&self.cli_path, self.rpc_port, DEFAULT_CLI_QUERY_TIMEOUT)
                .await
                .map_err(|err| err.to_string())
        })
    }

    fn recent_logs(&self) -> Vec<String> {
        self.process.recent_logs()
    }

    fn stop(self: Box<Self>) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async move { self.process.stop().await.map_err(|err| err.to_string()) })
    }
}

impl TunnelBackend for RealTunnelBackend {
    fn start_tunnel<'a>(
        &'a self,
        request: TunnelStartRequest,
    ) -> BoxFuture<'a, Result<Box<dyn TunnelHandle>, String>> {
        Box::pin(async move {
            let rpc_port = allocate_loopback_port()?;
            let (role, forward_port) = match request.role {
                EasyTierRole::Host { gate_port } => (EasyTierRole::Host { gate_port }, None),
                EasyTierRole::Guest {
                    local_forward_port,
                    host_gate_port,
                } => {
                    let forward = if local_forward_port == 0 {
                        allocate_loopback_port()?
                    } else {
                        local_forward_port
                    };
                    (
                        EasyTierRole::Guest {
                            local_forward_port: forward,
                            host_gate_port,
                        },
                        Some(forward),
                    )
                }
            };

            let general_client = self.clients.general();
            let community_nodes = if request.mode == TunnelMode::DirectOnly {
                Vec::new()
            } else {
                self.node_cache
                    .lock()
                    .await
                    .resolve_node_urls_for_region(&general_client, request.node_region)
                    .await
            };
            let role_label = match role {
                EasyTierRole::Host { .. } => "host",
                EasyTierRole::Guest { .. } => "guest",
            };
            let custom_nodes_count = request.custom_nodes.len();
            let community_nodes_count = community_nodes.len();

            let launch_cfg = EasyTierLaunchConfig {
                role,
                mode: request.mode,
                network_name: request.network_name,
                network_secret: request.network_secret,
                machine_id: request.machine_id,
                hostname: request.hostname.clone(),
                rpc_port,
                custom_nodes: request.custom_nodes,
                community_nodes,
            };
            let spec = build_core_args(&launch_cfg).map_err(|err| err.to_string())?;
            tracing::info!(
                role = role_label,
                mode = ?request.mode,
                node_region = ?request.node_region,
                hostname = %request.hostname,
                rpc_port,
                ?forward_port,
                custom_nodes = custom_nodes_count,
                community_nodes = community_nodes_count,
                "准备启动 EasyTier 联机隧道进程"
            );
            let process = EasyTierProcess::spawn_easytier(
                &request.component.core_path,
                &spec,
                &self.state_dir,
            )
            .await
            .map_err(|err| err.to_string())?;

            Ok(Box::new(RealTunnelHandle {
                process,
                cli_path: request.component.cli_path,
                rpc_port,
                hostname: request.hostname,
                forward_port,
            }) as Box<dyn TunnelHandle>)
        })
    }
}

/// 生产门禁后端（房主固定使用 `auth` 无重定向客户端验证 Mojang `hasJoined`）。
pub struct RealGateBackend {
    clients: SharedHttpClients,
}

impl RealGateBackend {
    pub fn new(clients: SharedHttpClients) -> Self {
        Self { clients }
    }
}

struct RealHostGateHandle {
    server: HostGateServer,
}

impl HostGateHandle for RealHostGateHandle {
    fn local_port(&self) -> u16 {
        self.server.local_port()
    }

    fn set_lan_port(&self, port: Option<u16>) {
        self.server.registry().set_lan_port(port);
    }

    fn update_manifest(&self, manifest: PackManifest) {
        self.server.registry().update_manifest(manifest);
    }

    fn players_snapshot(&self) -> Vec<GatePlayerInfo> {
        self.server.registry().players_snapshot()
    }

    fn kick_player(&self, uuid: Uuid) -> bool {
        self.server.registry().kick_player(uuid)
    }

    fn shutdown(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            self.server.shutdown().await;
        })
    }
}

struct RealGuestGateHandle {
    client: GuestGateClient,
}

impl GuestGateHandle for RealGuestGateHandle {
    fn local_proxy_port(&self) -> u16 {
        self.client.local_proxy_port()
    }

    fn set_rpc_port(&self, port: u16) {
        self.client.set_rpc_port(port);
    }

    fn welcome_state(&self) -> WelcomeState {
        self.client.welcome_state()
    }

    fn termination_reason(&self) -> Option<GuestTerminationReason> {
        self.client.termination_reason()
    }

    fn is_control_alive(&self) -> bool {
        self.client.is_control_alive()
    }

    fn reconnect<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<WelcomeState, GuestGateError>> {
        Box::pin(async move { self.client.reconnect(cancel).await })
    }

    fn leave(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            self.client.leave().await;
        })
    }
}

impl GateBackend for RealGateBackend {
    fn start_host<'a>(
        &'a self,
        request: HostGateStartRequest,
    ) -> BoxFuture<'a, Result<Box<dyn HostGateHandle>, HostGateStartError>> {
        Box::pin(async move {
            let verifier = Arc::new(MojangSessionVerifier::new(self.clients.auth()));
            let config = GateConfig {
                max_players: request.max_players,
                ..GateConfig::default()
            }
            .normalized();
            let registry = Arc::new(GateRegistry::new(
                request.room_binding,
                request.host_name,
                request.manifest,
                request.lan_port,
                config,
                verifier,
            ));
            let server = HostGateServer::bind(request.gate_port, registry)
                .await
                .map_err(|err| match err {
                    HostGateError::Bind { port, source }
                        if source.kind() == ErrorKind::AddrInUse =>
                    {
                        HostGateStartError::BindInUse(port)
                    }
                    other => HostGateStartError::Other(other.to_string()),
                })?;
            Ok(Box::new(RealHostGateHandle { server }) as Box<dyn HostGateHandle>)
        })
    }

    fn connect_guest<'a>(
        &'a self,
        request: GuestGateConnectRequest,
    ) -> BoxFuture<'a, Result<Box<dyn GuestGateHandle>, GuestGateError>> {
        Box::pin(async move {
            let guard = Arc::new(EasyTierRouteGuard::new(
                request.cli_path,
                request.rpc_port,
                request.et_hostname.clone(),
                DEFAULT_CLI_QUERY_TIMEOUT,
            ));
            let config = GuestGateConfig::new(
                request.forward_port,
                request.room_binding,
                request.et_hostname,
                request.lumi_version,
            );
            let client =
                GuestGateClient::connect(config, guard, request.joiner, &request.cancel).await?;
            Ok(Box::new(RealGuestGateHandle { client }) as Box<dyn GuestGateHandle>)
        })
    }
}

/// 生产本地实例清单扫描器（在阻塞线程池读取磁盘实例并构建只读模组清单）。
pub struct RealLocalPackScanner {
    game_dir_provider: Arc<dyn Fn() -> GameDir + Send + Sync>,
}

impl RealLocalPackScanner {
    pub fn new(game_dir_provider: Arc<dyn Fn() -> GameDir + Send + Sync>) -> Self {
        Self { game_dir_provider }
    }
}

impl LocalPackScanner for RealLocalPackScanner {
    fn scan_local_manifests<'a>(
        &'a self,
        target_game_version: &'a str,
        target_loader_kind: Option<LoaderKind>,
    ) -> BoxFuture<'a, Vec<LocalInstanceManifest>> {
        let expected_version = target_game_version.to_owned();
        Box::pin(async move {
            let game = (self.game_dir_provider)();
            match tokio::task::spawn_blocking(move || {
                lumi_instance::list(&game)
                    .into_iter()
                    .filter(|inst| {
                        inst.config.game_version == expected_version
                            && inst.config.loader.as_ref().map(|l| l.kind) == target_loader_kind
                    })
                    .filter_map(|inst| {
                        let dir = match inst.game_dir(&game) {
                            Ok(dir) => dir,
                            Err(err) => {
                                tracing::debug!(id = %inst.id, %err, "跳过路径不安全的实例");
                                return None;
                            }
                        };
                        match build_pack_manifest(&dir, &inst.config, None) {
                            Ok(manifest) => Some(LocalInstanceManifest {
                                instance_id: inst.id,
                                manifest,
                            }),
                            Err(err) => {
                                tracing::debug!(id = %inst.id, %err, "跳过无法生成联机清单的实例");
                                None
                            }
                        }
                    })
                    .collect()
            })
            .await
            {
                Ok(list) => list,
                Err(err) => {
                    tracing::warn!(%err, "扫描本地实例联机清单任务异常中止");
                    Vec::new()
                }
            }
        })
    }

    fn build_host_manifest<'a>(
        &'a self,
        instance_dir: &'a Path,
        config: &'a InstanceConfig,
        protocol_version: Option<i32>,
    ) -> BoxFuture<'a, Result<PackManifest, String>> {
        let dir = instance_dir.to_path_buf();
        let cfg = config.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                build_pack_manifest(&dir, &cfg, protocol_version).map_err(|err| err.to_string())
            })
            .await
            .map_err(|err| format!("生成房主模组清单任务异常中止：{err}"))?
        })
    }
}

impl RoomMachine {
    /// 组装绑定生产运行时的联机房间状态机实例。
    pub fn new_production(
        data_dir: PathBuf,
        clients: SharedHttpClients,
        scanner: Arc<dyn LocalPackScanner>,
    ) -> Self {
        let tunnel = Arc::new(RealTunnelBackend::new(&data_dir, clients.clone()));
        let gate = Arc::new(RealGateBackend::new(clients));
        let deps = RoomMachineDeps {
            clock: Arc::new(SystemClock),
            components: Arc::new(RealComponentChecker::new(data_dir)),
            prober: Arc::new(RealLanProber),
            tunnel,
            gate,
            scanner,
            timing: RoomTimingConfig::default(),
        };
        Self::new(deps)
    }
}

fn allocate_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
        .map_err(|err| format!("分配本机空闲端口失败：{err}"))?;
    let addr = listener
        .local_addr()
        .map_err(|err| format!("读取分配的本机端口失败：{err}"))?;
    Ok(addr.port())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumi_instance::LoaderRef;
    use tempfile::tempdir;

    #[tokio::test]
    async fn real_component_checker_verifies_async_missing_and_corrupt() {
        let dir = tempdir().expect("创建临时目录");
        let checker = RealComponentChecker::new(dir.path().to_path_buf());
        assert_eq!(checker.verify().await, Err(ComponentCheckError::Missing));

        let platform = TargetPlatform::current().expect("支持当前平台");
        let spec = package_spec_for(platform);
        let comp_dir = component_dir(dir.path());
        std::fs::create_dir_all(&comp_dir).expect("创建组件目录");
        for retained in spec.retained_files {
            std::fs::write(comp_dir.join(retained.file_name), b"corrupt-bytes")
                .expect("写入损坏组件文件");
        }
        assert!(matches!(
            checker.verify().await,
            Err(ComponentCheckError::Corrupt(_))
        ));
    }

    #[tokio::test]
    async fn real_local_pack_scanner_filters_before_building_manifests() {
        let dir = tempdir().expect("创建临时游戏目录");
        let game = GameDir::new(dir.path());

        let match_cfg = InstanceConfig::new(
            "Match",
            "1.20.4",
            Some(LoaderRef {
                kind: LoaderKind::Fabric,
                version: "0.15.11".to_owned(),
            }),
        );
        let wrong_ver_cfg = InstanceConfig::new(
            "WrongVer",
            "1.19.4",
            Some(LoaderRef {
                kind: LoaderKind::Fabric,
                version: "0.15.11".to_owned(),
            }),
        );
        let wrong_loader_cfg = InstanceConfig::new(
            "WrongLoader",
            "1.20.4",
            Some(LoaderRef {
                kind: LoaderKind::Forge,
                version: "49.0.30".to_owned(),
            }),
        );
        let vanilla_cfg = InstanceConfig::new("Vanilla", "1.20.4", None);

        lumi_instance::create(&game, "inst-match", &match_cfg).expect("创建匹配实例");
        lumi_instance::create(&game, "inst-wrong-ver", &wrong_ver_cfg).expect("创建错版本实例");
        lumi_instance::create(&game, "inst-wrong-loader", &wrong_loader_cfg)
            .expect("创建错加载器实例");
        lumi_instance::create(&game, "inst-vanilla", &vanilla_cfg).expect("创建原版实例");

        let match_mods = game.instance_dir("inst-match").unwrap().join("mods");
        std::fs::create_dir_all(&match_mods).expect("创建 mods 目录");
        std::fs::write(match_mods.join("sodium.jar"), b"sodium-bytes").expect("写入模组");

        let scanner = RealLocalPackScanner::new(Arc::new(move || game.clone()));
        let fabric_matches = scanner
            .scan_local_manifests("1.20.4", Some(LoaderKind::Fabric))
            .await;
        assert_eq!(fabric_matches.len(), 1);
        assert_eq!(fabric_matches[0].instance_id, "inst-match");
        assert_eq!(fabric_matches[0].manifest.mods.len(), 1);

        let vanilla_matches = scanner.scan_local_manifests("1.20.4", None).await;
        assert_eq!(vanilla_matches.len(), 1);
        assert_eq!(vanilla_matches[0].instance_id, "inst-vanilla");
    }
}
