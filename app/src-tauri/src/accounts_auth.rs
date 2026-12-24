//! 账户浏览器授权登录、会话刷新与启动前预热命令。

use launcher_core::auth::accounts::{AccountError, VerifyError};
use launcher_core::auth::microsoft::{self, AuthError, AuthStage, LoginOptions, VerifiedSession};
use launcher_core::auth::skin;
use launcher_core::redact::Secret;
use tauri::{AppHandle, State};
#[cfg(not(target_os = "linux"))]
use tauri_plugin_opener::OpenerExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::accounts::{
    AccountHealthStatus, AccountHealthView, Accounts, AccountsState, BrowserLogin,
    PendingBrowserLogin, accounts_state, vault_load, vault_remove, vault_save,
};
use crate::accounts_skins::spawn_profile_asset_refresh;
use crate::error::AppError;
use crate::events::{AuthProgressUpdated, emit};
use crate::state::AppState;

impl Accounts {
    pub(crate) fn set_health_ready(&self, app: &AppHandle, account_id: &str) -> AccountHealthView {
        self.set_health(
            app,
            account_id,
            AccountHealthStatus::Ready,
            Some(launcher_core::now_millis() as f64),
            None,
        )
    }
}

#[tauri::command]
#[specta::specta]
pub async fn accounts_microsoft_login(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AccountsState, AppError> {
    let accounts = &state.accounts;
    if !microsoft::configured() {
        return Err(AuthError::Unconfigured.into());
    }

    let cancel = CancellationToken::new();
    {
        let mut pending = accounts.pending();
        if pending.is_some() {
            return Err(AppError::new(
                "auth.login_in_progress",
                "已有 Microsoft 登录正在进行",
            ));
        }
        *pending = Some(PendingBrowserLogin {
            cancel: cancel.clone(),
            url: None,
        });
    }
    let _browser_login = BrowserLogin(accounts);
    let login = microsoft::begin_with_options(&LoginOptions {
        lang: state.ui_language(),
    })
    .await?;
    {
        let mut pending = accounts.pending();
        if let Some(slot) = pending.as_mut() {
            slot.url = Some(Secret::new(login.url().as_str().to_owned()));
        }
    }
    emit(
        &app,
        AuthProgressUpdated {
            stage: AuthStage::WaitingBrowser,
            expires_in_secs: Some(login.expires_in_secs()),
        },
    );
    if let Err(err) = open_login_browser(&app, login.url().as_str()).await {
        tracing::warn!(
            reason = %err,
            "自动打开系统浏览器失败，保持等待授权状态供用户手动复制登录链接"
        );
    }

    let client = state.auth_http_client();
    let app_events = app.clone();
    let refocused = std::sync::atomic::AtomicBool::new(false);
    let session = login
        .finish_with_client(&client, &cancel, move |stage| {
            if !matches!(stage, AuthStage::WaitingBrowser)
                && !refocused.swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                crate::window::open_main(&app_events);
            }
            emit(
                &app_events,
                AuthProgressUpdated {
                    stage,
                    expires_in_secs: None,
                },
            );
        })
        .await?;

    let (skin, capes) = tokio::select! {
        _ = cancel.cancelled() => return Err(AuthError::Cancelled.into()),
        assets = skin::cache_profile_assets(&client, session.profile(), accounts.store.skins_dir()) => assets,
    };
    let _verification = tokio::select! {
        _ = cancel.cancelled() => return Err(AuthError::Cancelled.into()),
        lock = accounts.verification.lock() => lock,
    };
    if cancel.is_cancelled() {
        return Err(AuthError::Cancelled.into());
    }

    let existing_id = {
        let _changes = accounts.changes();
        accounts
            .store
            .snapshot()
            .accounts
            .into_iter()
            .find(|account| account.uuid == session.profile().uuid.hyphenated().to_string())
            .map(|account| account.id)
    };
    let is_new = existing_id.is_none();
    let target_id = existing_id.unwrap_or_else(|| Uuid::new_v4().simple().to_string());
    // 若账户为新登录则直接以 target_id 预存凭据并登记同 ID；出错时仅清理新账号的预存凭据。
    vault_save(&accounts.vault, &target_id, session.refresh_token()).await?;

    let save_res = {
        let _changes = accounts.changes();
        accounts.authority.revoke();
        accounts.clear_warm_sessions();
        accounts
            .store
            .upsert_session_metadata(&target_id, &session, skin, capes)
    };
    let saved_id = match save_res {
        Ok((id, _)) => {
            if id != target_id {
                vault_save(&accounts.vault, &id, session.refresh_token()).await?;
            }
            id
        }
        Err(error) => {
            if is_new && let Err(rm_err) = vault_remove(&accounts.vault, &target_id).await {
                tracing::warn!(%rm_err, "账号保存失败后回滚密钥库记录失败");
            }
            return Err(error.into());
        }
    };
    let generation = accounts.authority.generation();
    accounts.store_warm_session(&saved_id, generation, session);
    accounts.set_health(
        &app,
        &saved_id,
        AccountHealthStatus::Ready,
        Some(launcher_core::now_millis() as f64),
        None,
    );
    let skins_dir = accounts.store.skins_dir().to_path_buf();
    let keep = accounts.store.active_asset_hashes();
    if let Err(err) = tokio::task::spawn_blocking(move || skin::gc_unused(&skins_dir, &keep)).await
    {
        tracing::warn!(%err, "皮肤缓存垃圾回收任务执行失败");
    }
    Ok(accounts_state(&state))
}

async fn open_login_browser(app: &AppHandle, url: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        drop(app);
        let owned = url.to_owned();
        tokio::task::spawn_blocking(move || {
            launcher_core::platform::desktop::open_external_url(&owned)
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(not(target_os = "linux"))]
    {
        app.opener()
            .open_url(url, None::<&str>)
            .map_err(|e| e.to_string())
    }
}

#[tauri::command]
#[specta::specta]
pub async fn accounts_microsoft_reopen_browser(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    let url = {
        let pending = state.accounts.pending();
        let Some(slot) = pending.as_ref() else {
            return Err(AppError::new(
                "auth.not_pending",
                "当前没有正在等待浏览器授权的登录请求",
            ));
        };
        slot.url
            .as_ref()
            .map(|secret| secret.expose().clone())
            .ok_or_else(|| AppError::new("auth.not_pending", "登录链接尚未准备好，请稍候"))?
    };
    open_login_browser(&app, url.as_str()).await.map_err(|err| {
        tracing::warn!(reason = %err, "重新打开系统浏览器失败");
        AppError::new(
            "auth.open_browser",
            "无法自动打开系统浏览器，请点击「复制登录链接」后在浏览器中手动粘贴打开",
        )
    })
}

#[tauri::command]
#[specta::specta]
pub async fn accounts_microsoft_copy_url(state: State<'_, AppState>) -> Result<(), AppError> {
    let url = {
        let pending = state.accounts.pending();
        let Some(slot) = pending.as_ref() else {
            return Err(AppError::new(
                "auth.not_pending",
                "当前没有正在等待浏览器授权的登录请求",
            ));
        };
        slot.url
            .as_ref()
            .map(|secret| secret.expose().clone())
            .ok_or_else(|| AppError::new("auth.not_pending", "登录链接尚未准备好，请稍候"))?
    };
    if !url.is_ascii() {
        return Err(AppError::new("auth.copy_failed", "登录链接包含无效字符"));
    }
    tokio::task::spawn_blocking(move || {
        lumi_platform::clipboard::copy_text(&url)
            .map_err(|err| AppError::new("auth.copy_failed", err.to_string()))
    })
    .await
    .map_err(|_| AppError::new("auth.copy_failed", "复制登录链接失败"))?
}

#[tauri::command]
#[specta::specta]
pub fn accounts_microsoft_cancel(state: State<'_, AppState>) -> bool {
    let pending = state.accounts.pending();
    if let Some(slot) = pending.as_ref() {
        slot.cancel.cancel();
        true
    } else {
        false
    }
}

pub(crate) async fn ensure_verified_session(
    app: &AppHandle,
    state: &AppState,
    account_id: &str,
    cancel: &CancellationToken,
) -> Result<VerifiedSession, AppError> {
    let accounts = &state.accounts;
    let generation = accounts.authority.generation();
    if let Some(session) = accounts.peek_reusable_warm(account_id, generation) {
        return Ok(session);
    }
    let _verification = tokio::select! {
        _ = cancel.cancelled() => return Err(AuthError::Cancelled.into()),
        lock = accounts.verification.lock() => lock,
    };
    let generation = accounts.authority.generation();
    if let Some(session) = accounts.peek_reusable_warm(account_id, generation) {
        return Ok(session);
    }
    let account = accounts
        .store
        .get(account_id)
        .ok_or(AccountError::NotFound)?;
    let expected_uuid = Uuid::parse_str(&account.uuid).map_err(|_| VerifyError::Relogin)?;
    let Some(token) = vault_load(&accounts.vault, &account.id).await? else {
        accounts.set_health(
            app,
            &account.id,
            AccountHealthStatus::NeedsRelogin,
            None,
            Some("auth.relogin".to_owned()),
        );
        return Err(VerifyError::Relogin.into());
    };
    accounts.set_health(app, &account.id, AccountHealthStatus::Verifying, None, None);
    let client = state.auth_http_client();
    let session = match microsoft::refresh_with_client(&client, &token, cancel, |_| {}).await {
        Ok(session) => session,
        Err(err) => {
            let app_err = AppError::from(err);
            let status = if matches!(
                err,
                AuthError::ReloginRequired
                    | AuthError::Denied
                    | AuthError::NoJavaLicense
                    | AuthError::NoJavaProfile
                    | AuthError::XboxProfileRequired
                    | AuthError::XboxAccountBanned
                    | AuthError::XboxRegionBlocked
                    | AuthError::XboxChildAccount
                    | AuthError::AccountRestricted
            ) {
                AccountHealthStatus::NeedsRelogin
            } else {
                AccountHealthStatus::NetworkError
            };
            accounts.set_health(app, &account.id, status, None, Some(app_err.code.clone()));
            return Err(app_err);
        }
    };
    if session.profile().uuid != expected_uuid {
        accounts.set_health(
            app,
            &account.id,
            AccountHealthStatus::NeedsRelogin,
            None,
            Some("auth.relogin".to_owned()),
        );
        return Err(VerifyError::Relogin.into());
    }
    if cancel.is_cancelled() {
        return Err(AuthError::Cancelled.into());
    }
    if accounts.authority.generation() != generation || accounts.store.get(&account.id).is_none() {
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
    accounts.store_warm_session(&account.id, generation, session.clone());
    Ok(accounts.set_health_ready(app, &account.id)).map(|_| session)
}

#[tauri::command]
#[specta::specta]
pub async fn accounts_prewarm(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: Option<String>,
) -> Result<AccountHealthView, AppError> {
    if !microsoft::configured() {
        return Err(AuthError::Unconfigured.into());
    }
    let target = match account_id {
        Some(id) => id,
        None => {
            state
                .accounts
                .store
                .current()
                .ok_or(VerifyError::NoAccount)?
                .id
        }
    };
    let cancel = CancellationToken::new();
    drop(ensure_verified_session(&app, &state, &target, &cancel).await?);
    let health = state
        .accounts
        .health
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&target)
        .cloned()
        .unwrap_or_default();
    Ok(health)
}
