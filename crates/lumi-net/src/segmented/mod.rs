//! Zero-HEAD 动态分段下载、净增益门控爬坡、ETA 速度加权工作窃取与零 `set_len` Segment-0 活体哈希单趟合并。

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter as SyncBufWriter, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::header;
use reqwest::{Response, StatusCode};
use sha1::{Digest, Sha1};
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use lumi_foundation::fs::{
    AtomicWriteError, read_json, remove_with_win_retry, remove_with_win_retry_sync,
    rename_with_win_retry_sync, write_json_atomic_async,
};
use lumi_foundation::jobs::PauseControl;

use super::diagnosis::{classify_io_error, classify_reqwest_error};
use super::doh::{Doh, TransportDnsAction};
use super::download::{
    ComputedHashes, Counters, Credit, DENIED_PREFIX, DownloadEngine, DownloadItem,
    DownloadPriority, HostHeader, LiveHashers, SIZE_MISMATCH, STRUCTURE_MISMATCH, is_binary_target,
    looks_like_html_payload, parse_retry_after, verify_structure_bytes,
};
use super::http::{RedirectSendError, send_following_safe_redirects};
use super::metrics::{TransferMetricEventKind, TransferMetricsHub};
use super::profile::compute_network_signature;
use super::proxy_watch::classify_proxy_tag;
use super::throttle::TokenBucket;
use super::url_host;

const MIN_SPLIT_CHUNK: u64 = 512 * 1024; // 512 KiB
const MIN_VICTIM_REMAINING: u64 = 1024 * 1024; // 1 MiB
const WRITE_BUF_BYTES: usize = 128 * 1024; // 128 KiB
const RAMP_INTERVAL: Duration = Duration::from_millis(800);
const WARMUP_SKIP: Duration = Duration::from_millis(200);
const SEG_STALL_TIMEOUT: Duration = Duration::from_secs(12);
const DIRECT_RUNGS: &[u8] = &[1, 2, 4, 8, 12, 16, 24, 32];
const PROXIED_RUNGS: &[u8] = &[1, 2, 4];

mod coordinator;
use coordinator::{Coordinator, SegmentState};
pub use coordinator::{
    MIN_SEGMENT_FILE_SIZE, PartMeta, SavedSegment, SegmentedOutcome, align_4k_down, can_segment,
    clean_orphan_part_files, clean_segment_artifacts, has_resumable_artifacts, part_meta_path,
    part_seg_path, scan_orphan_part_files,
};

/// 执行 Zero-HEAD 分段下载并自动在 `200 OK` 时无缝退化为单流 + 活体哈希。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn download_segmented(
    url: &str,
    item: &DownloadItem,
    engine: &Arc<DownloadEngine>,
    priority: DownloadPriority,
    host_header: Option<&HostHeader>,
    cancel: &CancellationToken,
    pause: Option<&PauseControl>,
    credit: &mut Credit<'_>,
    counters: &Arc<Counters>,
) -> SegmentedOutcome {
    let total_expected = item.size.unwrap_or(0);
    if total_expected < MIN_SEGMENT_FILE_SIZE {
        return SegmentedOutcome::Retry {
            reason: "文件体积不足分段阈值".to_owned(),
            delay_override: None,
            connect_failed: false,
        };
    }

    if let Some(parent) = item.path.parent()
        && let Err(e) = tokio::fs::create_dir_all(parent).await
    {
        return SegmentedOutcome::Retry {
            reason: format!("无法创建目录：{e}"),
            delay_override: None,
            connect_failed: false,
        };
    }

    let meta_path = part_meta_path(&item.path);
    let saved_meta = load_valid_saved_meta(&meta_path, &item.path, total_expected).await;
    let resuming = saved_meta.is_some();

    let mut initial_segments = if let Some(ref meta) = saved_meta {
        meta.segments.clone()
    } else {
        clean_segment_artifacts(&item.path, cancel).await;
        vec![SavedSegment {
            id: 0,
            start: 0,
            end: total_expected - 1,
            written: 0,
        }]
    };

    if initial_segments.is_empty() {
        initial_segments.push(SavedSegment {
            id: 0,
            start: 0,
            end: total_expected - 1,
            written: 0,
        });
    }

    // 续传时若全部分段已严丝合缝写满（例如在合并前取消），绝不再发超出 end 的 Range（会触发 416 清空全部分片）
    if resuming
        && initial_segments.iter().all(|s| s.start + s.written > s.end)
        && verify_contiguous_coverage(&initial_segments, total_expected)
    {
        credit.sync_to(total_expected);
        let saved_etag = saved_meta.as_ref().and_then(|m| m.etag.clone());
        let saved_lm = saved_meta.as_ref().and_then(|m| m.last_modified.clone());
        return finalize_completed_segments(
            item,
            engine,
            initial_segments,
            total_expected,
            0,
            None,
            &meta_path,
            saved_etag,
            saved_lm,
            cancel,
        )
        .await;
    }

    // 选择用于 Zero-HEAD 首包探测的未完成段（优先 seg_0；若续传中 seg_0 已满则挑首条未满段）
    let probe_idx = initial_segments
        .iter()
        .position(|s| s.start + s.written <= s.end)
        .unwrap_or(0);
    let probe_saved = initial_segments[probe_idx].clone();

    if let Some(p) = pause
        && p.is_paused()
    {
        return SegmentedOutcome::Paused;
    }

    let net_permit = match engine.acquire_net(priority, cancel).await {
        Some(p) => p,
        None => return SegmentedOutcome::Cancelled,
    };

    let bundle = engine.bundle();
    let probe_cursor = probe_saved.start + probe_saved.written;
    let probe_range = if resuming && (probe_saved.id != 0 || probe_cursor > 0) {
        format!("bytes={probe_cursor}-{}", probe_saved.end)
    } else {
        "bytes=0-".to_owned()
    };

    let req_host = url_host(url);
    let probe_fut =
        send_following_safe_redirects(&bundle.h1_segmented, url, Some(&probe_range), host_header);

    let (response, final_url) = match tokio::select! {
        res = probe_fut => res,
        () = async {
            if let Some(p) = pause {
                p.paused_signal().await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {
            drop(net_permit);
            return SegmentedOutcome::Paused;
        }
        () = cancel.cancelled() => return SegmentedOutcome::Cancelled,
    } {
        Ok(ok) => ok,
        Err(RedirectSendError::Protocol(msg)) => return SegmentedOutcome::NextUrl(msg),
        Err(RedirectSendError::Request {
            url: failed_url,
            source,
        }) => {
            drop(net_permit);
            return handle_connect_error(engine, req_host.as_deref(), &failed_url, &source);
        }
    };

    if let Some(h) = url_host(&final_url).or(req_host.clone()) {
        engine.doh().report_connect_ok(&h);
    }

    let status = response.status();
    let authorized = host_header.filter(|h| h.applies_to(url));

    if status == StatusCode::TOO_MANY_REQUESTS {
        let wait = parse_retry_after(response.headers());
        engine.metrics().push_event(
            TransferMetricEventKind::RateLimitCooldown,
            "触发下载源 429 限流，等待退避恢复",
        );
        return SegmentedOutcome::Retry {
            reason: format!("服务器返回 {status}"),
            delay_override: Some(wait),
            connect_failed: false,
        };
    }

    if status == StatusCode::RANGE_NOT_SATISFIABLE {
        clean_segment_artifacts(&item.path, cancel).await;
        return SegmentedOutcome::Retry {
            reason: "断点位置失效，重置从头下载".to_owned(),
            delay_override: Some(Duration::from_millis(50)),
            connect_failed: false,
        };
    }

    if status != StatusCode::OK && status != StatusCode::PARTIAL_CONTENT {
        if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT {
            return SegmentedOutcome::Retry {
                reason: format!("服务器返回 {status}"),
                delay_override: None,
                connect_failed: false,
            };
        }
        if authorized.is_some()
            && matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
        {
            return SegmentedOutcome::NextUrl(format!("{DENIED_PREFIX}（服务器返回 {status}）"));
        }
        return SegmentedOutcome::NextUrl(format!("服务器返回 {status}"));
    }

    // HTML 劫持头防线
    if is_binary_target(&item.path)
        && response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| {
                ct.trim_start()
                    .to_ascii_lowercase()
                    .starts_with("text/html")
            })
    {
        return SegmentedOutcome::NextUrl(format!(
            "{STRUCTURE_MISMATCH}下载源返回了 HTML 网页而非目标文件"
        ));
    }

    // 200 OK：服务端不支持 Range -> 直接顺流写完 .part.s0 + 活体 SHA-1（0 RTT 浪费）
    if status == StatusCode::OK {
        clean_segment_artifacts(&item.path, cancel).await;
        return finish_unranged_200_stream(
            response, item, engine, cancel, pause, credit, counters, net_permit,
        )
        .await;
    }

    // 206 Partial Content：核对 Content-Range 总长与 ETag / Last-Modified
    let etag = header_str(response.headers(), header::ETAG);
    let last_modified = header_str(response.headers(), header::LAST_MODIFIED);

    if let Some((_, _, Some(server_total))) = response
        .headers()
        .get(header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_range)
        && server_total != total_expected
    {
        return SegmentedOutcome::NextUrl(format!(
            "{SIZE_MISMATCH}期望 {total_expected} 字节，下载源返回总长 {server_total} 字节"
        ));
    }

    if let Some(ref meta) = saved_meta
        && !meta.validator_matches(etag.as_deref(), last_modified.as_deref())
    {
        clean_segment_artifacts(&item.path, cancel).await;
        return SegmentedOutcome::Retry {
            reason: "远端文件已更新，清理旧分片从头下载".to_owned(),
            delay_override: Some(Duration::from_millis(50)),
            connect_failed: false,
        };
    }

    // 已恢复写入字节与 Credit 差值对齐（零回弹，绝不双计）
    let already_written: u64 = initial_segments.iter().map(|s| s.written).sum();
    credit.sync_to(already_written);

    // 构造分段协调器
    let coord_states: Vec<Arc<SegmentState>> = initial_segments
        .iter()
        .map(|s| {
            let state = Arc::new(SegmentState::new(s.id, s.start, s.end, s.written, 0));
            if s.start + s.written > s.end {
                state.done.store(true, Ordering::Release);
            }
            state
        })
        .collect();
    let max_id = coord_states.iter().map(|s| s.id).max().unwrap_or(0) + 1;
    let coord = Arc::new(Coordinator::new(coord_states, max_id));

    let seg0_live_hash_valid = Arc::new(AtomicBool::new(!resuming && probe_saved.id == 0));
    let seg0_live_hasher: Arc<Mutex<Option<Sha1>>> = Arc::new(Mutex::new(None));

    // 判断通道能力与指纹热启动参数
    let cfg = engine.settings_snapshot();
    let proxied = engine.is_proxied_env();
    let (gamma, k_cap, rungs) = if proxied {
        let cap = 4u8.min(cfg.max_segments_per_file).max(1);
        (1.25f64, cap, PROXIED_RUNGS)
    } else {
        let mode_cap = match cfg.segment_mode {
            lumi_foundation::config::SegmentMode::Auto => cfg.max_segments_per_file.clamp(1, 16),
            lumi_foundation::config::SegmentMode::Aggressive => {
                cfg.max_segments_per_file.clamp(4, 32)
            }
            lumi_foundation::config::SegmentMode::Off => 1u8,
        };
        (1.10f64, mode_cap.max(1), DIRECT_RUNGS)
    };
    let net_cap = engine.max_net_permits().min(u32::from(k_cap)) as u8;
    let k_cap = k_cap.min(net_cap.max(1));

    let metered = engine.is_metered();
    let proxy_tag = classify_proxy_tag(
        &cfg.proxy,
        &engine.proxy_watcher().snapshot(),
        engine.doh().is_tun_active(),
    );
    let sig = compute_network_signature(proxy_tag, metered);
    let host_for_profile = url_host(&final_url)
        .or(req_host.clone())
        .unwrap_or_default();
    let cached_profile = if !resuming && !host_for_profile.is_empty() {
        engine.profiles().get_host(&sig, &host_for_profile)
    } else {
        None
    };

    // 首包确认 206 即并发起步（直连保底 4 段 / 代理保底 2 段，记忆历史更大最优档直接热启动）
    if !resuming && k_cap > 1 {
        let base_init = if proxied { 2u8 } else { 4u8 };
        let desired = cached_profile
            .as_ref()
            .map_or(base_init, |p| p.k_opt.max(base_init));
        let max_by_size = u8::try_from(total_expected / MIN_VICTIM_REMAINING).unwrap_or(k_cap);
        let k_init = desired.min(k_cap).min(max_by_size).max(1);
        if k_init > 1 {
            let seg0 = coord.segments.lock().unwrap_or_else(|e| e.into_inner())[0].clone();
            split_segment_evenly(&coord, &seg0, k_init as usize);
        }
    }

    // 为所有次级分段启动并发 worker
    let seg_cancel = cancel.child_token();
    let mut handles = Vec::new();
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<(u32, Result<u64, WorkerErr>)>();

    let newly_received = Arc::new(AtomicU64::new(0));
    let has_failed_fatal: Arc<Mutex<Option<WorkerErr>>> = Arc::new(Mutex::new(None));

    // 启动首段（复用已建连的 HTTP Response，零浪费首包）
    {
        let first_seg = {
            let guard = coord.segments.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .find(|s| s.id == probe_saved.id)
                .cloned()
                .unwrap_or_else(|| guard[0].clone())
        };
        handles.push(spawn_existing_segment_worker(
            first_seg,
            response,
            net_permit,
            item.path.clone(),
            item.sha1.is_some(),
            seg0_live_hash_valid.clone(),
            seg0_live_hasher.clone(),
            coord.clone(),
            engine.clone_metrics_ctx(),
            counters.clone(),
            newly_received.clone(),
            final_url.clone(),
            host_header.cloned(),
            seg_cancel.clone(),
            pause.cloned(),
            done_tx.clone(),
            proxied,
            priority,
        ));
    }

    let worker_ctx = WorkerCtx {
        target_path: item.path.clone(),
        seg0_live_hash_valid: seg0_live_hash_valid.clone(),
        coord: coord.clone(),
        ctx: engine.clone_metrics_ctx(),
        counters: counters.clone(),
        newly_received: newly_received.clone(),
        url: final_url.clone(),
        host_header: host_header.cloned(),
        cancel: seg_cancel.clone(),
        pause: pause.cloned(),
        done_tx: done_tx.clone(),
        priority,
        expected_etag: etag.clone(),
        expected_lm: last_modified.clone(),
        total_expected,
    };

    // 续传或 WarmBurst 产生的其余段立即拉起并发 worker
    {
        let extra: Vec<Arc<SegmentState>> = {
            let guard = coord.segments.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|s| s.id != probe_saved.id && !s.done.load(Ordering::Acquire))
                .cloned()
                .collect()
        };
        for seg in extra {
            handles.push(spawn_new_segment_worker(seg, false, worker_ctx.clone()));
        }
    }

    // Net-Gain Ramp 爬坡控制循环 + 等待全部段结束或 Pause/Cancel
    let mut ramp_k = coord.active_count().max(1) as u8;
    let mut steady = ramp_k >= k_cap || k_cap == 1;
    let mut prev_rx = newly_received.load(Ordering::Relaxed);
    let mut prev_bps = 0.0f64;
    let mut peak_bps = 0.0f64;
    let mut warmup_done = false;
    let mut epoch_seen = engine.proxy_watcher().epoch();
    let mut k_opt_recorded = ramp_k;

    let mut ramp_tick = tokio::time::interval(RAMP_INTERVAL);
    ramp_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ramp_tick.tick().await; // consume instant tick 0

    let mut active_workers = handles.len();
    let mut paused_triggered = false;
    let mut final_err: Option<WorkerErr> = None;
    let mut steal_events_emitted = 0u8;

    let warmup_sleep = tokio::time::sleep(WARMUP_SKIP);
    tokio::pin!(warmup_sleep);

    loop {
        if active_workers == 0 {
            break;
        }
        tokio::select! {
            () = cancel.cancelled() => {
                seg_cancel.cancel();
                break;
            }
            () = async {
                if let Some(p) = pause {
                    p.paused_signal().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                paused_triggered = true;
                seg_cancel.cancel();
                break;
            }
            () = &mut warmup_sleep, if !warmup_done => {
                warmup_done = true;
                prev_rx = newly_received.load(Ordering::Relaxed);
            }
            _ = ramp_tick.tick(), if warmup_done => {
                let cur_epoch = engine.proxy_watcher().epoch();
                if cur_epoch != epoch_seen {
                    epoch_seen = cur_epoch;
                    prev_bps = 0.0;
                    prev_rx = newly_received.load(Ordering::Relaxed);
                    steady = false;
                    continue;
                }
                let cur_rx = newly_received.load(Ordering::Relaxed);
                let delta = cur_rx.saturating_sub(prev_rx);
                prev_rx = cur_rx;
                let v_n = delta as f64 / RAMP_INTERVAL.as_secs_f64();
                if v_n > peak_bps {
                    peak_bps = v_n;
                }
                if delta > 0
                    && !host_for_profile.is_empty()
                    && let Some(optimizer) = engine.edge_switching()
                {
                    let hist_peak = cached_profile.as_ref().map(|p| p.peak_bps);
                    let outcome = optimizer.evaluate_active_pop_window(
                        &host_for_profile,
                        v_n,
                        Instant::now(),
                        engine.doh(),
                        engine.metrics(),
                    );
                    if matches!(outcome, super::edge_opt::PopWindowOutcome::NoActiveSelection) {
                        optimizer.maybe_spawn_probe(
                            engine,
                            &host_for_profile,
                            &final_url,
                            v_n,
                            hist_peak,
                        );
                    }
                }

                if !steady {
                    if prev_bps <= 1.0 {
                        // 首周期基线直接尝试扩到 2 档探测（仅当剩余够大且不违背尾段保护）
                        prev_bps = v_n;
                        let rem_total = coord.total_remaining();
                        let eta_file = rem_total as f64 / v_n.max(1.0);
                        if ramp_k == 1
                            && k_cap >= 2
                            && eta_file >= 1.5
                            && coord.max_segment_remaining() >= MIN_VICTIM_REMAINING
                            && engine.disk_ewma_ms() < 50.0
                            && let Some((stolen, use_spare)) = coord.try_steal(v_n as u64)
                        {
                            ramp_k = 2;
                            k_opt_recorded = 2;
                            active_workers += 1;
                            engine.metrics().push_event(
                                TransferMetricEventKind::RampUp,
                                "并发爬坡试探 2 条分段连接",
                            );
                            handles.push(spawn_new_segment_worker(
                                stolen,
                                use_spare,
                                worker_ctx.clone(),
                            ));
                        }
                    } else {
                        let ratio = v_n / prev_bps.max(1.0);
                        if ratio < 0.92 || engine.disk_ewma_ms() >= 50.0 {
                            steady = true;
                            k_opt_recorded = previous_rung(rungs, ramp_k);
                            engine.metrics().push_event(
                                TransferMetricEventKind::RampRollback,
                                format!("并发增益不足，稳态锁定 {k_opt_recorded} 条连接"),
                            );
                        } else if ratio < gamma {
                            steady = true;
                            k_opt_recorded = if ratio <= 1.03 {
                                previous_rung(rungs, ramp_k)
                            } else {
                                ramp_k
                            };
                        } else if ramp_k < k_cap && engine.disk_ewma_ms() < 50.0 {
                            let rem_total = coord.total_remaining();
                            let eta_file = rem_total as f64 / v_n.max(1.0);
                            if eta_file >= 1.5 && coord.max_segment_remaining() >= MIN_VICTIM_REMAINING {
                                let target_k = next_rung(rungs, ramp_k).min(k_cap);
                                let mut spawned = 0u8;
                                while ramp_k < target_k {
                                    if let Some((stolen, use_spare)) = coord.try_steal((v_n / f64::from(ramp_k.max(1))) as u64) {
                                        ramp_k += 1;
                                        spawned += 1;
                                        active_workers += 1;
                                        handles.push(spawn_new_segment_worker(
                                            stolen,
                                            use_spare,
                                            worker_ctx.clone(),
                                        ));
                                    } else {
                                        break;
                                    }
                                }
                                if spawned > 0 {
                                    k_opt_recorded = ramp_k;
                                    engine.metrics().push_event(
                                        TransferMetricEventKind::RampUp,
                                        format!("净增益达标，并发爬坡至 {ramp_k} 条分段连接"),
                                    );
                                }
                            } else {
                                steady = true;
                                k_opt_recorded = ramp_k;
                            }
                        } else {
                            steady = true;
                            k_opt_recorded = ramp_k;
                        }
                        prev_bps = v_n;
                    }
                }
            }
            res = done_rx.recv() => {
                match res {
                    Some((finished_seg_id, Ok(worker_rx))) => {
                        active_workers = active_workers.saturating_sub(1);
                        let _ = worker_rx;
                        // 完工触发即时 ETA 工作窃取：快连接立刻接管慢段尾部，防止单尾掉速
                        if active_workers > 0
                            && !paused_triggered
                            && !cancel.is_cancelled()
                            && engine.disk_ewma_ms() < 50.0
                        {
                            let fallback_bps = (prev_bps / f64::from(ramp_k.max(1))) as u64;
                            let thief_bps = coord
                                .segment_speed(finished_seg_id)
                                .max(fallback_bps)
                                .max(128 * 1024);
                            if let Some((stolen, use_spare)) = coord.try_steal(thief_bps) {
                                active_workers += 1;
                                handles.push(spawn_new_segment_worker(
                                    stolen,
                                    use_spare,
                                    worker_ctx.clone(),
                                ));
                                engine.metrics().record_work_steal();
                                if steal_events_emitted < 2 {
                                    steal_events_emitted += 1;
                                    engine.metrics().push_event(
                                        TransferMetricEventKind::WorkStolen,
                                        "快连接已接管慢分段尾部，保持满速收尾",
                                    );
                                }
                            }
                        }
                    }
                    Some((_seg_id, Err(err))) => {
                        active_workers = active_workers.saturating_sub(1);
                        if matches!(err, WorkerErr::Paused) {
                            paused_triggered = true;
                            seg_cancel.cancel();
                            break;
                        }
                        if final_err.is_none() {
                            final_err = Some(err);
                            seg_cancel.cancel();
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
    }

    for h in handles {
        let _ = h.await;
    }

    let rx_sum = newly_received.load(Ordering::Relaxed);
    credit.account_external(rx_sum);
    let _ = has_failed_fatal;

    if cancel.is_cancelled() && !paused_triggered {
        // 取消时保存已下载分片进度供断点续传或清理
        let meta = coord.snapshot_meta(total_expected, etag, last_modified);
        let _ = write_json_atomic_async(&meta_path, &meta).await;
        return SegmentedOutcome::Cancelled;
    }

    if paused_triggered || pause.is_some_and(PauseControl::is_paused) {
        let meta = coord.snapshot_meta(total_expected, etag, last_modified);
        let _ = write_json_atomic_async(&meta_path, &meta).await;
        return SegmentedOutcome::Paused;
    }

    if let Some(err) = final_err {
        let meta = coord.snapshot_meta(total_expected, etag, last_modified);
        let _ = write_json_atomic_async(&meta_path, &meta).await;
        return match err {
            WorkerErr::NextUrl(msg) => {
                clean_segment_artifacts(&item.path, cancel).await;
                SegmentedOutcome::NextUrl(msg)
            }
            WorkerErr::Retry {
                reason,
                delay_override,
                connect_failed,
            } => SegmentedOutcome::Retry {
                reason,
                delay_override,
                connect_failed,
            },
            WorkerErr::Paused => SegmentedOutcome::Paused,
            WorkerErr::Cancelled => SegmentedOutcome::Cancelled,
        };
    }

    // 校验所有分段是否严丝合缝覆盖 [0..total_expected)
    let snapshot_segs = coord
        .snapshot_meta(total_expected, etag.clone(), last_modified.clone())
        .segments;
    if !verify_contiguous_coverage(&snapshot_segs, total_expected) {
        let meta = coord.snapshot_meta(total_expected, etag, last_modified);
        let _ = write_json_atomic_async(&meta_path, &meta).await;
        return SegmentedOutcome::Retry {
            reason: "分片区间尚未写满，准备继续补齐".to_owned(),
            delay_override: Some(Duration::from_millis(80)),
            connect_failed: false,
        };
    }

    // 仅在多段并发达到 >=2 且跑出峰值速率时写入指纹，避免小文件单段结束误锁 7 天并发为 1
    if !host_for_profile.is_empty() && k_opt_recorded >= 2 && peak_bps > 0.0 {
        engine
            .profiles()
            .record_host(&sig, &host_for_profile, k_opt_recorded, peak_bps);
    }

    let live_hasher = if seg0_live_hash_valid.load(Ordering::Acquire) {
        seg0_live_hasher
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    } else {
        None
    };

    finalize_completed_segments(
        item,
        engine,
        snapshot_segs,
        total_expected,
        rx_sum,
        live_hasher,
        &meta_path,
        etag,
        last_modified,
        cancel,
    )
    .await
}

mod finalize;
mod worker;
use finalize::*;
use worker::*;
pub(crate) use worker::{header_str, parse_content_range};

#[cfg(test)]
mod tests;
