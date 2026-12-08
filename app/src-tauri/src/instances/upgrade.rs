//! 实例版本切换 / 升级向导（兼容性预检、取消预检、执行升级）。

use std::path::PathBuf;

use launcher_core::install::LoaderContext;
use launcher_core::instance::{self, LoaderRef};
use launcher_core::jobs::{JobSource, ProgressUnit};
use launcher_core::upgrade::{self, UpgradeMode, UpgradeOptions, UpgradePreview, UpgradeProgress};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use super::begin_op;
use crate::error::AppError;
use crate::game::{load_instance, phase_label, pick_java_for, report, report_loader};
use crate::state::AppState;

// ---------- 版本切换 / 升级向导 ----------

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeChoice {
    /// 一次性令牌，确认执行升级时传回
    pub token: String,
    pub preview: UpgradePreview,
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct UpgradeStarted {
    pub job_id: String,
    /// 目标实例 ID（原地模式为原 ID，克隆模式为预分配的新 ID）
    pub instance_id: String,
}

/// 预检实例切换到目标游戏版本/加载器后的模组兼容性（支持传 `request_id` 中途取消）。
#[tauri::command]
#[specta::specta]
pub async fn instances_upgrade_preview(
    state: State<'_, AppState>,
    instance_id: String,
    game_version: String,
    loader: Option<LoaderRef>,
    request_id: Option<String>,
) -> Result<UpgradeChoice, AppError> {
    let instance = load_instance(&state, &instance_id)?;
    let cancel = tokio_util::sync::CancellationToken::new();
    let cancel_key = request_id.filter(|id| !id.trim().is_empty());
    if let Some(key) = &cancel_key {
        let mut map = state
            .upgrade_preview_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if map.len() >= 16 {
            map.clear();
        }
        map.insert(key.clone(), cancel.clone());
    }

    let plan_result = upgrade::preview(
        &state.game(),
        &instance,
        &state.http_client(),
        &state.curseforge,
        game_version,
        loader,
        &cancel,
    )
    .await;

    if let Some(key) = &cancel_key {
        state
            .upgrade_preview_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
    }

    let plan = plan_result?;
    let token = uuid::Uuid::new_v4().simple().to_string();
    let preview = plan.preview.clone();
    let mut cache = state
        .pending_upgrades
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 16 {
        cache.clear();
    }
    cache.insert(token.clone(), plan);
    Ok(UpgradeChoice { token, preview })
}

/// 取消正在进行中的版本兼容性预检请求。
#[tauri::command]
#[specta::specta]
pub fn instances_upgrade_cancel_preview(state: State<'_, AppState>, request_id: String) {
    if let Some(cancel) = state
        .upgrade_preview_cancels
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&request_id)
    {
        cancel.cancel();
    }
}

/// 取消升级向导时释放已缓存的预检计划。
#[tauri::command]
#[specta::specta]
pub fn instances_upgrade_discard(state: State<'_, AppState>, token: String) {
    state
        .pending_upgrades
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&token);
}

/// 复用版本切换/克隆后台任务入口（供常规升级向导与实验室穿越沙盒共用）。
pub(crate) fn start_upgrade_plan(
    app: &AppHandle,
    state: &AppState,
    plan: &launcher_core::upgrade::UpgradePlan,
    options: &UpgradeOptions,
) -> Result<UpgradeStarted, AppError> {
    let instance_id = plan.preview.instance_id.clone();
    let instance = load_instance(state, &instance_id)?;
    let turn = begin_op(state, &instance_id, &instance.config.name, "切换版本", None)?;
    let game = state.game();

    let target_label = match &plan.preview.target_loader {
        Some(loader) => format!(
            "{} · {} {}",
            plan.preview.target_game_version,
            loader.kind.label(),
            loader.version
        ),
        None => plan.preview.target_game_version.clone(),
    };
    let (title, expected_instance_id) = match options.mode {
        UpgradeMode::InPlace => (
            format!("切换版本 {} → {target_label}", instance.config.name),
            instance_id.clone(),
        ),
        UpgradeMode::Clone => {
            let clone_name =
                upgrade::clone_target_name(&plan.preview, options.clone_name.as_deref());
            let predicted_id = instance::unique_id(&game, &clone_name);
            (
                format!("克隆并升级 {clone_name} → {target_label}"),
                predicted_id,
            )
        }
    };

    let job = state.jobs.start_with(
        format!("instance-upgrade:{instance_id}"),
        title,
        ProgressUnit::Bytes,
        crate::downloads::meta(JobSource::Game, Some(&expected_instance_id), None, None),
    )?;

    let job_id = job.id().to_owned();
    let started = UpgradeStarted {
        job_id,
        instance_id: expected_instance_id,
    };

    let app_handle = app.clone();
    let plan_owned = plan.clone();
    let options_owned = options.clone();

    tauri::async_runtime::spawn(async move {
        let _turn = turn;
        let state = app_handle.state::<AppState>();
        let cancel = job.cancel_token();
        let result: Result<upgrade::UpgradeOutcome, AppError> = async {
            let dl = crate::game::downloader_for_job(
                &state,
                launcher_core::net::DownloadPriority::Batch,
                &job,
            );
            let java = if plan_owned
                .preview
                .target_loader
                .as_ref()
                .is_some_and(|l| l.kind.uses_processor())
            {
                pick_java_for(&state, &job, &dl, &plan_owned.preview.target_game_version).await?
            } else {
                PathBuf::new()
            };
            let work_dir = game.root().join(".mcl-tmp").join("upgrade");
            let ctx = LoaderContext {
                game: &game,
                client: &state.http_client(),
                downloader: &dl,
                java: &java,
                work_dir: &work_dir,
                cancel: &cancel,
            };
            let dl_cfg = state.settings.get().download;
            let naming = launcher_core::content::FileNamingOptions {
                append_chinese_name_on_download: dl_cfg.append_chinese_name_on_download,
                preserve_local_affixes_on_update: dl_cfg.preserve_local_affixes_on_update,
            };
            let outcome = upgrade::execute_with_naming(
                &ctx,
                &state.curseforge,
                &plan_owned,
                &options_owned,
                naming,
                |p| match &p {
                    UpgradeProgress::Cloning(d) => {
                        job.set_step("克隆实例");
                        job.set_progress_detail(
                            d.done_bytes as f64,
                            Some(d.total_bytes as f64),
                            format!("复制文件 {}/{}", d.done_files, d.total_files),
                        );
                    }
                    UpgradeProgress::Loader(l) => report_loader(&job, l),
                    UpgradeProgress::Game(phase, d) => report(&job, phase_label(*phase), d),
                    UpgradeProgress::UpdatingMods(d) => report(&job, "升级适配模组", d),
                    UpgradeProgress::ResolvingDependencies => {
                        job.set_step("检查新增前置");
                        job.set_message("正在检查新版模组需要的前置依赖");
                    }
                    UpgradeProgress::InstallingDependencies(d) => {
                        report(&job, "补装前置依赖", d);
                    }
                    UpgradeProgress::DisablingMods => {
                        job.set_step("停用不兼容模组");
                        job.set_message("正在停用不兼容模组");
                    }
                    UpgradeProgress::Finalizing => {
                        job.set_step("保存实例配置");
                        job.set_message("正在更新版本设置");
                    }
                },
                |claim_title, manual_files| {
                    let guard =
                        crate::claims::start(&app_handle, &state, &job, claim_title, manual_files)?;
                    let session = guard.session_arc();
                    Some(upgrade::ActiveClaim::new(session, guard))
                },
            )
            .await
            .map_err(|e| state.capture_app_error(&job, "升级实例", e))?;
            Ok(outcome)
        }
        .await;

        match result {
            Ok(outcome) => {
                let mut parts = Vec::new();
                if outcome.upgraded_mods > 0 {
                    parts.push(format!("升级 {} 个模组", outcome.upgraded_mods));
                }
                if outcome.installed_deps > 0 {
                    parts.push(format!("补装 {} 个前置", outcome.installed_deps));
                }
                if outcome.disabled_mods > 0 {
                    parts.push(format!("停用 {} 个不兼容模组", outcome.disabled_mods));
                }
                if outcome.skipped_manual > 0 {
                    parts.push(format!("{} 个需手动补件", outcome.skipped_manual));
                }
                if !parts.is_empty() {
                    job.set_message(parts.join(" · "));
                }
                job.set_instance(outcome.instance_id);
                job.succeed();
            }
            Err(error) if job.is_cancelled() => {
                tracing::info!(error = %error.message, "切换版本已取消");
                job.cancelled();
            }
            Err(error) => state.finish_failed_job(job, error.message),
        }
    });

    Ok(started)
}

/// 启动实例版本切换 / 升级后台任务（支持原地事务升级与克隆后升级双模式）。
#[tauri::command]
#[specta::specta]
pub fn instances_upgrade_start(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
    options: UpgradeOptions,
) -> Result<UpgradeStarted, AppError> {
    let plan = state
        .pending_upgrades
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&token)
        .ok_or_else(|| AppError::new("upgrade.expired", "预检结果已过期，请重新检查版本兼容性"))?;

    match start_upgrade_plan(&app, &state, &plan, &options) {
        Ok(started) => Ok(started),
        Err(err) => {
            state
                .pending_upgrades
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(token, plan);
            Err(err)
        }
    }
}
