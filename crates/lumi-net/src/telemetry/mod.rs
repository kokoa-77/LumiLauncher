//! 自建匿名脱敏遥测客户端：有界持久化队列、同指纹限流、内存聚合与批量提交。

mod queue;
pub mod types;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use lumi_foundation::config::validate_public_https_url;
use lumi_foundation::now_millis;
use reqwest::Client;
use tokio::sync::Notify;
use uuid::Uuid;

pub use types::{
    BatchPayload, ErrorTelemetryEvent, FeatureUsageEvent, HeartbeatEvent, LaunchTelemetryEvent,
    QueuedEvent, StartupEvent, TELEMETRY_SCHEMA_VERSION, TelemetryEvent, TransferTelemetryEvent,
    classify_telemetry_domain, compute_error_fingerprint, host_os_summary, sanitize_gpu_name,
    sanitize_key_token, utc_day_from_millis,
};

use queue::{
    MAX_ERRORS_PER_DAY_PER_FINGERPRINT, TelemetryPersistState, append_panic_line_sync,
    clear_persisted_files, load_or_create_installation_id, load_persist_state, load_queue,
    prune_queue, save_persist_state, save_queue,
};

/// 正式发布构建由 CI 环境变量 `LUMI_TELEMETRY_ENDPOINT` 注入，本地源码自编译默认关闭上报。
pub const DEFAULT_TELEMETRY_ENDPOINT: Option<&str> = option_env!("LUMI_TELEMETRY_ENDPOINT");

const BATCH_LIMIT: usize = 20;
const BATCH_MAX_BYTES: usize = 30 * 1024;
const IMMEDIATE_FLUSH_THRESHOLD: usize = 10;
const FLUSH_INTERVAL: Duration = Duration::from_secs(60);
const FEATURE_FLUSH_INTERVAL: Duration = Duration::from_secs(2 * 3600);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const BACKOFF_STEPS_MS: &[u64] = &[30_000, 60_000, 120_000, 300_000, 600_000];

#[derive(Debug, Clone)]
pub struct TelemetryConfig {
    pub data_dir: PathBuf,
    pub endpoint: Option<String>,
    pub app_version: String,
    pub enabled: bool,
    pub allow_http_for_test: bool,
}

impl TelemetryConfig {
    pub fn from_env(data_dir: PathBuf, app_version: impl Into<String>, enabled: bool) -> Self {
        let endpoint = DEFAULT_TELEMETRY_ENDPOINT
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        Self {
            data_dir,
            endpoint,
            app_version: app_version.into(),
            enabled,
            allow_http_for_test: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlushOutcome {
    Noop,
    Sent(usize),
    RejectedClient(usize),
    Deferred,
}

struct Inner {
    data_dir: PathBuf,
    installation_id: String,
    persist: TelemetryPersistState,
    queue: Vec<QueuedEvent>,
    feature_counts: BTreeMap<String, u32>,
    pending_batch_id: Option<String>,
    failure_streak: usize,
    next_retry_after_ms: u64,
}

pub struct TelemetryClient {
    enabled: Arc<AtomicBool>,
    endpoint_url: Option<String>,
    user_agent: String,
    app_version: String,
    http: RwLock<Client>,
    inner: Mutex<Inner>,
    notify: Notify,
}

impl TelemetryClient {
    pub fn new(config: TelemetryConfig, http: Client) -> Self {
        let enabled = Arc::new(AtomicBool::new(config.enabled));
        let endpoint_url =
            normalize_batch_endpoint(config.endpoint.as_deref(), config.allow_http_for_test);
        let now_ms = now_millis();
        let installation_id = load_or_create_installation_id(&config.data_dir);
        let (persist, queue) = if config.enabled {
            (
                load_persist_state(&config.data_dir),
                load_queue(&config.data_dir, now_ms),
            )
        } else {
            clear_persisted_files(&config.data_dir);
            (TelemetryPersistState::default(), Vec::new())
        };
        let clean_version = sanitize_key_token(&config.app_version, 32);
        let version = if clean_version.is_empty() {
            env!("CARGO_PKG_VERSION").to_owned()
        } else {
            clean_version
        };
        let user_agent = format!("LumiLauncher/{version}");
        Self {
            enabled,
            endpoint_url,
            user_agent,
            app_version: version,
            http: RwLock::new(http),
            inner: Mutex::new(Inner {
                data_dir: config.data_dir,
                installation_id,
                persist,
                queue,
                feature_counts: BTreeMap::new(),
                pending_batch_id: None,
                failure_streak: 0,
                next_retry_after_ms: 0,
            }),
            notify: Notify::new(),
        }
    }

    pub fn enabled_flag(&self) -> Arc<AtomicBool> {
        self.enabled.clone()
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn has_endpoint(&self) -> bool {
        self.endpoint_url.is_some()
    }

    pub fn set_client(&self, http: Client) {
        *self.http.write().unwrap_or_else(|e| e.into_inner()) = http;
    }

    /// 实时切换遥测总开关；关闭后立即停发并清空内存与本地队列。
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
        if !enabled {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.queue.clear();
            inner.feature_counts.clear();
            inner.pending_batch_id = None;
            inner.failure_streak = 0;
            inner.next_retry_after_ms = 0;
            clear_persisted_files(&inner.data_dir);
        }
    }

    pub fn record_heartbeat(&self, event: HeartbeatEvent) -> bool {
        if !self.is_enabled() {
            return false;
        }
        let now_ms = now_millis();
        let today = utc_day_from_millis(now_ms);
        let clean = TelemetryEvent::AppHeartbeat(event).sanitized();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.persist.last_heartbeat_day.as_deref() == Some(today.as_str()) {
            return false;
        }
        inner.persist.last_heartbeat_day = Some(today.clone());
        let data_dir = inner.data_dir.clone();
        save_persist_state(&data_dir, &inner.persist);
        push_event_locked(&mut inner, now_ms, today, clean);
        drop(inner);
        true
    }

    pub fn record_event(&self, event: TelemetryEvent) -> bool {
        if !self.is_enabled() {
            return false;
        }
        let now_ms = now_millis();
        let today = utc_day_from_millis(now_ms);
        let clean = event.sanitized();
        let should_notify = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            push_event_locked(&mut inner, now_ms, today, clean);
            inner.queue.len() >= IMMEDIATE_FLUSH_THRESHOLD
        };
        if should_notify {
            self.notify.notify_one();
        }
        true
    }

    /// 上报高优先级错误（同设备同指纹每日最多 3 次）。
    pub fn record_error(
        &self,
        source: &str,
        boundary: &str,
        error_code: &str,
        summary: &str,
    ) -> bool {
        if !self.is_enabled() {
            return false;
        }
        let clean = TelemetryEvent::ErrorEvent(ErrorTelemetryEvent {
            source: source.to_owned(),
            boundary: boundary.to_owned(),
            error_code: error_code.to_owned(),
            fingerprint: String::new(),
            summary: summary.to_owned(),
        })
        .sanitized();
        let TelemetryEvent::ErrorEvent(err_ev) = &clean else {
            return false;
        };
        let key = format!(
            "{}|{}|{}",
            err_ev.source, err_ev.error_code, err_ev.fingerprint
        );
        let now_ms = now_millis();
        let today = utc_day_from_millis(now_ms);
        let should_notify = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.persist.error_day != today {
                inner.persist.error_day = today.clone();
                inner.persist.error_counts.clear();
            }
            let count = inner.persist.error_counts.get(&key).copied().unwrap_or(0);
            if count >= MAX_ERRORS_PER_DAY_PER_FINGERPRINT {
                return false;
            }
            inner
                .persist
                .error_counts
                .insert(key, count.saturating_add(1));
            let data_dir = inner.data_dir.clone();
            save_persist_state(&data_dir, &inner.persist);
            push_event_locked(&mut inner, now_ms, today, clean);
            inner.queue.len() >= IMMEDIATE_FLUSH_THRESHOLD
        };
        if should_notify {
            self.notify.notify_one();
        }
        true
    }

    pub fn track_features(&self, counts: &BTreeMap<String, u32>) {
        if !self.is_enabled() || counts.is_empty() {
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for (raw_key, delta) in counts {
            if *delta == 0 {
                continue;
            }
            let key = sanitize_key_token(raw_key, 48);
            if key.is_empty() {
                continue;
            }
            if !inner.feature_counts.contains_key(&key)
                && inner.feature_counts.len() >= types::MAX_FEATURE_KEYS
            {
                continue;
            }
            let entry = inner.feature_counts.entry(key).or_insert(0);
            *entry = entry.saturating_add(*delta);
        }
    }

    pub fn flush_feature_usage_to_queue(&self) -> bool {
        if !self.is_enabled() {
            return false;
        }
        let now_ms = now_millis();
        let today = utc_day_from_millis(now_ms);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.feature_counts.is_empty() {
            return false;
        }
        let counts = std::mem::take(&mut inner.feature_counts);
        let event = TelemetryEvent::FeatureUsage(FeatureUsageEvent { counts }).sanitized();
        push_event_locked(&mut inner, now_ms, today, event);
        true
    }

    pub async fn flush_once(&self) -> FlushOutcome {
        let Some(url) = self.endpoint_url.as_deref() else {
            return FlushOutcome::Noop;
        };
        if !self.is_enabled() {
            return FlushOutcome::Noop;
        }
        let now_ms = now_millis();
        let (payload, sent_count) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.queue.is_empty() || now_ms < inner.next_retry_after_ms {
                return if inner.queue.is_empty() {
                    FlushOutcome::Noop
                } else {
                    FlushOutcome::Deferred
                };
            }
            let batch_id = inner
                .pending_batch_id
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            inner.pending_batch_id = Some(batch_id.clone());
            let selected = select_batch(
                &inner.queue,
                &batch_id,
                &inner.installation_id,
                &self.app_version,
                now_ms,
            );
            if selected.1 == 0 {
                // 单条超过 30 KiB 上限，丢弃首条损坏超长记录避免卡死整条队列
                inner.queue.remove(0);
                inner.pending_batch_id = None;
                let data_dir = inner.data_dir.clone();
                let queue_copy = inner.queue.clone();
                save_queue(&data_dir, &queue_copy);
                return FlushOutcome::RejectedClient(1);
            }
            selected
        };

        let Ok(body) = serde_json::to_vec(&payload) else {
            return FlushOutcome::RejectedClient(0);
        };
        let client = self.http.read().unwrap_or_else(|e| e.into_inner()).clone();
        let resp = client
            .post(url)
            .timeout(REQUEST_TIMEOUT)
            .header(reqwest::header::USER_AGENT, &self.user_agent)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await;

        match resp {
            Ok(res) if res.status().is_success() => {
                self.complete_batch(sent_count);
                FlushOutcome::Sent(sent_count)
            }
            Ok(res) if res.status().as_u16() == 400 => {
                // Schema 校验拒绝属于不可重放的脏负载，按批移除以免卡死
                tracing::debug!(status = %res.status(), "遥测服务端拒绝批次，已丢弃");
                self.complete_batch(sent_count);
                FlushOutcome::RejectedClient(sent_count)
            }
            Ok(res) => {
                tracing::debug!(status = %res.status(), "遥测上报暂未成功，等待退避重试");
                self.record_backoff(now_millis());
                FlushOutcome::Deferred
            }
            Err(err) => {
                tracing::debug!(%err, "遥测上报网络失败，等待退避重试");
                self.record_backoff(now_millis());
                FlushOutcome::Deferred
            }
        }
    }

    pub async fn run_background_loop(self: Arc<Self>) {
        let mut flush_tick = tokio::time::interval(FLUSH_INTERVAL);
        flush_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        flush_tick.tick().await;

        let mut feature_tick = tokio::time::interval(FEATURE_FLUSH_INTERVAL);
        feature_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        feature_tick.tick().await;

        loop {
            tokio::select! {
                _ = self.notify.notified() => {
                    let outcome = self.flush_once().await;
                    tracing::trace!(?outcome, "遥测达到批量阈值触发上报");
                }
                _ = flush_tick.tick() => {
                    let outcome = self.flush_once().await;
                    tracing::trace!(?outcome, "遥测定时批量上报");
                }
                _ = feature_tick.tick() => {
                    self.flush_feature_usage_to_queue();
                    let outcome = self.flush_once().await;
                    tracing::trace!(?outcome, "遥测长会话功能统计上报");
                }
            }
        }
    }

    pub async fn flush_on_exit(&self, timeout: Duration) {
        if !self.is_enabled() {
            return;
        }
        self.flush_feature_usage_to_queue();
        if self.endpoint_url.is_none() {
            return;
        }
        // 允许绕过单次退避冷却尝试退出前的最后一次限时上报，超时静默结束
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.next_retry_after_ms = 0;
        }
        if tokio::time::timeout(timeout, self.flush_once())
            .await
            .is_err()
        {
            tracing::debug!("退出前限时遥测上报超时，留待下次启动补发");
        }
    }

    pub fn queued_len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .queue
            .len()
    }

    /// Rust `panic` 同步落盘入口（只用原子布尔判断，不抢互斥锁）。
    pub fn record_panic_sync(
        data_dir: &Path,
        enabled: &AtomicBool,
        app_version: &str,
        panic_text: &str,
    ) {
        if !enabled.load(Ordering::Relaxed) {
            return;
        }
        if let Err(err) = append_panic_line_sync(data_dir, app_version, panic_text) {
            eprintln!("遥测写入崩溃队列失败：{err}");
        }
    }

    fn complete_batch(&self, count: usize) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let drop_n = count.min(inner.queue.len());
        inner.queue.drain(..drop_n);
        inner.pending_batch_id = None;
        inner.failure_streak = 0;
        inner.next_retry_after_ms = 0;
        let data_dir = inner.data_dir.clone();
        let queue_copy = inner.queue.clone();
        save_queue(&data_dir, &queue_copy);
    }

    fn record_backoff(&self, now_ms: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let idx = inner
            .failure_streak
            .min(BACKOFF_STEPS_MS.len().saturating_sub(1));
        inner.next_retry_after_ms = now_ms.saturating_add(BACKOFF_STEPS_MS[idx]);
        inner.failure_streak = inner.failure_streak.saturating_add(1);
    }
}

fn push_event_locked(inner: &mut Inner, now_ms: u64, day: String, event: TelemetryEvent) {
    inner.queue.push(QueuedEvent {
        event_id: Uuid::new_v4().to_string(),
        occurred_at: now_ms,
        day,
        event,
    });
    prune_queue(&mut inner.queue, now_ms);
    let data_dir = inner.data_dir.clone();
    let queue_copy = inner.queue.clone();
    save_queue(&data_dir, &queue_copy);
}

fn select_batch(
    queue: &[QueuedEvent],
    batch_id: &str,
    installation_id: &str,
    app_version: &str,
    sent_at: u64,
) -> (BatchPayload, usize) {
    let mut chosen = Vec::new();
    for ev in queue.iter().take(BATCH_LIMIT) {
        chosen.push(ev.clone());
        let candidate = BatchPayload {
            schema_version: TELEMETRY_SCHEMA_VERSION,
            batch_id: batch_id.to_owned(),
            installation_id: installation_id.to_owned(),
            app_version: app_version.to_owned(),
            sent_at,
            events: chosen.clone(),
        };
        let encoded_len = serde_json::to_vec(&candidate).map_or(usize::MAX, |v| v.len());
        if encoded_len > BATCH_MAX_BYTES {
            chosen.pop();
            break;
        }
    }
    let count = chosen.len();
    let payload = BatchPayload {
        schema_version: TELEMETRY_SCHEMA_VERSION,
        batch_id: batch_id.to_owned(),
        installation_id: installation_id.to_owned(),
        app_version: app_version.to_owned(),
        sent_at,
        events: chosen,
    };
    (payload, count)
}

fn normalize_batch_endpoint(raw: Option<&str>, allow_http_for_test: bool) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let validated = if allow_http_for_test
        && (trimmed.starts_with("http://127.0.0.1:") || trimmed.starts_with("http://localhost:"))
    {
        trimmed.trim_end_matches('/').to_owned()
    } else {
        validate_public_https_url(trimmed)?
    };
    if validated.ends_with("/v1/batch") {
        Some(validated)
    } else {
        Some(format!("{}/v1/batch", validated.trim_end_matches('/')))
    }
}
