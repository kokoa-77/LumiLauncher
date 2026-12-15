//! 联机房间类型、17 个标准错误码、脱敏快照以及可注入依赖特征。

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lumi_foundation::config::LinkSettings;
use lumi_foundation::redact::Secret;
use lumi_instance::{InstanceConfig, LoaderKind};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::code::GateBinding;
use crate::easytier::args::{EasyTierRole, TunnelMode};
use crate::easytier::component::{
    EASYTIER_RELEASE_URL, EASYTIER_VERSION, InstalledComponent, TargetPlatform, archive_file_name,
    package_spec_for,
};
use crate::easytier::nodes::EffectiveNodeRegion;
use crate::easytier::status::{ConnectionKind, PeerStatus};
use crate::gate::auth::BoxFuture;
use crate::gate::frame::GatePlayerInfo;
use crate::gate::guest::{GuestGateError, GuestTerminationReason, SessionJoiner, WelcomeState};
use crate::manifest::{InstanceMatch, PackManifest};
use crate::mc::status_ping::LanServerStatus;

/// 联机全链路统一错误码（与阶段 5 前后端契约 `error.backend.link.*` 一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
pub enum LinkErrorCode {
    #[serde(rename = "link.componentMissing")]
    ComponentMissing,
    #[serde(rename = "link.componentCorrupt")]
    ComponentCorrupt,
    #[serde(rename = "link.tunnelFailed")]
    TunnelFailed,
    #[serde(rename = "link.lanNotOpen")]
    LanNotOpen,
    #[serde(rename = "link.codeInvalid")]
    CodeInvalid,
    #[serde(rename = "link.hostUnreachable")]
    HostUnreachable,
    #[serde(rename = "link.directFailed")]
    DirectFailed,
    #[serde(rename = "link.protocolMismatch")]
    ProtocolMismatch,
    #[serde(rename = "link.mojangUnavailable")]
    MojangUnavailable,
    #[serde(rename = "link.notGenuine")]
    NotGenuine,
    #[serde(rename = "link.gateRejected")]
    GateRejected,
    #[serde(rename = "link.nameMismatch")]
    NameMismatch,
    #[serde(rename = "link.roomFull")]
    RoomFull,
    #[serde(rename = "link.kicked")]
    Kicked,
    #[serde(rename = "link.hostAway")]
    HostAway,
    #[serde(rename = "link.accountChanged")]
    AccountChanged,
    #[serde(rename = "link.versionMismatch")]
    VersionMismatch,
}

impl LinkErrorCode {
    /// 全部 17 个标准联机错误码。
    pub const ALL: [Self; 17] = [
        Self::ComponentMissing,
        Self::ComponentCorrupt,
        Self::TunnelFailed,
        Self::LanNotOpen,
        Self::CodeInvalid,
        Self::HostUnreachable,
        Self::DirectFailed,
        Self::ProtocolMismatch,
        Self::MojangUnavailable,
        Self::NotGenuine,
        Self::GateRejected,
        Self::NameMismatch,
        Self::RoomFull,
        Self::Kicked,
        Self::HostAway,
        Self::AccountChanged,
        Self::VersionMismatch,
    ];

    /// 返回点分式错误码文本。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ComponentMissing => "link.componentMissing",
            Self::ComponentCorrupt => "link.componentCorrupt",
            Self::TunnelFailed => "link.tunnelFailed",
            Self::LanNotOpen => "link.lanNotOpen",
            Self::CodeInvalid => "link.codeInvalid",
            Self::HostUnreachable => "link.hostUnreachable",
            Self::DirectFailed => "link.directFailed",
            Self::ProtocolMismatch => "link.protocolMismatch",
            Self::MojangUnavailable => "link.mojangUnavailable",
            Self::NotGenuine => "link.notGenuine",
            Self::GateRejected => "link.gateRejected",
            Self::NameMismatch => "link.nameMismatch",
            Self::RoomFull => "link.roomFull",
            Self::Kicked => "link.kicked",
            Self::HostAway => "link.hostAway",
            Self::AccountChanged => "link.accountChanged",
            Self::VersionMismatch => "link.versionMismatch",
        }
    }

    /// 返回面向用户的默认简体中文说明。
    pub const fn default_message(self) -> &'static str {
        match self {
            Self::ComponentMissing => "尚未安装联机组件。请先下载并安装组件，再开启或加入房间。",
            Self::ComponentCorrupt => "联机组件文件校验未通过，请重新下载组件后重试。",
            Self::TunnelFailed => "无法建立联机网络连接，请检查网络环境后重试。",
            Self::LanNotOpen => {
                "未检测到游戏开放局域网。请在游戏内点击「对局域网开放」，或手动填入聊天栏显示的端口。"
            }
            Self::CodeInvalid => "房间码格式无效或校验未通过，请核对后重新输入。",
            Self::HostUnreachable => "无法连接到房主，请确认房间仍处于开启状态并检查双方网络设置。",
            Self::DirectFailed => {
                "未能与对方建立直连（当前已启用只直连模式）。关闭「只直连」后可通过中转连接。"
            }
            Self::ProtocolMismatch => {
                "双方的 Lumi 启动器联机协议版本不一致，请更新至最新版本后重试。"
            }
            Self::MojangUnavailable => "暂时无法连接 Mojang 验证服务，请稍后重试。",
            Self::NotGenuine => {
                "此房间仅允许正版账号进入，或当前会话已失效，请重新验证账号后重试。"
            }
            Self::GateRejected => "连接被房间安全门禁拒绝，请稍后重试。",
            Self::NameMismatch => {
                "游戏内使用的玩家名与加入房间时的正版账号不一致，请确认使用同一账号启动。"
            }
            Self::RoomFull => "房间人数已达上限。",
            Self::Kicked => "你已被房主请出该房间。",
            Self::HostAway => "房主离开世界已超过时限，房间已自动关闭。",
            Self::AccountChanged => {
                "当前选中的账号与加入房间时绑定的账号不一致，请切回原账号或重新加入。"
            }
            Self::VersionMismatch => "所选实例的游戏版本或加载器与房主不一致，无法直接进入。",
        }
    }
}

/// 带标准化错误码和可读中文提示的联机错误。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
#[error("{message}")]
pub struct LinkError {
    pub code: LinkErrorCode,
    pub message: String,
}

impl LinkError {
    pub fn new(code: LinkErrorCode) -> Self {
        Self {
            code,
            message: code.default_message().to_owned(),
        }
    }

    pub fn with_message(code: LinkErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// 本机当前在联机状态机中的角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum LinkRole {
    #[default]
    Idle,
    Host,
    Guest,
}

/// 联机房间被动结束原因（便于界面提示一次性结束原因）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum LinkEndReason {
    RoomClosed,
    Kicked,
    HostAwayTimeout,
    HostGameExited,
    TunnelFailed,
}

/// 联机房间当前生命周期阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum LinkPhase {
    #[default]
    Idle,
    CheckingComponent,
    StartingTunnel,
    WaitingLan,
    ConnectingGate,
    Ready,
    HostAway,
    Closing,
    Error,
}

/// 房主本机已识别并挂出的局域网端口信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LanOffer {
    pub instance_id: String,
    pub port: u16,
    pub protocol_version: Option<i32>,
    pub manual: bool,
}

/// 联机面板展示的单个玩家状态（跨进程序列化仅用 `u32`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LinkPlayer {
    pub name: String,
    pub uuid: String,
    pub connection: ConnectionKind,
    pub latency_ms: Option<u32>,
    pub online: bool,
}

/// 联机底层组件（EasyTier）在本机的安装与认领状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum LinkComponentState {
    #[default]
    Unknown,
    Installed,
    Missing,
    Corrupt,
    Unsupported,
}

/// 联机底层组件（EasyTier）版本、官方下载地址与当前本机状态摘要。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LinkComponentInfo {
    pub state: LinkComponentState,
    pub version: String,
    pub release_url: String,
    pub archive_url: String,
    pub archive_name: String,
    pub archive_size: f64,
    pub watching_import: bool,
    pub import_notice: Option<String>,
}

impl LinkComponentInfo {
    /// 生成当前平台对应的默认组件元信息（初始状态为 `Unknown`，不支持的平台为 `Unsupported`）。
    pub fn for_current_platform() -> Self {
        match TargetPlatform::current() {
            Ok(platform) => {
                let spec = package_spec_for(platform);
                Self {
                    state: LinkComponentState::Unknown,
                    version: EASYTIER_VERSION.to_owned(),
                    release_url: EASYTIER_RELEASE_URL.to_owned(),
                    archive_url: spec.url.to_owned(),
                    archive_name: archive_file_name(spec).to_owned(),
                    archive_size: spec.archive_size as f64,
                    watching_import: false,
                    import_notice: None,
                }
            }
            Err(_) => Self {
                state: LinkComponentState::Unsupported,
                version: EASYTIER_VERSION.to_owned(),
                release_url: EASYTIER_RELEASE_URL.to_owned(),
                archive_url: String::new(),
                archive_name: String::new(),
                archive_size: 0.0,
                watching_import: false,
                import_notice: None,
            },
        }
    }
}

impl Default for LinkComponentInfo {
    fn default() -> Self {
        Self::for_current_platform()
    }
}

/// 后端同步给界面层的联机唯一状态快照（跨进程数字均不使用 `u64`/`i64`）。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LinkSnapshot {
    pub role: LinkRole,
    pub phase: LinkPhase,
    pub room_code: Option<String>,
    pub lan_offer: Option<LanOffer>,
    pub host_name: Option<String>,
    pub host_instance_id: Option<String>,
    pub players: Vec<LinkPlayer>,
    pub manifest: Option<PackManifest>,
    pub matched_instance: Option<InstanceMatch>,
    pub local_proxy_port: Option<u16>,
    pub bound_account_uuid: Option<String>,
    pub bound_account_name: Option<String>,
    pub tunnel_mode: TunnelMode,
    pub error: Option<LinkError>,
    pub last_end: Option<LinkEndReason>,
    pub host_away_remaining_secs: Option<u32>,
    #[serde(default)]
    pub component: LinkComponentInfo,
    pub revision: u32,
}

impl Default for LinkSnapshot {
    fn default() -> Self {
        Self {
            role: LinkRole::Idle,
            phase: LinkPhase::Idle,
            room_code: None,
            lan_offer: None,
            host_name: None,
            host_instance_id: None,
            players: Vec::new(),
            manifest: None,
            matched_instance: None,
            local_proxy_port: None,
            bound_account_uuid: None,
            bound_account_name: None,
            tunnel_mode: TunnelMode::Standard,
            error: None,
            last_end: None,
            host_away_remaining_secs: None,
            component: LinkComponentInfo::default(),
            revision: 0,
        }
    }
}

impl fmt::Debug for LinkSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_code = self.room_code.as_ref().map(|_| "[REDACTED]");
        f.debug_struct("LinkSnapshot")
            .field("role", &self.role)
            .field("phase", &self.phase)
            .field("room_code", &redacted_code)
            .field("lan_offer", &self.lan_offer)
            .field("host_name", &self.host_name)
            .field("host_instance_id", &self.host_instance_id)
            .field("players", &self.players)
            .field("manifest", &self.manifest)
            .field("matched_instance", &self.matched_instance)
            .field("local_proxy_port", &self.local_proxy_port)
            .field("bound_account_uuid", &self.bound_account_uuid)
            .field("bound_account_name", &self.bound_account_name)
            .field("tunnel_mode", &self.tunnel_mode)
            .field("error", &self.error)
            .field("last_end", &self.last_end)
            .field("host_away_remaining_secs", &self.host_away_remaining_secs)
            .field("component", &self.component)
            .field("revision", &self.revision)
            .finish()
    }
}

/// 游戏会话向联机状态机通知的生命周期事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameLifecycleEvent {
    MainMenu,
    Exited,
}

/// 联机状态机计时与重试参数配置（支持在单测中注入较短超时）。
#[derive(Debug, Clone)]
pub struct RoomTimingConfig {
    pub lan_probe_interval: Duration,
    pub lan_probe_timeout: Duration,
    pub status_poll_interval: Duration,
    pub host_away_timeout: Duration,
    pub route_wait_timeout: Duration,
    pub route_poll_interval: Duration,
    pub self_claimed_grace: Duration,
    pub guest_gate_connect_retries: u32,
    pub guest_gate_retry_delay: Duration,
    pub reconnect_cooldown: Duration,
    pub max_gate_port_retries: u16,
    pub max_tunnel_restarts: u32,
}

impl Default for RoomTimingConfig {
    fn default() -> Self {
        Self {
            lan_probe_interval: Duration::from_secs(10),
            lan_probe_timeout: Duration::from_secs(3),
            status_poll_interval: Duration::from_secs(2),
            host_away_timeout: Duration::from_secs(600),
            route_wait_timeout: Duration::from_secs(20),
            route_poll_interval: Duration::from_millis(300),
            self_claimed_grace: Duration::from_secs(3),
            guest_gate_connect_retries: 3,
            guest_gate_retry_delay: Duration::from_millis(800),
            reconnect_cooldown: Duration::from_secs(3),
            max_gate_port_retries: 16,
            max_tunnel_restarts: 1,
        }
    }
}

/// 房主开房参数。
#[derive(Debug, Clone)]
pub struct HostOpenParams {
    pub host_name: String,
    pub instance_id: String,
    pub instance_dir: PathBuf,
    pub instance_config: InstanceConfig,
    pub lan_port: Option<u16>,
    pub lan_manual: bool,
    pub settings: LinkSettings,
    pub node_region: EffectiveNodeRegion,
    pub lumi_version: String,
}

/// 访客入房参数（包含用于 Mojang 会话握手的注入式加入器）。
#[derive(Clone)]
pub struct GuestJoinParams {
    pub room_code: String,
    pub account_uuid: Uuid,
    pub account_name: String,
    pub settings: LinkSettings,
    pub node_region: EffectiveNodeRegion,
    pub lumi_version: String,
    pub joiner: Arc<dyn SessionJoiner>,
}

impl fmt::Debug for GuestJoinParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestJoinParams")
            .field("room_code", &"[REDACTED]")
            .field("account_uuid", &self.account_uuid)
            .field("account_name", &self.account_name)
            .field("settings", &self.settings)
            .field("node_region", &self.node_region)
            .field("lumi_version", &self.lumi_version)
            .field("joiner", &"<SessionJoiner>")
            .finish()
    }
}

/// 本地实例及其扫描得到的模组清单。
#[derive(Debug, Clone)]
pub struct LocalInstanceManifest {
    pub instance_id: String,
    pub manifest: PackManifest,
}

/// 可注入时钟特征，用于纯逻辑测试精确推进超时计时器。
pub trait LinkClock: Send + Sync {
    fn now(&self) -> Instant;
}

/// 生产环境系统单调时钟。
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl LinkClock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// 组件完整性校验失败分类。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ComponentCheckError {
    #[error("未找到 EasyTier 组件")]
    Missing,
    #[error("EasyTier 组件损坏：{0}")]
    Corrupt(String),
}

/// 组件校验注入特征。
pub trait ComponentChecker: Send + Sync {
    fn verify<'a>(&'a self) -> BoxFuture<'a, Result<InstalledComponent, ComponentCheckError>>;
}

/// 局域网 Status 探活注入特征。
pub trait LanProber: Send + Sync {
    fn probe<'a>(
        &'a self,
        port: u16,
        timeout: Duration,
    ) -> BoxFuture<'a, Result<LanServerStatus, String>>;
}

/// 启动 EasyTier 隧道句柄所需请求参数。
#[derive(Clone)]
pub struct TunnelStartRequest {
    pub component: InstalledComponent,
    pub role: EasyTierRole,
    pub mode: TunnelMode,
    pub network_name: String,
    pub network_secret: Secret<String>,
    pub machine_id: String,
    pub hostname: String,
    pub custom_nodes: Vec<String>,
    pub node_region: EffectiveNodeRegion,
}

impl fmt::Debug for TunnelStartRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TunnelStartRequest")
            .field("component", &self.component)
            .field("role", &self.role)
            .field("mode", &self.mode)
            .field("network_name", &self.network_name)
            .field("network_secret", &self.network_secret)
            .field("machine_id", &self.machine_id)
            .field("hostname", &self.hostname)
            .field("custom_nodes", &self.custom_nodes)
            .field("node_region", &self.node_region)
            .finish()
    }
}

/// 运行中的隧道进程句柄。
pub trait TunnelHandle: Send + Sync {
    fn rpc_port(&self) -> u16;
    fn hostname(&self) -> &str;
    /// 仅访客端存在，返回 `easytier-core --port-forward` 监听的本地回环端口。
    fn forward_port(&self) -> Option<u16>;
    /// 非阻塞查询子进程是否仍存活（`true` 存活、`false` 已意外退出）。
    fn poll_alive(&mut self) -> Result<bool, String>;
    fn query_peers<'a>(&'a self) -> BoxFuture<'a, Result<Vec<PeerStatus>, String>>;
    fn query_routes<'a>(&'a self) -> BoxFuture<'a, Result<Vec<PeerStatus>, String>>;
    /// 返回最近缓冲的脱敏隧道日志行（供故障诊断展示，默认空）。
    fn recent_logs(&self) -> Vec<String> {
        Vec::new()
    }
    fn stop(self: Box<Self>) -> BoxFuture<'static, Result<(), String>>;
}

/// 隧道后端注入特征。
pub trait TunnelBackend: Send + Sync {
    fn start_tunnel<'a>(
        &'a self,
        request: TunnelStartRequest,
    ) -> BoxFuture<'a, Result<Box<dyn TunnelHandle>, String>>;
}

/// 房主门禁启动请求。
#[derive(Debug, Clone)]
pub struct HostGateStartRequest {
    pub gate_port: u16,
    pub room_binding: GateBinding,
    pub host_name: String,
    pub manifest: PackManifest,
    pub lan_port: Option<u16>,
    pub max_players: u32,
}

/// 启动房主门禁服务时的失败原因。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostGateStartError {
    #[error("门禁端口 {0} 已被占用")]
    BindInUse(u16),
    #[error("启动门禁监听失败：{0}")]
    Other(String),
}

/// 房主门禁服务器控制句柄。
pub trait HostGateHandle: Send + Sync {
    fn local_port(&self) -> u16;
    fn set_lan_port(&self, port: Option<u16>);
    fn update_manifest(&self, manifest: PackManifest);
    fn players_snapshot(&self) -> Vec<GatePlayerInfo>;
    fn kick_player(&self, uuid: Uuid) -> bool;
    fn shutdown(self: Box<Self>) -> BoxFuture<'static, ()>;
}

/// 访客连接房主门禁所需参数。
#[derive(Clone)]
pub struct GuestGateConnectRequest {
    pub forward_port: u16,
    pub room_binding: GateBinding,
    pub et_hostname: String,
    pub lumi_version: String,
    pub cli_path: PathBuf,
    pub rpc_port: u16,
    pub joiner: Arc<dyn SessionJoiner>,
    pub cancel: CancellationToken,
}

impl fmt::Debug for GuestGateConnectRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestGateConnectRequest")
            .field("forward_port", &self.forward_port)
            .field("room_binding", &self.room_binding)
            .field("et_hostname", &self.et_hostname)
            .field("lumi_version", &self.lumi_version)
            .field("cli_path", &self.cli_path)
            .field("rpc_port", &self.rpc_port)
            .field("joiner", &"<SessionJoiner>")
            .field("cancel", &self.cancel.is_cancelled())
            .finish()
    }
}

/// 访客门禁客户端控制句柄。
pub trait GuestGateHandle: Send + Sync {
    fn local_proxy_port(&self) -> u16;
    fn set_rpc_port(&self, port: u16);
    fn welcome_state(&self) -> WelcomeState;
    fn termination_reason(&self) -> Option<GuestTerminationReason>;
    fn is_control_alive(&self) -> bool;
    fn reconnect<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<WelcomeState, GuestGateError>>;
    fn leave(self: Box<Self>) -> BoxFuture<'static, ()>;
}

/// 门禁服务与客户端注入特征。
pub trait GateBackend: Send + Sync {
    fn start_host<'a>(
        &'a self,
        request: HostGateStartRequest,
    ) -> BoxFuture<'a, Result<Box<dyn HostGateHandle>, HostGateStartError>>;

    fn connect_guest<'a>(
        &'a self,
        request: GuestGateConnectRequest,
    ) -> BoxFuture<'a, Result<Box<dyn GuestGateHandle>, GuestGateError>>;
}

/// 本地实例模组清单扫描注入特征。
pub trait LocalPackScanner: Send + Sync {
    fn scan_local_manifests<'a>(
        &'a self,
        target_game_version: &'a str,
        target_loader_kind: Option<LoaderKind>,
    ) -> BoxFuture<'a, Vec<LocalInstanceManifest>>;

    fn build_host_manifest<'a>(
        &'a self,
        instance_dir: &'a Path,
        config: &'a InstanceConfig,
        protocol_version: Option<i32>,
    ) -> BoxFuture<'a, Result<PackManifest, String>>;
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn error_codes_cover_all_17_unique_link_codes() {
        assert_eq!(LinkErrorCode::ALL.len(), 17);
        let mut serialized = HashSet::new();
        for code in LinkErrorCode::ALL {
            assert!(
                code.as_str().starts_with("link."),
                "错误码必须以 link. 开头：{:?}",
                code
            );
            assert!(!code.default_message().trim().is_empty());
            for colloquial in [
                "看起来不太对",
                "等一会再试试",
                "可以再试一次",
                "先下载后就能",
                "再试",
            ] {
                assert!(
                    !code.default_message().contains(colloquial),
                    "错误码 {:?} 默认文案包含口语「{}」：{}",
                    code,
                    colloquial,
                    code.default_message()
                );
            }
            let json = serde_json::to_string(&code).expect("错误码序列化成功");
            assert_eq!(json, format!("\"{}\"", code.as_str()));
            let roundtrip: LinkErrorCode = serde_json::from_str(&json).expect("错误码反序列化成功");
            assert_eq!(roundtrip, code);
            assert!(
                serialized.insert(code.as_str()),
                "错误码重复：{}",
                code.as_str()
            );
        }
        assert_eq!(serialized.len(), 17);
    }

    #[test]
    fn link_snapshot_debug_redacts_room_code() {
        let secret_code = "LUMI-ABCD-EFGH-JKMN-PQRST".to_owned();
        let snapshot = LinkSnapshot {
            role: LinkRole::Host,
            phase: LinkPhase::Ready,
            room_code: Some(secret_code.clone()),
            ..LinkSnapshot::default()
        };
        let debug_text = format!("{snapshot:?}");
        assert!(debug_text.contains("[REDACTED]"));
        assert!(!debug_text.contains(&secret_code));
        assert!(!debug_text.contains("ABCD-EFGH"));
    }
}
