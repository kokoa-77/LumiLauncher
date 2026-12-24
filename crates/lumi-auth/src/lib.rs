//! Microsoft 会话、账户与游戏启动授权。

pub mod accounts;
pub mod microsoft;
pub mod session_server;
pub mod skin;
pub mod tokens;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use accounts::is_valid_player_name;
use lumi_foundation::redact::Secret;
use microsoft::VerifiedSession;

/// 离线宽限启动授权的短有效窗口（与在线启动共用代次撤销锁与单次消费边界）。
const OFFLINE_GRACE_AUTH_WINDOW: Duration = Duration::from_secs(10 * 60);
/// 离线宽限启动传给游戏客户端的占位令牌（无任何真实凭据，仅用于单人与局域网）。
pub const OFFLINE_GRACE_TOKEN: &str = "0";

#[derive(Debug, thiserror::Error)]
pub enum LaunchAuthorizationError {
    #[error("本次正版游玩核验已失效，请重新启动以联网验证")]
    Expired,
    #[error("选中的账户已变更，请重新启动")]
    Revoked,
    #[error("已取消启动")]
    Cancelled,
}

/// 登录、切换或退出账号时撤销上一代的游戏启动授权。
#[derive(Debug, Default, Clone)]
pub struct LaunchAuthority(Arc<Mutex<u64>>);

impl LaunchAuthority {
    fn lock(&self) -> MutexGuard<'_, u64> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 在联网验证开始前读取。账户变化期间完成的验证不能用于启动。
    pub fn generation(&self) -> u64 {
        *self.lock()
    }

    pub fn revoke(&self) {
        let mut generation = self.lock();
        *generation = generation.wrapping_add(1);
    }

    /// 由刚通过官方核验的会话派生游戏身份。
    pub fn authorize(
        &self,
        generation: u64,
        session: VerifiedSession,
    ) -> Result<LaunchAccount, LaunchAuthorizationError> {
        check_session(generation, *self.lock(), session.valid_until())?;
        Ok(LaunchAccount {
            name: session.profile().name.clone(),
            uuid: session.profile().uuid,
            token: session.game_token().clone(),
            offline_grace: false,
            valid_until: session.valid_until(),
            authority: self.clone(),
            generation,
            used: Arc::new(AtomicBool::new(false)),
        })
    }

    /// 仅在已验证正版账号遇到网络/微软服务不可达且满足 30 天宽限与单人/局域网边界时，
    /// 签发短窗口一次性离线宽限授权（占位令牌 `"0"`，绝不放行非法名称或 nil UUID）。
    pub fn authorize_offline_grace(
        &self,
        generation: u64,
        name: String,
        uuid: Uuid,
    ) -> Result<LaunchAccount, LaunchAuthorizationError> {
        if uuid.is_nil() || !is_valid_player_name(&name) {
            return Err(LaunchAuthorizationError::Revoked);
        }
        let valid_until = Instant::now() + OFFLINE_GRACE_AUTH_WINDOW;
        check_session(generation, *self.lock(), valid_until)?;
        Ok(LaunchAccount {
            name,
            uuid,
            token: Secret::new(OFFLINE_GRACE_TOKEN.to_owned()),
            offline_grace: true,
            valid_until,
            authority: self.clone(),
            generation,
            used: Arc::new(AtomicBool::new(false)),
        })
    }
}

/// 仅用于本次启动准备的身份。包含的令牌不参与序列化或日志。
#[derive(Debug, Clone)]
pub struct LaunchAccount {
    name: String,
    uuid: Uuid,
    token: Secret<String>,
    offline_grace: bool,
    valid_until: Instant,
    authority: LaunchAuthority,
    generation: u64,
    used: Arc<AtomicBool>,
}

impl LaunchAccount {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn uuid(&self) -> Uuid {
        self.uuid
    }

    pub fn token(&self) -> &str {
        self.token.expose()
    }

    pub fn is_offline_grace(&self) -> bool {
        self.offline_grace
    }

    pub fn ensure_current(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), LaunchAuthorizationError> {
        self.check_current(cancel, *self.authority.lock())
    }

    /// 文件准备不能使用另一个账户。允许原授权在耗时准备期间到期，绑定参数前仍须重新验证。
    pub fn ensure_selected(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), LaunchAuthorizationError> {
        if cancel.is_cancelled() {
            return Err(LaunchAuthorizationError::Cancelled);
        }
        if *self.authority.lock() != self.generation {
            return Err(LaunchAuthorizationError::Revoked);
        }
        Ok(())
    }

    /// 启动进程和账户撤销按同一把锁排序；每份核验只允许一次创建进程的尝试。
    pub fn use_for_spawn<T>(
        &self,
        cancel: &CancellationToken,
        spawn: impl FnOnce() -> T,
    ) -> Result<T, LaunchAuthorizationError> {
        let current = self.authority.lock();
        self.check_current(cancel, *current)?;
        self.used.store(true, Ordering::Relaxed);
        let result = spawn();
        drop(current);
        Ok(result)
    }

    fn check_current(
        &self,
        cancel: &CancellationToken,
        generation: u64,
    ) -> Result<(), LaunchAuthorizationError> {
        if cancel.is_cancelled() {
            return Err(LaunchAuthorizationError::Cancelled);
        }
        check_session(self.generation, generation, self.valid_until)?;
        if self.used.load(Ordering::Relaxed) {
            return Err(LaunchAuthorizationError::Expired);
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(authority: &LaunchAuthority, valid_until: Instant) -> Self {
        Self {
            name: "Steve".to_owned(),
            uuid: Uuid::from_u128(7),
            token: Secret::new("fixture-game-token".to_owned()),
            offline_grace: false,
            valid_until,
            authority: authority.clone(),
            generation: authority.generation(),
            used: Arc::new(AtomicBool::new(false)),
        }
    }
}

fn check_session(
    issued_generation: u64,
    current_generation: u64,
    valid_until: Instant,
) -> Result<(), LaunchAuthorizationError> {
    if issued_generation != current_generation {
        return Err(LaunchAuthorizationError::Revoked);
    }
    if Instant::now() >= valid_until {
        return Err(LaunchAuthorizationError::Expired);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_grace_authorization_shares_revocation_and_single_use_locks() {
        let authority = LaunchAuthority::default();
        let generation = authority.generation();
        let uuid = Uuid::parse_str("54f2906a-88dd-444e-bcb3-c68132a30a57").unwrap();

        // 拒绝 nil UUID 与非法玩家名
        assert!(matches!(
            authority.authorize_offline_grace(generation, "Steve".to_owned(), Uuid::nil()),
            Err(LaunchAuthorizationError::Revoked)
        ));
        assert!(matches!(
            authority.authorize_offline_grace(generation, "Not Valid!".to_owned(), uuid),
            Err(LaunchAuthorizationError::Revoked)
        ));

        let account = authority
            .authorize_offline_grace(generation, "Kokoa77".to_owned(), uuid)
            .unwrap();
        assert!(account.is_offline_grace());
        assert_eq!(account.name(), "Kokoa77");
        assert_eq!(account.uuid(), uuid);
        assert_eq!(account.token(), "0");

        // 仅允许单次消费
        let cancel = CancellationToken::new();
        assert_eq!(account.use_for_spawn(&cancel, || 42).unwrap(), 42);
        assert!(matches!(
            account.use_for_spawn(&cancel, || 99),
            Err(LaunchAuthorizationError::Expired)
        ));

        // 代次撤销后立即失效
        let fresh = authority
            .authorize_offline_grace(generation, "Kokoa77".to_owned(), uuid)
            .unwrap();
        authority.revoke();
        assert!(matches!(
            fresh.ensure_current(&cancel),
            Err(LaunchAuthorizationError::Revoked)
        ));
        assert!(matches!(
            authority.authorize_offline_grace(generation, "Kokoa77".to_owned(), uuid),
            Err(LaunchAuthorizationError::Revoked)
        ));
    }
}
