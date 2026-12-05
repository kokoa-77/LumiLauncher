//! 实例自己的设置、导出整合包、复制、删除。
//!
//! 界面只传实例 ID；导出的保存位置由后端弹系统的「另存为」窗口选，界面拿不到路径。
//! 复制、删除、导出前先看这个实例是不是正忙（游戏开着、正在往里装东西），忙就不动，说清楚为什么。

mod export;
mod upgrade;

pub use export::*;
pub use upgrade::*;

use launcher_core::instance::{self, CopyOptions, InstanceOverrides};
use launcher_core::java::JavaRequest;
use launcher_core::jobs::{JobState, ProgressUnit};
use serde::Serialize;
use tauri::{AppHandle, State};

use crate::error::AppError;
use crate::game::load_instance;
use crate::state::AppState;

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct InstanceSettingsView {
    pub name: String,
    pub overrides: InstanceOverrides,
    /// 这个游戏版本要的 Java 大版本（版本描述读不到时为空）
    pub required_java: Option<u32>,
    /// 跟着全局时现在会用哪个 Java（按全局的规则挑出来的 ID）；电脑上一个合适的都没有时为空（启动时会下载）
    pub auto_java_id: Option<String>,
}

async fn settings_view(
    state: &AppState,
    instance: launcher_core::instance::Instance,
) -> InstanceSettingsView {
    // 挂上的别家版本：版本描述在别家的 .minecraft 里
    let game = state.game();
    let base_required_java = match launcher_core::install::load_or_fetch_version(
        &instance.files(&game),
        &instance.version_id(),
        &state.http_client(),
    )
    .await
    {
        Ok(version) => Some(JavaRequest::of(&version).major),
        Err(error) => {
            tracing::warn!(instance = %instance.id, %error, "读不到版本描述，不知道要哪个 Java");
            None
        }
    };
    let game_version = instance.config.game_version.clone();
    let loader_kind = instance.config.loader.as_ref().map(|l| l.kind);
    let mod_required_java = match instance.game_dir(&game) {
        Ok(dir) => tauri::async_runtime::spawn_blocking(move || {
            launcher_core::launch::preflight::mods_required_java_for(
                &dir,
                Some(game_version.as_str()),
                loader_kind,
            )
        })
        .await
        .ok()
        .flatten(),
        Err(_) => None,
    };
    let required_java = match (base_required_java, mod_required_java) {
        (Some(v), Some(m)) => Some(v.max(m)),
        (Some(v), None) => Some(v),
        (None, Some(m)) => Some(m),
        (None, None) => None,
    };
    let auto_java_id = match required_java {
        Some(required) => {
            let locator = state.java_locator();
            match tauri::async_runtime::spawn_blocking(move || {
                let installs = locator.scan();
                locator.pick(&installs, required).map(|j| j.id())
            })
            .await
            {
                Ok(id) => id,
                Err(error) => {
                    tracing::warn!(%error, "扫描 Java 的任务异常结束");
                    None
                }
            }
        }
        None => None,
    };
    InstanceSettingsView {
        name: instance.config.name,
        overrides: instance.config.overrides,
        required_java,
        auto_java_id,
    }
}

/// 实例「设置」页签里的内容。
#[tauri::command]
#[specta::specta]
pub async fn instances_settings_get(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<InstanceSettingsView, AppError> {
    let instance = load_instance(&state, &instance_id)?;
    Ok(settings_view(&state, instance).await)
}

/// 保存实例的名字和单独设置（只改显示名，文件夹名不变）。改完下次启动生效。
#[tauri::command]
#[specta::specta]
pub async fn instances_settings_set(
    state: State<'_, AppState>,
    instance_id: String,
    name: String,
    overrides: InstanceOverrides,
) -> Result<InstanceSettingsView, AppError> {
    let updated = instance::update(&state.game(), &instance_id, |config| {
        config.name = name;
        config.overrides = overrides;
    })?
    .ok_or_else(not_found)?;
    tracing::info!(
        instance = %instance_id,
        overrides = ?updated.config.overrides,
        "实例设置已保存"
    );
    Ok(settings_view(&state, updated).await)
}

/// 读取实例级笔记（`instances/<ID>/Lumi/notes.md`）。
#[tauri::command]
#[specta::specta]
pub fn instances_notes_get(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<String, AppError> {
    let _instance = load_instance(&state, &instance_id)?;
    Ok(instance::read_notes(&state.game(), &instance_id)?)
}

/// 原子保存实例级笔记（纯空白时删除文件），返回规范化后的内容。
#[tauri::command]
#[specta::specta]
pub fn instances_notes_set(
    state: State<'_, AppState>,
    instance_id: String,
    content: String,
) -> Result<String, AppError> {
    let _instance = load_instance(&state, &instance_id)?;
    let saved = instance::write_notes(&state.game(), &instance_id, &content)?;
    tracing::info!(
        instance = %instance_id,
        bytes = saved.len(),
        "实例笔记已保存"
    );
    Ok(saved)
}

/// 把实例挪到一个分组（`None` 或空名字是不分组）。
#[tauri::command]
#[specta::specta]
pub fn instances_set_group(
    state: State<'_, AppState>,
    instance_id: String,
    group: Option<String>,
) -> Result<(), AppError> {
    let updated = instance::update(&state.game(), &instance_id, |config| config.group = group)?
        .ok_or_else(not_found)?;
    tracing::info!(instance = %instance_id, group = ?updated.config.group, "实例换了分组");
    Ok(())
}

/// 置顶或取消置顶。
#[tauri::command]
#[specta::specta]
pub fn instances_set_pinned(
    state: State<'_, AppState>,
    instance_id: String,
    pinned: bool,
) -> Result<(), AppError> {
    instance::update(&state.game(), &instance_id, |config| {
        config.pinned_at = match (pinned, config.pinned_at) {
            (true, Some(at)) => Some(at),
            (true, None) => Some(launcher_core::now_millis() as f64),
            (false, _) => None,
        };
    })?
    .ok_or_else(not_found)?;
    tracing::info!(instance = %instance_id, pinned, "实例置顶改了");
    Ok(())
}

/// 给分组改名（`to` 为空是解散这个分组，里面的实例变成没分组）。
#[tauri::command]
#[specta::specta]
pub fn instances_rename_group(state: State<'_, AppState>, from: String, to: Option<String>) -> u32 {
    let changed = instance::rename_group(&state.game(), &from, to.as_deref());
    tracing::info!(from = %from, to = ?to, changed, "分组改名");
    u32::try_from(changed).unwrap_or(u32::MAX)
}

fn not_found() -> AppError {
    AppError::new("instance.not_found", "找不到这个实例，可能已经被删除")
}

/// 这个实例现在能不能整个复制、删除、导出：游戏开着、或者正在往里装东西（安装、更新、拖进来的、地图）时不行。
pub(crate) fn ensure_idle(
    state: &AppState,
    id: &str,
    name: &str,
    action: &str,
) -> Result<(), AppError> {
    let running = crate::game::instance_running(state, id);
    if running {
        return Err(AppError::new(
            "instance.busy",
            format!("「{name}」正在运行，先退出游戏再{action}"),
        ));
    }
    let busy_keys = [
        format!("launch:{id}"),
        format!("instance-copy:{id}"),
        format!("instance-export:{id}"),
        format!("instance-upgrade:{id}"),
        format!("modpack-update:{id}"),
    ];
    let busy_prefixes = [
        format!("content:{id}:"),
        format!("map-install:{id}:"),
        format!("drop:{id}:"),
    ];
    let busy = state.jobs.list().into_iter().find(|job| {
        job.state == JobState::Running
            && (busy_keys.contains(&job.key)
                || busy_prefixes.iter().any(|p| job.key.starts_with(p)))
    });
    if busy.is_none()
        && crate::game::game_dir_of(state, id).is_ok_and(|dir| state.turns.is_busy(&dir))
    {
        return Err(AppError::new(
            "instance.busy",
            format!("「{name}」正在装东西，等它做完再{action}"),
        ));
    }
    if let Some(job) = busy {
        tracing::info!(instance = %id, job = %job.key, action, "实例正忙，先不动");
        return Err(AppError::new(
            "instance.busy",
            format!("「{name}」正在{}，等它做完再{action}", job_label(&job.key)),
        ));
    }
    Ok(())
}

fn job_label(key: &str) -> &'static str {
    if key.starts_with("launch:") {
        "准备启动"
    } else if key.starts_with("instance-copy:") {
        "复制"
    } else if key.starts_with("instance-export:") {
        "导出"
    } else if key.starts_with("instance-upgrade:") {
        "切换版本"
    } else if key.starts_with("modpack-update:") {
        "更新整合包"
    } else {
        "安装内容"
    }
}

// ---------- 复制、删除 ----------

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct CopyStarted {
    pub job_id: String,
    /// 复制出来的实例的 ID（复制完才有这个实例）
    pub instance_id: String,
}

/// 复制实例（后台任务，任务中心有进度）。
#[tauri::command]
#[specta::specta]
pub fn instances_copy(
    state: State<'_, AppState>,
    instance_id: String,
    name: String,
    include_worlds: bool,
) -> Result<CopyStarted, AppError> {
    let instance = load_instance(&state, &instance_id)?;
    ensure_idle(&state, &instance_id, &instance.config.name, "复制")?;
    // 挂上的别家版本复制出来是 Lumi 自己的实例，加载器要自己装
    if instance.is_linked()
        && let Some(loader) = &instance.config.loader
        && !loader.kind.installable_for(&instance.config.game_version)
    {
        return Err(AppError::new(
            "instance.copy_unsupported",
            format!(
                "暂时无法复制 Minecraft {} 的 {} 为 Lumi 实例",
                instance.config.game_version,
                loader.kind.label()
            ),
        ));
    }
    let name = name.trim().to_owned();
    if name.is_empty() {
        return Err(AppError::new("instance.name_empty", "请给实例起个名字"));
    }
    let game = state.game();
    let options = CopyOptions {
        id: instance::unique_id(&game, &name),
        name,
        include_worlds,
    };
    let job = state.jobs.start_with(
        format!("instance-copy:{instance_id}"),
        format!("复制实例 {}", options.name),
        ProgressUnit::Bytes,
        crate::downloads::meta(
            launcher_core::jobs::JobSource::Local,
            Some(&options.id),
            None,
            None,
        ),
    )?;
    let started = CopyStarted {
        job_id: job.id().to_owned(),
        instance_id: options.id.clone(),
    };
    tauri::async_runtime::spawn(async move {
        let finished = tauri::async_runtime::spawn_blocking(move || {
            let cancel = job.cancel_token();
            let copied = instance::copy(&game, &instance_id, &options, &cancel, |p| {
                job.set_progress_detail(
                    p.done_bytes as f64,
                    Some(p.total_bytes as f64),
                    format!("复制文件 {}/{}", p.done_files, p.total_files),
                );
            });
            match copied {
                Ok(_) => job.succeed(),
                Err(launcher_core::instance::CopyError::Cancelled) => job.cancelled(),
                Err(error) => job.fail(AppError::from(error).message),
            }
        })
        .await;
        if let Err(error) = finished {
            tracing::error!(%error, "复制实例的任务异常结束");
        }
    });
    Ok(started)
}

/// 把实例移到系统回收站（存档、模组、配置都在里面，回收站里还能找回来）。
#[tauri::command]
#[specta::specta]
pub async fn instances_delete(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<(), AppError> {
    let instance = load_instance(&state, &instance_id)?;
    ensure_idle(&state, &instance_id, &instance.config.name, "删除")?;
    let game = state.game();
    if let Some(link) = &instance.config.link {
        // 挂上的别家版本：只从 Lumi 里移除，别家的文件不动。先记下来，下次重新扫不加回来
        state.linked.hide(&link.root, &link.version)?;
        instance::unlink(&game, &instance_id)?;
        return Ok(());
    }
    let id = instance_id.clone();
    tauri::async_runtime::spawn_blocking(move || instance::move_to_trash(&game, &id))
        .await
        .map_err(|e| AppError::new("instance.trash_failed", "移到回收站失败").with_detail(e))??;
    Ok(())
}

// ---------- 实例默认封面与预设 ----------

fn clean_cover_preset(raw: Option<String>) -> Option<String> {
    let value = raw?.trim().to_owned();
    let valid = !value.is_empty()
        && value.len() <= 32
        && value.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b':' | b'-' | b'_')
        });
    valid.then_some(value)
}

/// 给实例挑选本地自定义封面（PNG / JPG），保存在 `instances/<id>/Lumi/covers/`（关联实例也不改动原启动器目录）。
#[tauri::command]
#[specta::specta]
pub async fn instances_cover_pick(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<bool, AppError> {
    let instance = load_instance(&state, &instance_id)?;
    let meta_dir = state.game().instance_dir(&instance.id)?;
    let Some(source) = crate::game::pick(&app, crate::game::Pick::Image).await? else {
        return Ok(false);
    };
    let now_ms = launcher_core::now_millis();
    tauri::async_runtime::spawn_blocking(move || {
        launcher_core::saves::cover::set_instance_custom(&meta_dir, &source, now_ms)
    })
    .await
    .map_err(|e| AppError::new("background.save_failed", "保存实例封面失败").with_detail(e))?
    .map_err(|e| AppError::new("background.invalid", e.to_string()))?;
    Ok(true)
}

/// 切换实例默认微光矢量封面预设（`<徽章>:<色板>`）；同时清除手动上传的实例封面图。
#[tauri::command]
#[specta::specta]
pub fn instances_cover_set_preset(
    state: State<'_, AppState>,
    instance_id: String,
    preset: Option<String>,
) -> Result<(), AppError> {
    let instance = load_instance(&state, &instance_id)?;
    let game = state.game();
    let meta_dir = game.instance_dir(&instance.id)?;
    let _ = launcher_core::saves::cover::clear_instance_custom(&meta_dir);
    let cleaned = clean_cover_preset(preset);
    instance::update(&game, &instance.id, |config| {
        config.cover_preset = cleaned;
    })?;
    Ok(())
}

/// 清除实例自定义封面与预设，恢复默认自动封面。
#[tauri::command]
#[specta::specta]
pub fn instances_cover_clear(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<(), AppError> {
    let instance = load_instance(&state, &instance_id)?;
    let game = state.game();
    let meta_dir = game.instance_dir(&instance.id)?;
    let _ = launcher_core::saves::cover::clear_instance_custom(&meta_dir);
    instance::update(&game, &instance.id, |config| {
        config.cover_preset = None;
    })?;
    Ok(())
}
