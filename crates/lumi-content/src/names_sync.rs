//! 中文模组名表热更新：启动时加载本地覆盖文件并按 7 天 TTL 条件拉取远端增量表，
//! 网络异常或文件损坏时静默回退至随包内置基线。

use std::path::Path;
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{NameEntry, NameFile, NameTable};

pub(crate) const OVERLAY_FILE: &str = "zh-names-overlay.json";
pub(crate) const SYNC_META_FILE: &str = "zh-names-sync.json";
pub(crate) const SYNC_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
pub(crate) const MAX_SYNC_BYTES: usize = 4 * 1024 * 1024;
const SYNC_TIMEOUT: Duration = Duration::from_secs(15);
const SYNC_URLS: [&str; 2] = [
    "https://lumilauncher.org/data/zh-names.json",
    "https://lumilauncher.pages.dev/data/zh-names.json",
];

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncMeta {
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    checked_at_ms: u64,
}

/// 中文资源词库当前运行状态（提供给设置 →「语言与翻译」专栏展示与手动刷新）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct NamesTableStatus {
    pub entry_count: u32,
    pub baseline_count: u32,
    pub has_overlay: bool,
    pub last_checked_ms: Option<f64>,
}

static ACTIVE_TABLE: OnceLock<RwLock<Arc<NameTable>>> = OnceLock::new();

fn active_lock() -> &'static RwLock<Arc<NameTable>> {
    ACTIVE_TABLE.get_or_init(|| RwLock::new(Arc::new(super::parse_bundled())))
}

/// 当前生效的中文名表（内置基线 + 本地元/远端热更新覆盖）。
pub fn active_table() -> Arc<NameTable> {
    active_lock()
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

pub(crate) fn is_sync_due(last_checked_ms: Option<u64>, now_ms: u64) -> bool {
    last_checked_ms.is_none_or(|prev| now_ms.saturating_sub(prev) >= SYNC_TTL_MS)
}

pub(crate) fn validate_overlay_bytes(bytes: &[u8]) -> Result<NameFile, String> {
    if bytes.len() > MAX_SYNC_BYTES {
        return Err(format!("中文名表体积超出上限（{} 字节）", bytes.len()));
    }
    let file: NameFile =
        serde_json::from_slice(bytes).map_err(|e| format!("解析中文名表失败：{e}"))?;
    if file.format != 1 {
        return Err(format!("不支持的中文名表版本：{}", file.format));
    }
    Ok(file)
}

impl NameTable {
    /// 将覆盖表合并到基线表上：已收录项目原地更新（保持基线排序权重），新项目追加至末尾。
    pub(crate) fn merge_overlay(&self, overlay: NameFile) -> Self {
        let mut slots: Vec<Option<NameEntry>> = self.entries.iter().cloned().map(Some).collect();
        let mut by_mr = self.by_modrinth.clone();
        let mut by_cf = self.by_curseforge.clone();

        for entry in overlay.entries {
            let mr_idx = entry.mr.as_ref().and_then(|id| by_mr.get(id).copied());
            let cf_idx = entry.cf.as_ref().and_then(|id| by_cf.get(id).copied());
            match (mr_idx, cf_idx) {
                (Some(idx), Some(other_idx)) => {
                    if idx != other_idx {
                        slots[other_idx] = None;
                    }
                    slots[idx] = Some(entry.clone());
                    if let Some(id) = &entry.mr {
                        by_mr.insert(id.clone(), idx);
                    }
                    if let Some(id) = entry.cf {
                        by_cf.insert(id, idx);
                    }
                }
                (Some(idx), None) | (None, Some(idx)) => {
                    slots[idx] = Some(entry.clone());
                    if let Some(id) = &entry.mr {
                        by_mr.insert(id.clone(), idx);
                    }
                    if let Some(id) = entry.cf {
                        by_cf.insert(id, idx);
                    }
                }
                (None, None) => {
                    let idx = slots.len();
                    if let Some(id) = &entry.mr {
                        by_mr.insert(id.clone(), idx);
                    }
                    if let Some(id) = entry.cf {
                        by_cf.insert(id, idx);
                    }
                    slots.push(Some(entry));
                }
            }
        }

        let entries: Vec<NameEntry> = slots.into_iter().flatten().collect();
        let mut table = Self::new(entries);
        table.links_mr = self.links_mr.clone();
        table.links_cf = self.links_cf.clone();
        for (mr, cf) in overlay.links {
            if let Some(old_cf) = table.links_mr.insert(mr.clone(), cf) {
                table.links_cf.remove(&old_cf);
            }
            if let Some(old_mr) = table.links_cf.insert(cf, mr) {
                table.links_mr.remove(&old_mr);
            }
        }
        table
    }
}

pub(crate) fn build_table_with_overlay(baseline: &NameTable, data_dir: &Path) -> NameTable {
    let path = data_dir.join(OVERLAY_FILE);
    let Ok(meta) = std::fs::metadata(&path) else {
        return baseline.clone();
    };
    if meta.len() > MAX_SYNC_BYTES as u64 {
        tracing::warn!(size = meta.len(), "本地中文名覆盖表过大，已忽略");
        return baseline.clone();
    }
    let Ok(bytes) = std::fs::read(&path) else {
        return baseline.clone();
    };
    match validate_overlay_bytes(&bytes) {
        Ok(file) => baseline.merge_overlay(file),
        Err(error) => {
            tracing::warn!(%error, "本地中文名覆盖表损坏，回退内置基线");
            baseline.clone()
        }
    }
}

/// 启动时同步加载本地已缓存的中文名覆盖表（若缺失或损坏则静默沿用内置基线）。
pub fn load_local_overlay(data_dir: &Path) {
    let merged = build_table_with_overlay(super::table(), data_dir);
    *active_lock()
        .write()
        .unwrap_or_else(PoisonError::into_inner) = Arc::new(merged);
}

async fn read_capped_body(mut resp: reqwest::Response) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length()
        && len > MAX_SYNC_BYTES as u64
    {
        return Err(format!("远端中文名表声明体积过大（{len} 字节）"));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取中文名表响应失败：{e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_SYNC_BYTES {
            return Err("远端中文名表实际体积超过 4 MiB 上限".to_owned());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// 查询当前中文词库条目数与最近热更新状态（纯本地读取）。
pub fn table_status(data_dir: &Path) -> NamesTableStatus {
    let active = active_table();
    let baseline = super::table();
    let meta = lumi_foundation::fs::read_json::<SyncMeta>(&data_dir.join(SYNC_META_FILE))
        .ok()
        .flatten();
    let has_overlay = data_dir.join(OVERLAY_FILE).is_file();
    NamesTableStatus {
        entry_count: u32::try_from(active.entries.len()).unwrap_or(u32::MAX),
        baseline_count: u32::try_from(baseline.entries.len()).unwrap_or(u32::MAX),
        has_overlay,
        last_checked_ms: meta
            .map(|m| m.checked_at_ms)
            .filter(|ms| *ms > 0)
            .map(|ms| ms as f64),
    }
}

/// 立即向官方热更新源检查并同步中文资源词库（手动刷新，不受 7 天冷却限制）。
pub async fn sync_now(
    client: &reqwest::Client,
    data_dir: &Path,
) -> Result<NamesTableStatus, String> {
    let meta_path = data_dir.join(SYNC_META_FILE);
    let meta = lumi_foundation::fs::read_json::<SyncMeta>(&meta_path)
        .ok()
        .flatten();
    let now_ms = lumi_foundation::now_millis();
    let mut last_error: Option<String> = None;

    for url in SYNC_URLS {
        let mut req = client.get(url).timeout(SYNC_TIMEOUT);
        if let Some(etag) = meta.as_ref().and_then(|m| m.etag.as_deref()) {
            req = req.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(error) => {
                tracing::debug!(%error, %url, "手动刷新中文名表失败，尝试备用源");
                last_error = Some(format!("连接词库服务失败：{error}"));
                continue;
            }
        };
        if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
            let next_meta = SyncMeta {
                etag: meta.as_ref().and_then(|m| m.etag.clone()),
                checked_at_ms: now_ms,
            };
            if let Err(error) = lumi_foundation::fs::write_json_atomic(&meta_path, &next_meta) {
                tracing::debug!(%error, "保存中文名表同步元数据失败");
            }
            return Ok(table_status(data_dir));
        }
        if !resp.status().is_success() {
            tracing::debug!(status = %resp.status(), %url, "手动刷新中文名表返回非成功状态");
            last_error = Some(format!("词库服务返回异常状态 {}", resp.status()));
            continue;
        }
        let next_etag = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = match read_capped_body(resp).await {
            Ok(b) => b,
            Err(error) => {
                tracing::warn!(%error, %url, "拒绝应用异常中文名表响应");
                last_error = Some(error);
                continue;
            }
        };
        let file = match validate_overlay_bytes(&bytes) {
            Ok(f) => f,
            Err(error) => {
                tracing::warn!(%error, %url, "远端中文名表校验未通过，忽略此次响应");
                last_error = Some(error);
                continue;
            }
        };
        lumi_foundation::fs::write_atomic(&data_dir.join(OVERLAY_FILE), &bytes)
            .map_err(|error| format!("写入本地中文词库缓存失败：{error}"))?;
        let next_meta = SyncMeta {
            etag: next_etag,
            checked_at_ms: now_ms,
        };
        if let Err(error) = lumi_foundation::fs::write_json_atomic(&meta_path, &next_meta) {
            tracing::debug!(%error, "保存中文名表同步元数据失败");
        }
        let merged = Arc::new(super::table().merge_overlay(file));
        *active_lock()
            .write()
            .unwrap_or_else(PoisonError::into_inner) = merged;
        return Ok(table_status(data_dir));
    }

    Err(last_error.unwrap_or_else(|| "未能连接中文词库更新源，请检查网络或代理设置".to_owned()))
}

/// 若距上次成功同步满 7 天，则在后台尝试带 `If-None-Match` 条件拉取最新中文名覆盖表；
/// 任何网络或格式异常均静默保留现有活表，不阻断启动器正常使用。
pub async fn sync_if_due(client: &reqwest::Client, data_dir: &Path) {
    let meta_path = data_dir.join(SYNC_META_FILE);
    let meta = lumi_foundation::fs::read_json::<SyncMeta>(&meta_path)
        .ok()
        .flatten();
    let now_ms = lumi_foundation::now_millis();
    if !is_sync_due(meta.as_ref().map(|m| m.checked_at_ms), now_ms) {
        return;
    }

    for url in SYNC_URLS {
        let mut req = client.get(url).timeout(SYNC_TIMEOUT);
        if let Some(etag) = meta.as_ref().and_then(|m| m.etag.as_deref()) {
            req = req.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(error) => {
                tracing::debug!(%error, %url, "拉取中文名表覆盖失败，尝试备用源");
                continue;
            }
        };
        if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
            let next_meta = SyncMeta {
                etag: meta.as_ref().and_then(|m| m.etag.clone()),
                checked_at_ms: now_ms,
            };
            if let Err(error) = lumi_foundation::fs::write_json_atomic(&meta_path, &next_meta) {
                tracing::debug!(%error, "保存中文名表同步元数据失败");
            }
            return;
        }
        if !resp.status().is_success() {
            tracing::debug!(status = %resp.status(), %url, "远端中文名表返回非成功状态");
            continue;
        }
        let next_etag = resp
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let bytes = match read_capped_body(resp).await {
            Ok(b) => b,
            Err(error) => {
                tracing::warn!(%error, %url, "拒绝应用异常中文名表响应");
                continue;
            }
        };
        let file = match validate_overlay_bytes(&bytes) {
            Ok(f) => f,
            Err(error) => {
                tracing::warn!(%error, %url, "远端中文名表校验未通过，忽略此次响应");
                continue;
            }
        };
        if let Err(error) = lumi_foundation::fs::write_atomic(&data_dir.join(OVERLAY_FILE), &bytes)
        {
            tracing::warn!(%error, "写入本地中文名覆盖表失败");
            return;
        }
        let next_meta = SyncMeta {
            etag: next_etag,
            checked_at_ms: now_ms,
        };
        if let Err(error) = lumi_foundation::fs::write_json_atomic(&meta_path, &next_meta) {
            tracing::debug!(%error, "保存中文名表同步元数据失败");
        }
        let merged = Arc::new(super::table().merge_overlay(file));
        *active_lock()
            .write()
            .unwrap_or_else(PoisonError::into_inner) = merged;
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ContentSource;

    #[test]
    fn overlay_merge_validation_and_fallback_work_cleanly() {
        let baseline = NameTable::parse(
            r#"{
                "format": 1,
                "entries": [
                    {"zh": "钠", "en": "Sodium", "mr": "AANobbMI", "from": "manual"},
                    {"zh": "物品管理器", "en": "Just Enough Items (JEI)", "cf": 238222, "from": "manual"}
                ],
                "links": [["AANobbMI", 394468]]
            }"#,
        )
        .unwrap();
        let overlay: NameFile = serde_json::from_str(
            r#"{
                "format": 1,
                "entries": [
                    {"zh": "钠（新版）", "en": "Sodium", "mr": "AANobbMI", "cf": 394468, "aliases": ["钠模组"], "from": "manual"},
                    {"zh": "星辰模组", "en": "StarMod", "mr": "starMod1", "from": "mod"}
                ],
                "links": [["newMR", 999001]]
            }"#,
        )
        .unwrap();

        let merged = baseline.merge_overlay(overlay);
        assert_eq!(
            merged.zh_for(ContentSource::Modrinth, "AANobbMI"),
            Some("钠（新版）")
        );
        assert_eq!(
            merged.zh_for(ContentSource::CurseForge, "238222"),
            Some("物品管理器")
        );
        assert_eq!(
            merged.zh_for(ContentSource::Modrinth, "starMod1"),
            Some("星辰模组")
        );
        assert_eq!(
            merged.twin(ContentSource::Modrinth, "newMR").as_deref(),
            Some("999001")
        );
        let sodium_hits = merged.search("钠模组", 5);
        assert_eq!(sodium_hits.len(), 1);
        assert_eq!(sodium_hits[0].curseforge.as_deref(), Some("394468"));

        assert!(validate_overlay_bytes(b"{bad json").is_err());
        assert!(validate_overlay_bytes(br#"{"format":2,"entries":[]}"#).is_err());
        let oversized = vec![b' '; MAX_SYNC_BYTES + 1];
        assert!(validate_overlay_bytes(&oversized).is_err());

        assert!(!is_sync_due(Some(1_000_000), 1_000_000 + SYNC_TTL_MS - 1));
        assert!(is_sync_due(Some(1_000_000), 1_000_000 + SYNC_TTL_MS));

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(OVERLAY_FILE), b"{broken").unwrap();
        let recovered = build_table_with_overlay(&baseline, dir.path());
        assert_eq!(
            recovered.zh_for(ContentSource::Modrinth, "AANobbMI"),
            Some("钠")
        );
    }
}
