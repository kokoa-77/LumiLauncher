//! 游戏版本与加载器版本目录查询命令。

use launcher_core::install::loaders::{self, LoaderVersion};
use launcher_core::install::neoforge::{self, NeoForgeVersion};
use launcher_core::instance::LoaderKind;
use launcher_core::meta::{GameVersionEntry, fetch_manifest};
use tauri::State;

use crate::error::AppError;
use crate::state::AppState;

// ---------- 版本列表（新建实例向导用）----------

async fn populate_game_catalog(
    state: &State<'_, AppState>,
) -> Result<(Vec<String>, Vec<GameVersionEntry>), AppError> {
    let manifest = match fetch_manifest(&state.http_client()).await {
        Ok(m) => m,
        Err(_) if state.refresh_proxy_if_changed().is_some() => {
            fetch_manifest(&state.http_client()).await?
        }
        Err(err) => return Err(err.into()),
    };
    let entries = manifest.version_entries();
    let mut versions: Vec<String> = manifest
        .versions
        .into_iter()
        .filter(|v| v.is_release())
        .map(|v| v.id)
        .collect();
    if let Some(latest) = versions.iter().position(|v| v == &manifest.latest.release) {
        versions[..=latest].rotate_right(1);
    }
    state.catalog.game_versions.set(versions.clone());
    state.catalog.game_version_entries.set(entries.clone());
    Ok((versions, entries))
}

/// 清空游戏版本/加载器目录、资源中心搜索与项目详情缓存，使下一次查询强制从上游获取最新数据。
#[tauri::command]
#[specta::specta]
pub fn catalog_refresh(state: State<'_, AppState>) -> Result<(), AppError> {
    state.catalog.clear();
    state.search_cache.clear();
    state.detail_cache.clear();
    Ok(())
}

/// 正式版列表（新的在前）
#[tauri::command]
#[specta::specta]
pub async fn catalog_game_versions(state: State<'_, AppState>) -> Result<Vec<String>, AppError> {
    if let Some(cached) = state.catalog.game_versions.get() {
        return Ok(cached);
    }
    let (versions, _) = populate_game_catalog(&state).await?;
    Ok(versions)
}

/// 全量 Mojang 版本清单（含正式版 / 快照版 / 愚人节版 / 远古版分类与最新发布标记）
#[tauri::command]
#[specta::specta]
pub async fn catalog_game_version_entries(
    state: State<'_, AppState>,
) -> Result<Vec<GameVersionEntry>, AppError> {
    if let Some(cached) = state.catalog.game_version_entries.get() {
        return Ok(cached);
    }
    let (_, entries) = populate_game_catalog(&state).await?;
    Ok(entries)
}

/// 某个游戏版本可用的 NeoForge（新的在前，仅供 `catalog_loader_versions` 内部复用）
async fn fetch_neoforge_versions(
    state: &AppState,
    game_version: &str,
) -> Result<Vec<NeoForgeVersion>, AppError> {
    let cached = state.catalog.neoforge.get();
    let all = match cached {
        Some(all) => all,
        None => {
            let all =
                match neoforge::fetch_versions_with_doh(&state.http_client(), Some(&state.doh))
                    .await
                {
                    Ok(v) => v,
                    Err(_) if state.refresh_proxy_if_changed().is_some() => {
                        neoforge::fetch_versions_with_doh(&state.http_client(), Some(&state.doh))
                            .await?
                    }
                    Err(err) => return Err(err.into()),
                };
            state.catalog.neoforge.set(all.clone());
            all
        }
    };
    Ok(all
        .into_iter()
        .filter(|v| neoforge::matches_game_version(&v.game_version, game_version))
        .collect())
}

/// 当前游戏版本可选的加载器版本。None 表示 Lumi 尚未支持这个组合的安装。
#[tauri::command]
#[specta::specta]
pub async fn catalog_loader_versions(
    state: State<'_, AppState>,
    game_version: String,
    kind: LoaderKind,
) -> Result<Option<Vec<LoaderVersion>>, AppError> {
    if !kind.installable_for(&game_version) {
        return Ok(None);
    }
    if kind == LoaderKind::NeoForge {
        return Ok(Some(
            fetch_neoforge_versions(&state, &game_version)
                .await?
                .into_iter()
                .map(|v| LoaderVersion {
                    version: v.version,
                    stable: v.stable,
                })
                .collect(),
        ));
    }
    let versions = match loaders::fetch_versions(&state.http_client(), &game_version, kind).await {
        Ok(v) => v,
        Err(_) if state.refresh_proxy_if_changed().is_some() => {
            loaders::fetch_versions(&state.http_client(), &game_version, kind).await?
        }
        Err(err) => return Err(err.into()),
    };
    Ok(Some(versions))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::state::{CATALOG_TTL, FreshSlot};

    #[test]
    fn catalog_ttl_and_fresh_slot_expire_and_clear() {
        assert_eq!(CATALOG_TTL, Duration::from_secs(15 * 60));
        let slot = FreshSlot::default();
        assert!(slot.get_within(CATALOG_TTL).is_none());
        slot.set(vec!["26.4".to_owned()]);
        assert_eq!(
            slot.get_within(Duration::from_secs(60)),
            Some(vec!["26.4".to_owned()])
        );
        assert_eq!(slot.get_within(Duration::ZERO), None);
        slot.clear();
        assert_eq!(slot.get_within(CATALOG_TTL), None);
    }
}
