//! 安装版与便携版的更新检查及安装版签名升级。前端只能选择已检查到的版本。

use std::cmp::Ordering;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_updater::{Config, Error, Update, UpdaterExt};

use crate::error::AppError;
use crate::events::emit;
use crate::state::AppState;
use crate::updates_telemetry::{
    DownloadWatchdog, SelfUpdateTransferReport, WatchdogTrip, record_feed_check_counts,
    record_self_update_transfer, record_speed_sample,
};

/// 检查更新依次读这三份清单：官网、同一份网站在 pages.dev 上的地址、GitHub。
/// 清单从哪里读到，更新包就从哪里下载；签名只认安装包本身，跟下载地址无关。
/// 发布构建写进配置的 endpoints 必须和这里一字不差、顺序相同，否则正式版不开自动更新。
const RELEASE_FEEDS: [&str; 3] = [
    "https://lumilauncher.org/download/latest.json",
    "https://lumilauncher.pages.dev/download/latest-pages.json",
    "https://github.com/kokoa-77/LumiLauncher/releases/latest/download/latest.json",
];

/// 单源清单检查超时。并发同时向全部源发出，取最高版本并保留候选优先级。
const CHECK_FEED_TIMEOUT: Duration = Duration::from_secs(12);

/// 下载更新包的总时长上限：从发出请求算到下完，不是「多久没收到数据」。
/// 2 分钟时 13 MB 的安装包要 110 KB/s 以上才下得完，国内直连 GitHub 经常不够。
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum UpdateMode {
    Installed,
    Portable,
    Disabled,
}

impl UpdateMode {
    const fn can_check(self) -> bool {
        matches!(self, Self::Installed | Self::Portable)
    }

    const fn can_install(self) -> bool {
        matches!(self, Self::Installed)
    }
}

pub struct Updates {
    mode: UpdateMode,
    endpoints: Vec<tauri::Url>,
    operation: tokio::sync::Mutex<()>,
    pending: Mutex<Vec<Update>>,
}

fn supports_in_app_update() -> bool {
    let bundle = tauri::utils::platform::bundle_type();
    if cfg!(windows) {
        bundle == Some(tauri::utils::config::BundleType::Nsis)
    } else if cfg!(target_os = "macos") {
        bundle == Some(tauri::utils::config::BundleType::App)
    } else if cfg!(target_os = "linux") {
        bundle == Some(tauri::utils::config::BundleType::AppImage)
    } else {
        false
    }
}

impl Updates {
    pub fn new(app: &tauri::App, portable: bool) -> Self {
        let (mode, endpoints) = if portable {
            (UpdateMode::Portable, Vec::new())
        } else if supports_in_app_update()
            && let Some(config) = app
                .config()
                .plugins
                .0
                .get("updater")
                .and_then(|value| serde_json::from_value::<Config>(value.clone()).ok())
                .filter(|config| permitted(config, &app.config().identifier))
        {
            (UpdateMode::Installed, config.endpoints)
        } else {
            (UpdateMode::Disabled, Vec::new())
        };
        Self {
            mode,
            endpoints,
            operation: tokio::sync::Mutex::new(()),
            pending: Mutex::default(),
        }
    }

    fn enabled(&self) -> Result<(), AppError> {
        if self.mode.can_install() {
            Ok(())
        } else {
            Err(AppError::new(
                "updates.unavailable",
                "此版本未启用安装版自动更新",
            ))
        }
    }

    fn check_enabled(&self) -> Result<(), AppError> {
        if self.mode.can_check() {
            Ok(())
        } else {
            Err(AppError::new(
                "updates.unavailable",
                "此版本未启用安装版自动更新",
            ))
        }
    }
}

fn permitted(config: &Config, identifier: &str) -> bool {
    if config.pubkey.trim().is_empty()
        || !config.require_signed_version
        || config.allow_downgrades
        || config.dangerous_accept_invalid_certs
        || config.dangerous_accept_invalid_hostnames
    {
        return false;
    }
    if !config.dangerous_insecure_transport_protocol
        && config
            .endpoints
            .iter()
            .map(|endpoint| endpoint.as_str())
            .eq(RELEASE_FEEDS)
    {
        return true;
    }
    // 真机验收用单独的调试安装标识，不改变系统证书和正式发布版的传输配置。
    let [endpoint] = config.endpoints.as_slice() else {
        return false;
    };
    cfg!(debug_assertions)
        && identifier == "com.lumilauncher.devqa"
        && config.dangerous_insecure_transport_protocol
        && endpoint.scheme() == "http"
        && endpoint.host_str() == Some("127.0.0.1")
        && endpoint.port().is_some()
        && endpoint.username().is_empty()
        && endpoint.password().is_none()
}

#[derive(Clone, Debug, Serialize, specta::Type)]
pub struct UpdateOffer {
    version: String,
    notes: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, specta::Type, tauri_specta::Event)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    downloaded: f64,
    total: Option<f64>,
    bytes_per_sec: Option<f64>,
    source_host: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PortableManifest {
    version: String,
    #[serde(default)]
    notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreId {
    Numeric(u64),
    Alpha(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::Alpha(_)) => Ordering::Less,
            (Self::Alpha(_), Self::Numeric(_)) => Ordering::Greater,
            (Self::Alpha(a), Self::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<PreId>,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_decimal_part(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse::<u64>().ok()
}

fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let no_build = rest.split_once('+').map_or(rest, |(left, _)| left);
    let (core, pre_str) = match no_build.split_once('-') {
        Some((core, pre)) => {
            if pre.is_empty() {
                return None;
            }
            (core, Some(pre))
        }
        None => (no_build, None),
    };
    let mut parts = core.split('.');
    let major = parse_decimal_part(parts.next()?)?;
    let minor = parse_decimal_part(parts.next()?)?;
    let patch = parse_decimal_part(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    let mut pre = Vec::new();
    if let Some(p) = pre_str {
        for seg in p.split('.') {
            if seg.is_empty() || !seg.is_ascii() {
                return None;
            }
            if seg.bytes().all(|b| b.is_ascii_digit()) {
                pre.push(PreId::Numeric(seg.parse::<u64>().ok()?));
            } else {
                pre.push(PreId::Alpha(seg.to_owned()));
            }
        }
    }
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

fn compare_semver(a: &str, b: &str) -> Option<Ordering> {
    Some(parse_semver(a)?.cmp(&parse_semver(b)?))
}

/// 汇聚并发多源检查结果：
/// 1) 只要任一源给出更高版本，按 SemVer 选最高版本，并保留所有提供该版本的源（按原始优先级排列）；
/// 2) 无更高版本但至少一个源确认已是最新（`Ok(None)`），则判定无需更新；
/// 3) 仅当全部源均失败时才返回错误。
fn select_best_version_candidates<T, E>(
    outcomes: Vec<(usize, Result<Option<T>, E>)>,
    version_of: impl Fn(&T) -> &str,
) -> Result<Option<Vec<T>>, Vec<(usize, E)>> {
    let mut candidates: Vec<(usize, SemVer, T)> = Vec::new();
    let mut errors: Vec<(usize, E)> = Vec::new();
    let mut saw_none = false;

    for (idx, outcome) in outcomes {
        match outcome {
            Ok(Some(item)) => {
                if let Some(ver) = parse_semver(version_of(&item)) {
                    candidates.push((idx, ver, item));
                } else {
                    tracing::warn!(
                        feed_idx = idx,
                        version = version_of(&item),
                        "更新源返回了无法解析的版本号，已忽略"
                    );
                }
            }
            Ok(None) => saw_none = true,
            Err(err) => errors.push((idx, err)),
        }
    }

    if let Some(best_ver) = candidates.iter().map(|(_, ver, _)| ver).max().cloned() {
        let mut best: Vec<(usize, T)> = candidates
            .into_iter()
            .filter(|(_, ver, _)| *ver == best_ver)
            .map(|(idx, _, item)| (idx, item))
            .collect();
        best.sort_by_key(|(idx, _)| *idx);
        return Ok(Some(best.into_iter().map(|(_, item)| item).collect()));
    }

    if saw_none {
        return Ok(None);
    }

    errors.sort_by_key(|(idx, _)| *idx);
    Err(errors)
}

#[tauri::command]
#[specta::specta]
pub fn updates_mode(updates: State<'_, Updates>) -> UpdateMode {
    updates.mode
}

#[tauri::command]
#[specta::specta]
pub async fn updates_check(
    app: AppHandle,
    updates: State<'_, Updates>,
    state: State<'_, AppState>,
) -> Result<Option<UpdateOffer>, AppError> {
    updates.check_enabled()?;
    let _guard = updates.operation.try_lock().map_err(|_| in_progress())?;
    state.refresh_proxy_if_changed();

    match updates.mode {
        UpdateMode::Installed => check_installed_feeds(&app, &updates, &state).await,
        UpdateMode::Portable => check_portable_feeds(&app, &updates, &state).await,
        UpdateMode::Disabled => Err(AppError::new(
            "updates.unavailable",
            "此版本未启用安装版自动更新",
        )),
    }
}

async fn check_installed_feeds(
    app: &AppHandle,
    updates: &Updates,
    state: &AppState,
) -> Result<Option<UpdateOffer>, AppError> {
    if updates.endpoints.is_empty() {
        return Err(AppError::new(
            "updates.unavailable",
            "此版本未启用安装版自动更新",
        ));
    }

    let mut set = tokio::task::JoinSet::new();
    for (idx, endpoint) in updates.endpoints.iter().cloned().enumerate() {
        let app_handle = app.clone();
        let doh = state.doh.clone();
        let host = feed_host_label(endpoint.as_str());
        set.spawn(async move {
            let app_for_client = app_handle.clone();
            let result = async {
                let updater = app_handle
                    .updater_builder()
                    .endpoints(vec![endpoint])?
                    .timeout(CHECK_FEED_TIMEOUT)
                    .configure_client(move |builder| {
                        let app_state = app_for_client.state::<AppState>();
                        let proxy = app_state.settings.get().download.proxy;
                        let snap = app_state.proxy_watcher.snapshot();
                        launcher_core::net::apply_transport_policy(
                            builder,
                            doh.clone(),
                            &proxy,
                            Some(&snap),
                        )
                    })
                    .build()?;
                updater.check().await
            }
            .await;

            match result {
                Ok(maybe_update) => (idx, Ok(maybe_update)),
                Err(err) => {
                    let subcode = classify_updater_error_code(&err);
                    tracing::warn!(host = %host, code = subcode, error = %err, "更新源检查失败");
                    (idx, Err((host, subcode)))
                }
            }
        });
    }

    let mut outcomes = Vec::with_capacity(updates.endpoints.len());
    while let Some(joined) = set.join_next().await {
        if let Ok(item) = joined {
            outcomes.push(item);
        }
    }

    let feed_checks: Vec<(&str, bool)> = outcomes
        .iter()
        .map(|(idx, res)| (updates.endpoints[*idx].as_str(), res.is_ok()))
        .collect();
    record_feed_check_counts(state, &feed_checks);

    match select_best_version_candidates(outcomes, |u| u.version.as_str()) {
        Ok(Some(mut best)) => {
            for candidate in &mut best {
                candidate.timeout = Some(DOWNLOAD_TIMEOUT);
            }
            let offer = UpdateOffer {
                version: best.first().map(|u| u.version.clone()).unwrap_or_default(),
                notes: best
                    .iter()
                    .find_map(|u| u.body.as_ref().filter(|b| !b.trim().is_empty()))
                    .map(|notes| notes.chars().take(1200).collect()),
            };
            *updates
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = best;
            track_update_feature(state, "update_check_found");
            Ok(Some(offer))
        }
        Ok(None) => {
            updates
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clear();
            track_update_feature(state, "update_check_current");
            Ok(None)
        }
        Err(errors) => {
            updates
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clear();
            track_update_feature(state, "update_check_err");
            let summary = format_feed_error_summary(&errors);
            tracing::warn!(summary = %summary, "所有更新源均检查失败");
            state.telemetry.record_error(
                "updates",
                "updates_check",
                "updates.check_failed",
                &summary,
            );
            Err(AppError::new(
                "updates.check_failed",
                "无法检查更新，请稍后重试",
            ))
        }
    }
}

async fn check_portable_feeds(
    app: &AppHandle,
    updates: &Updates,
    state: &AppState,
) -> Result<Option<UpdateOffer>, AppError> {
    updates
        .pending
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();

    let current_version = app.package_info().version.to_string();
    let client = state.http_client();
    let mut set = tokio::task::JoinSet::new();

    for (idx, &feed) in RELEASE_FEEDS.iter().enumerate() {
        let client = client.clone();
        let current = current_version.clone();
        let host = feed_host_label(feed);
        set.spawn(async move {
            let outcome = tokio::time::timeout(
                CHECK_FEED_TIMEOUT,
                launcher_core::net::get_json::<PortableManifest>(&client, &[feed.to_owned()]),
            )
            .await;

            match outcome {
                Ok(Ok(manifest)) => {
                    if compare_semver(&manifest.version, &current) == Some(Ordering::Greater) {
                        (idx, Ok(Some(manifest)))
                    } else {
                        (idx, Ok(None))
                    }
                }
                Ok(Err(err)) => {
                    let subcode = classify_http_error_code(&err);
                    tracing::warn!(host = %host, code = subcode, error = %err, "便携版更新源检查失败");
                    (idx, Err((host, subcode)))
                }
                Err(_) => {
                    tracing::warn!(host = %host, code = "updates.timeout", "便携版更新源检查超时");
                    (idx, Err((host, "updates.timeout")))
                }
            }
        });
    }

    let mut outcomes = Vec::with_capacity(RELEASE_FEEDS.len());
    while let Some(joined) = set.join_next().await {
        if let Ok(item) = joined {
            outcomes.push(item);
        }
    }

    let feed_checks: Vec<(&str, bool)> = outcomes
        .iter()
        .map(|(idx, res)| (RELEASE_FEEDS[*idx], res.is_ok()))
        .collect();
    record_feed_check_counts(state, &feed_checks);

    match select_best_version_candidates(outcomes, |m| m.version.as_str()) {
        Ok(Some(best)) => {
            let offer = UpdateOffer {
                version: best.first().map(|m| m.version.clone()).unwrap_or_default(),
                notes: best
                    .iter()
                    .find_map(|m| m.notes.as_ref().filter(|b| !b.trim().is_empty()))
                    .map(|notes| notes.chars().take(1200).collect()),
            };
            track_update_feature(state, "update_check_found");
            Ok(Some(offer))
        }
        Ok(None) => {
            track_update_feature(state, "update_check_current");
            Ok(None)
        }
        Err(errors) => {
            track_update_feature(state, "update_check_err");
            let summary = format_feed_error_summary(&errors);
            tracing::warn!(summary = %summary, "便携版所有更新源均检查失败");
            state.telemetry.record_error(
                "updates",
                "updates_check_portable",
                "updates.check_failed",
                &summary,
            );
            Err(AppError::new(
                "updates.check_failed",
                "无法检查更新，请稍后重试",
            ))
        }
    }
}

#[tauri::command]
#[specta::specta]
pub async fn updates_install(
    app: AppHandle,
    updates: State<'_, Updates>,
    state: State<'_, AppState>,
    version: String,
) -> Result<(), AppError> {
    updates.enabled()?;
    let _guard = updates.operation.try_lock().map_err(|_| in_progress())?;
    if state
        .sessions
        .when_idle(|| state.jobs.when_idle(|| ()))
        .flatten()
        .is_none()
    {
        return Err(activity_error());
    }
    state.refresh_proxy_if_changed();

    let candidates: Vec<Update> = updates
        .pending
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .filter(|update| update.version == version)
        .cloned()
        .collect();
    if candidates.is_empty() {
        return Err(AppError::new(
            "updates.recheck",
            "更新信息已变化，请重新检查更新",
        ));
    }

    let total_candidates = candidates.len();
    let mut download_errors: Vec<(usize, (String, &'static str))> = Vec::new();
    let mut downloaded_package: Option<(Update, Vec<u8>)> = None;

    for (attempt_idx, candidate) in candidates.into_iter().enumerate() {
        let has_fallback = attempt_idx + 1 < total_candidates;
        let download_url = candidate.download_url.to_string();
        let host = feed_host_label(&download_url);
        emit(
            &app,
            UpdateProgress {
                downloaded: 0.0,
                total: None,
                bytes_per_sec: None,
                source_host: Some(host.clone()),
            },
        );

        let attempt_started = Instant::now();
        let downloaded_atomic = Arc::new(AtomicU64::new(0));
        let downloaded_cb = downloaded_atomic.clone();
        let last_emit = Mutex::new(None::<Instant>);
        let speed_window = Mutex::new(VecDeque::<(Instant, u64)>::from([(attempt_started, 0u64)]));
        let host_for_emit = host.clone();

        let outcome = download_with_watchdog(
            &candidate,
            has_fallback,
            attempt_started,
            &downloaded_atomic,
            |chunk, total| {
                let next = downloaded_cb
                    .fetch_add(chunk as u64, AtomicOrdering::Relaxed)
                    .saturating_add(chunk as u64);
                let now = Instant::now();
                let bps = record_speed_sample(
                    &mut speed_window.lock().unwrap_or_else(|e| e.into_inner()),
                    now,
                    next,
                );
                let mut emit_guard = last_emit.lock().unwrap_or_else(|e| e.into_inner());
                if emit_guard
                    .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(100))
                    || total.is_some_and(|total| next >= total)
                {
                    *emit_guard = Some(now);
                    drop(emit_guard);
                    emit(
                        &app,
                        UpdateProgress {
                            downloaded: next as f64,
                            total: total.map(|size| size as f64),
                            bytes_per_sec: bps,
                            source_host: Some(host_for_emit.clone()),
                        },
                    );
                }
            },
        )
        .await;

        let elapsed_ms = u32::try_from(attempt_started.elapsed().as_millis()).unwrap_or(u32::MAX);
        let retries = u32::try_from(attempt_idx).unwrap_or(u32::MAX);

        match outcome {
            CandidateDownloadOutcome::Finished(Ok(bytes)) => {
                let byte_len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                record_self_update_transfer(
                    &state,
                    SelfUpdateTransferReport {
                        url: &download_url,
                        host: &host,
                        bytes: byte_len,
                        duration_ms: elapsed_ms,
                        retries,
                        hash_mismatches: 0,
                        success: true,
                        error_code: "",
                        http_status: None,
                        root_cause: "",
                        watchdog_trip: None,
                    },
                );
                if attempt_idx > 0 {
                    track_update_feature(&state, "update_download_fallback");
                }
                downloaded_package = Some((candidate, bytes));
                break;
            }
            CandidateDownloadOutcome::Tripped(trip) => {
                let subcode = trip.error_code();
                let bytes_done = downloaded_atomic.load(AtomicOrdering::Relaxed);
                tracing::warn!(
                    host = %host,
                    code = subcode,
                    downloaded = bytes_done,
                    elapsed_ms,
                    "更新包下载停滞或过慢，主动熔断并切换下一源"
                );
                record_self_update_transfer(
                    &state,
                    SelfUpdateTransferReport {
                        url: &download_url,
                        host: &host,
                        bytes: bytes_done,
                        duration_ms: elapsed_ms,
                        retries,
                        hash_mismatches: 0,
                        success: false,
                        error_code: subcode,
                        http_status: None,
                        root_cause: trip.root_cause(),
                        watchdog_trip: Some(trip),
                    },
                );
                download_errors.push((attempt_idx, (host, subcode)));
            }
            CandidateDownloadOutcome::Finished(Err(error)) => {
                let subcode = classify_updater_error_code(&error);
                let sig_err = is_signature_error(&error);
                let http_status = match &error {
                    Error::Reqwest(e) => e.status().map(|s| s.as_u16()),
                    _ => None,
                };
                let bytes_done = downloaded_atomic.load(AtomicOrdering::Relaxed);
                record_self_update_transfer(
                    &state,
                    SelfUpdateTransferReport {
                        url: &download_url,
                        host: &host,
                        bytes: bytes_done,
                        duration_ms: elapsed_ms,
                        retries,
                        hash_mismatches: u32::from(sig_err),
                        success: false,
                        error_code: subcode,
                        http_status,
                        root_cause: updater_root_cause(&error),
                        watchdog_trip: None,
                    },
                );
                if sig_err {
                    let summary = format!("{host}:{subcode}");
                    tracing::error!(host = %host, error = %error, "更新包签名或版本校验失败，安装已取消");
                    state.telemetry.record_error(
                        "updates",
                        "updates_install",
                        "updates.signature_invalid",
                        &summary,
                    );
                    return Err(download_error(error));
                }
                tracing::warn!(host = %host, code = subcode, error = %error, "更新包下载失败，准备回退下一源");
                download_errors.push((attempt_idx, (host, subcode)));
            }
        }
    }

    let Some((winning_update, bytes)) = downloaded_package else {
        let summary = format_feed_error_summary(&download_errors);
        state.telemetry.record_error(
            "updates",
            "updates_install",
            "updates.download_failed",
            &summary,
        );
        return Err(AppError::new(
            "updates.download_failed",
            "下载更新失败，请稍后重试",
        ));
    };

    if state
        .sessions
        .when_idle(|| state.jobs.when_idle(|| ()))
        .flatten()
        .is_none()
    {
        return Err(activity_error());
    }

    // 异步释放联机守护进程与刷盘遥测，避免 Windows 覆盖安装时残留子进程句柄锁定。
    state.link.shutdown(Duration::from_secs(2)).await;
    track_update_feature(&state, "update_install_handoff");
    state.telemetry.flush_feature_usage_to_queue();
    state.telemetry.flush_on_exit(Duration::from_secs(1)).await;

    state
        .sessions
        .when_idle(|| state.jobs.when_idle(|| winning_update.install(bytes)))
        .flatten()
        .ok_or_else(activity_error)?
        .map_err(|error| {
            let subcode = classify_updater_error_code(&error);
            tracing::error!(code = subcode, error = %error, "启动更新安装程序失败");
            state.telemetry.record_error(
                "updates",
                "updates_install",
                "updates.install_failed",
                subcode,
            );
            AppError::new("updates.install_failed", "无法启动更新安装程序，请重试")
        })
}

fn in_progress() -> AppError {
    AppError::new("updates.running", "已有更新操作正在进行")
}

fn activity_error() -> AppError {
    AppError::new("updates.app_busy", "请在游戏退出、其他任务完成后再安装更新")
}

fn download_error(error: Error) -> AppError {
    if is_signature_error(&error) {
        AppError::new(
            "updates.signature_invalid",
            "更新签名或版本验证失败，安装已取消",
        )
    } else {
        AppError::new("updates.download_failed", "下载更新失败，请稍后重试")
    }
}

enum CandidateDownloadOutcome {
    Finished(tauri_plugin_updater::Result<Vec<u8>>),
    Tripped(WatchdogTrip),
}

async fn download_with_watchdog<F>(
    candidate: &Update,
    has_fallback: bool,
    started_at: Instant,
    downloaded_atomic: &AtomicU64,
    on_chunk: F,
) -> CandidateDownloadOutcome
where
    F: FnMut(usize, Option<u64>),
{
    let mut watchdog = DownloadWatchdog::new(started_at, has_fallback);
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
                if let Some(trip) = watchdog.observe(Instant::now(), bytes) {
                    return CandidateDownloadOutcome::Tripped(trip);
                }
            }
        }
    }
}

fn updater_root_cause(error: &Error) -> &'static str {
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

fn is_signature_error(error: &Error) -> bool {
    matches!(
        error,
        Error::Minisign(_)
            | Error::Base64(_)
            | Error::SignatureUtf8(_)
            | Error::MissingSignedVersion
            | Error::SignedVersionMismatch { .. }
    )
}

fn classify_updater_error_code(error: &Error) -> &'static str {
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

fn classify_http_error_code(error: &launcher_core::net::HttpError) -> &'static str {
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

fn feed_host_label(url: &str) -> String {
    launcher_core::net::url_host(url).unwrap_or_else(|| "unknown".to_owned())
}

fn format_feed_error_summary(errors: &[(usize, (String, &'static str))]) -> String {
    errors
        .iter()
        .map(|(_, (host, code))| format!("{host}:{code}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn track_update_feature(state: &AppState, key: &str) {
    let counts = std::collections::BTreeMap::from([(key.to_owned(), 1u32)]);
    state.telemetry.track_features(&counts);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed_config(endpoints: &[&str]) -> Config {
        Config {
            pubkey: "test key".to_owned(),
            require_signed_version: true,
            endpoints: endpoints.iter().map(|url| url.parse().unwrap()).collect(),
            ..Config::default()
        }
    }

    #[test]
    fn only_the_production_feeds_or_the_isolated_debug_install_are_enabled() {
        let mut config = signed_config(&RELEASE_FEEDS);
        assert!(permitted(&config, "com.lumilauncher.lumi"));
        config.allow_downgrades = true;
        assert!(!permitted(&config, "com.lumilauncher.lumi"));
        config.allow_downgrades = false;
        config.require_signed_version = false;
        assert!(!permitted(&config, "com.lumilauncher.lumi"));
        config.require_signed_version = true;
        config.dangerous_insecure_transport_protocol = true;
        assert!(!permitted(&config, "com.lumilauncher.lumi"));
        config.endpoints = vec!["http://127.0.0.1:1625/latest.json".parse().unwrap()];
        assert!(!permitted(&config, "com.lumilauncher.lumi"));
        assert_eq!(
            permitted(&config, "com.lumilauncher.devqa"),
            cfg!(debug_assertions)
        );
    }

    #[test]
    fn the_feed_list_must_match_exactly_and_in_order() {
        let [site, pages, github] = RELEASE_FEEDS;
        for endpoints in [
            vec![github],
            vec![pages, site, github],
            vec![site, pages],
            vec![site, pages, github, "https://example.com/latest.json"],
            vec![
                "http://lumilauncher.org/download/latest.json",
                pages,
                github,
            ],
        ] {
            assert!(
                !permitted(&signed_config(&endpoints), "com.lumilauncher.lumi"),
                "{endpoints:?}"
            );
        }
    }

    #[test]
    fn release_builds_list_the_same_feeds_in_the_same_order() {
        for (file, text, count) in [
            (
                "release.yml",
                include_str!("../../../.github/workflows/release.yml"),
                4,
            ),
            (
                "New-TauriReleaseConfig.ps1",
                include_str!("../../../scripts/release/New-TauriReleaseConfig.ps1"),
                1,
            ),
        ] {
            let lists: Vec<Vec<&str>> = text
                .match_indices("endpoints")
                .map(|(start, _)| {
                    let rest = &text[start..];
                    let end = rest.find([']', ')']).unwrap_or(rest.len());
                    rest[..end]
                        .split(['"', '\''])
                        .filter(|part| part.starts_with("https://"))
                        .collect()
                })
                .collect();
            assert_eq!(lists.len(), count, "{file}");
            for list in lists {
                assert_eq!(list, RELEASE_FEEDS, "{file}");
            }
        }
    }

    #[test]
    fn slow_connections_can_still_finish_the_largest_installer() {
        // Windows 安装包的绝对上限是 22 MB；网速只有 40 KB/s 时也要在超时前下完。
        const LARGEST_INSTALLER_BYTES: u64 = 22_000_000;
        const SLOW_BYTES_PER_SECOND: u64 = 40_000;
        assert!(
            DOWNLOAD_TIMEOUT.as_secs() >= LARGEST_INSTALLER_BYTES / SLOW_BYTES_PER_SECOND,
            "{DOWNLOAD_TIMEOUT:?}"
        );
    }

    #[test]
    fn semver_parsing_and_precedence_handle_v_prefix_and_prerelease() {
        use std::cmp::Ordering;

        assert_eq!(compare_semver("0.10.10", "0.10.3"), Some(Ordering::Greater));
        assert_eq!(compare_semver("v0.10.3", "0.10.3"), Some(Ordering::Equal));
        assert_eq!(
            compare_semver("0.10.3", "0.10.3-rc.1"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_semver("0.10.3-alpha.2", "0.10.3-alpha.10"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_semver("0.10.3+build1", "0.10.3+build2"),
            Some(Ordering::Equal)
        );
        assert!(parse_semver("not-a-version").is_none());
        assert!(parse_semver("1.2").is_none());
    }

    #[test]
    fn candidate_selector_prefers_highest_semver_and_tolerates_stale_or_failed_feeds() {
        #[derive(Debug, PartialEq)]
        struct Candidate {
            feed: usize,
            ver: &'static str,
        }

        // 1) 首源命中 60s 旧缓存返回 None，二源返回旧版，三源返回最新 0.10.3；应只保留最高版本
        let stale_and_fresh: Vec<(usize, std::result::Result<Option<Candidate>, &str>)> = vec![
            (0, Ok(None)),
            (
                1,
                Ok(Some(Candidate {
                    feed: 1,
                    ver: "0.10.2",
                })),
            ),
            (
                2,
                Ok(Some(Candidate {
                    feed: 2,
                    ver: "0.10.3",
                })),
            ),
        ];
        let picked = select_best_version_candidates(stale_and_fresh, |c| c.ver)
            .unwrap()
            .unwrap();
        assert_eq!(
            picked,
            vec![Candidate {
                feed: 2,
                ver: "0.10.3"
            }]
        );

        // 2) 多源均返回同一最高版本，按原始端点优先级升序排列供下载回退
        let tied: Vec<(usize, std::result::Result<Option<Candidate>, &str>)> = vec![
            (
                2,
                Ok(Some(Candidate {
                    feed: 2,
                    ver: "0.10.3",
                })),
            ),
            (1, Err("timeout")),
            (
                0,
                Ok(Some(Candidate {
                    feed: 0,
                    ver: "0.10.3",
                })),
            ),
        ];
        let ordered = select_best_version_candidates(tied, |c| c.ver)
            .unwrap()
            .unwrap();
        assert_eq!(
            ordered,
            vec![
                Candidate {
                    feed: 0,
                    ver: "0.10.3"
                },
                Candidate {
                    feed: 2,
                    ver: "0.10.3"
                },
            ]
        );

        // 3) 首源报错但次源确认已是最新（Ok(None)），应判为已是最新而非报错
        let mixed_up_to_date: Vec<(usize, std::result::Result<Option<Candidate>, &str>)> =
            vec![(0, Err("dns hijack html")), (1, Ok(None))];
        assert!(
            select_best_version_candidates(mixed_up_to_date, |c| c.ver)
                .unwrap()
                .is_none()
        );

        // 4) 仅当全部源都返回 Err 时才报错并保留索引顺序
        let all_err: Vec<(usize, std::result::Result<Option<Candidate>, &str>)> =
            vec![(2, Err("c")), (0, Err("a"))];
        assert_eq!(
            select_best_version_candidates(all_err, |c| c.ver).unwrap_err(),
            vec![(0, "a"), (2, "c")]
        );
    }

    #[test]
    fn updater_error_classification_keeps_signature_tamper_distinct() {
        let sig_err = Error::SignedVersionMismatch {
            signed: "0.10.2".to_owned(),
            announced: "0.10.3".to_owned(),
        };
        assert!(is_signature_error(&sig_err));
        assert_eq!(
            classify_updater_error_code(&sig_err),
            "updates.signature_invalid"
        );

        let net_err = Error::Network("unexpected status 502".to_owned());
        assert!(!is_signature_error(&net_err));
        assert_eq!(classify_updater_error_code(&net_err), "updates.network");

        let json_err: serde_json::Error =
            serde_json::from_str::<serde_json::Value>("<html>").unwrap_err();
        let deser_err = Error::Serialization(json_err);
        assert!(!is_signature_error(&deser_err));
        assert_eq!(
            classify_updater_error_code(&deser_err),
            "updates.bad_manifest"
        );
    }

    #[test]
    fn mode_permissions_allow_portable_readonly_check_only() {
        assert!(UpdateMode::Installed.can_check());
        assert!(UpdateMode::Installed.can_install());
        assert!(UpdateMode::Portable.can_check());
        assert!(!UpdateMode::Portable.can_install());
        assert!(!UpdateMode::Disabled.can_check());
        assert!(!UpdateMode::Disabled.can_install());
    }
}
