//! 账号皮肤与披风更换命令（从 `accounts.rs` 拆分以保持单文件简洁）。

use launcher_core::auth::accounts::AccountError;
use launcher_core::auth::microsoft::{self, MinecraftProfile};
use launcher_core::auth::skin::{self, SkinModel};
use launcher_core::net::HttpClient as Client;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tokio_util::sync::CancellationToken;

use crate::accounts::{AccountsState, accounts_state, ensure_verified_session};
use crate::error::AppError;
use crate::state::AppState;

pub(crate) fn spawn_profile_asset_refresh(
    app: AppHandle,
    client: Client,
    account_id: String,
    profile: MinecraftProfile,
) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        if state.accounts.store.get(&account_id).is_none() {
            return;
        }
        let (skin, capes) =
            skin::cache_profile_assets(&client, &profile, state.accounts.store.skins_dir()).await;
        if state.accounts.store.get(&account_id).is_none() {
            return;
        }
        if state
            .accounts
            .store
            .update_profile_assets(
                &account_id,
                &profile.name,
                skin,
                profile.skin_url.is_none(),
                capes,
            )
            .is_ok()
        {
            let skins_dir = state.accounts.store.skins_dir().to_path_buf();
            let keep = state.accounts.store.active_asset_hashes();
            let _ = tokio::task::spawn_blocking(move || skin::gc_unused(&skins_dir, &keep)).await;
        }
    });
}

async fn apply_profile_update(
    state: &AppState,
    client: &Client,
    account_id: &str,
    profile: &MinecraftProfile,
) -> Result<AccountsState, AppError> {
    let (skin, capes) =
        skin::cache_profile_assets(client, profile, state.accounts.store.skins_dir()).await;
    state.accounts.store.update_profile_assets(
        account_id,
        &profile.name,
        skin,
        profile.skin_url.is_none(),
        capes,
    )?;
    let skins_dir = state.accounts.store.skins_dir().to_path_buf();
    let keep = state.accounts.store.active_asset_hashes();
    let _ = tokio::task::spawn_blocking(move || skin::gc_unused(&skins_dir, &keep)).await;
    Ok(accounts_state(state))
}

#[tauri::command]
#[specta::specta]
pub async fn accounts_skin_refresh(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> Result<AccountsState, AppError> {
    state.accounts.check_mutation_cooldown()?;
    let cancel = CancellationToken::new();
    let session = ensure_verified_session(&app, &state, &account_id, &cancel).await?;
    let client = state.auth_http_client();
    let profile = microsoft::fetch_profile(&client, session.game_token(), &cancel).await?;
    apply_profile_update(&state, &client, &account_id, &profile).await
}

#[tauri::command]
#[specta::specta]
pub async fn accounts_skin_upload(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
    model: Option<SkinModel>,
) -> Result<Option<AccountsState>, AppError> {
    let dialog_app = app.clone();
    let picked = tokio::task::spawn_blocking(move || {
        dialog_app
            .dialog()
            .file()
            .set_title("选择 Minecraft 皮肤图片（PNG）")
            .add_filter("PNG 图片", &["png"])
            .blocking_pick_file()
    })
    .await
    .map_err(|_| AppError::new("app.internal", "无法打开文件选择器"))?;
    let Some(file) = picked else {
        return Ok(None);
    };
    let path = file
        .into_path()
        .map_err(|_| AppError::new("skin.invalid", "只支持本机 PNG 皮肤文件"))?;
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| AppError::new("skin.invalid", "无法读取选中的皮肤文件"))?;
    let detected =
        skin::check(&bytes).map_err(|err| AppError::new("skin.invalid", err.to_string()))?;
    let chosen_model = model.unwrap_or(detected);

    state.accounts.check_mutation_cooldown()?;
    let cancel = CancellationToken::new();
    let session = ensure_verified_session(&app, &state, &account_id, &cancel).await?;
    let client = state.auth_http_client();
    let profile = microsoft::upload_skin(
        &client,
        session.game_token(),
        &bytes,
        chosen_model == SkinModel::Slim,
        &cancel,
    )
    .await?;
    Ok(Some(
        apply_profile_update(&state, &client, &account_id, &profile).await?,
    ))
}

#[tauri::command]
#[specta::specta]
pub async fn accounts_skin_reset(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> Result<AccountsState, AppError> {
    state.accounts.check_mutation_cooldown()?;
    let cancel = CancellationToken::new();
    let session = ensure_verified_session(&app, &state, &account_id, &cancel).await?;
    let client = state.auth_http_client();
    let profile = microsoft::reset_skin(&client, session.game_token(), &cancel).await?;
    apply_profile_update(&state, &client, &account_id, &profile).await
}

#[tauri::command]
#[specta::specta]
pub async fn accounts_cape_set(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
    cape_id: Option<String>,
) -> Result<AccountsState, AppError> {
    if let Some(ref target_id) = cape_id {
        let account = state
            .accounts
            .store
            .get(&account_id)
            .ok_or(AccountError::NotFound)?;
        if !account.capes.iter().any(|cape| &cape.id == target_id) {
            return Err(AppError::new("skin.invalid", "该账号未持有此披风"));
        }
    }
    state.accounts.check_mutation_cooldown()?;
    let cancel = CancellationToken::new();
    let session = ensure_verified_session(&app, &state, &account_id, &cancel).await?;
    let client = state.auth_http_client();
    let profile =
        microsoft::set_active_cape(&client, session.game_token(), cape_id.as_deref(), &cancel)
            .await?;
    apply_profile_update(&state, &client, &account_id, &profile).await
}
