//! 远程启动器公告（主源 `lumilauncher.org`，备源 `lumilauncher.pages.dev`）：
//! 仅在空闲时拉取并配合 ETag + 30 分钟内存缓存；离线、超时或格式异常时静默回退本地缓存或空列表。

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::header::{ETAG, IF_NONE_MATCH};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};

const PRIMARY_URL: &str = "https://lumilauncher.org/data/announcements.json";
const FALLBACK_URL: &str = "https://lumilauncher.pages.dev/data/announcements.json";
const MEMORY_TTL: Duration = Duration::from_secs(30 * 60);
const RETRY_AFTER_FALLBACK: Duration = Duration::from_secs(10 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_ANNOUNCEMENTS: usize = 8;
const MAX_ID_CHARS: usize = 64;
const MAX_TITLE_CHARS: usize = 120;
const MAX_BODY_CHARS: usize = 500;
const MAX_LABEL_CHARS: usize = 48;
const CACHE_FILE: &str = "announcements-cache.json";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum AnnouncementSeverity {
    #[default]
    Info,
    Warning,
    Danger,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct AnnouncementEntry {
    pub id: String,
    pub severity: AnnouncementSeverity,
    pub title_zh: String,
    pub title_en: String,
    pub body_zh: String,
    pub body_en: String,
    pub link_url: Option<String>,
    pub link_label_zh: Option<String>,
    pub link_label_en: Option<String>,
    pub min_version: Option<String>,
    pub max_version: Option<String>,
    pub starts_at: Option<String>,
    pub expires_at: Option<String>,
    pub dismissible: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskCache {
    etag: Option<String>,
    items: Vec<AnnouncementEntry>,
}

type MemoryCache = Mutex<Option<(Instant, Vec<AnnouncementEntry>)>>;

static MEMORY_CACHE: OnceLock<MemoryCache> = OnceLock::new();

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAnnouncement {
    id: Option<String>,
    severity: Option<String>,
    title_zh: Option<String>,
    title_en: Option<String>,
    body_zh: Option<String>,
    body_en: Option<String>,
    link_url: Option<String>,
    link_label_zh: Option<String>,
    link_label_en: Option<String>,
    min_version: Option<String>,
    max_version: Option<String>,
    starts_at: Option<String>,
    expires_at: Option<String>,
    dismissible: Option<bool>,
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    trimmed.chars().take(max_chars).collect()
}

fn opt_trimmed(raw: Option<String>, max_chars: usize) -> Option<String> {
    let s = raw?;
    let trimmed = truncate_chars(&s, max_chars);
    (!trimmed.is_empty()).then_some(trimmed)
}

fn sanitize_https(raw: Option<String>) -> Option<String> {
    let trimmed = raw?.trim().to_owned();
    if !trimmed.starts_with("https://") {
        return None;
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    Some(trimmed)
}

fn parse_severity(raw: Option<&str>) -> AnnouncementSeverity {
    match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("warning") => AnnouncementSeverity::Warning,
        Some("danger") => AnnouncementSeverity::Danger,
        _ => AnnouncementSeverity::Info,
    }
}

fn normalize_announcements(raw_items: Vec<RawAnnouncement>) -> Vec<AnnouncementEntry> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for raw in raw_items {
        let Some(id) = opt_trimmed(raw.id, MAX_ID_CHARS) else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let title_zh = raw
            .title_zh
            .as_deref()
            .map(|s| truncate_chars(s, MAX_TITLE_CHARS))
            .unwrap_or_default();
        let title_en = raw
            .title_en
            .as_deref()
            .map(|s| truncate_chars(s, MAX_TITLE_CHARS))
            .unwrap_or_default();
        if title_zh.is_empty() && title_en.is_empty() {
            continue;
        }
        let body_zh = raw
            .body_zh
            .as_deref()
            .map(|s| truncate_chars(s, MAX_BODY_CHARS))
            .unwrap_or_default();
        let body_en = raw
            .body_en
            .as_deref()
            .map(|s| truncate_chars(s, MAX_BODY_CHARS))
            .unwrap_or_default();
        let link_url = sanitize_https(raw.link_url);
        let (link_label_zh, link_label_en) = if link_url.is_some() {
            (
                opt_trimmed(raw.link_label_zh, MAX_LABEL_CHARS),
                opt_trimmed(raw.link_label_en, MAX_LABEL_CHARS),
            )
        } else {
            (None, None)
        };

        out.push(AnnouncementEntry {
            id,
            severity: parse_severity(raw.severity.as_deref()),
            title_zh,
            title_en,
            body_zh,
            body_en,
            link_url,
            link_label_zh,
            link_label_en,
            min_version: opt_trimmed(raw.min_version, 32),
            max_version: opt_trimmed(raw.max_version, 32),
            starts_at: opt_trimmed(raw.starts_at, 64),
            expires_at: opt_trimmed(raw.expires_at, 64),
            dismissible: raw.dismissible.unwrap_or(true),
        });
        if out.len() >= MAX_ANNOUNCEMENTS {
            break;
        }
    }

    out
}

fn parse_announcements_json(bytes: &[u8]) -> Option<Vec<AnnouncementEntry>> {
    let values = serde_json::from_slice::<Vec<serde_json::Value>>(bytes).ok()?;
    let raw_items: Vec<RawAnnouncement> = values
        .into_iter()
        .filter_map(|v| serde_json::from_value::<RawAnnouncement>(v).ok())
        .collect();
    Some(normalize_announcements(raw_items))
}

fn load_disk_cache(data_dir: &Path) -> Option<DiskCache> {
    let raw = std::fs::read(data_dir.join(CACHE_FILE)).ok()?;
    serde_json::from_slice::<DiskCache>(&raw).ok()
}

fn save_disk_cache(data_dir: &Path, cache: &DiskCache) {
    match serde_json::to_vec(cache) {
        Ok(bytes) => {
            if let Err(error) =
                lumi_foundation::fs::write_atomic(&data_dir.join(CACHE_FILE), &bytes)
            {
                tracing::warn!(%error, "保存公告本地缓存失败");
            }
        }
        Err(error) => {
            tracing::warn!(%error, "序列化公告本地缓存失败");
        }
    }
}

enum FetchOutcome {
    NotModified,
    Updated {
        etag: Option<String>,
        items: Vec<AnnouncementEntry>,
    },
}

async fn read_bounded_bytes(
    mut response: reqwest::Response,
) -> Result<Vec<u8>, Box<dyn std::error::Error + Send + Sync>> {
    if let Some(len) = response.content_length()
        && len > MAX_RESPONSE_BYTES as u64
    {
        return Err("公告响应超出大小上限".into());
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if buf.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
            return Err("公告响应流超出大小上限".into());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

async fn fetch_from(
    client: &Client,
    url: &str,
    etag: Option<&str>,
) -> Result<FetchOutcome, Box<dyn std::error::Error + Send + Sync>> {
    let mut req = client.get(url).timeout(REQUEST_TIMEOUT);
    if let Some(tag) = etag {
        req = req.header(IF_NONE_MATCH, tag);
    }
    let response = req.send().await?;
    if response.status() == StatusCode::NOT_MODIFIED {
        return Ok(FetchOutcome::NotModified);
    }
    let response = response.error_for_status()?;
    let next_etag = response
        .headers()
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let bytes = read_bounded_bytes(response).await?;
    let items = parse_announcements_json(&bytes).ok_or("公告响应不是有效 JSON 数组")?;
    Ok(FetchOutcome::Updated {
        etag: next_etag,
        items,
    })
}

/// 获取远程公告列表（带 ETag 与 30 分钟内存/磁盘缓存）。
/// 任何网络或格式异常都静默退回磁盘缓存或空列表，绝不阻塞启动器。
pub async fn fetch_announcements(client: &Client, data_dir: &Path) -> Vec<AnnouncementEntry> {
    let cache = MEMORY_CACHE.get_or_init(|| Mutex::new(None));
    if let Some((expires_at, entries)) = cache.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && Instant::now() < *expires_at
    {
        return entries.clone();
    }

    let disk = load_disk_cache(data_dir);
    let cached_etag = disk.as_ref().and_then(|d| d.etag.as_deref());

    let mut outcome: Option<FetchOutcome> = None;
    for url in [PRIMARY_URL, FALLBACK_URL] {
        match fetch_from(client, url, cached_etag).await {
            Ok(result) => {
                outcome = Some(result);
                break;
            }
            Err(error) => {
                tracing::debug!(%error, url, "拉取远程公告失败，尝试备源或缓存");
            }
        }
    }

    match outcome {
        Some(FetchOutcome::NotModified) => {
            let items = disk.map(|d| d.items).unwrap_or_default();
            *cache.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((Instant::now() + MEMORY_TTL, items.clone()));
            items
        }
        Some(FetchOutcome::Updated { etag, items }) => {
            *cache.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((Instant::now() + MEMORY_TTL, items.clone()));
            let dir = data_dir.to_path_buf();
            let snapshot = DiskCache {
                etag,
                items: items.clone(),
            };
            tokio::task::spawn_blocking(move || save_disk_cache(&dir, &snapshot));
            items
        }
        None => {
            if let Some(disk) = disk {
                *cache.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((Instant::now() + RETRY_AFTER_FALLBACK, disk.items.clone()));
                return disk.items;
            }
            *cache.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((Instant::now() + RETRY_AFTER_FALLBACK, Vec::new()));
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_links_and_rejects_unsafe_schemes() {
        assert_eq!(
            sanitize_https(Some("https://lumilauncher.org/zh/changelog/".to_owned())).as_deref(),
            Some("https://lumilauncher.org/zh/changelog/")
        );
        assert_eq!(
            sanitize_https(Some("http://lumilauncher.org".to_owned())),
            None
        );
        assert_eq!(sanitize_https(Some("javascript:alert(1)".to_owned())), None);
        assert_eq!(
            sanitize_https(Some("data:text/html,<script>".to_owned())),
            None
        );
        assert_eq!(
            sanitize_https(Some("https://example.com/a b".to_owned())),
            None
        );
        assert_eq!(
            sanitize_https(Some("https://example.com/\nline".to_owned())),
            None
        );
    }

    #[test]
    fn deduplicates_skips_invalid_and_caps_entries() {
        let mut raw_list = Vec::new();
        raw_list.push(serde_json::json!({ "severity": "danger", "titleZh": "无 ID" }));
        raw_list.push(serde_json::json!({ "id": "empty-title", "bodyZh": "没标题" }));
        raw_list.push(serde_json::json!({
            "id": "a",
            "titleZh": "标题 A",
            "linkUrl": "http://insecure.example/x",
            "linkLabelZh": "会被清掉"
        }));
        raw_list.push(serde_json::json!({
            "id": "a",
            "titleZh": "重复 A"
        }));
        for idx in 0..10 {
            raw_list.push(serde_json::json!({
                "id": format!("item-{idx}"),
                "severity": if idx == 0 { "warning" } else { "info" },
                "titleEn": format!("Notice {idx}"),
                "dismissible": false
            }));
        }
        let bytes = serde_json::to_vec(&raw_list).unwrap();
        let out = parse_announcements_json(&bytes).expect("合法数组");
        assert_eq!(out.len(), MAX_ANNOUNCEMENTS);
        assert_eq!(out[0].id, "a");
        assert_eq!(out[0].severity, AnnouncementSeverity::Info);
        assert!(out[0].dismissible);
        assert_eq!(out[0].link_url, None);
        assert_eq!(out[0].link_label_zh, None);
        assert_eq!(out[1].id, "item-0");
        assert_eq!(out[1].severity, AnnouncementSeverity::Warning);
        assert!(!out[1].dismissible);
    }

    #[test]
    fn handles_empty_and_malformed_json_safely() {
        assert_eq!(parse_announcements_json(b"[]"), Some(Vec::new()));
        assert_eq!(parse_announcements_json(b"{not json"), None);
        assert_eq!(parse_announcements_json(br#"{"id":"x"}"#), None);
        let partial = parse_announcements_json(br#"[123, {"id":"ok","titleEn":"Hi"}]"#).unwrap();
        assert_eq!(partial.len(), 1);
        assert_eq!(partial[0].id, "ok");
    }

    #[test]
    fn truncates_multibyte_strings_without_panicking() {
        let long_zh = "公".repeat(MAX_TITLE_CHARS + 20);
        let out = truncate_chars(&long_zh, MAX_TITLE_CHARS);
        assert_eq!(out.chars().count(), MAX_TITLE_CHARS);
    }
}
