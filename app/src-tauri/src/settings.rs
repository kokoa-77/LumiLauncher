//! 改全局设置的唯一入口。
//!
//! 后端所有改设置的地方（界面交来的补丁、一键修复、换目录、换备份目录、补件文件夹、导入偏好）都走 [`update`]：
//! 在设置的那把锁里「读最新 → 改 → 存」，存完统一应用副作用（代理、下载参数、显卡），
//! 再发 [`SettingsChanged`] 告诉界面（带版本号，界面丢掉比手里旧的）。
//! 启动期（界面还没起来）直接用 `SettingsStore::update`，不发事件。

use launcher_core::config::{Settings, SettingsError, SettingsSnapshot, SettingsUpdate};
use tauri::{AppHandle, State};

use crate::error::AppError;
use crate::events::{SettingsChanged, TransferMetricsUpdated, emit};
use crate::state::AppState;

/// 代理设置无效时的默认提示
const INVALID_PROXY: &str = "自定义代理地址无效，请检查主机名与端口";

/// 在最新的设置上改，存完应用副作用、发事件。`change` 返回错误时什么都不改。
pub(crate) fn update<T>(
    app: &AppHandle,
    state: &AppState,
    change: impl FnOnce(&mut Settings) -> Result<T, AppError>,
) -> Result<SettingsUpdate<T>, AppError> {
    update_with(app, state, INVALID_PROXY, change)
}

/// 同 [`update`]，代理设置无效时用 `invalid_proxy` 当提示
pub(crate) fn update_with<T>(
    app: &AppHandle,
    state: &AppState,
    invalid_proxy: &str,
    change: impl FnOnce(&mut Settings) -> Result<T, AppError>,
) -> Result<SettingsUpdate<T>, AppError> {
    let done = state.settings.update(|next| {
        let proxy_before = next.download.proxy.clone();
        let output = change(next)?;
        // 代理变了先重建连接，建不起来就不存（和以前一样：先试，再存）
        let proxy = next.download.proxy.clone().normalized();
        if proxy != proxy_before {
            state.apply_proxy(&proxy).map_err(|e| {
                AppError::new("network.invalid_proxy", invalid_proxy).with_detail(e)
            })?;
        }
        Ok::<_, AppError>(output)
    })?;
    if done.changed {
        apply_effects(app, state, &done.previous, &done.current.settings);
        emit(app, SettingsChanged(done.current.clone()));
    }
    Ok(done)
}

/// 存完以后的副作用
fn apply_effects(app: &AppHandle, state: &AppState, previous: &Settings, current: &Settings) {
    if previous.telemetry_enabled != current.telemetry_enabled {
        state.telemetry.set_enabled(current.telemetry_enabled);
    }
    if previous.download != current.download {
        state.apply_download_settings(&current.download);
        emit(app, TransferMetricsUpdated(state.engine.runtime_metrics()));
    }
    // 关掉「高性能显卡」：撤回我们写过的 Windows 显卡设置
    if previous.game.high_performance_gpu && !current.game.high_performance_gpu {
        crate::system::undo_gpu(state);
    }
}

/// 界面交来的补丁（JSON 文本，只含改了的那几项）
fn parse_patch(patch: &str) -> Result<serde_json::Value, AppError> {
    serde_json::from_str(patch)
        .map_err(|e| AppError::from(SettingsError::InvalidPatch(e.to_string())))
}

/// 读设置和它的版本号
#[tauri::command]
#[specta::specta]
pub fn settings_get(state: State<'_, AppState>) -> SettingsSnapshot {
    state.settings.snapshot()
}

/// 只改界面改了的那几项（`patch` 是设置 JSON 的一部分），在后端手里最新的那份上合并。
/// 游戏目录、补件文件夹、世界备份目录不能这样改（有各自的「更改」按钮）。返回改完的设置和版本号
#[tauri::command]
#[specta::specta]
pub fn settings_patch(
    app: AppHandle,
    state: State<'_, AppState>,
    patch: String,
) -> Result<SettingsSnapshot, AppError> {
    let patch = parse_patch(&patch)?;
    let done = update(&app, &state, |current| {
        *current = current.patched(&patch)?;
        Ok(())
    })?;
    Ok(done.current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_patch_text_is_an_invalid_patch() {
        let error = parse_patch("{ appearance: ").unwrap_err();
        assert_eq!(error.code, "settings.invalid_patch");
        assert_eq!(
            parse_patch(r#"{"appearance":{"theme":"dark"}}"#).unwrap()["appearance"]["theme"],
            "dark"
        );
    }
}
