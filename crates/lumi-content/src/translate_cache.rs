//! 资源详情机翻结果的 7 天本地磁盘持久化缓存：
//!
//! - 保存在启动器数据目录 `translation-cache.json`，以内容哈希、语言与引擎为键；
//! - 成功翻译写入后保留 7 天，减少对同一资源的重复网络请求；
//! - 超出容量上限按最早写入时间淘汰，文件损坏时自动忽略并安全重建。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use lumi_foundation::fs::{read_json, write_json_atomic};
use lumi_foundation::now_millis;
use serde::{Deserialize, Serialize};

use super::translate::TranslatedProjectContent;

pub const TRANSLATION_CACHE_TTL_DAYS: u32 = 7;
pub const TRANSLATION_CACHE_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const MAX_ENTRIES: usize = 200;
const SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct TranslationCacheStatus {
    pub entries: u32,
    pub ttl_days: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedTranslationEntry {
    saved_at_ms: u64,
    value: TranslatedProjectContent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedCache {
    schema: u32,
    entries: HashMap<String, CachedTranslationEntry>,
}

/// 线程安全的 7 天持久化翻译缓存。
pub struct TranslationDiskCache {
    path: PathBuf,
    entries: Mutex<HashMap<String, CachedTranslationEntry>>,
}

impl TranslationDiskCache {
    pub fn open(path: PathBuf) -> Self {
        let mut loaded = match read_json::<PersistedCache>(&path) {
            Ok(Some(doc)) if doc.schema == SCHEMA => doc.entries,
            Ok(Some(_)) | Ok(None) => HashMap::new(),
            Err(err) => {
                tracing::warn!(%err, "读取本地翻译缓存失败，将从空缓存重新开始");
                HashMap::new()
            }
        };
        prune_expired(&mut loaded, now_millis());
        Self {
            path,
            entries: Mutex::new(loaded),
        }
    }

    pub fn get(&self, key: &str) -> Option<TranslatedProjectContent> {
        let now = now_millis();
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let expired = guard
            .get(key)
            .is_some_and(|e| is_expired(e.saved_at_ms, now));
        if expired {
            guard.remove(key);
            return None;
        }
        guard.get(key).map(|entry| {
            let mut value = entry.value.clone();
            value.cached = true;
            value
        })
    }

    pub fn insert(&self, key: String, mut value: TranslatedProjectContent) {
        let now = now_millis();
        value.cached = false;
        let snapshot = {
            let mut guard = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            prune_expired(&mut guard, now);
            guard.insert(
                key,
                CachedTranslationEntry {
                    saved_at_ms: now,
                    value,
                },
            );
            evict_overflow(&mut guard, MAX_ENTRIES);
            guard.clone()
        };
        if let Err(err) = persist(&self.path, snapshot) {
            tracing::warn!(%err, "写入本地翻译缓存失败");
        }
    }

    pub fn status(&self) -> TranslationCacheStatus {
        let now = now_millis();
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        prune_expired(&mut guard, now);
        TranslationCacheStatus {
            entries: u32::try_from(guard.len()).unwrap_or(u32::MAX),
            ttl_days: TRANSLATION_CACHE_TTL_DAYS,
        }
    }

    pub fn clear(&self) -> u32 {
        let removed = {
            let mut guard = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let len = u32::try_from(guard.len()).unwrap_or(u32::MAX);
            guard.clear();
            len
        };
        if let Err(err) = std::fs::remove_file(&self.path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%err, "清除本地翻译缓存文件失败");
        }
        removed
    }
}

fn is_expired(saved_at_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(saved_at_ms) >= TRANSLATION_CACHE_TTL_MS
}

fn prune_expired(map: &mut HashMap<String, CachedTranslationEntry>, now_ms: u64) {
    map.retain(|_, entry| !is_expired(entry.saved_at_ms, now_ms));
}

fn evict_overflow(map: &mut HashMap<String, CachedTranslationEntry>, cap: usize) {
    while map.len() > cap {
        let oldest = map
            .iter()
            .min_by_key(|(_, entry)| entry.saved_at_ms)
            .map(|(k, _)| k.clone());
        match oldest {
            Some(key) => {
                map.remove(&key);
            }
            None => break,
        }
    }
}

fn persist(path: &Path, entries: HashMap<String, CachedTranslationEntry>) -> std::io::Result<()> {
    let doc = PersistedCache {
        schema: SCHEMA,
        entries,
    };
    write_json_atomic(path, &doc).map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_translation(desc: &str) -> TranslatedProjectContent {
        TranslatedProjectContent {
            description: desc.to_owned(),
            body: format!("<p>{desc}</p>"),
            provider: "bilibili".to_owned(),
            target_lang: "zh-CN".to_owned(),
            cached: false,
        }
    }

    #[test]
    fn persists_across_reopen_and_marks_cached() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("translation-cache.json");

        {
            let cache = TranslationDiskCache::open(file.clone());
            cache.insert("k1".to_owned(), sample_translation("高性能渲染引擎"));
            assert_eq!(cache.status().entries, 1);
            assert_eq!(cache.status().ttl_days, 7);
        }

        let reopened = TranslationDiskCache::open(file);
        let hit = reopened.get("k1").unwrap();
        assert_eq!(hit.description, "高性能渲染引擎");
        assert!(hit.cached);
        assert_eq!(reopened.clear(), 1);
        assert_eq!(reopened.status().entries, 0);
        assert!(reopened.get("k1").is_none());
    }

    #[test]
    fn expires_entries_older_than_seven_days() {
        let now = now_millis();
        let mut map = HashMap::from([
            (
                "fresh".to_owned(),
                CachedTranslationEntry {
                    saved_at_ms: now.saturating_sub(6 * 24 * 60 * 60 * 1000),
                    value: sample_translation("新鲜"),
                },
            ),
            (
                "stale".to_owned(),
                CachedTranslationEntry {
                    saved_at_ms: now.saturating_sub(TRANSLATION_CACHE_TTL_MS + 1),
                    value: sample_translation("过期"),
                },
            ),
        ]);
        prune_expired(&mut map, now);
        assert!(map.contains_key("fresh"));
        assert!(!map.contains_key("stale"));
    }

    #[test]
    fn evicts_oldest_when_over_capacity() {
        let mut map = HashMap::new();
        for idx in 0..5u64 {
            map.insert(
                format!("k{idx}"),
                CachedTranslationEntry {
                    saved_at_ms: 100 + idx,
                    value: sample_translation("x"),
                },
            );
        }
        evict_overflow(&mut map, 3);
        assert_eq!(map.len(), 3);
        assert!(!map.contains_key("k0"));
        assert!(!map.contains_key("k1"));
        assert!(map.contains_key("k4"));
    }
}
