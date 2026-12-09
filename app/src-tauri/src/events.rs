//! 后端推给前端的事件。

use std::sync::Arc;
use std::time::Duration;

use launcher_core::auth::microsoft::AuthStage;
use launcher_core::content::claim::ClaimSnapshot;
use launcher_core::jobs::{JobRegistry, JobSnapshot};
use launcher_core::launch::LogLine;
use launcher_core::net::{DownloadEngine, TransferMetrics};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use tauri_specta::Event;
use tokio::sync::broadcast::error::RecvError;

use crate::accounts::AccountHealthStatus;
use crate::sessions::SessionSnapshot;

/// 某个任务的状态或进度变了（核心库已做节流）。
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
pub struct JobUpdated(pub JobSnapshot);

/// Microsoft 桌面登录当前所处阶段，供界面四阶段进度条实时更新。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct AuthProgressUpdated {
    pub stage: AuthStage,
    pub expires_in_secs: Option<u32>,
}

/// 账号在线会话预热/健康状态变化通知。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct AccountHealthUpdated {
    pub account_id: String,
    pub status: AccountHealthStatus,
    pub verified_at_ms: Option<f64>,
    pub error_code: Option<String>,
}

/// 游戏会话状态变了（启动中 → 加载中 → 主菜单 → 进入世界 → 退出 / 崩溃）。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
pub struct SessionUpdated(pub SessionSnapshot);

/// 一批新的游戏日志（攒 150 毫秒发一次，避免一行一个事件）。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct GameLogBatch {
    pub instance_id: String,
    pub lines: Vec<LogLine>,
}

/// 一次启动的记录写完了（游戏退出、崩溃或没启动起来），「日志」页签据此刷新列表。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct LaunchRecordSaved {
    pub instance_id: String,
    pub record_id: String,
}

/// 启动时官验失败。保留原请求供界面在用户决定后重试。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct LaunchAuthBlocked {
    pub instance_id: String,
    pub world: Option<String>,
    pub server_address: Option<String>,
    pub memory_mb: Option<u32>,
    #[serde(default)]
    pub link_play: bool,
    pub code: String,
    pub message: String,
}

/// 补件的进度变了（认领了一个文件、拖错了、结束了……）。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
pub struct ClaimUpdated(pub ClaimSnapshot);

/// 有文件被拖到窗口上方（`true`）或拖走、放下（`false`），界面据此高亮放置区。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
pub struct FileDragHover(pub bool);

/// 放下了文件、后台正在认（一包东西要先拆开，可能要几秒），界面显示「正在看看是什么」；
/// 认完发 [`FilesDropped`]。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
pub struct FilesReading(pub bool);

/// 拖进窗口的文件认好了（没有正在进行的补件时），界面弹出「装到哪」。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
pub struct FilesDropped {
    pub items: Vec<crate::drops::DropItem>,
    /// 一包东西里没拆的别的文件，每包一条
    pub rests: Vec<crate::drops::BundleRest>,
}

/// 10 Hz 独立实时传输指标事件（仅在有活跃传输或任务时推送，空闲时 0 Hz 零唤醒）。
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
pub struct TransferMetricsUpdated(pub TransferMetrics);

/// 全局设置变了（界面自己改的、一键修复、换目录、换备份目录……都发）。带版本号，界面丢掉比手里旧的。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
pub struct SettingsChanged(pub launcher_core::config::SettingsSnapshot);

/// 实例列表在后台变了（重新扫挂上的别家目录时加了、改了、移除了实例），界面重新拿一次。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
pub struct InstancesChanged;

/// 收到已过白名单校验的安全 `lumi://project/...` 深链预览请求（仅弹窗确认，绝不静默下载）。
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
pub struct DeepLinkReceived(pub launcher_core::deep_link::DeepLinkTarget);

/// 主窗口从最小化或系统托盘恢复显示时触发（驱动前端纯渐入展开）。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
pub struct WindowRestored;

/// 主窗口进入最小化状态时触发（同步前端静默置透明，避免任务栏直接最小化后下次还原首帧亮闪）。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
pub struct WindowMinimized;

/// Windows 任务栏或系统菜单请求最小化时触发，交由前端先播纯渐隐淡出再静默最小化。
#[derive(Debug, Clone, Serialize, specta::Type, tauri_specta::Event)]
pub struct WindowMinimizeRequested;

/// 联机房间状态快照发生变化（后端空闲 0 Hz 零唤醒，稳态心跳最高每秒推一次）。
#[derive(Debug, Clone, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
pub struct LinkUpdated(pub launcher_core::link::room::LinkSnapshot);

/// 发事件；失败只记日志（窗口关了等情况）。
pub fn emit<E: Event + Serialize + Clone>(handle: &AppHandle, event: E) {
    if let Err(error) = event.emit(handle) {
        tracing::warn!(%error, "推送事件失败");
    }
}

/// 把任务注册表的变化转发成前端事件。
pub fn forward_job_events(handle: AppHandle, jobs: &JobRegistry) {
    let mut rx = jobs.subscribe();
    tauri::async_runtime::spawn(async move {
        let mut recorded_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        loop {
            match rx.recv().await {
                Ok(snapshot) => {
                    if matches!(
                        snapshot.state,
                        launcher_core::jobs::JobState::Succeeded
                            | launcher_core::jobs::JobState::Failed
                    ) && recorded_ids.insert(snapshot.id.clone())
                    {
                        if recorded_ids.len() > 512 {
                            recorded_ids.clear();
                            recorded_ids.insert(snapshot.id.clone());
                        }
                        if let Some(state) = handle.try_state::<crate::state::AppState>() {
                            crate::telemetry::record_job_transfer(&state, &snapshot);
                        }
                    }
                    emit(&handle, JobUpdated(snapshot));
                }
                Err(RecvError::Lagged(skipped)) => {
                    tracing::warn!(skipped, "任务事件积压，跳过了部分中间进度");
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
}

/// 启动 10 Hz `TransferMetricsUpdated` 实时传输指标脉冲推送：
/// 空闲时完全阻塞等待任务事件（真正 0 Hz 零定时唤醒），活跃传输期间按 100ms 采样推送。
pub fn spawn_metrics_emitter(handle: AppHandle, engine: Arc<DownloadEngine>, jobs: JobRegistry) {
    let mut rx = jobs.subscribe();
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(100));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut was_active = false;
        loop {
            if !was_active && !engine.metrics().is_active() && !jobs.has_active_jobs() {
                match rx.recv().await {
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                }
            }
            interval.tick().await;
            let active = engine.metrics().is_active() || jobs.has_active_jobs();
            if active {
                let snap = engine.runtime_metrics();
                emit(&handle, TransferMetricsUpdated(snap));
                was_active = true;
            } else if was_active {
                let snap = engine.runtime_metrics();
                emit(&handle, TransferMetricsUpdated(snap));
                was_active = false;
            }
        }
    });
}
