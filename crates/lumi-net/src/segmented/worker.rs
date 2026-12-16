//! 分段窃取循环、字节流写入、非 Range 回退与辅助工具。

use std::path::PathBuf;

use super::*;

fn send_done(
    done_tx: &mpsc::UnboundedSender<(u32, Result<u64, WorkerErr>)>,
    seg_id: u32,
    res: Result<u64, WorkerErr>,
) {
    if done_tx.send((seg_id, res)).is_err() {
        tracing::debug!(
            seg_id,
            "segmented coordinator dropped before receiving worker result"
        );
    }
}

async fn flush_writer_logged(
    writer: &mut tokio::io::BufWriter<tokio::fs::File>,
    stage: &'static str,
) {
    if let Err(err) = writer.flush().await {
        tracing::warn!(stage, %err, "failed to flush partial segment writer");
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_worker_steal_loop(
    initial_seg: Arc<SegmentState>,
    initial_use_spare: bool,
    mut worker_rx: u64,
    target_path: PathBuf,
    seg0_live_hash_valid: Arc<AtomicBool>,
    coord: Arc<Coordinator>,
    ctx: EngineMetricsCtx,
    counters: Arc<Counters>,
    newly_received: Arc<AtomicU64>,
    url: String,
    host_header: Option<HostHeader>,
    cancel: CancellationToken,
    pause: Option<PauseControl>,
    done_tx: mpsc::UnboundedSender<(u32, Result<u64, WorkerErr>)>,
    priority: DownloadPriority,
    expected_etag: Option<String>,
    expected_lm: Option<String>,
    total_expected: u64,
) {
    let mut current_seg = initial_seg;
    let mut use_spare = initial_use_spare;

    loop {
        let seg_id = current_seg.id;
        let cursor = current_seg.cursor();
        let end = current_seg.end.load(Ordering::Acquire);
        if cursor <= end {
            let Some(_net_permit) = ctx.acquire_net(priority, &cancel).await else {
                send_done(&done_tx, seg_id, Err(WorkerErr::Cancelled));
                return;
            };
            let client = if use_spare {
                ctx.bundle.spare.clone()
            } else {
                ctx.bundle.h1_segmented.clone()
            };
            let range_header = format!("bytes={cursor}-{end}");
            let send_res = tokio::select! {
                r = send_following_safe_redirects(&client, &url, Some(&range_header), host_header.as_ref()) => r,
                () = cancel.cancelled() => {
                    send_done(&done_tx, seg_id, Err(WorkerErr::Cancelled));
                    return;
                }
            };
            let (response, _) = match send_res {
                Ok(ok) => ok,
                Err(RedirectSendError::Protocol(msg)) => {
                    send_done(&done_tx, seg_id, Err(WorkerErr::NextUrl(msg)));
                    return;
                }
                Err(RedirectSendError::Request {
                    url: failed_url,
                    source,
                }) => {
                    let h = url_host(&failed_url).or_else(|| url_host(&url));
                    if let Some(host) = h.as_deref() {
                        match ctx.doh.report_connect_failure(host, &source) {
                            TransportDnsAction::SniBlockedSwitchSource => {
                                let diag = classify_reqwest_error(
                                    &source,
                                    Some(host),
                                    Some(&ctx.doh),
                                    ctx.proxy_mode,
                                );
                                send_done(&done_tx, seg_id, Err(WorkerErr::NextUrl(diag.summary)));
                                return;
                            }
                            TransportDnsAction::RetryOnceSingleStream
                            | TransportDnsAction::None => {}
                        }
                    }
                    let diag = classify_reqwest_error(
                        &source,
                        h.as_deref(),
                        Some(&ctx.doh),
                        ctx.proxy_mode,
                    );
                    send_done(
                        &done_tx,
                        seg_id,
                        Err(WorkerErr::Retry {
                            reason: diag.summary,
                            delay_override: None,
                            connect_failed: true,
                        }),
                    );
                    return;
                }
            };

            let status = response.status();
            if status == StatusCode::TOO_MANY_REQUESTS {
                let wait = parse_retry_after(response.headers());
                send_done(
                    &done_tx,
                    seg_id,
                    Err(WorkerErr::Retry {
                        reason: "分段下载触发 429 限流".to_owned(),
                        delay_override: Some(wait),
                        connect_failed: false,
                    }),
                );
                return;
            }
            if status != StatusCode::PARTIAL_CONTENT {
                send_done(
                    &done_tx,
                    seg_id,
                    Err(WorkerErr::Retry {
                        reason: format!("分片请求返回异常状态 {status}"),
                        delay_override: None,
                        connect_failed: false,
                    }),
                );
                return;
            }

            let etag = header_str(response.headers(), header::ETAG);
            let lm = header_str(response.headers(), header::LAST_MODIFIED);
            let validator_ok = match (&expected_etag, &etag) {
                (Some(a), Some(b)) => a == b,
                _ => match (&expected_lm, &lm) {
                    (Some(a), Some(b)) => a == b,
                    _ => true,
                },
            };
            if !validator_ok {
                send_done(
                    &done_tx,
                    seg_id,
                    Err(WorkerErr::Retry {
                        reason: "远端 ETag 发生变更，重新校验下载".to_owned(),
                        delay_override: Some(Duration::from_millis(50)),
                        connect_failed: false,
                    }),
                );
                return;
            }
            if let Some((_, _, Some(srv_total))) = response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range)
                && srv_total != total_expected
            {
                send_done(
                    &done_tx,
                    seg_id,
                    Err(WorkerErr::NextUrl(format!(
                        "{SIZE_MISMATCH}分段总长不一致（{srv_total} != {total_expected}）"
                    ))),
                );
                return;
            }

            match stream_segment_body(
                &current_seg,
                response,
                &target_path,
                None,
                &seg0_live_hash_valid,
                &ctx,
                &counters,
                &newly_received,
                &cancel,
                pause.as_ref(),
            )
            .await
            {
                Ok(rx) => {
                    worker_rx += rx;
                }
                Err(err) => {
                    current_seg.done.store(true, Ordering::Release);
                    send_done(&done_tx, seg_id, Err(err));
                    return;
                }
            }
        }

        current_seg.done.store(true, Ordering::Release);
        let thief_speed = current_seg.speed_bps.load(Ordering::Acquire);
        if let Some((stolen, spare_next)) = coord.try_steal(thief_speed) {
            ctx.metrics.record_work_steal();
            ctx.metrics.push_event(
                TransferMetricEventKind::WorkStolen,
                "快连接完成分片，已主动分担慢连接剩余区间",
            );
            current_seg = stolen;
            use_spare = spare_next;
            continue;
        }

        send_done(&done_tx, seg_id, Ok(worker_rx));
        return;
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn stream_segment_body(
    seg: &SegmentState,
    response: Response,
    target_path: &Path,
    mut live_hasher: Option<&mut Sha1>,
    seg0_live_hash_valid: &AtomicBool,
    ctx: &EngineMetricsCtx,
    counters: &Counters,
    newly_received: &AtomicU64,
    cancel: &CancellationToken,
    pause: Option<&PauseControl>,
) -> Result<u64, WorkerErr> {
    let seg_path = part_seg_path(target_path, seg.id);
    let initial_written = seg.written.load(Ordering::Acquire);
    let file = if initial_written > 0 && seg_path.is_file() {
        tokio::fs::OpenOptions::new()
            .append(true)
            .open(&seg_path)
            .await
    } else {
        tokio::fs::File::create(&seg_path).await
    }
    .map_err(|e| {
        if seg.id == 0 {
            seg0_live_hash_valid.store(false, Ordering::Release);
        }
        WorkerErr::Retry {
            reason: format!("无法打开分片文件：{e}"),
            delay_override: None,
            connect_failed: false,
        }
    })?;

    let mut writer = BufWriter::with_capacity(WRITE_BUF_BYTES, file);
    let mut written = initial_written;
    let mut rx_this_stream = 0u64;
    let mut body = response.bytes_stream();
    let mut ewma_bps = 0.0f64;
    let mut last_sample_t = Instant::now();
    let mut bytes_since_sample = 0u64;
    let _seg_guard = ctx.metrics.begin_h1_segment();
    let is_binary = is_binary_target(target_path);
    let mut sniff_checked = !is_binary || written > 0 || seg.start > 0;
    let mut sniff_buf = Vec::new();

    let flush_and_reconcile =
        |seg: &SegmentState, seg0_live_hash_valid: &AtomicBool, disk_len: Option<u64>| {
            if let Some(actual_len) = disk_len {
                let cur = seg.written.load(Ordering::Acquire);
                if actual_len < cur {
                    seg.written.store(actual_len, Ordering::Release);
                }
            }
            if seg.id == 0 {
                seg0_live_hash_valid.store(false, Ordering::Release);
            }
        };

    loop {
        if let Some(p) = pause
            && p.is_paused()
        {
            let flushed_ok = writer.flush().await.is_ok();
            let disk_len = if flushed_ok {
                writer.get_ref().metadata().await.ok().map(|m| m.len())
            } else {
                Some(
                    writer
                        .get_ref()
                        .metadata()
                        .await
                        .ok()
                        .map_or(initial_written, |m| m.len()),
                )
            };
            flush_and_reconcile(seg, seg0_live_hash_valid, disk_len);
            return Err(WorkerErr::Paused);
        }
        let next = tokio::select! {
            step = tokio::time::timeout(SEG_STALL_TIMEOUT, body.next()) => match step {
                Ok(n) => n,
                Err(_) => {
                    let flushed_ok = writer.flush().await.is_ok();
                    let disk_len = if flushed_ok {
                        writer.get_ref().metadata().await.ok().map(|m| m.len())
                    } else {
                        Some(writer.get_ref().metadata().await.ok().map_or(initial_written, |m| m.len()))
                    };
                    flush_and_reconcile(seg, seg0_live_hash_valid, disk_len);
                    return Err(WorkerErr::Retry {
                        reason: "分片接收长时间停滞".to_owned(),
                        delay_override: Some(Duration::from_millis(120)),
                        connect_failed: false,
                    });
                }
            },
            () = cancel.cancelled() => {
                let flushed_ok = writer.flush().await.is_ok();
                let disk_len = if flushed_ok {
                    writer.get_ref().metadata().await.ok().map(|m| m.len())
                } else {
                    Some(writer.get_ref().metadata().await.ok().map_or(initial_written, |m| m.len()))
                };
                flush_and_reconcile(seg, seg0_live_hash_valid, disk_len);
                return Err(WorkerErr::Cancelled);
            }
        };

        match next {
            None => break,
            Some(Err(e)) => {
                let flushed_ok = writer.flush().await.is_ok();
                let disk_len = if flushed_ok {
                    writer.get_ref().metadata().await.ok().map(|m| m.len())
                } else {
                    Some(
                        writer
                            .get_ref()
                            .metadata()
                            .await
                            .ok()
                            .map_or(initial_written, |m| m.len()),
                    )
                };
                flush_and_reconcile(seg, seg0_live_hash_valid, disk_len);
                return Err(WorkerErr::Retry {
                    reason: format!("分片传输中断：{e}"),
                    delay_override: None,
                    connect_failed: false,
                });
            }
            Some(Ok(chunk)) => {
                if !sniff_checked && sniff_buf.len() < 512 {
                    let need = (512 - sniff_buf.len()).min(chunk.len());
                    sniff_buf.extend_from_slice(&chunk[..need]);
                    if looks_like_html_payload(&sniff_buf) {
                        return Err(WorkerErr::NextUrl(format!(
                            "{STRUCTURE_MISMATCH}下载源返回了 HTML 劫持页面"
                        )));
                    }
                    if sniff_buf.len() >= 16 {
                        sniff_checked = true;
                    }
                }

                // 严格按 chunk 边界截断（保障工作窃取与 Segment-0 活体哈希 100% 精确）
                let end = seg.end.load(Ordering::Acquire);
                let cursor = seg.start.saturating_add(written);
                if cursor > end {
                    break;
                }
                let allowed = usize::try_from((end - cursor + 1).min(chunk.len() as u64))
                    .unwrap_or(chunk.len());
                let slice = &chunk[..allowed];

                if !ctx.throttle.consume(slice.len(), cancel).await {
                    let flushed_ok = writer.flush().await.is_ok();
                    let disk_len = if flushed_ok {
                        writer.get_ref().metadata().await.ok().map(|m| m.len())
                    } else {
                        Some(
                            writer
                                .get_ref()
                                .metadata()
                                .await
                                .ok()
                                .map_or(initial_written, |m| m.len()),
                        )
                    };
                    flush_and_reconcile(seg, seg0_live_hash_valid, disk_len);
                    return Err(WorkerErr::Cancelled);
                }

                writer.write_all(slice).await.map_err(|e| {
                    if seg.id == 0 {
                        seg0_live_hash_valid.store(false, Ordering::Release);
                    }
                    WorkerErr::Retry {
                        reason: format!("写入分片失败：{e}"),
                        delay_override: None,
                        connect_failed: false,
                    }
                })?;

                if let Some(hasher) = live_hasher.as_deref_mut()
                    && seg0_live_hash_valid.load(Ordering::Acquire)
                {
                    hasher.update(slice);
                }

                let len = slice.len() as u64;
                written = written.saturating_add(len);
                rx_this_stream = rx_this_stream.saturating_add(len);
                seg.written.store(written, Ordering::Release);
                seg.last_rx_ms.store(ctx_elapsed_ms(), Ordering::Relaxed);
                counters.done_bytes.fetch_add(len, Ordering::Relaxed);
                counters.live_received.fetch_add(len, Ordering::Relaxed);
                counters.mark_dirty();
                newly_received.fetch_add(len, Ordering::Relaxed);
                ctx.metrics.record_rx(len);

                bytes_since_sample = bytes_since_sample.saturating_add(len);
                let dt = last_sample_t.elapsed();
                if dt >= Duration::from_millis(250) {
                    let inst = bytes_since_sample as f64 / dt.as_secs_f64();
                    ewma_bps = if ewma_bps <= 0.0 {
                        inst
                    } else {
                        0.30 * inst + 0.70 * ewma_bps
                    };
                    seg.speed_bps.store(ewma_bps as u64, Ordering::Release);
                    bytes_since_sample = 0;
                    last_sample_t = Instant::now();
                }

                if allowed < chunk.len() {
                    break;
                }
            }
        }
    }

    writer.flush().await.map_err(|e| {
        if let Ok(m) = std::fs::metadata(&seg_path)
            && m.len() < seg.written.load(Ordering::Acquire)
        {
            seg.written.store(m.len(), Ordering::Release);
        }
        if seg.id == 0 {
            seg0_live_hash_valid.store(false, Ordering::Release);
        }
        WorkerErr::Retry {
            reason: format!("刷新分片失败：{e}"),
            delay_override: None,
            connect_failed: false,
        }
    })?;
    let end = seg.end.load(Ordering::Acquire);
    if seg.start.saturating_add(written) <= end {
        if seg.id == 0 {
            seg0_live_hash_valid.store(false, Ordering::Release);
        }
        return Err(WorkerErr::Retry {
            reason: "服务器提前结束分片响应".to_owned(),
            delay_override: Some(Duration::from_millis(80)),
            connect_failed: false,
        });
    }
    Ok(rx_this_stream)
}

pub(super) fn ctx_elapsed_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let s = START.get_or_init(Instant::now);
    u64::try_from(s.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn finish_unranged_200_stream(
    response: Response,
    item: &DownloadItem,
    engine: &DownloadEngine,
    cancel: &CancellationToken,
    pause: Option<&PauseControl>,
    credit: &mut Credit<'_>,
    counters: &Counters,
    net_permit: crate::download::NetPermit,
) -> SegmentedOutcome {
    let _net_guard = net_permit;
    credit.sync_to(0);
    let seg0 = part_seg_path(&item.path, 0);
    let file = match tokio::fs::File::create(&seg0).await {
        Ok(f) => f,
        Err(e) => {
            return SegmentedOutcome::Retry {
                reason: format!("无法写入临时文件：{e}"),
                delay_override: None,
                connect_failed: false,
            };
        }
    };
    let mut writer = BufWriter::with_capacity(WRITE_BUF_BYTES, file);
    let mut hashers = item.has_strong_hash().then(|| LiveHashers::from_item(item));
    let mut written = 0u64;
    let mut body = response.bytes_stream();
    let _h1_guard = engine.metrics().begin_h1_segment();
    let is_binary = is_binary_target(&item.path);
    let mut sniff_checked = !is_binary;
    let mut sniff_buf = Vec::new();

    loop {
        if let Some(p) = pause
            && p.is_paused()
        {
            flush_writer_logged(&mut writer, "paused").await;
            return SegmentedOutcome::Paused;
        }
        let next = tokio::select! {
            step = tokio::time::timeout(SEG_STALL_TIMEOUT, body.next()) => match step {
                Ok(n) => n,
                Err(_) => {
                    flush_writer_logged(&mut writer, "stall_timeout").await;
                    return SegmentedOutcome::Retry {
                        reason: "接收数据长时间停滞，准备重连".to_owned(),
                        delay_override: Some(Duration::from_millis(200)),
                        connect_failed: false,
                    };
                }
            },
            () = async {
                if let Some(p) = pause {
                    p.paused_signal().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                flush_writer_logged(&mut writer, "paused_signal").await;
                return SegmentedOutcome::Paused;
            }
            () = cancel.cancelled() => {
                flush_writer_logged(&mut writer, "cancelled").await;
                return SegmentedOutcome::Cancelled;
            }
        };
        match next {
            None => break,
            Some(Err(e)) => {
                flush_writer_logged(&mut writer, "stream_error").await;
                return SegmentedOutcome::Retry {
                    reason: format!("下载中断：{e}"),
                    delay_override: None,
                    connect_failed: false,
                };
            }
            Some(Ok(chunk)) => {
                if !sniff_checked && sniff_buf.len() < 512 {
                    let need = (512 - sniff_buf.len()).min(chunk.len());
                    sniff_buf.extend_from_slice(&chunk[..need]);
                    if looks_like_html_payload(&sniff_buf) {
                        drop(writer);
                        remove_quietly_local(&seg0, cancel).await;
                        return SegmentedOutcome::NextUrl(format!(
                            "{STRUCTURE_MISMATCH}下载源返回了 HTML 劫持页面"
                        ));
                    }
                    if sniff_buf.len() >= 16 {
                        sniff_checked = true;
                    }
                }
                if !engine.throttle().consume(chunk.len(), cancel).await {
                    flush_writer_logged(&mut writer, "throttle_cancelled").await;
                    return SegmentedOutcome::Cancelled;
                }
                if let Err(e) = writer.write_all(&chunk).await {
                    return SegmentedOutcome::Retry {
                        reason: format!("写入失败：{e}"),
                        delay_override: None,
                        connect_failed: false,
                    };
                }
                if let Some(hs) = hashers.as_mut() {
                    hs.update(&chunk);
                }
                let len = chunk.len() as u64;
                written = written.saturating_add(len);
                credit.add(len);
                counters.live_received.fetch_add(len, Ordering::Relaxed);
                engine.metrics().record_rx(len);
            }
        }
    }

    if let Err(e) = writer.flush().await {
        return SegmentedOutcome::Retry {
            reason: format!("刷新写入失败：{e}"),
            delay_override: None,
            connect_failed: false,
        };
    }
    drop(writer);

    if let Some(expected) = item.size
        && written != expected
    {
        remove_quietly_local(&seg0, cancel).await;
        return SegmentedOutcome::Retry {
            reason: format!("{SIZE_MISMATCH}应为 {expected} 字节，实际 {written} 字节"),
            delay_override: None,
            connect_failed: false,
        };
    }
    if let Some(hs) = hashers {
        let computed = hs.finalize();
        if let Err(reason) = computed.verify_item(item) {
            remove_quietly_local(&seg0, cancel).await;
            return SegmentedOutcome::Retry {
                reason,
                delay_override: None,
                connect_failed: false,
            };
        }
    } else if let Err(reason) = verify_structure_sync(&seg0, &item.path, written) {
        remove_quietly_local(&seg0, cancel).await;
        return SegmentedOutcome::Retry {
            reason,
            delay_override: None,
            connect_failed: false,
        };
    }

    let Some(_disk_permit) = engine.acquire_disk(cancel).await else {
        return SegmentedOutcome::Cancelled;
    };
    let mut disk_guard = engine.metrics().begin_disk_write();
    disk_guard.mark_active();

    let started = Instant::now();
    let res = lumi_foundation::fs::rename_with_win_retry(&seg0, &item.path, cancel).await;
    engine.record_disk_write_ms(started.elapsed().as_secs_f64() * 1000.0, 0);
    match res {
        Ok(()) => {
            if let Some(sha1) = &item.sha1 {
                engine
                    .hydrator()
                    .record_file_async(item.path.clone(), sha1.clone(), written)
                    .await;
            }
            SegmentedOutcome::Done { received: written }
        }
        Err(e) if e.kind() == io::ErrorKind::Interrupted => SegmentedOutcome::Cancelled,
        Err(e) => {
            let diag = classify_io_error(&e);
            SegmentedOutcome::Retry {
                reason: format!("{}（{e}）", diag.summary),
                delay_override: None,
                connect_failed: false,
            }
        }
    }
}

pub(super) async fn remove_quietly_local(path: &Path, cancel: &CancellationToken) {
    if let Err(err) = remove_with_win_retry(path, cancel).await
        && err.kind() != io::ErrorKind::NotFound
        && err.kind() != io::ErrorKind::Interrupted
    {
        tracing::debug!(
            path = %path.display(),
            %err,
            "failed to remove temporary download file"
        );
    }
}

pub(super) fn split_segment_evenly(coord: &Coordinator, seg0: &Arc<SegmentState>, parts: usize) {
    if parts <= 1 {
        return;
    }
    let start = seg0.start;
    let end = seg0.end.load(Ordering::Acquire);
    let total = end + 1 - start;
    if total < (parts as u64) * MIN_SPLIT_CHUNK {
        return;
    }
    let step = align_4k_down(total / parts as u64).max(MIN_SPLIT_CHUNK);
    let mut guard = coord.segments.lock().unwrap_or_else(|e| e.into_inner());
    let mut cur = start;
    let mut prev_idx = 0usize;
    for _ in 1..parts {
        let split = cur + step;
        if end + 1 - split < MIN_SPLIT_CHUNK {
            break;
        }
        guard[prev_idx].end.store(split - 1, Ordering::Release);
        let new_id = {
            let mut id_g = coord.next_id.lock().unwrap_or_else(|e| e.into_inner());
            let id = *id_g;
            *id_g += 1;
            id
        };
        let next = Arc::new(SegmentState::new(new_id, split, end, 0, coord.now_rel_ms()));
        guard.push(next);
        prev_idx = guard.len() - 1;
        cur = split;
    }
}

pub(super) fn verify_contiguous_coverage(segments: &[SavedSegment], total_size: u64) -> bool {
    if segments.is_empty() || total_size == 0 {
        return false;
    }
    let mut sorted = segments.to_vec();
    sorted.sort_by_key(|s| s.start);
    let mut expected = 0u64;
    for seg in sorted {
        if seg.start != expected {
            return false;
        }
        let len = seg.end + 1 - seg.start;
        if seg.written != len {
            return false;
        }
        expected = seg.end + 1;
    }
    expected == total_size
}

pub(super) fn next_rung(rungs: &[u8], cur: u8) -> u8 {
    rungs.iter().copied().find(|&r| r > cur).unwrap_or(cur)
}

pub(super) fn previous_rung(rungs: &[u8], cur: u8) -> u8 {
    rungs.iter().copied().rev().find(|&r| r < cur).unwrap_or(1)
}

pub(super) async fn load_valid_saved_meta(
    meta_path: &Path,
    target: &Path,
    total_expected: u64,
) -> Option<PartMeta> {
    let path = meta_path.to_path_buf();
    let meta = tokio::task::spawn_blocking(move || read_json::<PartMeta>(&path))
        .await
        .ok()?
        .ok()??;
    if meta.total_size != total_expected || meta.segments.is_empty() {
        return None;
    }
    for seg in &meta.segments {
        if seg.written == 0 {
            continue;
        }
        let sp = part_seg_path(target, seg.id);
        let Ok(file_meta) = tokio::fs::metadata(&sp).await else {
            return None;
        };
        if file_meta.len() != seg.written || seg.start + seg.written > seg.end + 1 {
            return None;
        }
    }
    Some(meta)
}

pub(crate) fn header_str(headers: &header::HeaderMap, name: header::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(crate) fn parse_content_range(raw: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = raw.trim().strip_prefix("bytes ")?;
    let (range, total_part) = rest.split_once('/')?;
    let (s, e) = range.split_once('-')?;
    let start = s.trim().parse::<u64>().ok()?;
    let end = e.trim().parse::<u64>().ok()?;
    let total = if total_part.trim() == "*" {
        None
    } else {
        Some(total_part.trim().parse::<u64>().ok()?)
    };
    Some((start, end, total))
}

pub(super) fn handle_connect_error(
    engine: &DownloadEngine,
    req_host: Option<&str>,
    failed_url: &str,
    source: &reqwest::Error,
) -> SegmentedOutcome {
    if source.is_connect() && engine.refresh_proxy_if_changed().is_some() {
        return SegmentedOutcome::Retry {
            reason: "检测到系统代理刚刚切换，已重建连接并重试".to_owned(),
            delay_override: Some(Duration::from_millis(30)),
            connect_failed: false,
        };
    }
    let failed_host = url_host(failed_url).or_else(|| req_host.map(str::to_owned));
    if let Some(h) = failed_host.as_deref()
        && engine.doh().report_connect_failure(h, source)
            == TransportDnsAction::SniBlockedSwitchSource
    {
        let diag = classify_reqwest_error(
            source,
            Some(h),
            Some(engine.doh()),
            engine.effective_proxy_mode(),
        );
        engine.metrics().set_diagnosis(Some(diag.clone()));
        return SegmentedOutcome::NextUrl(diag.summary);
    }
    let diag = classify_reqwest_error(
        source,
        failed_host.as_deref(),
        Some(engine.doh()),
        engine.effective_proxy_mode(),
    );
    SegmentedOutcome::Retry {
        reason: diag.summary,
        delay_override: None,
        connect_failed: true,
    }
}

#[allow(dead_code)]
pub(super) fn _ignore_atomic_err(_: AtomicWriteError) {}
