//! 联机组件（EasyTier）后台下载安装与手动下载认领导入命令。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use launcher_core::jobs::{JobSource, ProgressUnit};
use launcher_core::link::easytier::component::{
    ComponentError, TargetPlatform, component_dir, install_component, install_from_archive,
    package_spec_for,
};
use launcher_core::link::easytier::component_import::{
    COMPONENT_WATCH_POLL_INTERVAL, COMPONENT_WATCH_TIMEOUT, ComponentWatchState,
    find_component_archive_in_dir,
};
use launcher_core::link::room::{LinkComponentState, LinkSnapshot};
use serde::Deserialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use crate::error::AppError;
use crate::game::report;
use crate::state::AppState;

/// 手动导入联机组件压缩包的操作模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum LinkComponentImportMode {
    Watch,
    Pick,
    Cancel,
}

fn component_error_to_app_error(err: ComponentError) -> AppError {
    match err {
        ComponentError::UnsupportedPlatform { .. } => {
            AppError::new("link.componentUnsupported", err.to_string())
        }
        ComponentError::Corrupt(_)
        | ComponentError::UnsafeArchivePath(_)
        | ComponentError::UnexpectedArchiveEntry(_)
        | ComponentError::ArchiveFormat(_) => {
            AppError::new("link.componentCorrupt", err.to_string())
        }
        ComponentError::Missing(_) => AppError::new("link.componentMissing", err.to_string()),
        ComponentError::Cancelled => AppError::new("link.componentDownloadFailed", err.to_string()),
        ComponentError::Download(_) | ComponentError::Io { .. } => {
            AppError::new("link.componentDownloadFailed", err.to_string())
        }
    }
}

/// 一键下载并校验当前平台官方 EasyTier 组件包，通过任务中心推送字节进度。
#[tauri::command]
#[specta::specta]
pub async fn link_component_install(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, AppError> {
    TargetPlatform::current().map_err(component_error_to_app_error)?;

    let job = state.jobs.start_with(
        "link-component",
        "下载联机组件 EasyTier",
        ProgressUnit::Bytes,
        crate::downloads::meta(JobSource::Other, None, None, None),
    )?;

    state.link.cancel_import_watch();
    state.link.update_component(|info| {
        info.import_notice = None;
    });

    let job_id = job.id().to_owned();
    let client = state.http_client();
    let data_dir = state.link.data_dir().to_path_buf();
    let link = Arc::clone(&state.link);

    tauri::async_runtime::spawn(async move {
        let cancel = job.cancel_token();
        let app_state = app.state::<AppState>();
        match install_component(&client, &data_dir, &cancel, |progress| {
            report(&job, "下载联机组件", &progress);
        })
        .await
        {
            Ok(_) => {
                link.update_component(|info| {
                    info.state = LinkComponentState::Installed;
                    info.watching_import = false;
                    info.import_notice = None;
                });
                job.succeed();
            }
            Err(err) if matches!(err, ComponentError::Cancelled) || cancel.is_cancelled() => {
                let refreshed = link.refresh_component_state().await;
                tracing::debug!(?refreshed, "取消联机组件下载后已刷新组件状态");
                job.cancelled();
            }
            Err(err) => {
                let app_err = component_error_to_app_error(err);
                let refreshed = link.refresh_component_state().await;
                tracing::debug!(
                    ?refreshed,
                    code = app_err.code,
                    "联机组件下载失败后已刷新组件状态"
                );
                app_state.finish_failed_job(job, app_err.message);
            }
        }
    });

    Ok(job_id)
}

/// 手动认领用户从 GitHub 下载的官方 EasyTier 压缩包（监听下载目录、手动选包或取消监听）。
#[tauri::command]
#[specta::specta]
pub async fn link_component_import(
    app: AppHandle,
    state: State<'_, AppState>,
    mode: LinkComponentImportMode,
) -> Result<LinkSnapshot, AppError> {
    match mode {
        LinkComponentImportMode::Cancel => {
            state.link.cancel_import_watch();
            state.link.update_component(|info| {
                info.import_notice = None;
            });
            Ok(state.link.snapshot())
        }
        LinkComponentImportMode::Pick => {
            let platform = TargetPlatform::current().map_err(component_error_to_app_error)?;
            let spec = package_spec_for(platform);
            let start_dir = crate::downloads::claim_folder(&state);
            let dialog_app = app.clone();

            let picked = tauri::async_runtime::spawn_blocking(move || {
                let mut dialog = dialog_app
                    .dialog()
                    .file()
                    .set_title("选择 EasyTier 官方压缩包")
                    .add_filter("ZIP 压缩包", &["zip"]);
                if let Some(window) = dialog_app.get_webview_window(crate::window::MAIN_WINDOW) {
                    dialog = dialog.set_parent(&window);
                }
                if let Some(dir) = start_dir {
                    dialog = dialog.set_directory(dir);
                }
                dialog.blocking_pick_file()
            })
            .await
            .map_err(|err| AppError::new("dialog.failed", "打开选择窗口失败").with_detail(err))?;

            let Some(picked) = picked else {
                return Ok(state.link.snapshot());
            };
            let path: PathBuf = picked.into_path().map_err(|err| {
                AppError::new("dialog.failed", "读取所选文件路径失败").with_detail(err)
            })?;

            let dest_dir = component_dir(state.link.data_dir());
            install_from_archive(&path, &dest_dir, spec)
                .await
                .map_err(component_error_to_app_error)?;

            state.link.cancel_import_watch();
            state.link.update_component(|info| {
                info.state = LinkComponentState::Installed;
                info.watching_import = false;
                info.import_notice = None;
            });
            Ok(state.link.snapshot())
        }
        LinkComponentImportMode::Watch => {
            let platform = TargetPlatform::current().map_err(component_error_to_app_error)?;
            let spec = package_spec_for(platform);
            let watch_dir = crate::downloads::claim_folder(&state).ok_or_else(|| {
                AppError::new(
                    "link.componentImportDirMissing",
                    "未找到默认下载文件夹，请手动选择压缩包",
                )
            })?;

            let token = state.link.replace_import_watch_token();
            state.link.update_component(|info| {
                info.watching_import = true;
                info.import_notice = None;
            });

            let dest_dir = component_dir(state.link.data_dir());
            let link = Arc::clone(&state.link);

            tauri::async_runtime::spawn(async move {
                let deadline = Instant::now() + COMPONENT_WATCH_TIMEOUT;
                let watch_state = Arc::new(Mutex::new(ComponentWatchState::new()));
                loop {
                    if token.is_cancelled() {
                        break;
                    }
                    if let Some(found) = find_component_archive_in_dir(
                        watch_dir.clone(),
                        spec,
                        Arc::clone(&watch_state),
                    )
                    .await
                    {
                        if token.is_cancelled() {
                            break;
                        }
                        match install_from_archive(&found, &dest_dir, spec).await {
                            Ok(_) => {
                                link.update_component(|info| {
                                    info.state = LinkComponentState::Installed;
                                    info.watching_import = false;
                                    info.import_notice = None;
                                });
                            }
                            Err(err) => {
                                link.update_component(|info| {
                                    info.watching_import = false;
                                    info.import_notice = Some(err.to_string());
                                });
                            }
                        }
                        break;
                    }
                    if token.is_cancelled() {
                        break;
                    }
                    if Instant::now() >= deadline {
                        link.update_component(|info| {
                            info.watching_import = false;
                            info.import_notice = Some(
                                "在下载文件夹中等待超时，未发现匹配的官方压缩包，可手动选择文件导入。"
                                    .to_owned(),
                            );
                        });
                        break;
                    }
                    tokio::select! {
                        _ = token.cancelled() => break,
                        _ = tokio::time::sleep(COMPONENT_WATCH_POLL_INTERVAL) => {}
                    }
                }
            });

            Ok(state.link.snapshot())
        }
    }
}
