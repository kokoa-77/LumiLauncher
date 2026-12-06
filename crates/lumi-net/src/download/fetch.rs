//! 小文件尾对冲、内存缓冲拉取与错误分类。

use super::*;

impl Downloader {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn attempt_hedged_small(
        &self,
        cand: &PlannedCandidate,
        item: &DownloadItem,
        cancel: &CancellationToken,
        counters: &Arc<Counters>,
        credit: &mut Credit<'_>,
        hedge_delay: Duration,
        tail_hedger: &Arc<BatchTailHedger>,
    ) -> Option<Result<u64, AttemptError>> {
        let engine = self.engine.as_ref()?;
        let size = item.size?;
        if size == 0 || size > TAIL_HEDGE_MAX_FILE_BYTES {
            return None;
        }
        let part = part_path(&item.path);
        if fs::metadata(&part).await.is_ok() {
            return None;
        }
        let permits_needed =
            u32::try_from(size.div_ceil(SMALL_FILE_THRESHOLD as u64).clamp(1, 2)).unwrap_or(1);
        let mem_permit = engine
            .mem_budget
            .clone()
            .try_acquire_many_owned(permits_needed)
            .ok()?;

        if let Some(parent) = item.path.parent()
            && let Err(e) = fs::create_dir_all(parent).await
        {
            return Some(Err(AttemptError::retry(format!("无法创建目录：{e}"))));
        }
        if let Some(p) = &self.pause
            && p.is_paused()
        {
            return Some(Err(AttemptError::Paused));
        }
        if cancel.is_cancelled() {
            return Some(Err(AttemptError::Cancelled));
        }

        let _transfer_guard = engine.metrics().begin_transfer();
        let _net_permit = match engine.acquire_net(self.priority, cancel).await {
            Some(p) => p,
            None => return Some(Err(AttemptError::Cancelled)),
        };
        let bundle = engine.bundle();
        let primary_client = bundle.next_h2_download(engine.next_h2_shard());
        let primary_rx = Arc::new(AtomicU64::new(0));
        let mut p_fut = Box::pin(self.fetch_small_into_ram(
            primary_client,
            cand,
            item,
            size,
            cancel,
            counters,
            &primary_rx,
        ));

        let mut wait_dur = hedge_delay;
        let winner_res = loop {
            let timer = tokio::time::sleep(wait_dur);
            tokio::pin!(timer);

            let first_outcome = tokio::select! {
                res = &mut p_fut => Some(res),
                () = &mut timer => None,
                () = async {
                    if let Some(p) = &self.pause {
                        p.paused_signal().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => return Some(Err(AttemptError::Paused)),
                () = cancel.cancelled() => return Some(Err(AttemptError::Cancelled)),
            };

            if let Some(res) = first_outcome {
                break res;
            }

            let sni_blocked = url_host(&cand.url).is_some_and(|h| engine.doh().is_sni_blocked(&h));
            if engine.is_metered()
                || engine.effective_speed_limit_kib() > 0
                || sni_blocked
                || primary_rx.load(Ordering::Acquire) >= size.saturating_mul(3) / 4
            {
                break tokio::select! {
                    res = &mut p_fut => res,
                    () = async {
                        if let Some(p) = &self.pause {
                            p.paused_signal().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => Err(AttemptError::Paused),
                    () = cancel.cancelled() => Err(AttemptError::Cancelled),
                };
            }

            let done_now = counters.done_files.load(Ordering::Relaxed);
            if !tail_hedger.is_tail_window(done_now) {
                wait_dur = Duration::from_millis(200);
                continue;
            }

            let Some(hedge_permit) = engine.try_acquire_net(self.priority) else {
                break tokio::select! {
                    res = &mut p_fut => res,
                    () = async {
                        if let Some(p) = &self.pause {
                            p.paused_signal().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => Err(AttemptError::Paused),
                    () = cancel.cancelled() => Err(AttemptError::Cancelled),
                };
            };

            if !tail_hedger.try_claim_hedge_slot() {
                drop(hedge_permit);
                break tokio::select! {
                    res = &mut p_fut => res,
                    () = async {
                        if let Some(p) = &self.pause {
                            p.paused_signal().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => Err(AttemptError::Paused),
                    () = cancel.cancelled() => Err(AttemptError::Cancelled),
                };
            }

            engine.tail_hedges_launched.fetch_add(1, Ordering::Relaxed);
            let hedge_rx = Arc::new(AtomicU64::new(0));
            let mut h_fut = Box::pin(self.fetch_small_into_ram(
                bundle.spare,
                cand,
                item,
                size,
                cancel,
                counters,
                &hedge_rx,
            ));
            enum Branch {
                Primary(Result<RamFetchResult, AttemptError>),
                Hedge(Result<RamFetchResult, AttemptError>),
            }
            let first = tokio::select! {
                res = &mut p_fut => Branch::Primary(res),
                res = &mut h_fut => Branch::Hedge(res),
                () = async {
                    if let Some(p) = &self.pause {
                        p.paused_signal().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => return Some(Err(AttemptError::Paused)),
                () = cancel.cancelled() => return Some(Err(AttemptError::Cancelled)),
            };
            let race_res = match first {
                Branch::Primary(Ok(ok)) => Ok(ok),
                Branch::Hedge(Ok(ok)) => {
                    tail_hedger.record_hedge_win();
                    engine.tail_hedges_won.fetch_add(1, Ordering::Relaxed);
                    engine.metrics().push_event(
                        TransferMetricEventKind::WatchdogRecovery,
                        "批尾小文件对冲命中，已绕过慢连接",
                    );
                    Ok(ok)
                }
                Branch::Primary(Err(err)) => {
                    if matches!(err, AttemptError::Paused | AttemptError::Cancelled) {
                        Err(err)
                    } else {
                        let second = tokio::select! {
                            res = &mut h_fut => res,
                            () = async {
                                if let Some(p) = &self.pause {
                                    p.paused_signal().await;
                                } else {
                                    std::future::pending::<()>().await;
                                }
                            } => return Some(Err(AttemptError::Paused)),
                            () = cancel.cancelled() => return Some(Err(AttemptError::Cancelled)),
                        };
                        match second {
                            Ok(ok) => {
                                tail_hedger.record_hedge_win();
                                engine.tail_hedges_won.fetch_add(1, Ordering::Relaxed);
                                engine.metrics().push_event(
                                    TransferMetricEventKind::WatchdogRecovery,
                                    "批尾小文件对冲命中，已绕过慢连接",
                                );
                                Ok(ok)
                            }
                            Err(_) => Err(err),
                        }
                    }
                }
                Branch::Hedge(Err(err)) => {
                    if matches!(err, AttemptError::Paused | AttemptError::Cancelled) {
                        Err(err)
                    } else {
                        tokio::select! {
                            res = &mut p_fut => res,
                            () = async {
                                if let Some(p) = &self.pause {
                                    p.paused_signal().await;
                                } else {
                                    std::future::pending::<()>().await;
                                }
                            } => return Some(Err(AttemptError::Paused)),
                            () = cancel.cancelled() => return Some(Err(AttemptError::Cancelled)),
                        }
                    }
                }
            };
            drop(hedge_permit);
            break race_res;
        };

        drop(mem_permit);
        let fetched = match winner_res {
            Ok(ok) => ok,
            Err(e) => return Some(Err(e)),
        };
        let ram_len = fetched.bytes.len() as u64;
        if let Err(e) =
            commit_ram_buffer_to_disk(item, &part, &fetched.bytes, Some(engine), cancel).await
        {
            return Some(Err(e));
        }
        credit.sync_to(ram_len);
        let _ = (&fetched.ttfb_ms, &fetched.elapsed_secs);
        Some(Ok(fetched.received))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn fetch_small_into_ram(
        &self,
        client: Client,
        cand: &PlannedCandidate,
        item: &DownloadItem,
        expected_size: u64,
        cancel: &CancellationToken,
        counters: &Arc<Counters>,
        branch_rx: &Arc<AtomicU64>,
    ) -> Result<RamFetchResult, AttemptError> {
        struct RamMeter<'a>(usize, Option<&'a DownloadEngine>);
        impl Drop for RamMeter<'_> {
            fn drop(&mut self) {
                if self.0 > 0
                    && let Some(e) = self.1
                {
                    e.metrics().sub_mem_bytes(self.0);
                }
            }
        }

        let url = cand.url.as_str();
        let req_host = url_host(url);
        let req_started = Instant::now();
        let _h2_guard = self.engine.as_ref().map(|e| e.metrics().begin_h2_stream());

        let (response, final_url) = send_attempt_request(
            &client,
            cand,
            None,
            None,
            self.host_header.as_ref(),
            self.engine.as_deref(),
        )
        .await
        .map_err(|err| {
            classify_send_request_error(err, req_host.as_deref(), cand, self.engine.as_deref())
        })?;

        let ttfb_ms = req_started.elapsed().as_secs_f64() * 1000.0;
        if let Some(engine) = &self.engine
            && let Some(h) = url_host(&final_url).or(req_host.clone())
        {
            engine.doh().report_connect_ok(&h);
        }

        let status = response.status();
        let code = status.as_u16();
        let authorized = self.host_header.as_ref().filter(|h| h.applies_to(url));
        if status == StatusCode::TOO_MANY_REQUESTS {
            let wait = parse_retry_after(response.headers());
            let host_str = req_host.as_deref().unwrap_or("下载源");
            if let Some(e) = &self.engine {
                e.metrics().push_event(
                    TransferMetricEventKind::RateLimitCooldown,
                    format!("{host_str} 触发 429 限流，等待退避"),
                );
            }
            return Err(AttemptError::Retry {
                reason: format!("服务器返回 {status}"),
                delay_override: Some(wait),
                use_spare_next: false,
                stall_bump: false,
                connect_failed: false,
                diagnosis: Some(FailureDiagnosis::rate_limited_429(host_str)),
                http_status: Some(code),
            });
        }
        if !status.is_success() {
            if is_retryable(status) {
                return Err(AttemptError::Retry {
                    reason: format!("服务器返回 {status}"),
                    delay_override: None,
                    use_spare_next: false,
                    stall_bump: false,
                    connect_failed: false,
                    diagnosis: None,
                    http_status: Some(code),
                });
            }
            if authorized.is_some()
                && matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
            {
                let msg = format!("{DENIED_PREFIX}（服务器返回 {status}）");
                return Err(AttemptError::NextUrl {
                    diagnosis: Some(FailureDiagnosis::auth_denied(req_host.clone(), msg.clone())),
                    reason: msg,
                    http_status: Some(code),
                });
            }
            let msg = format!("服务器返回 {status}");
            let diag = matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
                .then(|| FailureDiagnosis::auth_denied(req_host.clone(), msg.clone()));
            return Err(AttemptError::NextUrl {
                reason: msg,
                diagnosis: diag,
                http_status: Some(code),
            });
        }

        let is_binary = is_binary_target(&item.path);
        if is_binary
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
            return Err(AttemptError::next_url(format!(
                "{STRUCTURE_MISMATCH}下载源返回了 HTML 网页而非目标文件"
            )));
        }

        let stream_started = Instant::now();
        let mut buf = Vec::with_capacity(expected_size.min(256 * 1024) as usize);
        let mut ram_meter = RamMeter(0, self.engine.as_deref());
        let mut hashers = LiveHashers::from_item(item);
        let mut body = response.bytes_stream();
        let stall_timeout = Duration::from_secs(STALL_TIMEOUTS_SECS[0]);

        while let Some(step) = tokio::time::timeout(stall_timeout, body.next())
            .await
            .map_err(|_| AttemptError::Retry {
                reason: "接收数据长时间停滞，准备重连".to_owned(),
                delay_override: Some(Duration::from_millis(200)),
                use_spare_next: true,
                stall_bump: true,
                connect_failed: false,
                diagnosis: None,
                http_status: None,
            })?
        {
            let chunk = step.map_err(|e| AttemptError::retry(format!("下载中断：{e}")))?;
            if let Some(engine) = &self.engine
                && !engine.throttle().consume(chunk.len(), cancel).await
            {
                return Err(AttemptError::Cancelled);
            }
            if buf.len().saturating_add(chunk.len()) as u64 > expected_size {
                return Err(AttemptError::retry(
                    "收到的内容比预期大，可能不是正确的文件",
                ));
            }
            hashers.update(&chunk);
            buf.extend_from_slice(&chunk);
            ram_meter.0 += chunk.len();
            let len_u64 = chunk.len() as u64;
            branch_rx.fetch_add(len_u64, Ordering::Release);
            counters.live_received.fetch_add(len_u64, Ordering::Relaxed);
            if let Some(engine) = &self.engine {
                engine.metrics().add_mem_bytes(chunk.len());
                engine.metrics().record_rx(len_u64);
            }
        }

        if is_binary && looks_like_html_payload(&buf) {
            return Err(AttemptError::next_url(format!(
                "{STRUCTURE_MISMATCH}下载源返回了 HTML 劫持页面"
            )));
        }
        if buf.len() as u64 != expected_size {
            return Err(AttemptError::retry(format!(
                "{SIZE_MISMATCH}应为 {expected_size} 字节，实际 {} 字节",
                buf.len()
            )));
        }
        let computed = hashers.finalize();
        if let Err(reason) = computed.verify_item(item) {
            return Err(AttemptError::retry(reason));
        }
        if !item.has_strong_hash()
            && let Err(reason) = verify_structure_bytes(&buf, &item.path)
        {
            return Err(AttemptError::retry(reason));
        }

        let received = buf.len() as u64;
        let elapsed_secs = stream_started.elapsed().as_secs_f64();
        drop(ram_meter);
        Ok(RamFetchResult {
            bytes: buf,
            ttfb_ms,
            received,
            elapsed_secs,
        })
    }
}

pub(super) struct RamFetchResult {
    bytes: Vec<u8>,
    ttfb_ms: f64,
    received: u64,
    elapsed_secs: f64,
}

pub(super) fn classify_send_request_error(
    err: RedirectSendError,
    req_host: Option<&str>,
    cand: &PlannedCandidate,
    engine: Option<&DownloadEngine>,
) -> AttemptError {
    match err {
        RedirectSendError::Protocol(msg) => {
            let _ = cand;
            AttemptError::next_url(msg)
        }
        RedirectSendError::Request {
            url: failed_url,
            source,
        } => {
            let failed_host = url_host(&failed_url).or_else(|| req_host.map(str::to_owned));
            if let Some(eng) = engine {
                // 快切代理 0ms 自愈：建连出错立刻复查一次系统代理，若刚变更则用新池瞬间重试
                if source.is_connect() && eng.refresh_proxy_if_changed().is_some() {
                    return AttemptError::Retry {
                        reason: "检测到系统代理刚刚切换，已重建连接并重试".to_owned(),
                        delay_override: Some(Duration::from_millis(30)),
                        use_spare_next: true,
                        stall_bump: false,
                        connect_failed: false,
                        diagnosis: None,
                        http_status: None,
                    };
                }
                if let Some(h) = failed_host.as_deref() {
                    match eng.doh().report_connect_failure(h, &source) {
                        TransportDnsAction::SniBlockedSwitchSource => {
                            let diag = classify_reqwest_error(
                                &source,
                                Some(h),
                                Some(eng.doh()),
                                eng.effective_proxy_mode(),
                            );
                            eng.metrics().push_event(
                                TransferMetricEventKind::SniBypass,
                                format!("{h} 握手重置，自动切换备选源"),
                            );
                            return AttemptError::NextUrl {
                                reason: format!("{}（已切换备选源）", diag.summary),
                                diagnosis: Some(diag),
                                http_status: None,
                            };
                        }
                        TransportDnsAction::RetryOnceSingleStream => {
                            let diag = classify_reqwest_error(
                                &source,
                                Some(h),
                                Some(eng.doh()),
                                eng.effective_proxy_mode(),
                            );
                            return AttemptError::Retry {
                                reason: diag.summary.clone(),
                                delay_override: Some(Duration::from_millis(80)),
                                use_spare_next: true,
                                stall_bump: false,
                                connect_failed: true,
                                diagnosis: Some(diag),
                                http_status: None,
                            };
                        }
                        TransportDnsAction::None => {}
                    }
                }
                let diag = classify_reqwest_error(
                    &source,
                    failed_host.as_deref(),
                    Some(eng.doh()),
                    eng.effective_proxy_mode(),
                );
                return AttemptError::Retry {
                    reason: diag.summary.clone(),
                    delay_override: None,
                    use_spare_next: false,
                    stall_bump: false,
                    connect_failed: true,
                    diagnosis: Some(diag),
                    http_status: None,
                };
            }
            AttemptError::Retry {
                reason: format!("连接失败：{source}"),
                delay_override: None,
                use_spare_next: false,
                stall_bump: false,
                connect_failed: true,
                diagnosis: None,
                http_status: None,
            }
        }
    }
}

pub(super) async fn commit_ram_buffer_to_disk(
    item: &DownloadItem,
    part: &Path,
    buf: &[u8],
    engine: Option<&DownloadEngine>,
    cancel: &CancellationToken,
) -> Result<(), AttemptError> {
    let mut disk_guard = engine.map(|e| e.metrics().begin_disk_write());
    let _disk_permit = if let Some(eng) = engine {
        Some(
            eng.acquire_disk(cancel)
                .await
                .ok_or(AttemptError::Cancelled)?,
        )
    } else {
        None
    };
    if let Some(g) = disk_guard.as_mut() {
        g.mark_active();
    }

    let started = Instant::now();
    let mut file = fs::File::create(part)
        .await
        .map_err(|e| AttemptError::retry(format!("无法保存临时文件：{e}")))?;
    file.write_all(buf)
        .await
        .map_err(|e| AttemptError::retry(format!("写入文件失败：{e}")))?;
    file.flush()
        .await
        .map_err(|e| AttemptError::retry(format!("刷新文件失败：{e}")))?;
    drop(file);
    if let Err(err) = rename_with_win_retry(part, &item.path, cancel).await {
        remove_quietly(part, cancel).await;
        if err.kind() == io::ErrorKind::Interrupted {
            return Err(AttemptError::Cancelled);
        }
        let diag = classify_io_error(&err);
        return Err(AttemptError::Retry {
            reason: format!("{}（{err}）", diag.summary),
            delay_override: None,
            use_spare_next: false,
            stall_bump: false,
            connect_failed: false,
            diagnosis: Some(diag),
            http_status: None,
        });
    }
    remove_quietly(&part_etag_path(&item.path), cancel).await;
    if let Some(eng) = engine {
        eng.record_disk_write_ms(started.elapsed().as_secs_f64() * 1000.0, buf.len() as u64);
        if let Some(sha1) = &item.sha1 {
            eng.hydrator()
                .record_file_async(item.path.clone(), sha1.clone(), buf.len() as u64)
                .await;
        }
    }
    Ok(())
}
