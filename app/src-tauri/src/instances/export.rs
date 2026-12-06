//! 实例导出为整合包（预览、后台外链匹配、导出任务与资源管理器定位）。

use std::path::PathBuf;

use launcher_core::instance;
use launcher_core::jobs::ProgressUnit;
use launcher_core::modpack::export::{
    self, ExportFormat, ExportMatchReport, ExportOptions, ExportPreview,
};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use super::begin_op;
use crate::error::AppError;
use crate::game::load_instance;
use crate::state::AppState;

// ---------- 导出整合包 ----------

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ExportChoice {
    /// 导出会话令牌（用于后台外链匹配、最终导出和关窗释放缓存）
    pub token: String,
    pub preview: ExportPreview,
}

/// 导出弹窗打开时：纯本地快速扫描实例文件并缓存计划，立即返回预览，不阻塞界面。
#[tauri::command]
#[specta::specta]
pub async fn instances_export_preview(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<ExportChoice, AppError> {
    let instance = load_instance(&state, &instance_id)?;
    let plan = export::scan_plan(&state.game(), &instance).await?;
    let preview = plan.preview(state.curseforge.usable());
    let token = uuid::Uuid::new_v4().simple().to_string();
    let mut cache = state
        .pending_exports
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 8 {
        cache.clear();
    }
    cache.insert(
        token.clone(),
        crate::state::PendingExport {
            instance_id,
            plan,
            matched: false,
        },
    );
    Ok(ExportChoice { token, preview })
}

/// 导出弹窗打开后在后台调用：异步并行匹配 Modrinth（SHA-1）与 CurseForge（MurmurHash2）外链。
#[tauri::command]
#[specta::specta]
pub async fn instances_export_match(
    state: State<'_, AppState>,
    token: String,
) -> Result<ExportMatchReport, AppError> {
    let mut plan = {
        let cache = state
            .pending_exports
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(entry) = cache.get(&token) else {
            return Err(AppError::new(
                "export.expired",
                "导出预览已过期，请重新打开导出弹窗",
            ));
        };
        entry.plan.clone()
    };
    let report = export::match_platforms(&state.http_client(), &state.curseforge, &mut plan).await;
    let mut cache = state
        .pending_exports
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(entry) = cache.get_mut(&token) {
        entry.plan = plan;
        entry.matched = true;
    }
    Ok(report)
}

/// 关闭导出弹窗时释放缓存的扫描计划。
#[tauri::command]
#[specta::specta]
pub fn instances_export_discard(state: State<'_, AppState>, token: String) {
    state
        .pending_exports
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&token);
}

/// 文件名里不能有的字符换成下划线（和实例文件夹名的规则一样）
fn file_stem(name: &str) -> String {
    instance::sanitize_id(name)
}

/// 后端弹「另存为」窗口（默认放在「下载」文件夹，按选定格式匹配扩展名）。用户关掉窗口时返回空。
async fn save_dialog(
    app: &AppHandle,
    file_name: String,
    format: ExportFormat,
) -> Result<Option<PathBuf>, AppError> {
    use tauri_plugin_dialog::DialogExt;
    let app = app.clone();
    let downloads = app.state::<AppState>().downloads_dir.clone();
    let ext = format.extension();
    let label = format.filter_label();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app
            .dialog()
            .file()
            .set_title("导出整合包")
            .add_filter(label, &[ext])
            .set_file_name(file_name);
        if let Some(dir) = downloads {
            dialog = dialog.set_directory(dir);
        }
        if let Some(window) = app.get_webview_window(crate::window::MAIN_WINDOW) {
            dialog = dialog.set_parent(&window);
        }
        dialog.blocking_save_file()
    })
    .await
    .map_err(|e| AppError::new("dialog.failed", "打开保存窗口失败").with_detail(e))?;
    let Some(path) = picked
        .map(|p| p.into_path())
        .transpose()
        .map_err(|e| AppError::new("dialog.failed", "选中的位置无法使用").with_detail(e))?
    else {
        return Ok(None);
    };
    // 用户把扩展名删了也补回来（别的启动器按扩展名认）
    let has_ext = path
        .extension()
        .is_some_and(|actual| actual.eq_ignore_ascii_case(ext));
    Ok(Some(if has_ext {
        path
    } else {
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".");
        name.push(ext);
        path.with_file_name(name)
    }))
}

/// 导出整合包：先弹「另存为」，选好后在后台按指定格式导出（任务中心有进度），返回任务 ID；用户关掉保存窗口时返回空。
#[tauri::command]
#[specta::specta]
pub async fn instances_export(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    token: Option<String>,
    options: ExportOptions,
) -> Result<Option<String>, AppError> {
    let instance = load_instance(&state, &instance_id)?;
    // 先看一眼，免得白弹窗；凭证不占着，弹窗可能开很久
    drop(begin_op(
        &state,
        &instance_id,
        &instance.config.name,
        "导出",
        None,
    )?);
    let version = options.version.trim();
    let default_name = format!(
        "{}-{}.{}",
        file_stem(if options.name.trim().is_empty() {
            &instance.config.name
        } else {
            &options.name
        }),
        file_stem(if version.is_empty() { "1.0.0" } else { version }),
        options.format.extension()
    );
    let Some(dest) = save_dialog(&app, default_name, options.format).await? else {
        return Ok(None);
    };
    // 弹窗开着的时候可能开始了别的事：这次拿到凭证，一直握到导出做完，期间往里装东西的任务只能排队
    let op = begin_op(&state, &instance_id, &instance.config.name, "导出", None)?;

    // 取出缓存计划（若匹配仍在后台或缓存失效，在后台任务中按需补全）
    let cached = token.and_then(|key| {
        let mut map = state
            .pending_exports
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let matches_instance = map.get(&key).is_some_and(|e| e.instance_id == instance_id);
        if matches_instance {
            map.remove(&key)
        } else {
            None
        }
    });

    let file_name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let job = state.jobs.start_with(
        format!("instance-export:{instance_id}"),
        format!("导出整合包 {file_name}"),
        ProgressUnit::Bytes,
        crate::downloads::meta(
            launcher_core::jobs::JobSource::Local,
            Some(&instance_id),
            None,
            None,
        ),
    )?;
    let job_id = job.id().to_owned();
    let needs_platform_match = matches!(
        options.format,
        ExportFormat::Modrinth | ExportFormat::CurseForge
    );
    tauri::async_runtime::spawn(async move {
        let _op = op;
        let state = app.state::<AppState>();
        let (mut plan, matched) = match cached {
            Some(entry) => (entry.plan, entry.matched),
            None => {
                job.set_message("扫描实例文件");
                match export::scan_plan(&state.game(), &instance).await {
                    Ok(plan) => (plan, false),
                    Err(error) => {
                        job.fail(AppError::from(error).message);
                        return;
                    }
                }
            }
        };
        if needs_platform_match && !matched {
            job.set_message("正在匹配 Modrinth / CurseForge 外链");
            let _ =
                export::match_platforms(&state.http_client(), &state.curseforge, &mut plan).await;
        }
        // 打包很慢：任务句柄交给后台线程，在那边报进度、结束任务
        let handle = app.clone();
        let finished = tauri::async_runtime::spawn_blocking(move || {
            let cancel = job.cancel_token();
            let written = plan.write(&options, &dest, &cancel, |p| {
                job.set_progress_detail(
                    p.done_bytes as f64,
                    Some(p.total_bytes as f64),
                    "打包".to_owned(),
                );
            });
            match written {
                Ok(summary) => {
                    handle
                        .state::<AppState>()
                        .exports
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(job.id().to_owned(), summary.path);
                    let note = if summary.linked > 0 {
                        format!(
                            "已导出（外链 {} 项，内嵌 {} 项）",
                            summary.linked, summary.bundled
                        )
                    } else {
                        format!("已导出（共 {} 个文件）", summary.bundled)
                    };
                    job.set_message(note);
                    job.succeed();
                }
                Err(launcher_core::modpack::ModpackError::Cancelled) => job.cancelled(),
                Err(error) => job.fail(AppError::from(error).message),
            }
        })
        .await;
        if let Err(error) = finished {
            tracing::error!(%error, "导出整合包的任务异常结束");
        }
    });
    Ok(Some(job_id))
}

/// 导出完：在资源管理器里选中导出的文件。
#[tauri::command]
#[specta::specta]
pub fn instances_reveal_export(
    app: AppHandle,
    state: State<'_, AppState>,
    job_id: String,
) -> Result<(), AppError> {
    use tauri_plugin_opener::OpenerExt;
    let path = state
        .exports
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&job_id)
        .cloned()
        .ok_or_else(|| AppError::new("export.not_found", "找不到导出的文件了"))?;
    app.opener()
        .reveal_item_in_dir(&path)
        .map_err(|e| AppError::new("export.reveal_failed", "打不开所在的文件夹").with_detail(e))
}
