//! 下载引擎：全局优先级公平信号量、内存快车道与溢出写盘、活体 SHA-1、早截断结构验尸与自愈重试。
//!
//! - 全局单例 [`DownloadEngine`]：按 [`DownloadPriority`] 保留至少 25%（≥4）快速通道槽位给交互任务；
//! - 磁盘写作与改名：`<= 1 MiB` 走 64 MiB 内存快车道算完哈希一次落盘（超限无缝溢出到 `.part`），大文件
//!   使用 `256 KiB BufWriter` 并联算活体 SHA-1（磁盘总 I/O 直降 50%），改名/删除走 6 步 Defender 退避；
//! - 安全防护：HTTP 302 逐跳自管（禁 HTTPS→HTTP 降级、不跨源泄露 `HostHeader`）、HTML 劫持首包截断、
//!   无强哈希文件执行 ZIP EOCD / JSON / XML 微秒级结构验尸、429 `Retry-After` 退避、停滞看门狗退避、
//!   以及向 [`Doh`] 回传传输握手结果触发官方互备 CDN 秒切。

use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use futures_util::{StreamExt, stream};
use reqwest::{Client, StatusCode, header};
use sha1::{Digest, Sha1};
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufWriter};
use tokio::sync::{Mutex as AsyncMutex, Notify, Semaphore};
use tokio_util::sync::CancellationToken;

use lumi_foundation::config::{
    ConcurrencyMode, DiskWriteMode, DownloadSettings, MeteredPolicy, ProxyMode, ProxySettings,
    validate_public_https_url,
};
use lumi_foundation::fs::{remove_with_win_retry, rename_with_win_retry};
use lumi_foundation::jobs::PauseControl;
use lumi_foundation::redact::Secret;

use super::diagnosis::{
    FailureDiagnosis, RootCauseKind, classify_io_error, classify_reqwest_error,
};
use super::doh::{Doh, TransportDnsAction};
use super::edge_opt::{BatchTailHedger, OfficialEdgeOptimizer, TAIL_HEDGE_MAX_FILE_BYTES};
use super::http::{
    ClientBundle, HttpError, RedirectSendError, expand_official_fallbacks,
    send_following_safe_redirects_with_if_range,
};
use super::metrics::{
    ActiveRouteKind, TransferMetricEventKind, TransferMetrics, TransferMetricsHub,
};
use super::profile::NetworkProfileStore;
use super::proxy_watch::ProxyWatcher;
use super::proxy_watch::SystemProxySnapshot;
use super::segmented::{
    self, SegmentedOutcome, can_segment, has_resumable_artifacts, header_str, parse_content_range,
};
use super::throttle::{DiskMediaDetector, DiskMediaKind, TokenBucket};
use super::{to_hex, url_host};
use lumi_foundation::hydrator::{HydrateRequest, Hydrator, NoopHydrator};

const ATTEMPTS_PER_URL: u32 = 2;
/// 带了凭据还被拒绝（401 / 403）时失败原因的开头，上层据此提示「API Key 无效或被撤销」
pub const DENIED_PREFIX: &str = "下载源拒绝了启动器的凭据";
pub(crate) const SIZE_MISMATCH: &str = "大小不对：";
pub(crate) const SHA1_MISMATCH: &str = "SHA-1 校验失败：";
pub(crate) const SHA256_MISMATCH: &str = "SHA-256 校验失败：";
pub(crate) const SHA512_MISMATCH: &str = "SHA-512 校验失败：";
pub(crate) const STRUCTURE_MISMATCH: &str = "文件结构异常：";
const RETRY_BASE_DELAY: Duration = Duration::from_millis(500);

const SMALL_FILE_THRESHOLD: usize = 1024 * 1024; // 1 MiB
const WRITE_BUF_BYTES: usize = 128 * 1024; // 128 KiB
const PROGRESS_TICK_MS: u64 = 100; // 10 Hz 进度合并节流
const DEFAULT_NET_SLOTS: usize = 64;
const BATCH_NET_SLOTS: usize = 48; // 75% 配额，保证 ≥16 槽给 Interactive
const DISK_PERMIT_POOL: u32 = 12;
const MEM_BUDGET_MIB: usize = 32;
const STALL_TIMEOUTS_SECS: &[u64] = &[10, 15, 20];

mod engine;
mod fetch;
mod transfer;
mod verify;
pub use engine::*;
use fetch::*;
use verify::*;
pub(crate) use verify::{
    ComputedHashes, LiveHashers, is_binary_target, looks_like_html_payload, parse_retry_after,
    verify_structure_bytes,
};
pub use verify::{sha1_file, sha256_file, sha512_file};

/// 一个要下载的文件。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DownloadItem {
    /// 候选地址，按尝试顺序排列
    pub urls: Vec<String>,
    /// 保存位置（调用方负责保证它在允许的目录里）
    pub path: PathBuf,
    /// 期望的 SHA-1（十六进制）。
    pub sha1: Option<String>,
    /// 期望的 SHA-256（十六进制）。
    pub sha256: Option<String>,
    /// 期望的 SHA-512（十六进制）。
    pub sha512: Option<String>,
    pub size: Option<u64>,
}

impl DownloadItem {
    /// 是否携带至少一种强密码学摘要（SHA-1 / SHA-256 / SHA-512）。
    #[must_use]
    pub fn has_strong_hash(&self) -> bool {
        self.sha1.is_some() || self.sha256.is_some() || self.sha512.is_some()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DownloadProgress {
    pub done_files: u64,
    pub total_files: u64,
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub received_bytes: u64,
    pub fallbacks: u64,
    pub reused_bytes: u64,
    pub reused_files: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DownloadReport {
    pub downloaded: u64,
    pub skipped: u64,
    pub bytes_received: u64,
    pub reused_bytes: u64,
    pub reused_files: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFailure {
    pub path: PathBuf,
    pub reason: String,
    pub item: Option<DownloadItem>,
    pub cause: RootCauseKind,
    pub diagnosis: Option<FailureDiagnosis>,
    pub attempts: u32,
    pub last_http_status: Option<u16>,
    pub has_resumable_part: bool,
}

impl FileFailure {
    pub fn simple(path: PathBuf, reason: String) -> Self {
        Self {
            path,
            reason,
            item: None,
            cause: RootCauseKind::Unknown,
            diagnosis: None,
            attempts: 1,
            last_http_status: None,
            has_resumable_part: false,
        }
    }

    pub fn is_integrity_mismatch(&self) -> bool {
        self.reason.starts_with(SIZE_MISMATCH)
            || self.reason.starts_with(SHA1_MISMATCH)
            || self.reason.starts_with(SHA256_MISMATCH)
            || self.reason.starts_with(SHA512_MISMATCH)
            || self.reason.starts_with(STRUCTURE_MISMATCH)
    }
}

/// 后端部分失败回执条目（保留 `DownloadItem` 仅存后端内存，绝不直接序列化路径给前端）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedDownloadEntry {
    pub item: DownloadItem,
    pub cause: RootCauseKind,
    pub reason: String,
    pub attempts: u32,
    pub last_http_status: Option<u16>,
    pub has_resumable_part: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialFailureReceipt {
    pub job_id: String,
    pub step_label: String,
    pub created_at_ms: u64,
    pub total_files: u64,
    pub succeeded_files: u64,
    pub reused_files: u64,
    pub failed_entries: Vec<FailedDownloadEntry>,
}

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("下载已取消")]
    Cancelled,
    #[error("有 {} 个文件下载失败", .0.len())]
    Failed(Vec<FileFailure>),
}

enum FileResult {
    Downloaded,
    Skipped,
    Failed(Box<FileFailure>),
    Cancelled,
}

enum AttemptError {
    Retry {
        reason: String,
        delay_override: Option<Duration>,
        use_spare_next: bool,
        stall_bump: bool,
        connect_failed: bool,
        diagnosis: Option<FailureDiagnosis>,
        http_status: Option<u16>,
    },
    NextUrl {
        reason: String,
        diagnosis: Option<FailureDiagnosis>,
        http_status: Option<u16>,
    },
    Paused,
    Cancelled,
}

impl AttemptError {
    fn retry(reason: impl Into<String>) -> Self {
        Self::Retry {
            reason: reason.into(),
            delay_override: None,
            use_spare_next: false,
            stall_bump: false,
            connect_failed: false,
            diagnosis: None,
            http_status: None,
        }
    }

    fn next_url(reason: impl Into<String>) -> Self {
        Self::NextUrl {
            reason: reason.into(),
            diagnosis: None,
            http_status: None,
        }
    }
}

pub(crate) struct Counters {
    pub(crate) total_files: u64,
    pub(crate) total_bytes: u64,
    pub(crate) done_files: AtomicU64,
    pub(crate) done_bytes: AtomicU64,
    pub(crate) received_bytes: AtomicU64,
    pub(crate) live_received: AtomicU64,
    pub(crate) fallbacks: AtomicU64,
    pub(crate) reused_bytes: AtomicU64,
    pub(crate) reused_files: AtomicU64,
    pub(crate) dirty: AtomicBool,
}

impl Counters {
    pub(crate) fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    fn snapshot(&self) -> DownloadProgress {
        let done_bytes = self.done_bytes.load(Ordering::Relaxed);
        DownloadProgress {
            done_files: self.done_files.load(Ordering::Relaxed),
            total_files: self.total_files,
            done_bytes,
            total_bytes: self.total_bytes.max(done_bytes),
            received_bytes: self.live_received.load(Ordering::Relaxed),
            fallbacks: self.fallbacks.load(Ordering::Relaxed),
            reused_bytes: self.reused_bytes.load(Ordering::Relaxed),
            reused_files: self.reused_files.load(Ordering::Relaxed),
        }
    }
}

pub(crate) struct Credit<'a> {
    pub(crate) counters: &'a Counters,
    bytes: u64,
}

impl Credit<'_> {
    pub(crate) fn add(&mut self, bytes: u64) {
        if bytes > 0 {
            self.counters.done_bytes.fetch_add(bytes, Ordering::Relaxed);
            self.bytes += bytes;
            self.counters.mark_dirty();
        }
    }

    /// 记录由并发分段 worker 直接累加到 `counters.done_bytes` 的字节数，保证回滚零漏算。
    pub(crate) fn account_external(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_add(bytes);
    }

    /// 无回弹差值对齐到 `actual`：不清空再加，彻底消除暂停恢复时的进度条回弹与完成态偏差。
    pub(crate) fn sync_to(&mut self, actual: u64) {
        if actual > self.bytes {
            let delta = actual - self.bytes;
            self.counters.done_bytes.fetch_add(delta, Ordering::Relaxed);
            self.bytes = actual;
            self.counters.mark_dirty();
        } else if actual < self.bytes {
            let delta = self.bytes - actual;
            self.counters.done_bytes.fetch_sub(delta, Ordering::Relaxed);
            self.bytes = actual;
            self.counters.mark_dirty();
        }
    }

    pub(crate) fn rollback(&mut self) {
        if self.bytes > 0 {
            self.counters
                .done_bytes
                .fetch_sub(self.bytes, Ordering::Relaxed);
            self.bytes = 0;
            self.counters.mark_dirty();
        }
    }
}

/// 只发给指定域名的请求头（例如 CurseForge 的 `x-api-key`）。
#[derive(Clone)]
pub struct HostHeader {
    pub hosts: &'static [&'static str],
    pub name: &'static str,
    pub value: Secret<String>,
}

impl HostHeader {
    pub(crate) fn applies_to(&self, url: &str) -> bool {
        url_host(url).is_some_and(|host| self.hosts.contains(&host.as_str()))
    }
}

pub struct Downloader {
    client: Client,
    engine: Option<Arc<DownloadEngine>>,
    priority: DownloadPriority,
    concurrency: usize,
    quick_verify: bool,
    host_header: Option<HostHeader>,
    pause: Option<PauseControl>,
}

impl Downloader {
    pub fn new(client: Client, concurrency: usize) -> Self {
        Self {
            client,
            engine: None,
            priority: DownloadPriority::Batch,
            concurrency: concurrency.max(1),
            quick_verify: false,
            host_header: None,
            pause: None,
        }
    }

    pub fn from_engine(
        engine: Arc<DownloadEngine>,
        priority: DownloadPriority,
        concurrency: usize,
    ) -> Self {
        Self {
            client: engine.h2_client(),
            engine: Some(engine),
            priority,
            concurrency: concurrency.max(1),
            quick_verify: false,
            host_header: None,
            pause: None,
        }
    }

    pub fn with_host_header(mut self, header: Option<HostHeader>) -> Self {
        self.host_header = header;
        self
    }

    /// 返回关联下载引擎的 DoH 实例，供加载器等上游阶段联动降级分流。
    pub fn doh(&self) -> Option<&Doh> {
        self.engine.as_deref().map(|engine| engine.doh().as_ref())
    }

    pub fn with_pause(mut self, pause: PauseControl) -> Self {
        self.pause = Some(pause);
        self
    }

    pub fn quick_verify(mut self, enabled: bool) -> Self {
        self.quick_verify = enabled;
        self
    }

    /// 并发下载一批文件；采用 10 Hz `ProgressTicker` 防止 50 MB/s 下回调锁争抢。
    pub async fn download_all<F>(
        &self,
        items: &[DownloadItem],
        cancel: &CancellationToken,
        on_progress: F,
    ) -> Result<DownloadReport, DownloadError>
    where
        F: Fn(DownloadProgress) + Send + Sync,
    {
        let counters = Arc::new(Counters {
            total_files: items.len() as u64,
            total_bytes: items.iter().filter_map(|i| i.size).sum(),
            done_files: AtomicU64::new(0),
            done_bytes: AtomicU64::new(0),
            received_bytes: AtomicU64::new(0),
            live_received: AtomicU64::new(0),
            fallbacks: AtomicU64::new(0),
            reused_bytes: AtomicU64::new(0),
            reused_files: AtomicU64::new(0),
            dirty: AtomicBool::new(false),
        });
        let done_notify = Notify::new();
        let all_finished = AtomicBool::new(false);
        #[cfg(test)]
        let hedge_override = self.engine.as_ref().and_then(|e| {
            *e.tail_hedge_delay_override
                .lock()
                .unwrap_or_else(|err| err.into_inner())
        });
        #[cfg(not(test))]
        let hedge_override = None;
        let tail_hedger = Arc::new(BatchTailHedger::new(items.len() as u64, hedge_override));

        if let Some(engine) = &self.engine {
            engine.metrics().set_diagnosis(None);
            if !engine.metrics().is_active() {
                engine.metrics().reset_batch_reuse();
            }
        }

        // 先送一次 t=0 初始快照，让上层 Rate 立刻建立起点时间戳（避免高速短爆发来不及出速度）
        if !items.is_empty() {
            on_progress(counters.snapshot());
        }

        let counters_w = counters.clone();
        let tail_hedger_w = tail_hedger.clone();
        let workers_fut = async {
            // 大文件优先（LPT）：先拉起大 Mod/JAR 与小文件并行填充尾部，防止收尾只剩单个大文件慢拖
            let mut order: Vec<usize> = (0..items.len()).collect();
            order.sort_by_key(|&i| std::cmp::Reverse(items[i].size.unwrap_or(0)));
            let batch_concurrency = match &self.engine {
                Some(e) if e.settings_snapshot().concurrency_mode == ConcurrencyMode::Auto => self
                    .concurrency
                    .max(usize::try_from(e.max_net_permits()).unwrap_or(self.concurrency)),
                _ => self.concurrency,
            };
            let tasks = order
                .into_iter()
                .map(|idx| self.download_one(&items[idx], cancel, &counters_w, &tail_hedger_w));
            let results: Vec<FileResult> = stream::iter(tasks)
                .buffer_unordered(batch_concurrency)
                .collect()
                .await;
            all_finished.store(true, Ordering::Release);
            done_notify.notify_waiters();
            results
        };

        let counters_t = counters.clone();
        let ticker_fut = async {
            let mut interval = tokio::time::interval(Duration::from_millis(PROGRESS_TICK_MS));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    () = done_notify.notified() => break,
                    () = cancel.cancelled() => break,
                    _ = interval.tick() => {
                        if all_finished.load(Ordering::Acquire) {
                            break;
                        }
                        if counters_t.dirty.swap(false, Ordering::AcqRel) {
                            on_progress(counters_t.snapshot());
                        }
                    }
                }
            }
        };

        let (results, ()) = tokio::join!(workers_fut, ticker_fut);
        // 结束前无条件同步最后一次精准快照
        on_progress(counters.snapshot());

        if cancel.is_cancelled() {
            return Err(DownloadError::Cancelled);
        }

        let mut report = DownloadReport {
            bytes_received: counters.received_bytes.load(Ordering::Relaxed),
            reused_bytes: counters.reused_bytes.load(Ordering::Relaxed),
            reused_files: counters.reused_files.load(Ordering::Relaxed),
            ..DownloadReport::default()
        };
        let mut failures = Vec::new();
        for result in results {
            match result {
                FileResult::Downloaded => report.downloaded += 1,
                FileResult::Skipped => report.skipped += 1,
                FileResult::Failed(failure) => failures.push(*failure),
                FileResult::Cancelled => return Err(DownloadError::Cancelled),
            }
        }
        if failures.is_empty() {
            Ok(report)
        } else {
            Err(DownloadError::Failed(failures))
        }
    }
}

#[derive(Clone)]
struct PlannedCandidate {
    url: String,
}

async fn send_attempt_request(
    client: &Client,
    cand: &PlannedCandidate,
    range: Option<&str>,
    if_range: Option<&str>,
    host_header: Option<&HostHeader>,
    engine: Option<&DownloadEngine>,
) -> Result<(reqwest::Response, String), RedirectSendError> {
    let _ = engine;
    send_following_safe_redirects_with_if_range(client, &cand.url, range, if_range, host_header)
        .await
}

const MIRROR_ELIGIBLE_HOSTS: &[&str] = &[
    "piston-meta.mojang.com",
    "piston-data.mojang.com",
    "launcher.mojang.com",
    "resources.download.minecraft.net",
    "libraries.minecraft.net",
    "maven.fabricmc.net",
    "maven.neoforged.net",
    "neoforged.forgecdn.net",
    "maven.minecraftforge.net",
    "files.minecraftforge.net",
    "cdn.modrinth.com",
];

/// 按用户自填并过 SSRF 白名单校验的公网 HTTPS 下载端点构造候选地址；
/// 绝不放行非 HTTPS、私网 IP、未列白名单主机，以及任何认证或 CurseForge 接口。
pub fn mirror_candidate_url(root: &str, official_url: &str) -> Option<String> {
    let clean_root = validate_public_https_url(root)?;
    let parsed = reqwest::Url::parse(official_url).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !MIRROR_ELIGIBLE_HOSTS.contains(&host.as_str()) {
        return None;
    }
    let path = parsed.path().trim_start_matches('/');
    let mut out = format!("{}/{}/{}", clean_root.trim_end_matches('/'), host, path);
    if let Some(q) = parsed.query() {
        out.push('?');
        out.push_str(q);
    }
    Some(out)
}

#[cfg(test)]
mod tests;
