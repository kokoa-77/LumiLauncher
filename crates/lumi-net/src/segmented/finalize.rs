//! 分段下载完成合并、接力校验与工作协程派发。

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use super::*;

/// Zero-set_len Segment-0 Live-Hash Relay Single-Pass Merge（由调用方 `Downloader::download_one` 持有路径锁）。
pub(super) async fn persist_part_meta_logged(
    meta_path: &Path,
    meta: &PartMeta,
    stage: &'static str,
) {
    if let Err(err) = write_json_atomic_async(meta_path, meta).await {
        tracing::warn!(
            path = %meta_path.display(),
            stage,
            %err,
            "failed to persist segmented download metadata"
        );
    }
}

fn remove_sync_logged(path: &Path, stage: &'static str) {
    if let Err(err) = remove_with_win_retry_sync(path)
        && err.kind() != io::ErrorKind::NotFound
    {
        tracing::debug!(
            path = %path.display(),
            stage,
            %err,
            "failed to remove segmented artifact"
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn finalize_completed_segments(
    item: &DownloadItem,
    engine: &DownloadEngine,
    snapshot_segs: Vec<SavedSegment>,
    total_expected: u64,
    rx_sum: u64,
    live_hasher: Option<Sha1>,
    meta_path: &Path,
    etag: Option<String>,
    last_modified: Option<String>,
    cancel: &CancellationToken,
) -> SegmentedOutcome {
    let Some(_disk_permit) = engine.acquire_disk(cancel).await else {
        let meta = PartMeta {
            total_size: total_expected,
            etag,
            last_modified,
            segments: snapshot_segs,
        };
        persist_part_meta_logged(meta_path, &meta, "finalize_cancelled").await;
        return SegmentedOutcome::Cancelled;
    };
    let mut disk_guard = engine.metrics().begin_disk_write();
    disk_guard.mark_active();

    let target_clone = item.path.clone();
    let expected_sha1 = item.sha1.clone();
    let expected_sha256 = item.sha256.clone();
    let expected_sha512 = item.sha512.clone();
    let merge_started = Instant::now();
    let merge_res = tokio::task::spawn_blocking(move || {
        merge_segments_relay_hashes_sync(
            &target_clone,
            &snapshot_segs,
            total_expected,
            ExpectedHashes {
                sha1: expected_sha1.as_deref(),
                sha256: expected_sha256.as_deref(),
                sha512: expected_sha512.as_deref(),
            },
            live_hasher,
        )
    })
    .await
    .map_err(|e| WorkerErr::Retry {
        reason: format!("合并分片任务失败：{e}"),
        delay_override: None,
        connect_failed: false,
    });
    engine.record_disk_write_ms(
        merge_started.elapsed().as_secs_f64() * 1000.0,
        total_expected,
    );

    match merge_res {
        Ok(Ok(())) => {
            if let Some(sha1) = &item.sha1 {
                engine
                    .hydrator()
                    .record_file_async(item.path.clone(), sha1.clone(), total_expected)
                    .await;
            }
            SegmentedOutcome::Done { received: rx_sum }
        }
        Ok(Err(e)) => {
            clean_segment_artifacts(&item.path, cancel).await;
            match e {
                MergeError::Mismatch(msg) => SegmentedOutcome::Retry {
                    reason: msg,
                    delay_override: None,
                    connect_failed: false,
                },
                MergeError::Io(io_err) => {
                    let diag = classify_io_error(&io_err);
                    engine.metrics().set_diagnosis(Some(diag.clone()));
                    SegmentedOutcome::Retry {
                        reason: format!("{}（{io_err}）", diag.summary),
                        delay_override: None,
                        connect_failed: false,
                    }
                }
            }
        }
        Err(worker_err) => match worker_err {
            WorkerErr::Retry {
                reason,
                delay_override,
                connect_failed,
            } => SegmentedOutcome::Retry {
                reason,
                delay_override,
                connect_failed,
            },
            _ => SegmentedOutcome::Cancelled,
        },
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct ExpectedHashes<'a> {
    pub(super) sha1: Option<&'a str>,
    pub(super) sha256: Option<&'a str>,
    pub(super) sha512: Option<&'a str>,
}

/// 将所有分片单趟追加进 `.part.s0`，仅扫描每个字节一次完成活体 SHA-1 校验并原子改名。
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn merge_segments_relay_hash_sync(
    target: &Path,
    segments: &[SavedSegment],
    total_size: u64,
    expected_sha1: Option<&str>,
    seg0_live_hasher: Option<Sha1>,
) -> Result<(), MergeError> {
    merge_segments_relay_hashes_sync(
        target,
        segments,
        total_size,
        ExpectedHashes {
            sha1: expected_sha1,
            sha256: None,
            sha512: None,
        },
        seg0_live_hasher,
    )
}

pub(super) fn merge_segments_relay_hashes_sync(
    target: &Path,
    segments: &[SavedSegment],
    total_size: u64,
    expected: ExpectedHashes<'_>,
    seg0_live_hasher: Option<Sha1>,
) -> Result<(), MergeError> {
    let mut sorted = segments.to_vec();
    sorted.sort_by_key(|s| s.start);

    let seg0_id = sorted.first().map_or(0, |s| s.id);
    let seg0_path = part_seg_path(target, seg0_id);

    let has_strong_hash =
        expected.sha1.is_some() || expected.sha256.is_some() || expected.sha512.is_some();
    let need_sha2 = expected.sha256.is_some() || expected.sha512.is_some();

    let mut hashers = if has_strong_hash {
        if !need_sha2 && let Some(h) = seg0_live_hasher {
            Some(LiveHashers {
                sha1: Some(h),
                sha256: None,
                sha512: None,
            })
        } else {
            let mut hs = LiveHashers::new(
                expected.sha1.is_some(),
                expected.sha256.is_some(),
                expected.sha512.is_some(),
            );
            let mut f0 = File::open(&seg0_path).map_err(MergeError::Io)?;
            let mut buf = vec![0u8; WRITE_BUF_BYTES];
            loop {
                let n = f0.read(&mut buf).map_err(MergeError::Io)?;
                if n == 0 {
                    break;
                }
                hs.update(&buf[..n]);
            }
            Some(hs)
        }
    } else {
        None
    };

    if sorted.len() > 1 {
        let f0_append = OpenOptions::new()
            .append(true)
            .open(&seg0_path)
            .map_err(MergeError::Io)?;
        let mut writer = SyncBufWriter::with_capacity(WRITE_BUF_BYTES, f0_append);
        let mut buf = vec![0u8; WRITE_BUF_BYTES];

        for seg in &sorted[1..] {
            let seg_path = part_seg_path(target, seg.id);
            let mut src = File::open(&seg_path).map_err(MergeError::Io)?;
            let mut copied = 0u64;
            let need = seg.end + 1 - seg.start;
            while copied < need {
                let want =
                    usize::try_from((need - copied).min(buf.len() as u64)).unwrap_or(buf.len());
                let n = src.read(&mut buf[..want]).map_err(MergeError::Io)?;
                if n == 0 {
                    break;
                }
                if let Some(hs) = hashers.as_mut() {
                    hs.update(&buf[..n]);
                }
                writer.write_all(&buf[..n]).map_err(MergeError::Io)?;
                copied += n as u64;
            }
            drop(src);
            if copied != need {
                return Err(MergeError::Mismatch(format!(
                    "{SIZE_MISMATCH}分片 {} 实际 {} 字节，期望 {need} 字节",
                    seg.id, copied
                )));
            }
            remove_sync_logged(&seg_path, "merge_cleanup_segment");
        }
        writer.flush().map_err(MergeError::Io)?;
    }

    let final_len = fs::metadata(&seg0_path).map_err(MergeError::Io)?.len();
    if final_len != total_size {
        return Err(MergeError::Mismatch(format!(
            "{SIZE_MISMATCH}应为 {total_size} 字节，实际 {final_len} 字节"
        )));
    }

    if let Some(hs) = hashers {
        let computed: ComputedHashes = hs.finalize();
        let probe_item = DownloadItem {
            path: target.to_path_buf(),
            sha1: expected.sha1.map(str::to_owned),
            sha256: expected.sha256.map(str::to_owned),
            sha512: expected.sha512.map(str::to_owned),
            ..Default::default()
        };
        computed
            .verify_item(&probe_item)
            .map_err(MergeError::Mismatch)?;
    } else {
        verify_structure_sync(&seg0_path, target, final_len).map_err(MergeError::Mismatch)?;
    }

    rename_with_win_retry_sync(&seg0_path, target).map_err(MergeError::Io)?;
    remove_sync_logged(&part_meta_path(target), "merge_cleanup_meta");
    Ok(())
}

pub(super) fn verify_structure_sync(path: &Path, target: &Path, len: u64) -> Result<(), String> {
    let ext = target
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    if !matches!(
        ext.as_deref(),
        Some("jar" | "zip" | "mrpack" | "json" | "xml")
    ) {
        return Ok(());
    }
    if matches!(ext.as_deref(), Some("jar" | "zip" | "mrpack")) && len > 8 * 1024 * 1024 {
        let mut f = File::open(path).map_err(|e| format!("读取失败：{e}"))?;
        let mut head = [0u8; 4];
        f.read_exact(&mut head)
            .map_err(|e| format!("读取头失败：{e}"))?;
        if &head != b"PK\x03\x04" {
            return Err(format!("{STRUCTURE_MISMATCH}缺少 ZIP PK 文件头"));
        }
        use std::io::Seek;
        let tail_len = usize::try_from(len.min(65_557)).unwrap_or(65_557);
        f.seek(io::SeekFrom::End(-(tail_len as i64)))
            .map_err(|e| format!("读取尾失败：{e}"))?;
        let mut tail = vec![0u8; tail_len];
        f.read_exact(&mut tail)
            .map_err(|e| format!("读取尾失败：{e}"))?;
        let sig = [0x50u8, 0x4b, 0x05, 0x06];
        if !tail.windows(4).any(|w| w == sig) {
            return Err(format!("{STRUCTURE_MISMATCH}缺少 ZIP 结束目录标记（EOCD）"));
        }
        return Ok(());
    }
    if matches!(ext.as_deref(), Some("json" | "xml")) && len <= 8 * 1024 * 1024 {
        let bytes = fs::read(path).map_err(|e| format!("读取失败：{e}"))?;
        return verify_structure_bytes(&bytes, target);
    }
    Ok(())
}

#[derive(Debug)]
pub(super) enum MergeError {
    Mismatch(String),
    Io(io::Error),
}

#[derive(Clone)]
pub(super) struct EngineMetricsCtx {
    pub(super) bundle: crate::http::ClientBundle,
    pub(super) throttle: Arc<TokenBucket>,
    pub(super) metrics: Arc<TransferMetricsHub>,
    pub(super) net_total: Arc<tokio::sync::Semaphore>,
    pub(super) net_batch: Arc<tokio::sync::Semaphore>,
    pub(super) doh: Arc<Doh>,
    pub(super) proxy_mode: lumi_foundation::config::ProxyMode,
}

impl EngineMetricsCtx {
    pub(super) async fn acquire_net(
        &self,
        priority: DownloadPriority,
        cancel: &CancellationToken,
    ) -> Option<crate::download::NetPermit> {
        let batch = if priority == DownloadPriority::Batch {
            tokio::select! {
                res = self.net_batch.clone().acquire_owned() => Some(res.ok()?),
                () = cancel.cancelled() => return None,
            }
        } else {
            None
        };
        let total = tokio::select! {
            res = self.net_total.clone().acquire_owned() => res.ok()?,
            () = cancel.cancelled() => return None,
        };
        Some(crate::download::NetPermit::new(batch, total))
    }
}

impl DownloadEngine {
    pub(super) fn clone_metrics_ctx(&self) -> EngineMetricsCtx {
        EngineMetricsCtx {
            bundle: self.bundle(),
            throttle: self.throttle().clone(),
            metrics: self.metrics().clone(),
            net_total: self.net_total_sem(),
            net_batch: self.net_batch_sem(),
            doh: self.doh().clone(),
            proxy_mode: self.effective_proxy_mode(),
        }
    }
}

pub(super) enum WorkerErr {
    NextUrl(String),
    Retry {
        reason: String,
        delay_override: Option<Duration>,
        connect_failed: bool,
    },
    Paused,
    Cancelled,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_existing_segment_worker(
    seg: Arc<SegmentState>,
    response: Response,
    net_permit: crate::download::NetPermit,
    target_path: PathBuf,
    has_sha1: bool,
    seg0_live_hash_valid: Arc<AtomicBool>,
    seg0_live_hasher: Arc<Mutex<Option<Sha1>>>,
    coord: Arc<Coordinator>,
    ctx: EngineMetricsCtx,
    counters: Arc<Counters>,
    newly_received: Arc<AtomicU64>,
    url: String,
    host_header: Option<HostHeader>,
    cancel: CancellationToken,
    pause: Option<PauseControl>,
    done_tx: mpsc::UnboundedSender<(u32, Result<u64, WorkerErr>)>,
    _proxied: bool,
    priority: DownloadPriority,
) -> tokio::task::JoinHandle<()> {
    let etag = header_str(response.headers(), header::ETAG);
    let last_modified = header_str(response.headers(), header::LAST_MODIFIED);
    let total_expected = item_total_from_coord(&coord);
    tokio::spawn(async move {
        let seg_id = seg.id;
        let mut live_hasher =
            (seg_id == 0 && has_sha1 && seg0_live_hash_valid.load(Ordering::Acquire))
                .then(Sha1::new);
        let first_res = {
            let _net_guard = net_permit;
            stream_segment_body(
                &seg,
                response,
                &target_path,
                live_hasher.as_mut(),
                &seg0_live_hash_valid,
                &ctx,
                &counters,
                &newly_received,
                &cancel,
                pause.as_ref(),
            )
            .await
        };
        if let Some(h) = live_hasher
            && seg0_live_hash_valid.load(Ordering::Acquire)
        {
            *seg0_live_hasher.lock().unwrap_or_else(|e| e.into_inner()) = Some(h);
        }
        seg.done.store(true, Ordering::Release);
        let worker_rx = match first_res {
            Ok(rx) => rx,
            Err(err) => {
                if done_tx.send((seg_id, Err(err))).is_err() {
                    tracing::debug!(
                        seg_id,
                        "segmented coordinator dropped before initial segment error"
                    );
                }
                return;
            }
        };

        // 首段完成后同样参与 ETA 工作窃取，最大化吃满尾段带宽
        let thief_speed = seg.speed_bps.load(Ordering::Acquire);
        if let Some((stolen, spare_next)) = coord.try_steal(thief_speed) {
            ctx.metrics.record_work_steal();
            ctx.metrics.push_event(
                TransferMetricEventKind::WorkStolen,
                "首段完成，主动协同分担慢连接剩余分片",
            );
            run_worker_steal_loop(
                stolen,
                spare_next,
                worker_rx,
                target_path,
                seg0_live_hash_valid,
                coord,
                ctx,
                counters,
                newly_received,
                url,
                host_header,
                cancel,
                pause,
                done_tx,
                priority,
                etag,
                last_modified,
                total_expected,
            )
            .await;
            return;
        }
        if done_tx.send((seg_id, Ok(worker_rx))).is_err() {
            tracing::debug!(
                seg_id,
                "segmented coordinator dropped before initial segment completion"
            );
        }
    })
}

pub(super) fn item_total_from_coord(coord: &Coordinator) -> u64 {
    let guard = coord.segments.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .iter()
        .map(|s| s.end.load(Ordering::Acquire) + 1)
        .max()
        .unwrap_or(0)
}

#[derive(Clone)]
pub(super) struct WorkerCtx {
    pub(super) target_path: PathBuf,
    pub(super) seg0_live_hash_valid: Arc<AtomicBool>,
    pub(super) coord: Arc<Coordinator>,
    pub(super) ctx: EngineMetricsCtx,
    pub(super) counters: Arc<Counters>,
    pub(super) newly_received: Arc<AtomicU64>,
    pub(super) url: String,
    pub(super) host_header: Option<HostHeader>,
    pub(super) cancel: CancellationToken,
    pub(super) pause: Option<PauseControl>,
    pub(super) done_tx: mpsc::UnboundedSender<(u32, Result<u64, WorkerErr>)>,
    pub(super) priority: DownloadPriority,
    pub(super) expected_etag: Option<String>,
    pub(super) expected_lm: Option<String>,
    pub(super) total_expected: u64,
}

pub(super) fn spawn_new_segment_worker(
    initial_seg: Arc<SegmentState>,
    initial_use_spare: bool,
    worker: WorkerCtx,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(run_worker_steal_loop(
        initial_seg,
        initial_use_spare,
        0,
        worker.target_path,
        worker.seg0_live_hash_valid,
        worker.coord,
        worker.ctx,
        worker.counters,
        worker.newly_received,
        worker.url,
        worker.host_header,
        worker.cancel,
        worker.pause,
        worker.done_tx,
        worker.priority,
        worker.expected_etag,
        worker.expected_lm,
        worker.total_expected,
    ))
}
