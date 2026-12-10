//! 访客正版门禁客户端、路由安全守卫与本机固定游戏代理。
//!
//! 安全边界：
//! - 发起门禁连接与重连前，必须先通过 [`HostRouteGuard`] 确认 `10.126.126.1` 不属于本机；
//! - `guest_nonce` 严格在收到房主的 `Challenge { host_nonce }` 之后才生成；
//! - 收到 `Welcome` 清单后立刻过 [`validate_untrusted_manifest`]，不合格拒绝启动本机代理；
//! - 本机固定监听 `127.0.0.1:<P>`，新游戏连入自动附带当前最新通行证。

use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use lumi_auth::microsoft::VerifiedSession;
use lumi_auth::session_server::{SessionServerError, join_link};
use lumi_net::HttpClient;
use tokio::io::AsyncWriteExt;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::code::GateBinding;
use crate::easytier::status::{
    HostRouteError, PeerStatus, query_cli_routes, verify_guest_host_route,
};
use crate::manifest::{PackManifest, validate_untrusted_manifest};

use super::auth::BoxFuture;
use super::frame::{
    ClientFrame, FrameError, GATE_PROTO_VERSION, GatePass, GatePlayerInfo, GateRejectCode,
    MAX_CONTROL_FRAME_BYTES, MAX_MANIFEST_FRAME_BYTES, Nonce32, ServerFrame, is_valid_mc_name,
    read_frame, validate_gate_players, write_frame, write_magic,
};

/// 访客发起端口转发或门禁连接前，校验 `10.126.126.1` 路由归属的守卫抽象。
pub trait HostRouteGuard: Send + Sync {
    fn verify_host_route<'a>(
        &'a self,
        expected_host_hostname: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<PeerStatus>, HostRouteError>>;

    fn set_rpc_port(&self, _port: u16) {}
}

/// 生产环境守卫：调用 `easytier-cli route` 后使用 [`verify_guest_host_route`] 校验。
#[derive(Debug, Clone)]
pub struct EasyTierRouteGuard {
    cli_path: PathBuf,
    rpc_port: Arc<AtomicU16>,
    local_hostname: String,
    timeout: Duration,
}

impl EasyTierRouteGuard {
    pub fn new(
        cli_path: PathBuf,
        rpc_port: u16,
        local_hostname: impl Into<String>,
        timeout: Duration,
    ) -> Self {
        Self {
            cli_path,
            rpc_port: Arc::new(AtomicU16::new(rpc_port)),
            local_hostname: local_hostname.into(),
            timeout,
        }
    }

    pub fn rpc_port(&self) -> u16 {
        self.rpc_port.load(Ordering::Acquire)
    }

    pub fn set_rpc_port(&self, port: u16) {
        self.rpc_port.store(port, Ordering::Release);
    }
}

impl HostRouteGuard for EasyTierRouteGuard {
    fn verify_host_route<'a>(
        &'a self,
        expected_host_hostname: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<PeerStatus>, HostRouteError>> {
        Box::pin(async move {
            let rpc_port = self.rpc_port();
            let routes = match query_cli_routes(&self.cli_path, rpc_port, self.timeout).await {
                Ok(routes) => routes,
                Err(err) => {
                    tracing::warn!(%err, "查询 EasyTier 路由表校验房主地址失败");
                    return Err(HostRouteError::HostNotFound);
                }
            };
            let host = match verify_guest_host_route(
                &routes,
                &self.local_hostname,
                expected_host_hostname,
            ) {
                Ok(host) => host,
                Err(err) => {
                    tracing::warn!(%err, "访客路由安全守卫校验未通过");
                    return Err(err);
                }
            };
            Ok(Some(host))
        })
    }

    fn set_rpc_port(&self, port: u16) {
        EasyTierRouteGuard::set_rpc_port(self, port);
    }
}

/// 基于静态路由快照的守卫（测试与离线验证复用真实 `verify_guest_host_route`）。
#[derive(Debug, Clone)]
pub struct StaticRouteGuard {
    local_hostname: String,
    routes: Vec<PeerStatus>,
}

impl StaticRouteGuard {
    pub fn new(local_hostname: impl Into<String>, routes: Vec<PeerStatus>) -> Self {
        Self {
            local_hostname: local_hostname.into(),
            routes,
        }
    }

    /// 构造健康的双端路由表：本机持有 `10.126.126.2`，房主持有 `10.126.126.1`。
    pub fn healthy_pair(
        local_hostname: impl Into<String>,
        host_hostname: impl Into<String>,
    ) -> Self {
        use crate::easytier::args::HOST_VIRTUAL_IP;
        use crate::easytier::status::ConnectionKind;

        let local = local_hostname.into();
        let host = host_hostname.into();
        Self {
            local_hostname: local.clone(),
            routes: vec![
                PeerStatus {
                    hostname: local,
                    ipv4: Some("10.126.126.2".to_owned()),
                    connection: ConnectionKind::Local,
                    latency_ms: None,
                    hops: Some(0),
                    tunnel_proto: None,
                    next_hop_hostname: Some("Local".to_owned()),
                },
                PeerStatus {
                    hostname: host,
                    ipv4: Some(HOST_VIRTUAL_IP.to_owned()),
                    connection: ConnectionKind::Direct,
                    latency_ms: Some(15),
                    hops: Some(1),
                    tunnel_proto: Some("tcp".to_owned()),
                    next_hop_hostname: Some("DIRECT".to_owned()),
                },
            ],
        }
    }
}

impl HostRouteGuard for StaticRouteGuard {
    fn verify_host_route<'a>(
        &'a self,
        expected_host_hostname: Option<&'a str>,
    ) -> BoxFuture<'a, Result<Option<PeerStatus>, HostRouteError>> {
        Box::pin(async move {
            let host = verify_guest_host_route(
                &self.routes,
                &self.local_hostname,
                expected_host_hostname,
            )?;
            Ok(Some(host))
        })
    }
}

/// 访客向 Mojang 会话服务器登记的身份摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestJoinIdentity {
    pub uuid: Uuid,
    pub name: String,
}

/// 访客会话登记抽象（绝不接受外部指定 `serverId`）。
pub trait SessionJoiner: Send + Sync {
    fn identity(&self) -> GuestJoinIdentity;

    fn join<'a>(
        &'a self,
        room_binding: &'a GateBinding,
        host_nonce: &'a Nonce32,
        guest_nonce: &'a Nonce32,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), SessionServerError>>;
}

/// 生产环境 Mojang `join_link` 实现。
#[derive(Clone)]
pub struct MojangSessionJoiner {
    client: HttpClient,
    session: VerifiedSession,
}

impl MojangSessionJoiner {
    pub fn new(client: HttpClient, session: VerifiedSession) -> Self {
        Self { client, session }
    }
}

impl SessionJoiner for MojangSessionJoiner {
    fn identity(&self) -> GuestJoinIdentity {
        GuestJoinIdentity {
            uuid: self.session.profile().uuid,
            name: self.session.profile().name.clone(),
        }
    }

    fn join<'a>(
        &'a self,
        room_binding: &'a GateBinding,
        host_nonce: &'a Nonce32,
        guest_nonce: &'a Nonce32,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), SessionServerError>> {
        Box::pin(async move {
            join_link(
                &self.client,
                &self.session,
                room_binding.as_bytes(),
                host_nonce.as_bytes(),
                guest_nonce.as_bytes(),
                cancel,
            )
            .await
        })
    }
}

/// 访客门禁连接配置。
#[derive(Debug, Clone)]
pub struct GuestGateConfig {
    pub forward_port: u16,
    pub room_binding: GateBinding,
    pub et_hostname: String,
    pub lumi_version: String,
    pub connect_timeout: Duration,
    pub auth_timeout: Duration,
    pub heartbeat_interval: Duration,
}

impl GuestGateConfig {
    pub fn new(
        forward_port: u16,
        room_binding: GateBinding,
        et_hostname: impl Into<String>,
        lumi_version: impl Into<String>,
    ) -> Self {
        Self {
            forward_port,
            room_binding,
            et_hostname: et_hostname.into(),
            lumi_version: lumi_version.into(),
            connect_timeout: Duration::from_secs(5),
            auth_timeout: Duration::from_secs(30),
            heartbeat_interval: Duration::from_secs(15),
        }
    }
}

/// 访客门禁错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GuestGateError {
    #[error(transparent)]
    HostRoute(#[from] HostRouteError),
    #[error("已取消加入联机房间")]
    Cancelled,
    #[error("连接房主门禁失败：{0}")]
    HostUnreachable(String),
    #[error("{0}")]
    ProtocolMismatch(String),
    #[error("当前账号正版核验已过期，请刷新会话后重新加入")]
    AuthSessionInvalid,
    #[error("暂时无法连接 Mojang 验证账号：{0}")]
    MojangUnavailable(String),
    #[error("房主门禁拒绝连接：{message}")]
    Rejected {
        code: GateRejectCode,
        message: String,
    },
    #[error("你已被房主请出该房间：{0}")]
    Kicked(String),
    #[error("房主已关闭该联机房间")]
    RoomClosed,
    #[error("启动本机游戏代理端口失败：{0}")]
    LocalProxyBind(String),
    #[error("门禁协议交互异常：{0}")]
    Protocol(String),
}

/// 房主欢迎帧携带的房间状态。
#[derive(Debug, Clone, PartialEq)]
pub struct WelcomeState {
    pub host_name: String,
    pub manifest: PackManifest,
    pub players: Vec<GatePlayerInfo>,
    pub host_away: bool,
    pub host_et_hostname: Option<String>,
}

/// 访客门禁连接被动结束原因（区分被房主请出与正常关房）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestTerminationReason {
    Kicked,
    RoomClosed,
}

struct ControlHandle {
    cancel: CancellationToken,
    leave_flag: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

struct GuestSharedState {
    pass: RwLock<GatePass>,
    welcome: RwLock<WelcomeState>,
    terminated: RwLock<Option<GuestTerminationReason>>,
    proxy_cancel: CancellationToken,
}

/// 访客门禁客户端句柄（持有控制连接心跳任务与固定本机游戏代理 `127.0.0.1:P`）。
pub struct GuestGateClient {
    config: GuestGateConfig,
    local_proxy_port: u16,
    route_guard: Arc<dyn HostRouteGuard>,
    joiner: Arc<dyn SessionJoiner>,
    shared: Arc<GuestSharedState>,
    control: Mutex<Option<ControlHandle>>,
    proxy_task: Option<JoinHandle<()>>,
}

impl GuestGateClient {
    /// 校验路由归属 → 完成正版认证 → 校验房主清单 → 启动本机游戏代理与控制心跳。
    pub async fn connect(
        config: GuestGateConfig,
        route_guard: Arc<dyn HostRouteGuard>,
        joiner: Arc<dyn SessionJoiner>,
        cancel: &CancellationToken,
    ) -> Result<Self, GuestGateError> {
        let host_et_hostname = verify_route_guard(&*route_guard, None, cancel).await?;
        let (stream, pass, mut welcome) = perform_full_auth(&config, &*joiner, cancel).await?;
        welcome.host_et_hostname = host_et_hostname;

        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(|err| GuestGateError::LocalProxyBind(err.to_string()))?;
        let local_proxy_port = listener
            .local_addr()
            .map_err(|err| GuestGateError::LocalProxyBind(err.to_string()))?
            .port();

        let shared = Arc::new(GuestSharedState {
            pass: RwLock::new(pass),
            welcome: RwLock::new(welcome),
            terminated: RwLock::new(None),
            proxy_cancel: CancellationToken::new(),
        });

        let proxy_task = spawn_local_proxy_task(
            listener,
            config.forward_port,
            config.connect_timeout,
            Arc::clone(&shared),
        );
        let control_handle =
            spawn_control_task(stream, config.heartbeat_interval, Arc::clone(&shared));

        Ok(Self {
            config,
            local_proxy_port,
            route_guard,
            joiner,
            shared,
            control: Mutex::new(Some(control_handle)),
            proxy_task: Some(proxy_task),
        })
    }

    pub fn local_proxy_port(&self) -> u16 {
        self.local_proxy_port
    }

    pub fn set_rpc_port(&self, port: u16) {
        self.route_guard.set_rpc_port(port);
    }

    pub fn welcome_state(&self) -> WelcomeState {
        self.shared
            .welcome
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn is_terminated(&self) -> bool {
        self.termination_reason().is_some()
    }

    pub fn termination_reason(&self) -> Option<GuestTerminationReason> {
        *self
            .shared
            .terminated
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn is_control_alive(&self) -> bool {
        self.control
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|handle| !handle.task.is_finished())
    }

    /// 断线重连：先校验路由无冲突并钉住初次加入时的房主节点 → 优先发 `Resume` 复用通行证（不走 Mojang）→ 通行证失效时自动回退重认证。
    pub async fn reconnect(
        &self,
        cancel: &CancellationToken,
    ) -> Result<WelcomeState, GuestGateError> {
        if let Some(reason) = self.termination_reason() {
            return Err(match reason {
                GuestTerminationReason::Kicked => {
                    GuestGateError::Kicked(GateRejectCode::Kicked.default_message().to_owned())
                }
                GuestTerminationReason::RoomClosed => GuestGateError::RoomClosed,
            });
        }
        if self.shared.proxy_cancel.is_cancelled() {
            return Err(GuestGateError::RoomClosed);
        }

        // 先停止旧控制循环（不设 leave_flag，避免让房主作废通行证）
        self.stop_control_without_leave().await;

        let pinned_host = self
            .shared
            .welcome
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .host_et_hostname
            .clone();
        let host_et_hostname =
            verify_route_guard(&*self.route_guard, pinned_host.as_deref(), cancel).await?;
        let current_pass = self
            .shared
            .pass
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();

        let (stream, new_pass, mut welcome) =
            match try_resume_control(&self.config, &current_pass, cancel).await? {
                ResumeAttempt::Resumed {
                    stream,
                    pass,
                    welcome,
                } => (stream, pass, *welcome),
                ResumeAttempt::NeedFullAuth => {
                    perform_full_auth(&self.config, &*self.joiner, cancel).await?
                }
            };
        welcome.host_et_hostname = host_et_hostname.or(pinned_host);

        *self
            .shared
            .pass
            .write()
            .unwrap_or_else(PoisonError::into_inner) = new_pass;
        *self
            .shared
            .welcome
            .write()
            .unwrap_or_else(PoisonError::into_inner) = welcome.clone();

        let control_handle = spawn_control_task(
            stream,
            self.config.heartbeat_interval,
            Arc::clone(&self.shared),
        );
        *self.control.lock().unwrap_or_else(PoisonError::into_inner) = Some(control_handle);

        Ok(welcome)
    }

    /// 主动离开房间，发送 `Leave` 后关闭本机代理与控制任务。
    pub async fn leave(mut self) {
        let prev = self
            .control
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(handle) = prev {
            handle.leave_flag.store(true, Ordering::SeqCst);
            handle.cancel.cancel();
            if let Err(err) = handle.task.await {
                tracing::debug!(%err, "等待访客控制连接退出异常");
            }
        }
        self.shared.proxy_cancel.cancel();
        if let Some(proxy_task) = self.proxy_task.take()
            && let Err(err) = proxy_task.await
        {
            tracing::debug!(%err, "等待访客本地游戏代理退出异常");
        }
    }

    async fn stop_control_without_leave(&self) {
        let prev = self
            .control
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(handle) = prev {
            handle.cancel.cancel();
            if let Err(err) = handle.task.await {
                tracing::debug!(%err, "等待旧访客控制任务结束异常");
            }
        }
    }
}

impl Drop for GuestGateClient {
    fn drop(&mut self) {
        self.shared.proxy_cancel.cancel();
        if let Some(handle) = self
            .control
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            handle.cancel.cancel();
            handle.task.abort();
        }
        if let Some(proxy_task) = self.proxy_task.take() {
            proxy_task.abort();
        }
    }
}

enum ResumeAttempt {
    Resumed {
        stream: TcpStream,
        pass: GatePass,
        welcome: Box<WelcomeState>,
    },
    NeedFullAuth,
}

async fn run_cancellable<T>(
    cancel: &CancellationToken,
    fut: impl std::future::Future<Output = T>,
) -> Result<T, GuestGateError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(GuestGateError::Cancelled),
        res = fut => Ok(res),
    }
}

async fn verify_route_guard(
    guard: &dyn HostRouteGuard,
    expected_host_hostname: Option<&str>,
    cancel: &CancellationToken,
) -> Result<Option<String>, GuestGateError> {
    let host_peer =
        run_cancellable(cancel, guard.verify_host_route(expected_host_hostname)).await??;
    Ok(host_peer.map(|peer| peer.hostname))
}

async fn open_gate_stream(
    forward_port: u16,
    connect_timeout: Duration,
    cancel: &CancellationToken,
) -> Result<TcpStream, GuestGateError> {
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, forward_port);
    let mut stream = run_cancellable(
        cancel,
        tokio::time::timeout(connect_timeout, TcpStream::connect(addr)),
    )
    .await?
    .map_err(|_| GuestGateError::HostUnreachable("连接房主门禁超时".to_owned()))?
    .map_err(|err| GuestGateError::HostUnreachable(err.to_string()))?;

    if let Err(err) = stream.set_nodelay(true) {
        tracing::debug!(%err, "设置门禁 TCP 连接 nodelay 失败");
    }
    run_cancellable(cancel, write_magic(&mut stream))
        .await?
        .map_err(map_handshake_frame_err)?;
    Ok(stream)
}

async fn perform_full_auth(
    config: &GuestGateConfig,
    joiner: &dyn SessionJoiner,
    cancel: &CancellationToken,
) -> Result<(TcpStream, GatePass, WelcomeState), GuestGateError> {
    let mut stream = open_gate_stream(config.forward_port, config.connect_timeout, cancel).await?;
    let hello = ClientFrame::Hello {
        proto: GATE_PROTO_VERSION,
        lumi: config.lumi_version.clone(),
    };
    run_cancellable(
        cancel,
        write_frame(&mut stream, &hello, MAX_CONTROL_FRAME_BYTES),
    )
    .await?
    .map_err(map_handshake_frame_err)?;

    let challenge_timeout = config
        .auth_timeout
        .min(config.connect_timeout.max(Duration::from_secs(6)));
    let challenge: ServerFrame = run_cancellable(
        cancel,
        read_frame(&mut stream, MAX_CONTROL_FRAME_BYTES, challenge_timeout),
    )
    .await?
    .map_err(map_handshake_frame_err)?;

    let host_nonce = match challenge {
        ServerFrame::Challenge { host_nonce } => host_nonce,
        ServerFrame::Reject {
            code, host_proto, ..
        } => return Err(map_server_reject(code, host_proto)),
        ServerFrame::Kicked { .. } => {
            return Err(GuestGateError::Kicked(
                GateRejectCode::Kicked.default_message().to_owned(),
            ));
        }
        ServerFrame::RoomClosed => return Err(GuestGateError::RoomClosed),
        _ => {
            return Err(GuestGateError::Protocol(
                "期望房主发送 Challenge 挑战帧".to_owned(),
            ));
        }
    };

    // 安全铁律：必须在收到房主 Challenge 之后才现生成访客随机数
    let guest_nonce = Nonce32::random()
        .map_err(|err| GuestGateError::Protocol(format!("生成访客随机凭据失败：{err}")))?;
    joiner
        .join(&config.room_binding, &host_nonce, &guest_nonce, cancel)
        .await
        .map_err(map_session_join_err)?;

    let identity = joiner.identity();
    let joined = ClientFrame::Joined {
        name: identity.name,
        uuid: identity.uuid,
        guest_nonce,
        et_hostname: config.et_hostname.clone(),
    };
    run_cancellable(
        cancel,
        write_frame(&mut stream, &joined, MAX_CONTROL_FRAME_BYTES),
    )
    .await?
    .map_err(map_handshake_frame_err)?;

    let (pass, welcome) =
        read_and_validate_welcome(&mut stream, config.auth_timeout, cancel).await?;
    Ok((stream, pass, welcome))
}

async fn try_resume_control(
    config: &GuestGateConfig,
    pass: &GatePass,
    cancel: &CancellationToken,
) -> Result<ResumeAttempt, GuestGateError> {
    let mut stream = open_gate_stream(config.forward_port, config.connect_timeout, cancel).await?;
    let resume = ClientFrame::Resume {
        proto: GATE_PROTO_VERSION,
        lumi: config.lumi_version.clone(),
        pass: pass.clone(),
        et_hostname: config.et_hostname.clone(),
    };
    run_cancellable(
        cancel,
        write_frame(&mut stream, &resume, MAX_CONTROL_FRAME_BYTES),
    )
    .await?
    .map_err(map_handshake_frame_err)?;

    let frame: ServerFrame = run_cancellable(
        cancel,
        read_frame(&mut stream, MAX_MANIFEST_FRAME_BYTES, config.auth_timeout),
    )
    .await?
    .map_err(map_handshake_frame_err)?;

    match frame {
        ServerFrame::Welcome {
            pass,
            host_name,
            manifest,
            players,
        } => {
            let welcome = validate_welcome_manifest(host_name, manifest, players)?;
            Ok(ResumeAttempt::Resumed {
                stream,
                pass,
                welcome: Box::new(welcome),
            })
        }
        ServerFrame::Reject {
            code: GateRejectCode::PassInvalid,
            ..
        } => Ok(ResumeAttempt::NeedFullAuth),
        ServerFrame::Reject {
            code, host_proto, ..
        } => Err(map_server_reject(code, host_proto)),
        ServerFrame::Kicked { .. } => Err(GuestGateError::Kicked(
            GateRejectCode::Kicked.default_message().to_owned(),
        )),
        ServerFrame::RoomClosed => Err(GuestGateError::RoomClosed),
        _ => Err(GuestGateError::Protocol(
            "期望房主发送 Welcome 或 Reject 响应帧".to_owned(),
        )),
    }
}

async fn read_and_validate_welcome(
    stream: &mut TcpStream,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<(GatePass, WelcomeState), GuestGateError> {
    let frame: ServerFrame = run_cancellable(
        cancel,
        read_frame(stream, MAX_MANIFEST_FRAME_BYTES, timeout),
    )
    .await?
    .map_err(map_handshake_frame_err)?;

    match frame {
        ServerFrame::Welcome {
            pass,
            host_name,
            manifest,
            players,
        } => {
            let welcome = validate_welcome_manifest(host_name, manifest, players)?;
            Ok((pass, welcome))
        }
        ServerFrame::Reject {
            code, host_proto, ..
        } => Err(map_server_reject(code, host_proto)),
        ServerFrame::Kicked { .. } => Err(GuestGateError::Kicked(
            GateRejectCode::Kicked.default_message().to_owned(),
        )),
        ServerFrame::RoomClosed => Err(GuestGateError::RoomClosed),
        _ => Err(GuestGateError::Protocol(
            "期望房主发送 Welcome 欢迎帧".to_owned(),
        )),
    }
}

fn validate_welcome_manifest(
    host_name: String,
    manifest: PackManifest,
    players: Vec<GatePlayerInfo>,
) -> Result<WelcomeState, GuestGateError> {
    if !is_valid_mc_name(&host_name) {
        tracing::warn!("房主名不符合 Minecraft 用户名格式，已拒绝加入");
        return Err(GuestGateError::Rejected {
            code: GateRejectCode::GateRejected,
            message: GateRejectCode::GateRejected.default_message().to_owned(),
        });
    }
    if !validate_gate_players(&players) {
        tracing::warn!("房主返回的玩家列表格式或数量异常，已拒绝加入");
        return Err(GuestGateError::Rejected {
            code: GateRejectCode::GateRejected,
            message: GateRejectCode::GateRejected.default_message().to_owned(),
        });
    }
    if let Err(err) = validate_untrusted_manifest(&manifest) {
        tracing::warn!(%err, "房主返回的房间清单异常，已拒绝加入");
        return Err(GuestGateError::Rejected {
            code: GateRejectCode::GateRejected,
            message: "房主返回的房间清单异常，已拒绝加入".to_owned(),
        });
    }
    Ok(WelcomeState {
        host_name,
        manifest,
        players,
        host_away: false,
        host_et_hostname: None,
    })
}

fn spawn_control_task(
    stream: TcpStream,
    heartbeat_interval: Duration,
    shared: Arc<GuestSharedState>,
) -> ControlHandle {
    let cancel = CancellationToken::new();
    let leave_flag = Arc::new(AtomicBool::new(false));
    let task_cancel = cancel.clone();
    let task_leave = Arc::clone(&leave_flag);

    let task = tokio::spawn(async move {
        run_guest_control_loop(stream, heartbeat_interval, shared, task_cancel, task_leave).await;
    });

    ControlHandle {
        cancel,
        leave_flag,
        task,
    }
}

async fn run_guest_control_loop(
    stream: TcpStream,
    heartbeat_interval: Duration,
    shared: Arc<GuestSharedState>,
    cancel: CancellationToken,
    leave_flag: Arc<AtomicBool>,
) {
    let hb_interval = heartbeat_interval.max(Duration::from_millis(20));
    let read_timeout = hb_interval.saturating_mul(4).max(Duration::from_secs(1));
    let (mut reader, mut writer) = stream.into_split();
    let stop = CancellationToken::new();

    tokio::join!(
        run_guest_control_reader(&mut reader, read_timeout, &shared, &cancel, &stop),
        run_guest_control_writer(&mut writer, hb_interval, &cancel, &stop, &leave_flag),
    );
}

async fn run_guest_control_reader(
    reader: &mut OwnedReadHalf,
    read_timeout: Duration,
    shared: &GuestSharedState,
    cancel: &CancellationToken,
    stop: &CancellationToken,
) {
    loop {
        let res = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            () = stop.cancelled() => break,
            res = read_frame::<_, ServerFrame>(reader, MAX_CONTROL_FRAME_BYTES, read_timeout) => res,
        };
        match res {
            Ok(ServerFrame::Pong { .. }) => {}
            Ok(ServerFrame::PlayersUpdate { players, host_away }) => {
                if !validate_gate_players(&players) {
                    tracing::warn!("收到格式异常的玩家列表更新，已丢弃");
                    continue;
                }
                let mut guard = shared
                    .welcome
                    .write()
                    .unwrap_or_else(PoisonError::into_inner);
                guard.players = players;
                guard.host_away = host_away;
            }
            Ok(ServerFrame::Kicked { .. }) => {
                *shared
                    .terminated
                    .write()
                    .unwrap_or_else(PoisonError::into_inner) = Some(GuestTerminationReason::Kicked);
                shared.proxy_cancel.cancel();
                break;
            }
            Ok(ServerFrame::RoomClosed) => {
                *shared
                    .terminated
                    .write()
                    .unwrap_or_else(PoisonError::into_inner) =
                    Some(GuestTerminationReason::RoomClosed);
                shared.proxy_cancel.cancel();
                break;
            }
            Ok(_) => break,
            Err(err) => {
                tracing::debug!(%err, "访客门禁控制连接读取结束");
                break;
            }
        }
    }
    stop.cancel();
}

async fn run_guest_control_writer(
    writer: &mut OwnedWriteHalf,
    hb_interval: Duration,
    cancel: &CancellationToken,
    stop: &CancellationToken,
    leave_flag: &AtomicBool,
) {
    let mut ticker = tokio::time::interval(hb_interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ticker.tick().await;
    let mut next_seq = 1u32;

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            () = stop.cancelled() => break,
            _ = ticker.tick() => {
                let seq = next_seq;
                next_seq = next_seq.wrapping_add(1);
                if let Err(err) = write_frame(writer, &ClientFrame::Ping { seq }, MAX_CONTROL_FRAME_BYTES).await {
                    tracing::debug!(%err, "发送访客门禁心跳失败");
                    break;
                }
            }
        }
    }

    if leave_flag.load(Ordering::SeqCst)
        && let Err(err) =
            tokio::time::timeout(Duration::from_millis(500), write_and_flush_leave(writer)).await
    {
        tracing::debug!(%err, "发送访客主动离开帧超时");
    }
    stop.cancel();
}

async fn write_and_flush_leave(writer: &mut OwnedWriteHalf) {
    if let Err(err) = write_frame(writer, &ClientFrame::Leave, MAX_CONTROL_FRAME_BYTES).await {
        tracing::debug!(%err, "写入访客 Leave 帧失败");
        return;
    }
    if let Err(err) = writer.flush().await {
        tracing::debug!(%err, "刷新访客 Leave 帧缓冲区失败");
    }
}

fn spawn_local_proxy_task(
    listener: TcpListener,
    forward_port: u16,
    connect_timeout: Duration,
    shared: Arc<GuestSharedState>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let cancel = shared.proxy_cancel.clone();
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((game_stream, _)) = accepted else {
                        break;
                    };
                    let conn_shared = Arc::clone(&shared);
                    tokio::spawn(async move {
                        proxy_single_game_connection(
                            game_stream,
                            forward_port,
                            connect_timeout,
                            conn_shared,
                        )
                        .await;
                    });
                }
            }
        }
    })
}

async fn proxy_single_game_connection(
    mut game_stream: TcpStream,
    forward_port: u16,
    connect_timeout: Duration,
    shared: Arc<GuestSharedState>,
) {
    if let Err(err) = game_stream.set_nodelay(true) {
        tracing::debug!(%err, "设置本机游戏代理流 nodelay 失败");
    }
    let pass = shared
        .pass
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();

    let target = SocketAddrV4::new(Ipv4Addr::LOCALHOST, forward_port);
    let cancel = shared.proxy_cancel.clone();
    let connect_res = tokio::select! {
        biased;
        () = cancel.cancelled() => return,
        res = tokio::time::timeout(connect_timeout, TcpStream::connect(target)) => res,
    };
    let Ok(Ok(mut upstream)) = connect_res else {
        tracing::debug!(forward_port, "本机游戏代理连接房主转发端口失败");
        return;
    };
    if let Err(err) = upstream.set_nodelay(true) {
        tracing::debug!(%err, "设置访客上游游戏代理连接 nodelay 失败");
    }

    if write_magic(&mut upstream).await.is_err()
        || write_frame(
            &mut upstream,
            &ClientFrame::Game { pass },
            MAX_CONTROL_FRAME_BYTES,
        )
        .await
        .is_err()
    {
        return;
    }

    tokio::select! {
        biased;
        () = cancel.cancelled() => {}
        res = tokio::io::copy_bidirectional(&mut game_stream, &mut upstream) => {
            if let Err(err) = res {
                tracing::debug!(%err, "访客游戏代理双向转发结束");
            }
        }
    }
}

fn map_handshake_frame_err(err: FrameError) -> GuestGateError {
    match err {
        FrameError::Io(io_err) => GuestGateError::HostUnreachable(io_err.to_string()),
        FrameError::UnexpectedEof | FrameError::Timeout => {
            GuestGateError::HostUnreachable(err.to_string())
        }
        other => GuestGateError::Protocol(other.to_string()),
    }
}

fn map_session_join_err(err: SessionServerError) -> GuestGateError {
    match err {
        SessionServerError::Cancelled => GuestGateError::Cancelled,
        SessionServerError::InvalidSession => GuestGateError::AuthSessionInvalid,
        other => GuestGateError::MojangUnavailable(other.to_string()),
    }
}

fn map_server_reject(code: GateRejectCode, host_proto: Option<u32>) -> GuestGateError {
    match code {
        GateRejectCode::ProtocolMismatch => {
            let final_msg = match host_proto {
                Some(hp) if hp > GATE_PROTO_VERSION => {
                    "你的 Lumi 版本较旧，请更新到最新版本后再加入".to_owned()
                }
                Some(hp) if hp < GATE_PROTO_VERSION => {
                    "房主的 Lumi 版本较旧，请房主更新至最新版本后重试".to_owned()
                }
                _ => GateRejectCode::ProtocolMismatch
                    .default_message()
                    .to_owned(),
            };
            GuestGateError::ProtocolMismatch(final_msg)
        }
        GateRejectCode::Kicked => {
            GuestGateError::Kicked(GateRejectCode::Kicked.default_message().to_owned())
        }
        other => GuestGateError::Rejected {
            code: other,
            message: other.default_message().to_owned(),
        },
    }
}

#[cfg(test)]
#[path = "guest_tests.rs"]
mod tests;
