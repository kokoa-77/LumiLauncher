//! 有界本地队列（`.jsonl`）、匿名安装 ID 与同步 panic 落盘。

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

use lumi_foundation::fs::{read_json, write_atomic, write_json_atomic};
use lumi_foundation::now_millis;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::types::{
    ErrorTelemetryEvent, QueuedEvent, TelemetryEvent, compute_error_fingerprint,
    utc_day_from_millis,
};

pub const QUEUE_FILE: &str = "telemetry-queue.jsonl";
pub const ID_FILE: &str = "telemetry-id";
pub const STATE_FILE: &str = "telemetry-state.json";

pub const MAX_QUEUE_EVENTS: usize = 200;
pub const MAX_QUEUE_BYTES: usize = 128 * 1024;
pub const QUEUE_TTL_MS: u64 = 7 * 86_400_000;
pub const MAX_ERRORS_PER_DAY_PER_FINGERPRINT: u8 = 3;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryPersistState {
    #[serde(default)]
    pub last_heartbeat_day: Option<String>,
    #[serde(default)]
    pub error_day: String,
    #[serde(default)]
    pub error_counts: BTreeMap<String, u8>,
}

/// 读取或生成保存在数据目录里的匿名随机 UUIDv4（绝不使用硬件指纹）。
pub fn load_or_create_installation_id(data_dir: &Path) -> String {
    let path = data_dir.join(ID_FILE);
    if let Ok(raw) = std::fs::read_to_string(&path) {
        let trimmed = raw.trim();
        if Uuid::parse_str(trimmed).is_ok() {
            return trimmed.to_owned();
        }
    }
    let id = Uuid::new_v4().to_string();
    if let Err(err) = write_atomic(&path, id.as_bytes()) {
        tracing::warn!(%err, "保存遥测匿名安装 ID 失败");
    }
    id
}

pub fn load_persist_state(data_dir: &Path) -> TelemetryPersistState {
    let path = data_dir.join(STATE_FILE);
    read_json(&path).ok().flatten().unwrap_or_default()
}

pub fn save_persist_state(data_dir: &Path, state: &TelemetryPersistState) {
    let path = data_dir.join(STATE_FILE);
    if let Err(err) = write_json_atomic(&path, state) {
        tracing::warn!(%err, "保存遥测本地状态失败");
    }
}

pub fn load_queue(data_dir: &Path, now_ms: u64) -> Vec<QueuedEvent> {
    let path = data_dir.join(QUEUE_FILE);
    let Ok(file) = File::open(&path) else {
        return Vec::new();
    };
    let reader = BufReader::new(file);
    let mut events = Vec::new();
    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(ev) = serde_json::from_str::<QueuedEvent>(trimmed) {
            events.push(ev);
        }
    }
    let before = events.len();
    prune_queue(&mut events, now_ms);
    if events.len() != before {
        save_queue(data_dir, &events);
    }
    events
}

pub fn prune_queue(events: &mut Vec<QueuedEvent>, now_ms: u64) {
    events.retain(|ev| now_ms.saturating_sub(ev.occurred_at) <= QUEUE_TTL_MS);
    if events.len() > MAX_QUEUE_EVENTS {
        let drop_n = events.len() - MAX_QUEUE_EVENTS;
        events.drain(..drop_n);
    }
    while estimate_jsonl_bytes(events) > MAX_QUEUE_BYTES && !events.is_empty() {
        events.remove(0);
    }
}

fn estimate_jsonl_bytes(events: &[QueuedEvent]) -> usize {
    events
        .iter()
        .filter_map(|ev| serde_json::to_string(ev).ok().map(|s| s.len() + 1))
        .sum()
}

pub fn save_queue(data_dir: &Path, events: &[QueuedEvent]) {
    let path = data_dir.join(QUEUE_FILE);
    if events.is_empty() {
        remove_if_exists(&path);
        return;
    }
    let mut buf = String::new();
    for ev in events {
        if let Ok(line) = serde_json::to_string(ev) {
            buf.push_str(&line);
            buf.push('\n');
        }
    }
    if let Err(err) = write_atomic(&path, buf.as_bytes()) {
        tracing::warn!(%err, "保存遥测本地队列失败");
    }
}

pub fn clear_persisted_files(data_dir: &Path) {
    remove_if_exists(&data_dir.join(QUEUE_FILE));
    remove_if_exists(&data_dir.join(STATE_FILE));
}

fn remove_if_exists(path: &Path) {
    if let Err(err) = std::fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%err, "清理遥测文件失败");
    }
}

/// 在 Rust `panic` 钩子内同步写入 1 条脱敏 `error_event`（严禁触发异步请求或额外锁）。
pub fn append_panic_line_sync(
    data_dir: &Path,
    app_version: &str,
    panic_text: &str,
) -> std::io::Result<()> {
    let path = data_dir.join(QUEUE_FILE);
    if let Ok(meta) = std::fs::metadata(&path)
        && meta.len() >= u64::try_from(MAX_QUEUE_BYTES).unwrap_or(u64::MAX)
    {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let now_ms = now_millis();
    let day = utc_day_from_millis(now_ms);
    let summary = lumi_foundation::redact::sanitize_telemetry_text(panic_text, 256);
    let summary = if summary.is_empty() {
        "rust panic".to_owned()
    } else {
        summary
    };
    let fingerprint = compute_error_fingerprint("rust_panic", "panic", &summary);
    let queued = QueuedEvent {
        event_id: Uuid::new_v4().to_string(),
        occurred_at: now_ms,
        day,
        event: TelemetryEvent::ErrorEvent(
            TelemetryEvent::ErrorEvent(ErrorTelemetryEvent {
                source: "rust_panic".to_owned(),
                boundary: format!("v{}", app_version.trim()),
                error_code: "rust.panic".to_owned(),
                fingerprint,
                summary,
            })
            .sanitized()
            .into_error_event()
            .unwrap_or(ErrorTelemetryEvent {
                source: "rust_panic".to_owned(),
                boundary: "panic".to_owned(),
                error_code: "rust.panic".to_owned(),
                fingerprint: String::new(),
                summary: "rust panic".to_owned(),
            }),
        ),
    };
    let line = serde_json::to_string(&queued)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    writeln!(file, "{line}")?;
    file.flush()
}

impl TelemetryEvent {
    fn into_error_event(self) -> Option<ErrorTelemetryEvent> {
        match self {
            TelemetryEvent::ErrorEvent(e) => Some(e),
            _ => None,
        }
    }
}
