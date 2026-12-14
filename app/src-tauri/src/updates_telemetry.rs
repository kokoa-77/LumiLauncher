//! 自动更新器的低速/停滞看门狗与分阶段脱敏遥测。

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

use launcher_core::net::telemetry::{
    TelemetryEvent, TransferTelemetryEvent, classify_telemetry_domain,
};
use launcher_core::net::url_host;
use tauri_plugin_updater::{Error, Update};

use crate::state::AppState;

const SPEED_SAMPLE_WINDOW: Duration = Duration::from_secs(4);
const MIN_SPEED_ELAPSED: Duration = Duration::from_millis(250);

/// 更新包下载触发熔断的原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchdogTrip {
    Stalled,
    TooSlow,
}

impl WatchdogTrip {
    pub const fn error_code(self) -> &'static str {
        match self {
            Self::Stalled => "updates.stalled",
            Self::TooSlow => "updates.too_slow",
        }
    }

    pub const fn root_cause(self) -> &'static str {
        match self {
            Self::Stalled => "Stalled",
            Self::TooSlow => "TooSlow",
        }
    }

    pub const fn feature_key(self) -> &'static str {
        match self {
            Self::Stalled => "update_dl_stalled",
            Self::TooSlow => "update_dl_too_slow",
        }
    }
}

/// 更新包下载停滞与持续低速看门狗：避免单个假死或 1 KB/s 慢源卡满 600 秒。
pub struct DownloadWatchdog {
    started_at: Instant,
    last_progress_at: Instant,
    last_bytes: u64,
    samples: VecDeque<(Instant, u64)>,
    has_fallback: bool,
    total_timeout: Duration,
    stall_timeout: Duration,
    low_speed_grace: Duration,
    low_speed_window: Duration,
    min_bytes_per_sec: u64,
}

impl DownloadWatchdog {
    pub fn new(now: Instant, has_fallback: bool, total_timeout: Duration) -> Self {
        let (stall_timeout, low_speed_grace, low_speed_window, min_bytes_per_sec) = if has_fallback
        {
            (
                Duration::from_secs(20),
                Duration::from_secs(15),
                Duration::from_secs(15),
                16 * 1024,
            )
        } else {
            // 最后一个候选源给足容忍时间；具体最低速率结合剩余字节与剩余超时动态计算
            (
                Duration::from_secs(30),
                Duration::from_secs(30),
                Duration::from_secs(30),
                4 * 1024,
            )
        };
        let mut samples = VecDeque::with_capacity(32);
        samples.push_back((now, 0));
        Self {
            started_at: now,
            last_progress_at: now,
            last_bytes: 0,
            samples,
            has_fallback,
            total_timeout,
            stall_timeout,
            low_speed_grace,
            low_speed_window,
            min_bytes_per_sec,
        }
    }

    fn effective_min_rate(&self, now: Instant, downloaded: u64, total: Option<u64>) -> f64 {
        if self.has_fallback {
            return self.min_bytes_per_sec as f64;
        }
        let Some(total_bytes) = total else {
            return (16 * 1024) as f64;
        };
        if downloaded >= total_bytes {
            return 0.0;
        }
        let remaining_bytes = total_bytes.saturating_sub(downloaded);
        let remaining_budget = self
            .total_timeout
            .saturating_sub(now.duration_since(self.started_at));
        let required_rate = if remaining_budget.is_zero() {
            f64::INFINITY
        } else {
            remaining_bytes as f64 / remaining_budget.as_secs_f64()
        };
        (required_rate * 0.8).max(self.min_bytes_per_sec as f64)
    }

    /// 每次心跳传入当前累计下载字节数与总字节数（如有），返回需要切换源的熔断原因（如有）。
    pub fn observe(
        &mut self,
        now: Instant,
        downloaded: u64,
        total: Option<u64>,
    ) -> Option<WatchdogTrip> {
        if downloaded > self.last_bytes {
            self.last_bytes = downloaded;
            self.last_progress_at = now;
        }
        self.samples.push_back((now, downloaded));
        while self.samples.len() > 2
            && let Some(&(second_ts, _)) = self.samples.get(1)
            && now.duration_since(second_ts) >= self.low_speed_window
        {
            self.samples.pop_front();
        }

        if now.duration_since(self.last_progress_at) >= self.stall_timeout {
            return Some(WatchdogTrip::Stalled);
        }

        if now.duration_since(self.started_at) >= self.low_speed_grace
            && let Some(&(anchor_ts, anchor_bytes)) = self.samples.front()
        {
            let dt = now.duration_since(anchor_ts);
            let delta = downloaded.saturating_sub(anchor_bytes);
            // 窗口内字节完全零增长交由 stall_timeout 判定为停滞；有微弱流量但长期低于阈值才触发 TooSlow
            if dt >= self.low_speed_window && delta > 0 {
                let rate = delta as f64 / dt.as_secs_f64();
                let min_rate = self.effective_min_rate(now, downloaded, total);
                if rate < min_rate {
                    return Some(WatchdogTrip::TooSlow);
                }
            }
        }

        None
    }
}

/// 基于最近 4 秒滑动窗口估算实时下载速率（bytes/s）。
pub fn record_speed_sample(
    samples: &mut VecDeque<(Instant, u64)>,
    now: Instant,
    downloaded: u64,
) -> Option<f64> {
    samples.push_back((now, downloaded));
    while samples.len() > 2
        && let Some(&(second_ts, _)) = samples.get(1)
        && now.duration_since(second_ts) >= SPEED_SAMPLE_WINDOW
    {
        samples.pop_front();
    }
    let &(anchor_ts, anchor_bytes) = samples.front()?;
    let dt = now.duration_since(anchor_ts);
    if dt < MIN_SPEED_ELAPSED || downloaded == 0 {
        return None;
    }
    Some(downloaded.saturating_sub(anchor_bytes) as f64 / dt.as_secs_f64())
}

pub fn feed_telemetry_slug(url: &str) -> &'static str {
    let host = url_host(url).unwrap_or_default();
    if host == "lumilauncher.org" || host.ends_with(".lumilauncher.org") {
        "org"
    } else if host == "lumilauncher.pages.dev" || host.ends_with(".pages.dev") {
        "pages"
    } else if host == "github.com"
        || host.ends_with(".github.com")
        || host.ends_with(".githubusercontent.com")
    {
        "github"
    } else {
        "other"
    }
}

pub fn feed_telemetry_platform(url: &str) -> &'static str {
    match feed_telemetry_slug(url) {
        "org" => "lumilauncher_org",
        "pages" => "pages_dev",
        "github" => "github",
        _ => "other",
    }
}

pub fn record_feed_check_counts(state: &AppState, items: &[(&str, bool)]) {
    if !state.telemetry.is_enabled() || items.is_empty() {
        return;
    }
    let mut counts = BTreeMap::new();
    for &(url, ok) in items {
        let slug = feed_telemetry_slug(url);
        let suffix = if ok { "ok" } else { "err" };
        let key = format!("update_check_{slug}_{suffix}");
        if crate::telemetry::is_valid_feature_key(&key) {
            *counts.entry(key).or_insert(0u32) += 1;
        }
    }
    state.telemetry.track_features(&counts);
}

pub struct SelfUpdateTransferReport<'a> {
    pub url: &'a str,
    pub host: &'a str,
    pub bytes: u64,
    pub duration_ms: u32,
    pub retries: u32,
    pub hash_mismatches: u32,
    pub success: bool,
    pub error_code: &'a str,
    pub http_status: Option<u16>,
    pub root_cause: &'a str,
    pub watchdog_trip: Option<WatchdogTrip>,
}

pub fn record_self_update_transfer(state: &AppState, report: SelfUpdateTransferReport<'_>) {
    if !state.telemetry.is_enabled() {
        return;
    }

    let slug = feed_telemetry_slug(report.url);
    let platform = feed_telemetry_platform(report.url);
    let mut counts = BTreeMap::new();
    let dl_key = format!(
        "update_dl_{slug}_{}",
        if report.success { "ok" } else { "err" }
    );
    if crate::telemetry::is_valid_feature_key(&dl_key) {
        counts.insert(dl_key, 1);
    }
    if let Some(trip) = report.watchdog_trip {
        counts.insert(trip.feature_key().to_owned(), 1);
    }
    state.telemetry.track_features(&counts);

    let avg_speed_kib_s = if report.bytes > 0 && report.duration_ms >= 200 {
        u32::try_from((report.bytes / 1024).saturating_mul(1000) / u64::from(report.duration_ms))
            .unwrap_or(u32::MAX)
    } else {
        0
    };

    let failed_domain = if report.success {
        String::new()
    } else {
        classify_telemetry_domain(report.url)
    };

    if !report.success && report.hash_mismatches == 0 {
        let summary = format!("{}:{}", report.host, report.error_code);
        state.telemetry.record_error(
            "updates",
            "updates_download_candidate",
            report.error_code,
            &summary,
        );
    }

    state
        .telemetry
        .record_event(TelemetryEvent::TransferOutcome(TransferTelemetryEvent {
            action: "self_update".to_owned(),
            platform: platform.to_owned(),
            source_policy: "officialOnly".to_owned(),
            actual_source: platform.to_owned(),
            total_files: 1,
            total_bytes: report.bytes,
            duration_ms: report.duration_ms,
            avg_speed_kib_s,
            retries: report.retries,
            hash_mismatches: report.hash_mismatches,
            segmented: false,
            success: report.success,
            error_code: if report.success {
                String::new()
            } else {
                report.error_code.to_owned()
            },
            failed_domain,
            http_status: if report.success {
                None
            } else {
                report.http_status
            },
            root_cause: if report.success {
                String::new()
            } else {
                report.root_cause.to_owned()
            },
        }));
}

pub(crate) enum CandidateDownloadOutcome {
    Finished(tauri_plugin_updater::Result<Vec<u8>>),
    Tripped(WatchdogTrip),
}

pub(crate) async fn download_with_watchdog<F>(
    candidate: &Update,
    has_fallback: bool,
    total_timeout: Duration,
    started_at: Instant,
    downloaded_atomic: &AtomicU64,
    total_atomic: &AtomicU64,
    on_chunk: F,
) -> CandidateDownloadOutcome
where
    F: FnMut(usize, Option<u64>),
{
    let mut watchdog = DownloadWatchdog::new(started_at, has_fallback, total_timeout);
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ticker.tick().await;

    let download_fut = candidate.download(on_chunk, || {});
    tokio::pin!(download_fut);

    loop {
        tokio::select! {
            res = &mut download_fut => return CandidateDownloadOutcome::Finished(res),
            _ = ticker.tick() => {
                let bytes = downloaded_atomic.load(AtomicOrdering::Relaxed);
                let total = match total_atomic.load(AtomicOrdering::Relaxed) {
                    0 => None,
                    n => Some(n),
                };
                if let Some(trip) = watchdog.observe(Instant::now(), bytes, total) {
                    return CandidateDownloadOutcome::Tripped(trip);
                }
            }
        }
    }
}

pub(crate) fn updater_root_cause(error: &Error) -> &'static str {
    if is_signature_error(error) {
        return "SignatureInvalid";
    }
    match error {
        Error::Reqwest(e) if e.is_timeout() => "Timeout",
        Error::Reqwest(e) if e.is_connect() => "ConnectFailed",
        Error::Reqwest(e) if e.status().is_some() => "HttpStatus",
        Error::Reqwest(_) | Error::Network(_) => "Network",
        Error::Io(_) => "Io",
        _ => "Other",
    }
}

pub(crate) fn is_signature_error(error: &Error) -> bool {
    matches!(
        error,
        Error::Minisign(_)
            | Error::Base64(_)
            | Error::SignatureUtf8(_)
            | Error::MissingSignedVersion
            | Error::SignedVersionMismatch { .. }
    )
}

pub(crate) fn classify_updater_error_code(error: &Error) -> &'static str {
    if is_signature_error(error) {
        return "updates.signature_invalid";
    }
    match error {
        Error::Reqwest(e) => {
            if e.is_timeout() {
                "updates.timeout"
            } else if e.is_connect() {
                "updates.connect_failed"
            } else if e.status().is_some() {
                "updates.http_status"
            } else {
                "updates.network"
            }
        }
        Error::Serialization(_) => "updates.bad_manifest",
        Error::TargetNotFound(_) | Error::TargetsNotFound(_) => "updates.target_missing",
        Error::Network(_) => "updates.network",
        Error::Io(_) => "updates.io",
        _ => "updates.other",
    }
}

pub(crate) fn classify_http_error_code(error: &launcher_core::net::HttpError) -> &'static str {
    use launcher_core::net::HttpError;
    match error {
        HttpError::Request { source, .. } => {
            if source.is_timeout() {
                "updates.timeout"
            } else if source.is_connect() {
                "updates.connect_failed"
            } else {
                "updates.network"
            }
        }
        HttpError::Status { .. } => "updates.http_status",
        HttpError::Decode { .. } => "updates.bad_manifest",
        HttpError::InvalidProxy(_) | HttpError::Build(_) => "updates.proxy_invalid",
        HttpError::AllSourcesFailed { .. } => "updates.network",
        HttpError::Cancelled => "updates.cancelled",
    }
}

pub(crate) fn feed_host_label(url: &str) -> String {
    url_host(url).unwrap_or_else(|| "unknown".to_owned())
}

pub(crate) fn format_feed_error_summary(errors: &[(usize, (String, &'static str))]) -> String {
    errors
        .iter()
        .map(|(_, (host, code))| format!("{host}:{code}"))
        .collect::<Vec<_>>()
        .join("; ")
}

pub(crate) fn track_update_feature(state: &AppState, key: &str) {
    let counts = BTreeMap::from([(key.to_owned(), 1u32)]);
    state.telemetry.track_features(&counts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watchdog_trips_on_stall_when_bytes_freeze() {
        let t0 = Instant::now();
        let timeout = Duration::from_secs(600);
        let mut wd = DownloadWatchdog::new(t0, true, timeout);
        assert_eq!(wd.observe(t0 + Duration::from_secs(1), 1024, None), None);
        assert_eq!(wd.observe(t0 + Duration::from_secs(19), 1024, None), None);
        assert_eq!(
            wd.observe(t0 + Duration::from_secs(21), 1024, None),
            Some(WatchdogTrip::Stalled)
        );
    }

    #[test]
    fn watchdog_trips_on_sustained_trickle_only_when_below_threshold() {
        let t0 = Instant::now();
        let timeout = Duration::from_secs(600);
        let mut wd = DownloadWatchdog::new(t0, true, timeout);
        // 1 KiB/s (< 16 KiB/s) after 15s grace + 15s window should trip TooSlow
        for sec in 1..=14 {
            assert_eq!(
                wd.observe(t0 + Duration::from_secs(sec), sec * 1024, None),
                None,
                "grace period at {sec}s"
            );
        }
        assert_eq!(
            wd.observe(t0 + Duration::from_secs(16), 16 * 1024, None),
            Some(WatchdogTrip::TooSlow)
        );

        // 40 KB/s steady stream on 22 MB installer must NOT trip TooSlow
        let mut slow_ok = DownloadWatchdog::new(t0, false, timeout);
        for sec in 1..=35 {
            assert_eq!(
                slow_ok.observe(
                    t0 + Duration::from_secs(sec),
                    sec * 40_000,
                    Some(22_000_000)
                ),
                None
            );
        }
    }

    #[test]
    fn last_candidate_uses_remaining_budget_without_killing_near_complete_tail() {
        let t0 = Instant::now();
        let timeout = Duration::from_secs(600);

        // 1) Last candidate with 14.3 MB (15_000_000 B) crawling at 10 KiB/s cannot finish in 600s -> trips TooSlow after 30s
        let mut doomed = DownloadWatchdog::new(t0, false, timeout);
        let mut tripped = None;
        for sec in 1..=35 {
            tripped = doomed.observe(
                t0 + Duration::from_secs(sec),
                sec * 10 * 1024,
                Some(15_000_000),
            );
            if tripped.is_some() {
                assert!(sec >= 30, "tripped before 30s grace at {sec}s");
                break;
            }
        }
        assert_eq!(tripped, Some(WatchdogTrip::TooSlow));

        // 2) Last candidate already 90% downloaded (13_500_000 / 15_000_000 B) then slowing to 15 KiB/s CAN finish -> does NOT trip
        let mut tail = DownloadWatchdog::new(t0, false, timeout);
        for sec in 1..=20 {
            let done = (sec * 675_000).min(13_500_000);
            assert_eq!(
                tail.observe(t0 + Duration::from_secs(sec), done, Some(15_000_000)),
                None
            );
        }
        for sec in 21..=55 {
            let done = 13_500_000 + (sec - 20) * 15 * 1024;
            assert_eq!(
                tail.observe(t0 + Duration::from_secs(sec), done, Some(15_000_000)),
                None
            );
        }

        // 3) Last candidate with unknown total (None) crawling at 10 KiB/s (< 16 KiB/s floor) trips TooSlow after 30s
        let mut unknown_total = DownloadWatchdog::new(t0, false, timeout);
        for sec in 1..=29 {
            assert_eq!(
                unknown_total.observe(t0 + Duration::from_secs(sec), sec * 10 * 1024, None),
                None
            );
        }
        assert_eq!(
            unknown_total.observe(t0 + Duration::from_secs(31), 31 * 10 * 1024, None),
            Some(WatchdogTrip::TooSlow)
        );
    }

    #[test]
    fn telemetry_slugs_and_feature_keys_satisfy_d1_schema() {
        assert_eq!(
            feed_telemetry_slug("https://lumilauncher.org/download/latest.json"),
            "org"
        );
        assert_eq!(
            feed_telemetry_platform("https://lumilauncher.org/download/latest.json"),
            "lumilauncher_org"
        );
        assert_eq!(
            feed_telemetry_slug("https://lumilauncher.pages.dev/download/latest-pages.json"),
            "pages"
        );
        assert_eq!(
            feed_telemetry_platform("https://lumilauncher.pages.dev/download/latest-pages.json"),
            "pages_dev"
        );
        assert_eq!(
            feed_telemetry_slug(
                "https://github.com/kokoa-77/LumiLauncher/releases/download/v0.11.0/Lumi.exe"
            ),
            "github"
        );
        assert_eq!(
            feed_telemetry_platform(
                "https://release-assets.githubusercontent.com/github-production-release-asset/foo.exe"
            ),
            "github"
        );

        for slug in ["org", "pages", "github", "other"] {
            for op in ["update_check", "update_dl"] {
                for outcome in ["ok", "err"] {
                    let key = format!("{op}_{slug}_{outcome}");
                    assert!(crate::telemetry::is_valid_feature_key(&key), "{key}");
                }
            }
        }
        assert!(crate::telemetry::is_valid_feature_key(
            WatchdogTrip::Stalled.feature_key()
        ));
        assert!(crate::telemetry::is_valid_feature_key(
            WatchdogTrip::TooSlow.feature_key()
        ));
    }
}
