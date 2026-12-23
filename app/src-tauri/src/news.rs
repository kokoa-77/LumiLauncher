//! Mojang 官方新闻、Java 版更新公告与 Lumi 远程公告（IPC 薄包装，逻辑在 `launcher_core::meta`）。

use launcher_core::meta::{AnnouncementEntry, NewsEntry};
use tauri::State;

use crate::error::AppError;
use crate::state::AppState;

/// 获取 Mojang 官方启动器资讯与 Java 版更新公告（带 6 小时内存/磁盘缓存）。
#[tauri::command]
#[specta::specta]
pub async fn news_feed(state: State<'_, AppState>) -> Result<Vec<NewsEntry>, AppError> {
    let client = state.http_client();
    Ok(launcher_core::meta::fetch_news_feed(&client, &state.data_dir).await)
}

/// 获取 Lumi 远程公告（ETag + 30 分钟缓存，离线/异常静默返回缓存或空数组）。
#[tauri::command]
#[specta::specta]
pub async fn app_announcements(
    state: State<'_, AppState>,
) -> Result<Vec<AnnouncementEntry>, AppError> {
    let client = state.http_client();
    Ok(launcher_core::meta::fetch_announcements(&client, &state.data_dir).await)
}
