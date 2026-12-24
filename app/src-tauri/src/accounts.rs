//! 账户命令只向界面提供受限的摘要。Microsoft 授权留在浏览器和 Rust 后端。
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use launcher_core::auth::accounts::{
    Account, AccountError, AccountStore, AccountView, OFFLINE_GRACE_DAYS, VerifyError,
    offline_grace_eligible,
};
use launcher_core::auth::microsoft::{self, AuthError, VerifiedSession};
use launcher_core::auth::skin;
use launcher_core::auth::tokens::{MemoryVault, SystemVault, TokenVault, VaultError};
use launcher_core::auth::{LaunchAccount, LaunchAuthority};
use launcher_core::redact::Secret;
use serde::Serialize;
use tauri::{AppHandle, State};
use tokio_util::sync::CancellationToken;

pub(crate) use crate::accounts_auth::ensure_verified_session;
use crate::accounts_skins::spawn_profile_asset_refresh;
use crate::error::AppError;
use crate::events::{AccountHealthUpdated, emit};
use crate::state::AppState;

const MUTATION_COOLDOWN: Duration = Duration::from_secs(3);
const PREWARM_REUSE_MARGIN: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum VaultKind {
    WindowsCredentialManager,
    AppleKeychain,
    LinuxSecretService,
    MemoryOnly,
}

fn native_vault_kind() -> VaultKind {
    if cfg!(windows) {
        VaultKind::WindowsCredentialManager
    } else if cfg!(target_os = "macos") {
        VaultKind::AppleKeychain
    } else if cfg!(target_os = "linux") {
        VaultKind::LinuxSecretService
    } else {
        VaultKind::MemoryOnly
    }
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AuthSecurityInfo {
    pub vault_kind: VaultKind,
    pub vault_persistent: bool,
    pub pkce_method: String,
    pub response_mode: String,
    pub session_pipe: bool,
    pub callback_mode: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum AccountHealthStatus {
    Unknown,
    Verifying,
    Ready,
    NeedsRelogin,
    NetworkError,
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AccountHealthView {
    pub status: AccountHealthStatus,
    pub verified_at_ms: Option<f64>,
    pub error_code: Option<String>,
}

impl Default for AccountHealthView {
    fn default() -> Self {
        Self {
            status: AccountHealthStatus::Unknown,
            verified_at_ms: None,
            error_code: None,
        }
    }
}

pub(crate) struct PendingBrowserLogin {
    pub(crate) cancel: CancellationToken,
    pub(crate) url: Option<Secret<String>>,
}

struct WarmSession {
    generation: u64,
    session: VerifiedSession,
}

pub struct Accounts {
    pub store: AccountStore,
    pub(crate) vault: Arc<dyn TokenVault>,
    vault_kind: VaultKind,
    pub(crate) authority: LaunchAuthority,
    pub(crate) changes: Mutex<()>,
    pub(crate) verification: tokio::sync::Mutex<()>,
    pending: Mutex<Option<PendingBrowserLogin>>,
    warm_sessions: Mutex<HashMap<String, WarmSession>>,
    pub(crate) health: Mutex<HashMap<String, AccountHealthView>>,
    last_skin_mutation: Mutex<Option<Instant>>,
    force_onboarding: bool,
    onboarding_marker: Option<PathBuf>,
}

impl Accounts {
    pub fn open(
        data_dir: &Path,
        settings_existed: bool,
        isolated: bool,
        onboarding_marker: Option<PathBuf>,
    ) -> Self {
        let (vault, vault_kind): (Arc<dyn TokenVault>, VaultKind) = if isolated {
            (Arc::new(MemoryVault::default()), VaultKind::MemoryOnly)
        } else {
            match SystemVault::open() {
                Ok(vault) => (Arc::new(vault), native_vault_kind()),
                Err(error) => {
                    tracing::warn!(%error, "凭据管理器不可用，登录只在本次运行中保留");
                    (Arc::new(MemoryVault::default()), VaultKind::MemoryOnly)
                }
            }
        };
        let store = AccountStore::open(data_dir, settings_existed);
        Self {
            store,
            vault,
            vault_kind,
            authority: LaunchAuthority::default(),
            changes: Mutex::default(),
            verification: tokio::sync::Mutex::default(),
            pending: Mutex::default(),
            warm_sessions: Mutex::default(),
            health: Mutex::default(),
            last_skin_mutation: Mutex::default(),
            force_onboarding: std::env::var_os("MCL_FORCE_ONBOARDING").is_some(),
            onboarding_marker,
        }
    }

    pub fn clear_warm_sessions(&self) {
        self.warm_sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    fn security_info(&self) -> AuthSecurityInfo {
        AuthSecurityInfo {
            vault_kind: self.vault_kind,
            vault_persistent: self.vault_kind != VaultKind::MemoryOnly,
            pkce_method: "S256".to_owned(),
            response_mode: "form_post".to_owned(),
            session_pipe: true,
            callback_mode: microsoft::active_callback_mode().to_owned(),
        }
    }

    fn onboarding_required(&self, onboarded: bool) -> bool {
        !onboarded
            || self.force_onboarding
            || self.onboarding_marker.as_ref().is_some_and(|path| {
                match std::fs::symlink_metadata(path) {
                    Ok(metadata) => metadata.is_file(),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                    Err(error) => {
                        tracing::warn!(%error, "读取安装引导标记失败");
                        false
                    }
                }
            })
    }

    pub(crate) fn is_onboarding_required(&self) -> bool {
        self.onboarding_required(self.store.snapshot().onboarded)
    }

    fn finish_onboarding(&self) -> Result<(), AppError> {
        self.store.finish_onboarding()?;
        if let Some(path) = &self.onboarding_marker {
            match std::fs::remove_file(path) {
                Ok(()) => (),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => {
                    tracing::warn!(%error, "清除安装引导标记失败");
                    return Err(AppError::new(
                        "accounts.save_failed",
                        "无法保存首次引导进度，请重试",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn changes(&self) -> MutexGuard<'_, ()> {
        self.changes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn pending(&self) -> MutexGuard<'_, Option<PendingBrowserLogin>> {
        self.pending
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn set_health(
        &self,
        app: &AppHandle,
        account_id: &str,
        status: AccountHealthStatus,
        verified_at_ms: Option<f64>,
        error_code: Option<String>,
    ) -> AccountHealthView {
        let view = AccountHealthView {
            status,
            verified_at_ms,
            error_code: error_code.clone(),
        };
        self.health
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(account_id.to_owned(), view.clone());
        emit(
            app,
            AccountHealthUpdated {
                account_id: account_id.to_owned(),
                status,
                verified_at_ms,
                error_code,
            },
        );
        view
    }

    fn take_warm_session(&self, account_id: &str, generation: u64) -> Option<VerifiedSession> {
        let mut guard = self
            .warm_sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let warm = guard.remove(account_id)?;
        if warm.generation == generation && Instant::now() < warm.session.valid_until() {
            Some(warm.session)
        } else {
            None
        }
    }

    pub(crate) fn peek_reusable_warm(
        &self,
        account_id: &str,
        generation: u64,
    ) -> Option<VerifiedSession> {
        let guard = self
            .warm_sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let warm = guard.get(account_id)?;
        if warm.generation == generation
            && Instant::now() + PREWARM_REUSE_MARGIN < warm.session.valid_until()
        {
            Some(warm.session.clone())
        } else {
            None
        }
    }

    pub(crate) fn store_warm_session(
        &self,
        account_id: &str,
        generation: u64,
        session: VerifiedSession,
    ) {
        self.warm_sessions
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(
                account_id.to_owned(),
                WarmSession {
                    generation,
                    session,
                },
            );
    }

    pub(crate) fn check_mutation_cooldown(&self) -> Result<(), AppError> {
        let mut guard = self
            .last_skin_mutation
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        if let Some(prev) = *guard
            && now.duration_since(prev) < MUTATION_COOLDOWN
        {
            return Err(AppError::new(
                "auth.rate_limited",
                "操作过于频繁，请几秒后再试",
            ));
        }
        *guard = Some(now);
        Ok(())
    }
}

pub(crate) fn install_onboarding_marker(portable: bool) -> Option<PathBuf> {
    use tauri::utils::{config::BundleType, platform::bundle_type};

    if portable || !cfg!(windows) || bundle_type() != Some(BundleType::Nsis) {
        return None;
    }
    match std::env::current_exe() {
        Ok(exe) => Some(exe.with_file_name(".lumi-onboarding-pending")),
        Err(error) => {
            tracing::warn!(%error, "定位安装引导标记失败");
            None
        }
    }
}

pub(crate) struct BrowserLogin<'a>(pub(crate) &'a Accounts);

impl Drop for BrowserLogin<'_> {
    fn drop(&mut self) {
        let _ = self.0.pending().take();
    }
}

impl From<AccountError> for AppError {
    fn from(error: AccountError) -> Self {
        let code = match error {
            AccountError::NotFound => "accounts.not_found",
            AccountError::Write(_) => "accounts.save_failed",
        };
        AppError::new(code, error.to_string())
    }
}

impl From<VaultError> for AppError {
    fn from(error: VaultError) -> Self {
        tracing::warn!(%error, "Microsoft 登录凭据读写失败");
        AppError::new("auth.vault", "无法保存或读取登录信息，请重启启动器后重试")
    }
}

impl From<AuthError> for AppError {
    fn from(error: AuthError) -> Self {
        let (code, message) = match error {
            AuthError::Unconfigured => {
                ("auth.app_unavailable", "Lumi 的 Minecraft 登录服务暂未开放")
            }
            AuthError::AppAccessDenied => (
                "auth.app_denied",
                "官方认证服务拒绝了本次访问请求，请确认客户端版本或稍后重试",
            ),
            AuthError::Cancelled | AuthError::Denied => ("auth.cancelled", "已取消 Microsoft 登录"),
            AuthError::Timeout => ("auth.timeout", "登录等待超时，请重试"),
            AuthError::ReloginRequired => ("auth.relogin", "登录已过期，请重新登录 Microsoft 账号"),
            AuthError::XboxProfileRequired => ("auth.xbox_profile", "请先在 Xbox 完成账号设置"),
            AuthError::XboxAccountBanned => (
                "auth.xbox_banned",
                "此 Xbox 账号已被封禁或处于强制限制状态，请前往 Xbox 官网核查",
            ),
            AuthError::XboxRegionBlocked => (
                "auth.xbox_region",
                "当前网络所在地区或账号区域暂不支持 Xbox Live 服务",
            ),
            AuthError::XboxChildAccount => (
                "auth.xbox_child",
                "此账号为未成年人/家庭组受限账号，请在 Microsoft 家庭组批准联机与多人权限",
            ),
            AuthError::AccountRestricted => (
                "auth.account_restricted",
                "此账号的权限暂不允许启动 Minecraft，请检查 Microsoft 家庭设置",
            ),
            AuthError::NoJavaLicense => (
                "auth.no_entitlement",
                "此账号没有 Minecraft Java 版游玩权限，请核对所用账号和订阅",
            ),
            AuthError::NoJavaProfile => (
                "auth.no_profile",
                "此账号尚未建立 Java 版档案，请在 Minecraft 官网完成设置后重试",
            ),
            AuthError::RateLimited => ("auth.rate_limited", "官方接口请求过于频繁，请稍后再试"),
            AuthError::SkinUploadRejected => (
                "skin.invalid",
                "皮肤图片格式或尺寸不符合 Mojang 官方要求（需 64×64 或 64×32 PNG）",
            ),
            AuthError::CallbackUnavailable => (
                "auth.callback_unavailable",
                "无法接收浏览器的登录结果，请重试",
            ),
            AuthError::InvalidResponse | AuthError::Unavailable => (
                "auth.verify_failed",
                "暂时无法验证 Java 版游玩权限，请联网重试",
            ),
        };
        AppError::new(code, message)
    }
}

impl From<VerifyError> for AppError {
    fn from(error: VerifyError) -> Self {
        match error {
            VerifyError::NoAccount => AppError::new("auth.no_account", error.to_string()),
            VerifyError::Relogin => AppError::new("auth.relogin", error.to_string()),
            VerifyError::Changed => AppError::new("auth.account_changed", error.to_string()),
            VerifyError::Auth(error) => error.into(),
            VerifyError::Vault(error) => error.into(),
            VerifyError::Store(error) => error.into(),
        }
    }
}

pub(crate) async fn vault_load(
    vault: &Arc<dyn TokenVault>,
    account_id: &str,
) -> Result<Option<Secret<String>>, VaultError> {
    let vault = vault.clone();
    let id = account_id.to_owned();
    tokio::task::spawn_blocking(move || vault.load(&id))
        .await
        .map_err(|_| VaultError::Unsupported)?
}

pub(crate) async fn vault_save(
    vault: &Arc<dyn TokenVault>,
    account_id: &str,
    token: &Secret<String>,
) -> Result<(), VaultError> {
    let vault = vault.clone();
    let id = account_id.to_owned();
    let token = token.clone();
    tokio::task::spawn_blocking(move || vault.save(&id, &token))
        .await
        .map_err(|_| VaultError::Unsupported)?
}

pub(crate) async fn vault_remove(
    vault: &Arc<dyn TokenVault>,
    account_id: &str,
) -> Result<(), VaultError> {
    let vault = vault.clone();
    let id = account_id.to_owned();
    tokio::task::spawn_blocking(move || vault.remove(&id))
        .await
        .map_err(|_| VaultError::Unsupported)?
}

pub(crate) struct LaunchSelection {
    id: String,
    pub(crate) player_name: String,
    generation: u64,
}

/// 在接受点击时固定账户和授权代次，后台任务始终验证这次选中的账户。
pub(crate) fn preflight(state: &AppState) -> Result<LaunchSelection, AppError> {
    let accounts = &state.accounts;
    let _changes = accounts.changes();
    let account = accounts.store.current().ok_or(VerifyError::NoAccount)?;
    if !microsoft::configured() {
        return Err(AuthError::Unconfigured.into());
    }
    let generation = accounts.authority.generation();
    if accounts
        .peek_reusable_warm(&account.id, generation)
        .is_none()
        && accounts.vault.load(&account.id)?.is_none()
    {
        return Err(VerifyError::Relogin.into());
    }
    Ok(LaunchSelection {
        id: account.id,
        player_name: account.name,
        generation,
    })
}

/// 仅纯网络或微软服务不可达故障才允许尝试正版 30 天离线宽限降级；
/// 任何明确拒权、封禁、失效或格式异常错误一律 100% 硬拦截。
pub(crate) fn is_offline_grace_trigger(error: AuthError) -> bool {
    matches!(error, AuthError::Unavailable | AuthError::Timeout)
}

fn has_valid_refresh_token(token: Option<&Secret<String>>) -> bool {
    token.is_some_and(|secret| {
        let raw = secret.expose();
        !raw.is_empty() && raw.bytes().all(|byte| byte.is_ascii_graphic())
    })
}

/// 在联网刷新失败后按 4 条硬门槛评估是否签发离线宽限启动授权：
/// 1. 仅单人与局域网（`allow_offline_grace`）且错误为 `Unavailable | Timeout`；
/// 2. 系统凭据库仍存有合法 `refresh_token`；
/// 3. 账号为本机已验证 Microsoft 正版账号且在 30 天有效宽限期内（防御时钟回拨/未来时间）；
/// 4. 授权代次未被切换/撤销且具备有效非 nil UUID。
#[allow(clippy::too_many_arguments)]
pub(crate) fn try_authorize_offline_grace(
    authority: &LaunchAuthority,
    selection_generation: u64,
    account: &Account,
    refresh_token: Option<&Secret<String>>,
    allow_offline_grace: bool,
    refresh_error: AuthError,
    now_ms: f64,
) -> Result<LaunchAccount, AppError> {
    if !allow_offline_grace || !is_offline_grace_trigger(refresh_error) {
        return Err(refresh_error.into());
    }
    if !has_valid_refresh_token(refresh_token) {
        return Err(VerifyError::Relogin.into());
    }
    let Some(uuid) = account.verified_uuid() else {
        return Err(VerifyError::Relogin.into());
    };
    if !offline_grace_eligible(account, now_ms, OFFLINE_GRACE_DAYS) {
        return Err(refresh_error.into());
    }
    authority
        .authorize_offline_grace(selection_generation, account.name.clone(), uuid)
        .map_err(|error| AppError::from(launcher_core::launch::LaunchError::Authorization(error)))
}

pub(crate) async fn ready(
    app: &AppHandle,
    state: &AppState,
    selection: &LaunchSelection,
    cancel: &CancellationToken,
    allow_offline_grace: bool,
) -> Result<LaunchAccount, AppError> {
    let accounts = &state.accounts;
    if let Some(warm) = accounts.take_warm_session(&selection.id, selection.generation) {
        return accounts
            .authority
            .authorize(selection.generation, warm)
            .map_err(|error| {
                AppError::from(launcher_core::launch::LaunchError::Authorization(error))
            });
    }

    let _verification = tokio::select! {
        _ = cancel.cancelled() => return Err(AuthError::Cancelled.into()),
        lock = accounts.verification.lock() => lock,
    };
    if accounts.authority.generation() != selection.generation {
        return Err(VerifyError::Changed.into());
    }

    let account = accounts.store.current().ok_or(VerifyError::Changed)?;
    if account.id != selection.id {
        return Err(VerifyError::Changed.into());
    }
    let expected_uuid = account.verified_uuid().ok_or(VerifyError::Relogin)?;
    let refresh_token = vault_load(&accounts.vault, &account.id)
        .await?
        .ok_or(VerifyError::Relogin)?;

    let client = state.auth_http_client();
    let session = match microsoft::refresh_with_client(&client, &refresh_token, cancel, |_| {})
        .await
    {
        Ok(session) => session,
        Err(auth_err) => {
            if cancel.is_cancelled() {
                return Err(AuthError::Cancelled.into());
            }
            if accounts.authority.generation() != selection.generation
                || accounts.store.get(&account.id).is_none()
            {
                return Err(VerifyError::Changed.into());
            }
            let now_ms = launcher_core::now_millis() as f64;
            let offline = try_authorize_offline_grace(
                &accounts.authority,
                selection.generation,
                &account,
                Some(&refresh_token),
                allow_offline_grace,
                auth_err,
                now_ms,
            )?;
            let code = AppError::from(auth_err).code;
            tracing::info!(
                account_id = %account.id,
                reason = %code,
                "Microsoft 认证服务不可达，已为 30 天宽限期内的正版账号签发单人/局域网离线启动授权"
            );
            accounts.set_health(
                app,
                &account.id,
                AccountHealthStatus::NetworkError,
                account.last_verified_at.or(Some(account.added_at)),
                Some(code),
            );
            return Ok(offline);
        }
    };
    if session.profile().uuid != expected_uuid {
        return Err(VerifyError::Relogin.into());
    }
    if cancel.is_cancelled() {
        return Err(AuthError::Cancelled.into());
    }
    if accounts.authority.generation() != selection.generation
        || accounts.store.get(&account.id).is_none()
    {
        return Err(VerifyError::Changed.into());
    }
    vault_save(&accounts.vault, &account.id, session.refresh_token()).await?;
    if let Err(error) = accounts.store.record_verified_at(&account.id) {
        tracing::warn!(%error, account_id = %account.id, "更新正版账号最近核验时间失败");
    }
    spawn_profile_asset_refresh(
        app.clone(),
        client,
        account.id.clone(),
        session.profile().clone(),
    );
    accounts.set_health_ready(app, &account.id);
    accounts
        .authority
        .authorize(selection.generation, session)
        .map_err(|error| AppError::from(launcher_core::launch::LaunchError::Authorization(error)))
}

/// UUID 仅用于查找世界里的本地统计。启动授权不读这个回退值。
pub(crate) fn current_uuid(state: &AppState) -> uuid::Uuid {
    state
        .accounts
        .store
        .current()
        .map(|account| account.uuid())
        .unwrap_or_else(uuid::Uuid::nil)
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AccountsState {
    pub selected: Option<String>,
    pub accounts: Vec<AccountView>,
    pub onboarding: bool,
    pub microsoft_available: bool,
    pub security: AuthSecurityInfo,
    pub health: HashMap<String, AccountHealthView>,
}

pub(crate) fn accounts_state(state: &AppState) -> AccountsState {
    let file = state.accounts.store.snapshot();
    let health = state
        .accounts
        .health
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    AccountsState {
        selected: file.current().map(|account| account.id.clone()),
        accounts: file.accounts.iter().map(|account| account.view()).collect(),
        onboarding: state.accounts.onboarding_required(file.onboarded),
        microsoft_available: microsoft::configured(),
        security: state.accounts.security_info(),
        health,
    }
}

#[tauri::command]
#[specta::specta]
pub fn accounts_list(state: State<'_, AppState>) -> AccountsState {
    accounts_state(&state)
}

#[tauri::command]
#[specta::specta]
pub fn accounts_skin(state: State<'_, AppState>, account_id: String) -> Option<String> {
    let account = state.accounts.store.get(&account_id)?;
    let skin = account.skin?;
    let bytes = skin::read(state.accounts.store.skins_dir(), &skin.hash)?;
    Some(skin::data_url(&bytes))
}

#[tauri::command]
#[specta::specta]
pub fn accounts_cape_texture(state: State<'_, AppState>, hash: String) -> Option<String> {
    if !state
        .accounts
        .store
        .active_asset_hashes()
        .contains(&hash.to_ascii_lowercase())
    {
        return None;
    }
    let bytes = skin::read(state.accounts.store.skins_dir(), &hash)?;
    Some(skin::data_url(&bytes))
}

#[tauri::command]
#[specta::specta]
pub fn accounts_select(state: State<'_, AppState>, account_id: String) -> Result<(), AppError> {
    let accounts = &state.accounts;
    let _changes = accounts.changes();
    accounts.authority.revoke();
    accounts.clear_warm_sessions();
    accounts.store.select(&account_id)?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn accounts_remove(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<AccountsState, AppError> {
    let accounts = &state.accounts;
    {
        let _changes = accounts.changes();
        accounts.authority.revoke();
        accounts.clear_warm_sessions();
        if let Some(pending) = accounts.pending().as_ref() {
            pending.cancel.cancel();
        }
        accounts.store.remove_metadata(&account_id)?;
    }
    vault_remove(&accounts.vault, &account_id).await?;
    accounts
        .health
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&account_id);
    let skins_dir = accounts.store.skins_dir().to_path_buf();
    let keep = accounts.store.active_asset_hashes();
    let _ = tokio::task::spawn_blocking(move || skin::gc_unused(&skins_dir, &keep)).await;
    Ok(accounts_state(&state))
}

#[tauri::command]
#[specta::specta]
pub fn accounts_finish_onboarding(state: State<'_, AppState>) -> Result<(), AppError> {
    state.accounts.finish_onboarding()
}

#[tauri::command]
#[specta::specta]
pub fn accounts_restart_onboarding(state: State<'_, AppState>) -> Result<(), AppError> {
    state.accounts.store.restart_onboarding()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reinstall_reopens_completed_onboarding_until_user_finishes() {
        let root = tempfile::tempdir().unwrap();
        let data_dir = root.path().join("data");
        let install_dir = root.path().join("install");
        std::fs::create_dir(&data_dir).unwrap();
        std::fs::create_dir(&install_dir).unwrap();
        let marker = install_dir.join(".lumi-onboarding-pending");
        let accounts_file = data_dir.join("accounts.json");
        std::fs::write(
            &accounts_file,
            r#"{"schemaVersion":1,"selected":null,"accounts":[],"onboarded":true}"#,
        )
        .unwrap();
        let before = std::fs::read(&accounts_file).unwrap();

        let open = |marker| {
            let mut accounts = Accounts::open(&data_dir, true, true, marker);
            accounts.force_onboarding = false;
            accounts
        };
        let accounts = open(Some(marker.clone()));
        assert!(!accounts.onboarding_required(accounts.store.snapshot().onboarded));

        std::fs::write(&marker, b"").unwrap();
        assert!(!open(None).onboarding_required(true));
        assert!(accounts.onboarding_required(accounts.store.snapshot().onboarded));
        assert_eq!(std::fs::read(&accounts_file).unwrap(), before);
        drop(accounts);

        let accounts = open(Some(marker.clone()));
        assert!(accounts.onboarding_required(accounts.store.snapshot().onboarded));
        accounts.finish_onboarding().unwrap();
        assert!(!marker.exists());
        assert!(!accounts.onboarding_required(accounts.store.snapshot().onboarded));
    }

    fn verified_account_fixture(last_verified_at: Option<f64>, added_at: f64) -> Account {
        let dir = tempfile::tempdir().unwrap();
        let verified_json = match last_verified_at {
            Some(ts) => format!(r#","lastVerifiedAt":{ts}"#),
            None => String::new(),
        };
        std::fs::write(
            dir.path().join("accounts.json"),
            format!(
                r#"{{"schemaVersion":3,"selected":"acc-1","onboarded":true,"accounts":[{{"id":"acc-1","kind":"microsoft","name":"Kokoa77","uuid":"54f2906a-88dd-444e-bcb3-c68132a30a57","addedAt":{added_at}{verified_json}}}]}}"#
            ),
        )
        .unwrap();
        AccountStore::open(dir.path(), true).current().unwrap()
    }

    #[test]
    fn offline_grace_allows_singleplayer_within_30_days_on_network_outage() {
        let authority = LaunchAuthority::default();
        let generation = authority.generation();
        let base = 1_700_000_000_000.0;
        let day = 86_400_000.0;
        let account = verified_account_fixture(Some(base), base - 60.0 * day);
        let token = Secret::new("valid-ms-refresh-token".to_owned());

        for outage in [AuthError::Unavailable, AuthError::Timeout] {
            let launched = try_authorize_offline_grace(
                &authority,
                generation,
                &account,
                Some(&token),
                true,
                outage,
                base + 29.0 * day,
            )
            .expect("30 天内断网单人启动应允许离线宽限");
            assert!(launched.is_offline_grace());
            assert_eq!(launched.name(), "Kokoa77");
            assert_eq!(launched.token(), "0");
        }
    }

    #[test]
    fn offline_grace_blocks_expired_missing_token_multiplayer_clock_rollback_and_all_denials() {
        let authority = LaunchAuthority::default();
        let generation = authority.generation();
        let base = 1_700_000_000_000.0;
        let day = 86_400_000.0;
        let account = verified_account_fixture(Some(base), base - 60.0 * day);
        let token = Secret::new("valid-ms-refresh-token".to_owned());

        // 1. 超过 30 天宽限期拒绝
        let expired = try_authorize_offline_grace(
            &authority,
            generation,
            &account,
            Some(&token),
            true,
            AuthError::Unavailable,
            base + 30.0 * day + 1.0,
        )
        .unwrap_err();
        assert_eq!(expired.code, "auth.verify_failed");

        // 2. 系统时钟回拨（now < last_verified_at）拒绝
        let rollback = try_authorize_offline_grace(
            &authority,
            generation,
            &account,
            Some(&token),
            true,
            AuthError::Unavailable,
            base - 5_000.0,
        )
        .unwrap_err();
        assert_eq!(rollback.code, "auth.verify_failed");

        // 3. 凭据库无 refresh_token 或空白无效 token 拒绝
        let no_token = try_authorize_offline_grace(
            &authority,
            generation,
            &account,
            None,
            true,
            AuthError::Unavailable,
            base + day,
        )
        .unwrap_err();
        assert_eq!(no_token.code, "auth.relogin");
        let empty_token = Secret::new("  ".to_owned());
        let bad_token = try_authorize_offline_grace(
            &authority,
            generation,
            &account,
            Some(&empty_token),
            true,
            AuthError::Unavailable,
            base + day,
        )
        .unwrap_err();
        assert_eq!(bad_token.code, "auth.relogin");

        // 4. 多人服务器 / Lumi Link（allow_offline_grace = false）拒绝
        let multiplayer = try_authorize_offline_grace(
            &authority,
            generation,
            &account,
            Some(&token),
            false,
            AuthError::Unavailable,
            base + day,
        )
        .unwrap_err();
        assert_eq!(multiplayer.code, "auth.verify_failed");

        // 5. 微软返回任何明确拒权/封禁/失效/畸形响应一律 100% 硬拦截
        for hard_denial in [
            AuthError::NoJavaLicense,
            AuthError::NoJavaProfile,
            AuthError::ReloginRequired,
            AuthError::XboxAccountBanned,
            AuthError::XboxProfileRequired,
            AuthError::XboxRegionBlocked,
            AuthError::XboxChildAccount,
            AuthError::AccountRestricted,
            AuthError::AppAccessDenied,
            AuthError::InvalidResponse,
            AuthError::RateLimited,
            AuthError::Denied,
            AuthError::Cancelled,
        ] {
            let err = try_authorize_offline_grace(
                &authority,
                generation,
                &account,
                Some(&token),
                true,
                hard_denial,
                base + day,
            )
            .unwrap_err();
            assert_eq!(
                err.code,
                AppError::from(hard_denial).code,
                "{hard_denial:?} 必须硬拦截，绝不能降级放行"
            );
        }

        // 6. 授权代次被撤销（切换/删除账号）拒绝
        authority.revoke();
        let revoked = try_authorize_offline_grace(
            &authority,
            generation,
            &account,
            Some(&token),
            true,
            AuthError::Unavailable,
            base + day,
        )
        .unwrap_err();
        assert_eq!(revoked.code, "auth.account_changed");
    }
}
