//! 访客房间码校验、入房与离开房间命令。

use std::sync::Arc;

use launcher_core::auth::accounts::VerifyError;
use launcher_core::auth::microsoft::{self, AuthError};
use launcher_core::link::code::{RoomCode, RoomCodeError};
use launcher_core::link::easytier::args::TunnelMode;
use launcher_core::link::easytier::nodes::EffectiveNodeRegion;
use launcher_core::link::gate::guest::MojangSessionJoiner;
use launcher_core::link::room::{GuestJoinParams, LinkError, LinkErrorCode, LinkSnapshot};
use serde::Serialize;
use tauri::{AppHandle, State};
use uuid::Uuid;

use crate::error::AppError;
use crate::game::{LaunchRequest, start_launch};
use crate::link_host::link_error_to_app_error;
use crate::state::AppState;

/// 房间码输入实时校验的错误分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum LinkCodeParseError {
    Empty,
    InvalidFormat,
    InvalidChecksum,
}

/// 房间码输入实时校验与规范化结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct LinkCodeParseResult {
    pub valid: bool,
    pub normalized: Option<String>,
    pub error_code: Option<LinkCodeParseError>,
}

/// 校验并规范化用户输入的房间码（纯函数，不记日志）。
pub(crate) fn parse_room_code_input(raw: &str) -> LinkCodeParseResult {
    if raw.trim().is_empty() {
        return LinkCodeParseResult {
            valid: false,
            normalized: None,
            error_code: Some(LinkCodeParseError::Empty),
        };
    }
    match RoomCode::parse(raw) {
        Ok(code) => LinkCodeParseResult {
            valid: true,
            normalized: Some(code.format()),
            error_code: None,
        },
        Err(RoomCodeError::InvalidChecksum) => LinkCodeParseResult {
            valid: false,
            normalized: None,
            error_code: Some(LinkCodeParseError::InvalidChecksum),
        },
        Err(_) => LinkCodeParseResult {
            valid: false,
            normalized: None,
            error_code: Some(LinkCodeParseError::InvalidFormat),
        },
    }
}

/// 实时校验输入的房间码格式与 CRC-10 校验位，并返回标准大写分段格式。
#[tauri::command]
#[specta::specta]
pub fn link_code_parse(raw: String) -> LinkCodeParseResult {
    parse_room_code_input(&raw)
}

/// 以当前选中正版账号通过房间码加入联机房间（支持在途被 `link_leave` 取消）。
#[tauri::command]
#[specta::specta]
pub async fn link_join(
    app: AppHandle,
    state: State<'_, AppState>,
    room_code: String,
) -> Result<LinkSnapshot, AppError> {
    if RoomCode::parse(&room_code).is_err() {
        crate::telemetry::track_feature(&state.telemetry, "link_guest_join_err");
        crate::telemetry::record_link_error(
            &state.telemetry,
            "link_guest_join",
            LinkErrorCode::CodeInvalid,
        );
        return Err(link_error_to_app_error(LinkError::new(
            LinkErrorCode::CodeInvalid,
        )));
    }
    if !microsoft::configured() {
        return Err(AuthError::Unconfigured.into());
    }
    let account = state
        .accounts
        .store
        .current()
        .ok_or(VerifyError::NoAccount)?;
    let (_join_guard, token) = state
        .link
        .begin_guest_join_auth()
        .map_err(link_error_to_app_error)?;

    let session =
        match crate::accounts::ensure_verified_session(&app, &state, &account.id, &token).await {
            Ok(session) => session,
            Err(err) if token.is_cancelled() || err.code == "auth.cancelled" => {
                return Ok(state.link.snapshot());
            }
            Err(err) => return Err(err),
        };

    if token.is_cancelled() {
        return Ok(state.link.snapshot());
    }

    let profile = session.profile();
    let account_uuid = profile.uuid;
    let account_name = profile.name.clone();
    let auth_client = state.auth_http_client();
    let joiner = Arc::new(MojangSessionJoiner::new(auth_client, session));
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
    let params = GuestJoinParams {
        room_code,
        account_uuid,
        account_name,
        settings: link_settings,
        node_region,
        lumi_version: env!("CARGO_PKG_VERSION").to_owned(),
        joiner,
    };

    let cancelled = token.clone();
    match state.link.join_guest_with_token(params, token).await {
        Ok(snapshot) => {
            if !cancelled.is_cancelled() {
                crate::telemetry::track_feature(&state.telemetry, "link_guest_join_ok");
            }
            Ok(snapshot)
        }
        Err(err) => {
            if !cancelled.is_cancelled() {
                crate::telemetry::track_feature(&state.telemetry, "link_guest_join_err");
                crate::telemetry::record_link_error(&state.telemetry, "link_guest_join", err.code);
            }
            Err(link_error_to_app_error(err))
        }
    }
}

/// 访客主动离开当前联机房间或取消进行中的加入流程。
#[tauri::command]
#[specta::specta]
pub async fn link_leave(state: State<'_, AppState>) -> Result<LinkSnapshot, AppError> {
    state
        .link
        .leave_guest()
        .await
        .map_err(link_error_to_app_error)
}

/// 访客经正版绑定、房主就绪态与环境一致性核验后，通过本机代理直连房主世界启动游戏（不记入最近服务器）。
#[tauri::command]
#[specta::specta]
pub async fn link_play(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    memory_mb: Option<u32>,
) -> Result<(), AppError> {
    let account = state
        .accounts
        .store
        .current()
        .ok_or(VerifyError::NoAccount)?;
    let account_uuid = Uuid::parse_str(&account.uuid).map_err(|_| VerifyError::Relogin)?;
    let instance = crate::game::load_instance(&state, &instance_id)?;
    let loader_kind = instance.config.loader.as_ref().map(|loader| loader.kind);
    let proxy_port = state
        .link
        .validate_guest_play(account_uuid, &instance.config.game_version, loader_kind)
        .await
        .map_err(link_error_to_app_error)?;

    start_launch(
        app,
        &state,
        LaunchRequest {
            instance_id,
            world: None,
            server: Some(format!("127.0.0.1:{proxy_port}")),
            memory_mb,
            record_quick_play: false,
            link_play: true,
        },
    )
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use launcher_core::config::LinkSettings;
    use launcher_core::instance::{InstanceConfig, LoaderKind, LoaderRef};
    use launcher_core::link::code::RoomCode;
    use launcher_core::link::easytier::args::EasyTierRole;
    use launcher_core::link::easytier::component::InstalledComponent;
    use launcher_core::link::easytier::nodes::EffectiveNodeRegion;
    use launcher_core::link::easytier::status::{ConnectionKind, PeerStatus};
    use launcher_core::link::gate::auth::BoxFuture;
    use launcher_core::link::gate::frame::GatePlayerInfo;
    use launcher_core::link::gate::guest::{
        GuestGateError, GuestJoinIdentity, GuestTerminationReason, SessionJoiner, WelcomeState,
    };
    use launcher_core::link::manifest::{ModEntry, PackManifest};
    use launcher_core::link::mc::status_ping::LanServerStatus;
    use launcher_core::link::room::{
        ComponentCheckError, ComponentChecker, GateBackend, GuestGateConnectRequest,
        GuestGateHandle, GuestJoinParams, HostGateHandle, HostGateStartError, HostGateStartRequest,
        HostOpenParams, LanProber, LinkComponentState, LinkErrorCode, LinkPhase, LinkRole,
        LocalInstanceManifest, LocalPackScanner, RoomMachine, RoomMachineDeps, RoomTimingConfig,
        SharedHttpClients, SystemClock, TunnelBackend, TunnelHandle, TunnelStartRequest,
    };
    use launcher_core::net::build_client;
    use tokio::sync::Notify;
    use uuid::Uuid;

    use super::{LinkCodeParseError, parse_room_code_input};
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

    struct DummyProber;
    impl LanProber for DummyProber {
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

    struct FakeTunnelHandle {
        stopped: Arc<AtomicBool>,
        forward_port: Option<u16>,
        hostname: String,
    }

    impl TunnelHandle for FakeTunnelHandle {
        fn rpc_port(&self) -> u16 {
            32000
        }
        fn hostname(&self) -> &str {
            &self.hostname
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
            Box::pin(async {
                Ok(vec![
                    PeerStatus {
                        hostname: "lumi-local".to_owned(),
                        ipv4: Some("10.126.126.2".to_owned()),
                        connection: ConnectionKind::Local,
                        latency_ms: None,
                        hops: Some(0),
                        tunnel_proto: None,
                        next_hop_hostname: Some("Local".to_owned()),
                    },
                    PeerStatus {
                        hostname: "lumi-host".to_owned(),
                        ipv4: Some("10.126.126.1".to_owned()),
                        connection: ConnectionKind::Direct,
                        latency_ms: Some(15),
                        hops: Some(1),
                        tunnel_proto: Some("tcp".to_owned()),
                        next_hop_hostname: None,
                    },
                ])
            })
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
    }

    impl TunnelBackend for FakeTunnelBackend {
        fn start_tunnel<'a>(
            &'a self,
            req: TunnelStartRequest,
        ) -> BoxFuture<'a, Result<Box<dyn TunnelHandle>, String>> {
            let stopped = Arc::clone(&self.stopped);
            let is_guest = !matches!(req.role, EasyTierRole::Host { .. });
            Box::pin(async move {
                Ok(Box::new(FakeTunnelHandle {
                    stopped,
                    forward_port: if is_guest { Some(33000) } else { None },
                    hostname: req.hostname,
                }) as Box<dyn TunnelHandle>)
            })
        }
    }

    struct FakeHostGateHandle(u16);
    impl HostGateHandle for FakeHostGateHandle {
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

    struct FakeGuestGateHandle {
        proxy_port: u16,
        host_away: Arc<AtomicBool>,
    }
    impl GuestGateHandle for FakeGuestGateHandle {
        fn local_proxy_port(&self) -> u16 {
            self.proxy_port
        }
        fn set_rpc_port(&self, _port: u16) {}
        fn welcome_state(&self) -> WelcomeState {
            WelcomeState {
                host_name: "HostPlayer".to_owned(),
                host_et_hostname: Some("lumi-host".to_owned()),
                manifest: PackManifest {
                    game_version: "1.20.4".to_owned(),
                    protocol_version: Some(765),
                    loader: Some(LoaderRef {
                        kind: LoaderKind::Fabric,
                        version: "0.15.11".to_owned(),
                    }),
                    mods: vec![ModEntry {
                        file_name: "sodium-fabric.jar".to_owned(),
                        sha1: "0000000000000000000000000000000000000001".to_owned(),
                        size: 1024.0,
                        modrinth_project_id: None,
                        curseforge_project_id: None,
                        version_number: Some("0.5.8".to_owned()),
                    }],
                },
                players: Vec::new(),
                host_away: self.host_away.load(Ordering::Acquire),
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
        proxy_port: u16,
        host_away: Arc<AtomicBool>,
    }
    impl GateBackend for FakeGateBackend {
        fn start_host<'a>(
            &'a self,
            request: HostGateStartRequest,
        ) -> BoxFuture<'a, Result<Box<dyn HostGateHandle>, HostGateStartError>> {
            Box::pin(async move {
                Ok(Box::new(FakeHostGateHandle(request.gate_port)) as Box<dyn HostGateHandle>)
            })
        }
        fn connect_guest<'a>(
            &'a self,
            _req: GuestGateConnectRequest,
        ) -> BoxFuture<'a, Result<Box<dyn GuestGateHandle>, GuestGateError>> {
            let proxy_port = self.proxy_port;
            let host_away = Arc::clone(&self.host_away);
            Box::pin(async move {
                Ok(Box::new(FakeGuestGateHandle {
                    proxy_port,
                    host_away,
                }) as Box<dyn GuestGateHandle>)
            })
        }
    }

    struct FakeGuestScanner;
    impl LocalPackScanner for FakeGuestScanner {
        fn scan_local_manifests<'a>(
            &'a self,
            _target_game_version: &'a str,
            _target_loader_kind: Option<LoaderKind>,
        ) -> BoxFuture<'a, Vec<LocalInstanceManifest>> {
            Box::pin(async {
                vec![LocalInstanceManifest {
                    instance_id: "guest-inst-1".to_owned(),
                    manifest: PackManifest {
                        game_version: "1.20.4".to_owned(),
                        protocol_version: None,
                        loader: Some(LoaderRef {
                            kind: LoaderKind::Fabric,
                            version: "0.15.11".to_owned(),
                        }),
                        mods: vec![ModEntry {
                            file_name: "sodium-fabric.jar".to_owned(),
                            sha1: "0000000000000000000000000000000000000001".to_owned(),
                            size: 1024.0,
                            modrinth_project_id: None,
                            curseforge_project_id: None,
                            version_number: Some("0.5.8".to_owned()),
                        }],
                    },
                }]
            })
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

    struct DummyJoiner {
        uuid: Uuid,
        name: String,
    }
    impl SessionJoiner for DummyJoiner {
        fn identity(&self) -> GuestJoinIdentity {
            GuestJoinIdentity {
                uuid: self.uuid,
                name: self.name.clone(),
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

    fn build_guest_service_with_away(
        data_dir: PathBuf,
        components: Arc<dyn ComponentChecker>,
        proxy_port: u16,
        host_away: Arc<AtomicBool>,
    ) -> (Arc<LinkService>, Arc<AtomicBool>) {
        let http = build_client().expect("测试 HTTP 客户端初始化");
        let clients = SharedHttpClients::new(http.clone(), http);
        let stopped = Arc::new(AtomicBool::new(false));
        let deps = RoomMachineDeps {
            clock: Arc::new(SystemClock),
            components,
            prober: Arc::new(DummyProber),
            tunnel: Arc::new(FakeTunnelBackend {
                stopped: Arc::clone(&stopped),
            }),
            gate: Arc::new(FakeGateBackend {
                proxy_port,
                host_away,
            }),
            scanner: Arc::new(FakeGuestScanner),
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

    fn build_guest_service(
        data_dir: PathBuf,
        components: Arc<dyn ComponentChecker>,
        proxy_port: u16,
    ) -> (Arc<LinkService>, Arc<AtomicBool>) {
        build_guest_service_with_away(
            data_dir,
            components,
            proxy_port,
            Arc::new(AtomicBool::new(false)),
        )
    }

    fn sample_guest_params(room_code: String, uuid: Uuid) -> GuestJoinParams {
        GuestJoinParams {
            room_code,
            account_uuid: uuid,
            account_name: "GuestPlayer".to_owned(),
            settings: LinkSettings::default(),
            node_region: EffectiveNodeRegion::Global,
            lumi_version: "0.9.4".to_owned(),
            joiner: Arc::new(DummyJoiner {
                uuid,
                name: "GuestPlayer".to_owned(),
            }),
        }
    }

    #[test]
    fn parse_room_code_input_validates_normalizes_and_classifies_errors() {
        let empty = parse_room_code_input("   ");
        assert!(!empty.valid);
        assert_eq!(empty.normalized, None);
        assert_eq!(empty.error_code, Some(LinkCodeParseError::Empty));

        let code = RoomCode::generate(41008).expect("生成测试房间码");
        let canonical = code.format();
        let body = canonical.strip_prefix("LUMI-").expect("包含 LUMI 前缀");
        let noisy = format!("  lumi {} ", body.to_lowercase().replace('-', " "));
        let normalized = parse_room_code_input(&noisy);
        assert!(normalized.valid);
        assert_eq!(normalized.normalized.as_deref(), Some(canonical.as_str()));
        assert_eq!(normalized.error_code, None);

        let short = parse_room_code_input("LUMI-1234");
        assert!(!short.valid);
        assert_eq!(short.error_code, Some(LinkCodeParseError::InvalidFormat));

        let has_u = parse_room_code_input("LUMI-UUUU-0000-0000-0000");
        assert!(!has_u.valid);
        assert_eq!(has_u.error_code, Some(LinkCodeParseError::InvalidFormat));

        // 篡改末尾字符必然触发 CRC-10 校验失败
        let mut chars: Vec<char> = canonical.chars().collect();
        let last = chars.last_mut().expect("房间码非空");
        *last = if *last == '0' { '1' } else { '0' };
        let mutated: String = chars.into_iter().collect();
        let bad_crc = parse_room_code_input(&mutated);
        assert!(!bad_crc.valid);
        assert_eq!(bad_crc.normalized, None);
        assert_eq!(
            bad_crc.error_code,
            Some(LinkCodeParseError::InvalidChecksum)
        );
    }

    #[tokio::test]
    async fn join_guest_with_token_enters_ready_redacts_code_and_marks_component_installed() {
        let (service, _) = build_guest_service(
            PathBuf::from("data"),
            Arc::new(ConfigurableComponents::ok()),
            45678,
        );
        service.update_component(|c| {
            c.state = LinkComponentState::Missing;
        });

        let code = RoomCode::generate(41000).expect("生成测试房间码").format();
        let uuid = Uuid::new_v4();
        let before_rev = service.snapshot().revision;
        let (_guard, token) = service
            .begin_guest_join_auth()
            .expect("空闲态应允许启动访客入房认证");

        let snap = service
            .join_guest_with_token(sample_guest_params(code, uuid), token)
            .await
            .expect("访客入房应成功");

        assert_eq!(snap.role, LinkRole::Guest);
        assert_eq!(snap.phase, LinkPhase::Ready);
        assert_eq!(snap.room_code, None);
        assert_eq!(snap.local_proxy_port, Some(45678));
        assert_eq!(
            snap.matched_instance
                .as_ref()
                .map(|m| m.instance_id.as_str()),
            Some("guest-inst-1")
        );
        assert_eq!(snap.component.state, LinkComponentState::Installed);
        assert!(snap.revision > before_rev);

        let left = service.leave_guest().await.expect("访客离开应成功");
        assert_eq!(left.role, LinkRole::Idle);
        assert_eq!(left.phase, LinkPhase::Idle);
    }

    #[tokio::test]
    async fn leave_guest_interrupts_inflight_join_and_auth_token_promptly() {
        let entered = Arc::new(Notify::new());
        let (service, _) = build_guest_service(
            PathBuf::from("data"),
            Arc::new(ConfigurableComponents::slow_ok(
                Duration::from_secs(5),
                Arc::clone(&entered),
            )),
            45678,
        );
        let code = RoomCode::generate(41000).expect("生成测试房间码").format();
        let (_guard, token) = service
            .begin_guest_join_auth()
            .expect("空闲态应允许启动入房认证");

        let service_join = Arc::clone(&service);
        let join_task = tokio::spawn(async move {
            service_join
                .join_guest_with_token(sample_guest_params(code, Uuid::new_v4()), token)
                .await
        });

        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .expect("慢入房应及时进入组件校验");

        let start = Instant::now();
        let left = service
            .leave_guest()
            .await
            .expect("离开房间应快速打断在途入房");
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "leave_guest 不应等待慢校验：{:?}",
            start.elapsed()
        );
        assert_eq!(left.role, LinkRole::Idle);
        assert_eq!(left.phase, LinkPhase::Idle);

        let join_res = tokio::time::timeout(Duration::from_millis(500), join_task)
            .await
            .expect("在途入房任务应尽快退出")
            .expect("任务不应 panic");
        if let Ok(snap) = join_res {
            assert_eq!(snap.role, LinkRole::Idle);
        }
        assert_eq!(service.snapshot().role, LinkRole::Idle);
    }

    #[tokio::test]
    async fn leave_guest_rejects_host_role_without_closing_host_room() {
        let (service, stopped) = build_guest_service(
            PathBuf::from("data"),
            Arc::new(ConfigurableComponents::ok()),
            45678,
        );
        let host_snap = service
            .open_host(HostOpenParams {
                host_name: "HostPlayer".to_owned(),
                instance_id: "inst-host".to_owned(),
                instance_dir: PathBuf::from("inst-host"),
                instance_config: InstanceConfig::new("HostPack", "1.20.4", None),
                lan_port: Some(51234),
                lan_manual: true,
                settings: LinkSettings::default(),
                node_region: EffectiveNodeRegion::Global,
                lumi_version: "0.9.4".to_owned(),
            })
            .await
            .expect("测试开房成功");
        assert_eq!(host_snap.role, LinkRole::Host);

        let err = service
            .leave_guest()
            .await
            .expect_err("房主状态下调用 leave_guest 应被拒绝");
        assert_eq!(err.code, LinkErrorCode::GateRejected);
        assert_eq!(service.snapshot().role, LinkRole::Host);
        assert!(!stopped.load(Ordering::Relaxed));

        service.close_host().await.expect("清理测试房间");
    }

    #[tokio::test]
    async fn begin_guest_join_auth_guards_concurrent_join_and_host_open_and_resets_on_drop() {
        let (service, _) = build_guest_service(
            PathBuf::from("data"),
            Arc::new(ConfigurableComponents::ok()),
            45678,
        );
        let (guard, token) = service
            .begin_guest_join_auth()
            .expect("第一次启动访客认证应成功");

        let dup_err = service
            .begin_guest_join_auth()
            .expect_err("并发二次入房认证应被拦截");
        assert_eq!(dup_err.code, LinkErrorCode::GateRejected);

        let host_err = service
            .open_host(HostOpenParams {
                host_name: "HostPlayer".to_owned(),
                instance_id: "inst-host".to_owned(),
                instance_dir: PathBuf::from("inst-host"),
                instance_config: InstanceConfig::new("HostPack", "1.20.4", None),
                lan_port: Some(51234),
                lan_manual: true,
                settings: LinkSettings::default(),
                node_region: EffectiveNodeRegion::Global,
                lumi_version: "0.9.4".to_owned(),
            })
            .await
            .expect_err("访客认证进行中应拒绝同时开房");
        assert_eq!(host_err.code, LinkErrorCode::GateRejected);
        assert!(!token.is_cancelled());

        // leave_guest 应立即取消认证令牌；释放守卫后允许再次启动认证
        service.leave_guest().await.expect("取消访客认证准备");
        assert!(token.is_cancelled());
        drop(guard);

        let (_guard2, token2) = service
            .begin_guest_join_auth()
            .expect("守卫释放后应允许重新发起入房认证");
        assert!(!token2.is_cancelled());
    }

    #[tokio::test]
    async fn join_guest_component_error_refreshes_component_state() {
        let dir = tempfile::tempdir().expect("创建临时数据目录");
        let (service, _) = build_guest_service(
            dir.path().to_path_buf(),
            Arc::new(ConfigurableComponents::err(ComponentCheckError::Missing)),
            45678,
        );
        service.update_component(|c| {
            c.state = LinkComponentState::Installed;
        });

        let code = RoomCode::generate(41000).expect("生成测试房间码").format();
        let (_guard, token) = service.begin_guest_join_auth().expect("启动认证");
        let err = service
            .join_guest_with_token(sample_guest_params(code, Uuid::new_v4()), token)
            .await
            .expect_err("缺少组件时入房应失败");
        assert_eq!(err.code, LinkErrorCode::ComponentMissing);
        assert_eq!(
            service.snapshot().component.state,
            LinkComponentState::Missing
        );
    }

    #[tokio::test]
    async fn validate_guest_play_enforces_account_version_loader_and_host_state() {
        let host_away = Arc::new(AtomicBool::new(false));
        let (service, _) = build_guest_service_with_away(
            PathBuf::from("data"),
            Arc::new(ConfigurableComponents::ok()),
            45678,
            Arc::clone(&host_away),
        );

        let idle_err = service
            .validate_guest_play(Uuid::new_v4(), "1.20.4", Some(LoaderKind::Fabric))
            .await
            .expect_err("空闲态不应允许启动联机游玩");
        assert_eq!(idle_err.code, LinkErrorCode::HostUnreachable);

        let code = RoomCode::generate(41000).expect("生成测试房间码").format();
        let bound_uuid = Uuid::new_v4();
        let (_guard, token) = service.begin_guest_join_auth().expect("启动认证");
        service
            .join_guest_with_token(sample_guest_params(code, bound_uuid), token)
            .await
            .expect("访客入房成功");

        // 1. 绑定账号 + 匹配版本与加载器种类（加载器小版本不限）-> 返回本机代理端口
        let port = service
            .validate_guest_play(bound_uuid, "1.20.4", Some(LoaderKind::Fabric))
            .await
            .expect("匹配环境应通过校验并返回本地代理端口");
        assert_eq!(port, 45678);

        // 2. 切换其他账号 -> AccountChanged 且房间仍保持 Guest/Ready
        let acct_err = service
            .validate_guest_play(Uuid::new_v4(), "1.20.4", Some(LoaderKind::Fabric))
            .await
            .expect_err("切换账号后应拒绝启动");
        assert_eq!(acct_err.code, LinkErrorCode::AccountChanged);
        assert_eq!(service.snapshot().role, LinkRole::Guest);
        assert_eq!(service.snapshot().phase, LinkPhase::Ready);

        // 3. 游戏版本或加载器种类不同 -> VersionMismatch
        let ver_err = service
            .validate_guest_play(bound_uuid, "1.21.1", Some(LoaderKind::Fabric))
            .await
            .expect_err("版本不一致应拒绝启动");
        assert_eq!(ver_err.code, LinkErrorCode::VersionMismatch);

        let loader_err = service
            .validate_guest_play(bound_uuid, "1.20.4", Some(LoaderKind::Forge))
            .await
            .expect_err("加载器种类不一致应拒绝启动");
        assert_eq!(loader_err.code, LinkErrorCode::VersionMismatch);

        // 4. 房主暂时离开 -> HostAway
        host_away.store(true, Ordering::Release);
        let away_err = service
            .validate_guest_play(bound_uuid, "1.20.4", Some(LoaderKind::Fabric))
            .await
            .expect_err("房主暂时不在世界时应拒绝启动");
        assert_eq!(away_err.code, LinkErrorCode::HostAway);

        service.leave_guest().await.expect("清理测试访客房间");
    }
}
