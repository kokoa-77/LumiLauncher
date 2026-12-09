//! 房主正版门禁认证状态机：通行证签发、协议版本核对、人数上限、踢人封禁与限流。

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use lumi_auth::session_server::{SessionServerError, VerifiedLinkPlayer, has_joined_link};
use lumi_net::HttpClient;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::code::GateBinding;
use crate::manifest::PackManifest;

use super::frame::{
    GATE_PROTO_VERSION, GatePass, GatePlayerInfo, GateRejectCode, MAGIC_READ_TIMEOUT, Nonce32,
    is_valid_et_hostname, is_valid_lumi_version, is_valid_mc_name,
};

/// 异步 trait 方法使用的装箱 Future 别名。
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 房主向会话验证服务查询访客挑战结果的抽象（绝不接受外部 `serverId`）。
pub trait SessionVerifier: Send + Sync {
    fn has_joined<'a>(
        &'a self,
        name: &'a str,
        room_binding: &'a GateBinding,
        host_nonce: &'a Nonce32,
        guest_nonce: &'a Nonce32,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedLinkPlayer, SessionServerError>>;
}

/// 生产环境 Mojang 会话校验实现（内部复用调用方传入的 `auth_http_client()`）。
#[derive(Clone)]
pub struct MojangSessionVerifier {
    client: HttpClient,
}

impl MojangSessionVerifier {
    pub fn new(client: HttpClient) -> Self {
        Self { client }
    }
}

impl SessionVerifier for MojangSessionVerifier {
    fn has_joined<'a>(
        &'a self,
        name: &'a str,
        room_binding: &'a GateBinding,
        host_nonce: &'a Nonce32,
        guest_nonce: &'a Nonce32,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedLinkPlayer, SessionServerError>> {
        Box::pin(async move {
            has_joined_link(
                &self.client,
                name,
                room_binding.as_bytes(),
                host_nonce.as_bytes(),
                guest_nonce.as_bytes(),
                cancel,
            )
            .await
        })
    }
}

/// 玩家离线后保留名额与通行证的宽限期（10 分钟，超时自动移出房间并作废通行证）。
pub const DEFAULT_OFFLINE_GRACE: Duration = Duration::from_secs(600);

/// 门禁并发、限速、超时与人数上限参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateConfig {
    pub max_players: u32,
    pub max_unauthenticated_conns: usize,
    pub max_concurrent_auths: usize,
    pub has_joined_rate_limit: usize,
    pub has_joined_rate_window: Duration,
    pub max_game_conns_per_pass: usize,
    pub max_status_conns_per_pass: usize,
    pub magic_timeout: Duration,
    pub auth_timeout: Duration,
    pub intro_read_timeout: Duration,
    pub status_conn_timeout: Duration,
    pub heartbeat_interval: Duration,
    pub heartbeat_timeout: Duration,
    pub offline_grace: Duration,
}

impl Default for GateConfig {
    fn default() -> Self {
        Self {
            max_players: 8,
            max_unauthenticated_conns: 8,
            max_concurrent_auths: 4,
            has_joined_rate_limit: 30,
            has_joined_rate_window: Duration::from_secs(60),
            max_game_conns_per_pass: 2,
            max_status_conns_per_pass: 4,
            magic_timeout: MAGIC_READ_TIMEOUT,
            auth_timeout: Duration::from_secs(30),
            intro_read_timeout: Duration::from_secs(5),
            status_conn_timeout: Duration::from_secs(5),
            heartbeat_interval: Duration::from_secs(15),
            heartbeat_timeout: Duration::from_secs(45),
            offline_grace: DEFAULT_OFFLINE_GRACE,
        }
    }
}

impl GateConfig {
    /// 规范化配置范围（人数上限钳位至 1..=16，并发上限至少为 1）。
    pub fn normalized(&self) -> Self {
        Self {
            max_players: self.max_players.clamp(1, 16),
            max_unauthenticated_conns: self.max_unauthenticated_conns.max(1),
            max_concurrent_auths: self.max_concurrent_auths.max(1),
            has_joined_rate_limit: self.has_joined_rate_limit.max(1),
            has_joined_rate_window: if self.has_joined_rate_window.is_zero() {
                Duration::from_secs(1)
            } else {
                self.has_joined_rate_window
            },
            max_game_conns_per_pass: self.max_game_conns_per_pass.max(1),
            max_status_conns_per_pass: self.max_status_conns_per_pass.max(1),
            magic_timeout: self.magic_timeout,
            auth_timeout: self.auth_timeout,
            intro_read_timeout: self.intro_read_timeout,
            status_conn_timeout: self.status_conn_timeout,
            heartbeat_interval: self.heartbeat_interval,
            heartbeat_timeout: self.heartbeat_timeout,
            offline_grace: self.offline_grace,
        }
    }
}

/// 门禁认证拒绝详情。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRejection {
    pub code: GateRejectCode,
    pub message: String,
}

impl AuthRejection {
    pub fn new(code: GateRejectCode) -> Self {
        Self {
            code,
            message: code.default_message().to_owned(),
        }
    }

    pub fn with_message(code: GateRejectCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// 认证/重连请求校验参数。
#[derive(Debug, Clone, Copy)]
pub struct GuestAuthInput<'a> {
    pub claimed_name: &'a str,
    pub claimed_uuid: Uuid,
    pub host_nonce: Nonce32,
    pub guest_nonce: Nonce32,
    pub et_hostname: &'a str,
    pub cancel: &'a CancellationToken,
}

/// 控制连接认证或重连成功后颁发的会话上下文。
#[derive(Debug, Clone)]
pub struct AuthenticatedControlSession {
    pub uuid: Uuid,
    pub name: String,
    pub pass: GatePass,
    pub host_name: String,
    pub manifest: PackManifest,
    pub players: Vec<GatePlayerInfo>,
    pub control_cancel: CancellationToken,
    pub player_cancel: CancellationToken,
    pub session_epoch: u64,
}

/// 合法游戏连接持有的通行证授权句柄。
#[derive(Debug, Clone)]
pub struct AuthorizedGameHandle {
    pub uuid: Uuid,
    pub name: String,
    pub player_cancel: CancellationToken,
    pub game_sem: Arc<Semaphore>,
    pub status_sem: Arc<Semaphore>,
}

struct PlayerRecord {
    uuid: Uuid,
    name: String,
    pass: GatePass,
    et_hostname: String,
    online: bool,
    offline_since: Option<Instant>,
    session_epoch: u64,
    control_cancel: CancellationToken,
    player_cancel: CancellationToken,
    game_sem: Arc<Semaphore>,
    status_sem: Arc<Semaphore>,
}

struct RegistryInner {
    players: Vec<PlayerRecord>,
    banned_uuids: HashSet<Uuid>,
    has_joined_timestamps: VecDeque<Instant>,
    next_epoch: u64,
    closed: bool,
}

/// 房主正版门禁共享注册中心（线程安全、内部锁绝不跨 `.await`）。
pub struct GateRegistry {
    room_binding: GateBinding,
    host_name: String,
    manifest: RwLock<PackManifest>,
    lan_port: RwLock<Option<u16>>,
    config: GateConfig,
    verifier: Arc<dyn SessionVerifier>,
    room_cancel: CancellationToken,
    unauth_sem: Arc<Semaphore>,
    auth_sem: Arc<Semaphore>,
    state_tx: watch::Sender<u64>,
    inner: Mutex<RegistryInner>,
}

impl GateRegistry {
    pub fn new(
        room_binding: GateBinding,
        host_name: impl Into<String>,
        manifest: PackManifest,
        lan_port: Option<u16>,
        config: GateConfig,
        verifier: Arc<dyn SessionVerifier>,
    ) -> Self {
        let normalized = config.normalized();
        let unauth_permits = normalized.max_unauthenticated_conns;
        let auth_permits = normalized.max_concurrent_auths;
        let (state_tx, _) = watch::channel(0u64);
        Self {
            room_binding,
            host_name: host_name.into(),
            manifest: RwLock::new(manifest),
            lan_port: RwLock::new(lan_port),
            config: normalized,
            verifier,
            room_cancel: CancellationToken::new(),
            unauth_sem: Arc::new(Semaphore::new(unauth_permits)),
            auth_sem: Arc::new(Semaphore::new(auth_permits)),
            state_tx,
            inner: Mutex::new(RegistryInner {
                players: Vec::new(),
                banned_uuids: HashSet::new(),
                has_joined_timestamps: VecDeque::new(),
                next_epoch: 1,
                closed: false,
            }),
        }
    }

    pub fn config(&self) -> &GateConfig {
        &self.config
    }

    pub fn host_name(&self) -> &str {
        &self.host_name
    }

    pub fn room_cancel(&self) -> &CancellationToken {
        &self.room_cancel
    }

    /// 订阅成员列表与 `host_away` 状态变化通知。
    pub fn subscribe_state(&self) -> watch::Receiver<u64> {
        self.state_tx.subscribe()
    }

    fn notify_state_changed(&self) {
        self.state_tx.send_modify(|seq| *seq = seq.wrapping_add(1));
    }

    pub fn try_acquire_unauth(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.unauth_sem).try_acquire_owned().ok()
    }

    pub fn try_acquire_auth(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.auth_sem).try_acquire_owned().ok()
    }

    pub fn set_lan_port(&self, port: Option<u16>) {
        let changed = {
            let mut guard = self
                .lan_port
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            let prev = *guard;
            *guard = port;
            prev.is_none() != port.is_none()
        };
        if changed {
            self.notify_state_changed();
        }
    }

    pub fn lan_port(&self) -> Option<u16> {
        *self.lan_port.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn update_manifest(&self, manifest: PackManifest) {
        let mut guard = self
            .manifest
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *guard = manifest;
    }

    pub fn manifest_snapshot(&self) -> PackManifest {
        self.manifest
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn players_snapshot(&self) -> Vec<GatePlayerInfo> {
        let inner = self.lock_inner();
        snapshot_from_inner(&inner)
    }

    /// 核对控制连接协议版本号与客户端版本串格式，不符时返回明确指引由哪一方升级。
    pub fn check_hello_protocol(proto: u32, lumi: &str) -> Result<(), AuthRejection> {
        if proto != GATE_PROTO_VERSION {
            let msg = if proto < GATE_PROTO_VERSION {
                "你的 Lumi 版本较旧，请更新到最新版本后再加入房间"
            } else {
                "房主的 Lumi 版本较旧，请让房主更新后再试"
            };
            return Err(AuthRejection::with_message(
                GateRejectCode::ProtocolMismatch,
                msg,
            ));
        }
        if !is_valid_lumi_version(lumi) {
            return Err(AuthRejection::new(GateRejectCode::GateRejected));
        }
        Ok(())
    }

    /// 认证新访客或重认证已有访客（支持指定时间戳便于无延迟单测限流滑动窗口）。
    pub async fn authenticate_guest(
        &self,
        input: GuestAuthInput<'_>,
    ) -> Result<AuthenticatedControlSession, AuthRejection> {
        self.authenticate_guest_at(input, Instant::now()).await
    }

    pub async fn authenticate_guest_at(
        &self,
        input: GuestAuthInput<'_>,
        now: Instant,
    ) -> Result<AuthenticatedControlSession, AuthRejection> {
        if input.claimed_uuid.is_nil()
            || !is_valid_mc_name(input.claimed_name)
            || !is_valid_et_hostname(input.et_hostname)
        {
            return Err(AuthRejection::new(GateRejectCode::GateRejected));
        }
        if input.cancel.is_cancelled() || self.room_cancel.is_cancelled() {
            return Err(AuthRejection::new(GateRejectCode::GateRejected));
        }

        self.reserve_mojang_quota(input.claimed_uuid, now)?;

        let verified = self
            .verifier
            .has_joined(
                input.claimed_name,
                &self.room_binding,
                &input.host_nonce,
                &input.guest_nonce,
                input.cancel,
            )
            .await
            .map_err(map_verifier_error)?;

        if verified.uuid != input.claimed_uuid || verified.name != input.claimed_name {
            tracing::warn!("Mojang 返回的联机身份与访客声明不一致，拒绝入房");
            return Err(AuthRejection::new(GateRejectCode::NotGenuine));
        }

        let new_pass =
            GatePass::random().map_err(|_| AuthRejection::new(GateRejectCode::GateRejected))?;
        self.commit_authenticated_player(verified, new_pass, input.et_hostname)
    }

    fn reserve_mojang_quota(&self, claimed_uuid: Uuid, now: Instant) -> Result<(), AuthRejection> {
        let (pruned, result) = {
            let mut inner = self.lock_inner();
            if inner.closed || self.room_cancel.is_cancelled() {
                return Err(AuthRejection::new(GateRejectCode::GateRejected));
            }
            let pruned = prune_expired_offline_inner(&mut inner, self.config.offline_grace, now);
            if inner.banned_uuids.contains(&claimed_uuid) {
                (pruned, Err(AuthRejection::new(GateRejectCode::Kicked)))
            } else {
                let existing_member = inner.players.iter().any(|p| p.uuid == claimed_uuid);
                if !existing_member && inner.players.len() >= self.config.max_players as usize {
                    (pruned, Err(AuthRejection::new(GateRejectCode::RoomFull)))
                } else {
                    while let Some(oldest) = inner.has_joined_timestamps.front() {
                        if now.saturating_duration_since(*oldest)
                            >= self.config.has_joined_rate_window
                        {
                            inner.has_joined_timestamps.pop_front();
                        } else {
                            break;
                        }
                    }
                    if inner.has_joined_timestamps.len() >= self.config.has_joined_rate_limit {
                        (
                            pruned,
                            Err(AuthRejection::with_message(
                                GateRejectCode::GateRejected,
                                "验证请求过于频繁，请稍后再试",
                            )),
                        )
                    } else {
                        inner.has_joined_timestamps.push_back(now);
                        (pruned, Ok(()))
                    }
                }
            }
        };
        if !pruned.is_empty() {
            self.notify_state_changed();
        }
        result
    }

    fn commit_authenticated_player(
        &self,
        verified: VerifiedLinkPlayer,
        new_pass: GatePass,
        et_hostname: &str,
    ) -> Result<AuthenticatedControlSession, AuthRejection> {
        let (pruned, result) = {
            let mut inner = self.lock_inner();
            if inner.closed || self.room_cancel.is_cancelled() {
                return Err(AuthRejection::new(GateRejectCode::GateRejected));
            }
            let pruned =
                prune_expired_offline_inner(&mut inner, self.config.offline_grace, Instant::now());
            if inner.banned_uuids.contains(&verified.uuid) {
                (pruned, Err(AuthRejection::new(GateRejectCode::Kicked)))
            } else {
                let epoch = inner.next_epoch;
                inner.next_epoch = inner.next_epoch.wrapping_add(1);
                let control_cancel = self.room_cancel.child_token();

                let existing_session = if let Some(existing) =
                    inner.players.iter_mut().find(|p| p.uuid == verified.uuid)
                {
                    existing.control_cancel.cancel();
                    existing.name = verified.name.clone();
                    existing.et_hostname = et_hostname.to_owned();
                    existing.pass = new_pass;
                    existing.online = true;
                    existing.offline_since = None;
                    existing.session_epoch = epoch;
                    existing.control_cancel = control_cancel.clone();
                    Ok((existing.player_cancel.clone(), existing.pass.clone()))
                } else if inner.players.len() >= self.config.max_players as usize {
                    Err(AuthRejection::new(GateRejectCode::RoomFull))
                } else {
                    let player_cancel = self.room_cancel.child_token();
                    inner.players.push(PlayerRecord {
                        uuid: verified.uuid,
                        name: verified.name.clone(),
                        pass: new_pass.clone(),
                        et_hostname: et_hostname.to_owned(),
                        online: true,
                        offline_since: None,
                        session_epoch: epoch,
                        control_cancel: control_cancel.clone(),
                        player_cancel: player_cancel.clone(),
                        game_sem: Arc::new(Semaphore::new(self.config.max_game_conns_per_pass)),
                        status_sem: Arc::new(Semaphore::new(self.config.max_status_conns_per_pass)),
                    });
                    Ok((player_cancel, new_pass))
                };

                match existing_session {
                    Ok((player_cancel, pass)) => {
                        let players = snapshot_from_inner(&inner);
                        (
                            pruned,
                            Ok(AuthenticatedControlSession {
                                uuid: verified.uuid,
                                name: verified.name,
                                pass,
                                host_name: self.host_name.clone(),
                                manifest: self.manifest_snapshot(),
                                players,
                                control_cancel,
                                player_cancel,
                                session_epoch: epoch,
                            }),
                        )
                    }
                    Err(err) => (pruned, Err(err)),
                }
            }
        };
        if result.is_ok() || !pruned.is_empty() {
            self.notify_state_changed();
        }
        result
    }

    /// 断线重连：优先凭已有通行证恢复控制连接，不重走 Mojang。
    pub fn resume_with_pass(
        &self,
        pass: &GatePass,
        et_hostname: &str,
    ) -> Result<AuthenticatedControlSession, AuthRejection> {
        self.resume_with_pass_at(pass, et_hostname, Instant::now())
    }

    pub fn resume_with_pass_at(
        &self,
        pass: &GatePass,
        et_hostname: &str,
        now: Instant,
    ) -> Result<AuthenticatedControlSession, AuthRejection> {
        if !is_valid_et_hostname(et_hostname) {
            return Err(AuthRejection::new(GateRejectCode::GateRejected));
        }

        let (pruned, result) = {
            let mut inner = self.lock_inner();
            if inner.closed || self.room_cancel.is_cancelled() {
                return Err(AuthRejection::new(GateRejectCode::PassInvalid));
            }
            let pruned = prune_expired_offline_inner(&mut inner, self.config.offline_grace, now);

            let mut matched_idx = None;
            for (idx, record) in inner.players.iter().enumerate() {
                if record.pass.constant_time_eq(pass) {
                    matched_idx = Some(idx);
                }
            }
            let Some(idx) = matched_idx else {
                drop(inner);
                if !pruned.is_empty() {
                    self.notify_state_changed();
                }
                return Err(AuthRejection::new(GateRejectCode::PassInvalid));
            };

            let target_uuid = inner.players[idx].uuid;
            if inner.banned_uuids.contains(&target_uuid) {
                (pruned, Err(AuthRejection::new(GateRejectCode::Kicked)))
            } else {
                let epoch = inner.next_epoch;
                inner.next_epoch = inner.next_epoch.wrapping_add(1);
                let control_cancel = self.room_cancel.child_token();

                let (name, stored_pass, player_cancel) = {
                    let record = &mut inner.players[idx];
                    record.control_cancel.cancel();
                    record.et_hostname = et_hostname.to_owned();
                    record.online = true;
                    record.offline_since = None;
                    record.session_epoch = epoch;
                    record.control_cancel = control_cancel.clone();
                    (
                        record.name.clone(),
                        record.pass.clone(),
                        record.player_cancel.clone(),
                    )
                };

                let players = snapshot_from_inner(&inner);
                (
                    pruned,
                    Ok(AuthenticatedControlSession {
                        uuid: target_uuid,
                        name,
                        pass: stored_pass,
                        host_name: self.host_name.clone(),
                        manifest: self.manifest_snapshot(),
                        players,
                        control_cancel,
                        player_cancel,
                        session_epoch: epoch,
                    }),
                )
            }
        };
        if result.is_ok() || !pruned.is_empty() {
            self.notify_state_changed();
        }
        result
    }

    /// 游戏连接核对通行证（采用常数时间全表比对）。
    pub fn verify_pass_for_game(&self, pass: &GatePass) -> Option<AuthorizedGameHandle> {
        self.verify_pass_for_game_at(pass, Instant::now())
    }

    pub fn verify_pass_for_game_at(
        &self,
        pass: &GatePass,
        now: Instant,
    ) -> Option<AuthorizedGameHandle> {
        let (pruned, result) = {
            let mut inner = self.lock_inner();
            if inner.closed || self.room_cancel.is_cancelled() {
                return None;
            }
            let pruned = prune_expired_offline_inner(&mut inner, self.config.offline_grace, now);
            let mut matched_idx = None;
            for (idx, record) in inner.players.iter().enumerate() {
                if record.pass.constant_time_eq(pass) {
                    matched_idx = Some(idx);
                }
            }
            let handle = matched_idx.and_then(|idx| {
                let record = &inner.players[idx];
                if inner.banned_uuids.contains(&record.uuid) {
                    None
                } else {
                    Some(AuthorizedGameHandle {
                        uuid: record.uuid,
                        name: record.name.clone(),
                        player_cancel: record.player_cancel.clone(),
                        game_sem: Arc::clone(&record.game_sem),
                        status_sem: Arc::clone(&record.status_sem),
                    })
                }
            });
            (pruned, handle)
        };
        if !pruned.is_empty() {
            self.notify_state_changed();
        }
        result
    }

    /// 控制连接超时或断开时标为离线并记录离线起点，宽限期内保留通行证以便断线重连。
    pub fn mark_offline(&self, uuid: Uuid, session_epoch: u64) -> bool {
        self.mark_offline_at(uuid, session_epoch, Instant::now())
    }

    pub fn mark_offline_at(&self, uuid: Uuid, session_epoch: u64, now: Instant) -> bool {
        let changed = {
            let mut inner = self.lock_inner();
            let Some(record) = inner
                .players
                .iter_mut()
                .find(|p| p.uuid == uuid && p.session_epoch == session_epoch)
            else {
                return false;
            };
            if !record.online {
                return false;
            }
            record.online = false;
            record.offline_since = Some(now);
            true
        };
        if changed {
            self.notify_state_changed();
        }
        changed
    }

    /// 清理离线超过宽限期的玩家，释放房间名额并作废其通行证（不拉黑，后续可重新认证）。
    pub fn prune_expired_offline(&self) -> Vec<Uuid> {
        self.prune_expired_offline_at(Instant::now())
    }

    pub fn prune_expired_offline_at(&self, now: Instant) -> Vec<Uuid> {
        let removed = {
            let mut inner = self.lock_inner();
            if inner.closed {
                return Vec::new();
            }
            prune_expired_offline_inner(&mut inner, self.config.offline_grace, now)
        };
        if !removed.is_empty() {
            self.notify_state_changed();
        }
        removed
    }

    /// 访客主动离开房间：作废通行证并断开游戏流，但不封禁（允许再次重新认证加入）。
    pub fn leave_player(&self, uuid: Uuid, session_epoch: u64) -> bool {
        let removed = {
            let mut inner = self.lock_inner();
            let Some(pos) = inner
                .players
                .iter()
                .position(|p| p.uuid == uuid && p.session_epoch == session_epoch)
            else {
                return false;
            };
            let removed = inner.players.remove(pos);
            removed.control_cancel.cancel();
            removed.player_cancel.cancel();
            true
        };
        if removed {
            self.notify_state_changed();
        }
        removed
    }

    /// 踢出访客并拉黑 UUID，直到房间关闭前不允许再进；立即中断其所有控制和游戏连接。
    pub fn kick_player(&self, uuid: Uuid) -> bool {
        let kicked_any = {
            let mut inner = self.lock_inner();
            inner.banned_uuids.insert(uuid);
            let mut kicked_any = false;
            let mut idx = 0usize;
            while idx < inner.players.len() {
                if inner.players[idx].uuid == uuid {
                    let removed = inner.players.remove(idx);
                    removed.control_cancel.cancel();
                    removed.player_cancel.cancel();
                    kicked_any = true;
                } else {
                    idx += 1;
                }
            }
            kicked_any
        };
        if kicked_any {
            self.notify_state_changed();
        }
        kicked_any
    }

    /// 关闭房间门禁，作废全部通行证并触发全员取消通知。
    pub fn close(&self) {
        self.room_cancel.cancel();
        let mut inner = self.lock_inner();
        inner.closed = true;
        for player in inner.players.drain(..) {
            player.control_cancel.cancel();
            player.player_cancel.cancel();
        }
    }

    fn lock_inner(&self) -> MutexGuard<'_, RegistryInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn map_verifier_error(err: SessionServerError) -> AuthRejection {
    match err {
        SessionServerError::Cancelled => AuthRejection::new(GateRejectCode::GateRejected),
        SessionServerError::RateLimited
        | SessionServerError::Timeout
        | SessionServerError::Unavailable => AuthRejection::new(GateRejectCode::MojangUnavailable),
        SessionServerError::NotVerified
        | SessionServerError::IdentityMismatch
        | SessionServerError::InvalidSession
        | SessionServerError::RedirectBlocked
        | SessionServerError::InvalidResponse => AuthRejection::new(GateRejectCode::NotGenuine),
    }
}

fn snapshot_from_inner(inner: &RegistryInner) -> Vec<GatePlayerInfo> {
    inner
        .players
        .iter()
        .map(|p| GatePlayerInfo {
            uuid: p.uuid,
            name: p.name.clone(),
            et_hostname: p.et_hostname.clone(),
            online: p.online,
        })
        .collect()
}

fn prune_expired_offline_inner(
    inner: &mut RegistryInner,
    grace: Duration,
    now: Instant,
) -> Vec<Uuid> {
    let mut removed_uuids = Vec::new();
    let mut idx = 0usize;
    while idx < inner.players.len() {
        let expired = !inner.players[idx].online
            && inner.players[idx]
                .offline_since
                .is_some_and(|since| now.saturating_duration_since(since) >= grace);
        if expired {
            let removed = inner.players.remove(idx);
            removed.control_cancel.cancel();
            removed.player_cancel.cancel();
            removed_uuids.push(removed.uuid);
        } else {
            idx += 1;
        }
    }
    removed_uuids
}

#[cfg(test)]
#[path = "auth_tests.rs"]
mod tests;
