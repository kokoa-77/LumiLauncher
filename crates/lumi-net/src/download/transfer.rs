//! 单文件候选源规划、调度重试与流式尝试执行。

use super::*;

impl Downloader {
    pub(super) fn plan_download_candidates(&self, item: &DownloadItem) -> Vec<PlannedCandidate> {
        let doh = self.engine.as_ref().map(|e| e.doh().as_ref());
        let mut urls = expand_official_fallbacks(&item.urls, doh);
        if let Some(d) = doh {
            urls.sort_by_key(|u| u8::from(url_host(u).is_some_and(|h| d.is_host_degraded(&h))));
        }
        // 仅当存在官方强哈希且请求绝不携带凭据头时，将校验后的自定义 HTTPS 端点排在官方源之前；
        // 失配时 download_one 会自动删除损坏文件并顺序回退官方源。
        if item.has_strong_hash()
            && self.host_header.is_none()
            && let Some(root) = self
                .engine
                .as_ref()
                .and_then(|e| e.settings_snapshot().custom_mirror_root)
            && let Some(mirror_url) = urls
                .first()
                .and_then(|official| mirror_candidate_url(&root, official))
            && !urls.contains(&mirror_url)
        {
            urls.insert(0, mirror_url);
        }
        urls.into_iter()
            .map(|url| PlannedCandidate { url })
            .collect()
    }

    pub(super) async fn download_one(
        &self,
        item: &DownloadItem,
        cancel: &CancellationToken,
        counters: &Arc<Counters>,
        tail_hedger: &Arc<BatchTailHedger>,
    ) -> FileResult {
        if let Some(p) = &self.pause
            && !p.wait_resumed(cancel).await
        {
            return FileResult::Cancelled;
        }
        if cancel.is_cancelled() {
            return FileResult::Cancelled;
        }
        // 全程按目标路径加锁，彻底防止同路径并发下载共用 `.part` 互相踩坏（并在存在时直接命中复用）
        let path_lock = self.engine.as_ref().map(|e| e.lock_for_path(&item.path));
        let _path_guard = match path_lock.as_ref() {
            Some(m) => Some(m.lock().await),
            None => None,
        };
        if cancel.is_cancelled() {
            return FileResult::Cancelled;
        }
        if is_valid_existing(item, self.quick_verify).await {
            counters.done_files.fetch_add(1, Ordering::Relaxed);
            if let Some(size) = item.size {
                counters.done_bytes.fetch_add(size, Ordering::Relaxed);
            }
            counters.mark_dirty();
            return FileResult::Skipped;
        }

        // 零字节跨启动器本地内容水合（仅强哈希文件，100% 校验后物化，不计入网络速度）
        if let Some(engine) = &self.engine
            && engine.local_reuse_enabled()
            && item.has_strong_hash()
        {
            let req = HydrateRequest {
                target: item.path.clone(),
                sha1: item.sha1.clone(),
                sha256: item.sha256.clone(),
                size: item.size,
            };
            if let Some(reused_bytes) = engine.hydrator().try_hydrate(&req, cancel).await {
                counters.done_files.fetch_add(1, Ordering::Relaxed);
                counters
                    .done_bytes
                    .fetch_add(reused_bytes, Ordering::Relaxed);
                counters
                    .reused_bytes
                    .fetch_add(reused_bytes, Ordering::Relaxed);
                counters.reused_files.fetch_add(1, Ordering::Relaxed);
                engine.metrics().record_reuse(reused_bytes, 1);
                counters.mark_dirty();
                return FileResult::Skipped;
            }
        }

        let doh = self.engine.as_ref().map(|e| e.doh().as_ref());
        let mut candidate_urls = self.plan_download_candidates(item);
        let mut last_reason = String::from("没有可用的下载地址");
        let mut last_diag: Option<FailureDiagnosis> = None;
        let mut last_http_status: Option<u16> = None;
        let mut total_attempts = 0u32;
        let mut stall_strikes = 0usize;
        let mut tried_degraded_deferred: Vec<PlannedCandidate> = Vec::new();
        let mut index = 0usize;

        while index < candidate_urls.len() {
            let cand = candidate_urls[index].clone();
            let remaining_healthy = candidate_urls[index + 1..].iter().any(|c| {
                doh.is_none_or(|d| url_host(&c.url).is_none_or(|h| !d.is_host_degraded(&h)))
            });
            // 运行中途若兄弟任务刚刚将当前主机标为降级，且后续还有健康备选源：立刻跳过本源直奔健康源
            if remaining_healthy
                && doh.is_some_and(|d| url_host(&cand.url).is_some_and(|h| d.is_host_degraded(&h)))
            {
                tried_degraded_deferred.push(cand);
                index += 1;
                continue;
            }
            let has_other_candidate =
                index + 1 < candidate_urls.len() || !tried_degraded_deferred.is_empty();

            // 大文件 (>=4 MiB) 满足六重准入门控时优先走 Zero-HEAD 净增益分段引擎
            if let Some(engine) = &self.engine
                && can_segment(
                    item,
                    engine.settings_snapshot().segment_mode,
                    engine.disk_kind_for_path(&item.path),
                    engine.disk_ewma_ms(),
                    url_host(&cand.url).is_some_and(|h| engine.doh().is_sni_blocked(&h)),
                    engine.effective_speed_limit_kib(),
                )
            {
                let mut seg_attempt = 0u32;
                let mut seg_fall_to_next_url = false;
                let mut seg_fall_to_single_stream = false;
                let mut credit = Credit { counters, bytes: 0 };
                while seg_attempt < ATTEMPTS_PER_URL {
                    total_attempts += 1;
                    match segmented::download_segmented(
                        &cand.url,
                        item,
                        engine,
                        self.priority,
                        self.host_header.as_ref(),
                        cancel,
                        self.pause.as_ref(),
                        &mut credit,
                        counters,
                    )
                    .await
                    {
                        SegmentedOutcome::Done { received } => {
                            if let Some(expected) = item.size {
                                credit.sync_to(expected);
                            }
                            counters.done_files.fetch_add(1, Ordering::Relaxed);
                            if index > 0 {
                                counters.fallbacks.fetch_add(1, Ordering::Relaxed);
                                engine.metrics().record_fallback();
                            }
                            counters
                                .received_bytes
                                .fetch_add(received, Ordering::Relaxed);
                            counters.mark_dirty();
                            return FileResult::Downloaded;
                        }
                        SegmentedOutcome::Paused => {
                            if let Some(p) = &self.pause
                                && !p.wait_resumed(cancel).await
                            {
                                credit.rollback();
                                return FileResult::Cancelled;
                            }
                            // 保持暂停期间已完成字节，恢复时由 sync_to 平滑衔接，零回弹不双计
                            continue;
                        }
                        SegmentedOutcome::Cancelled => {
                            credit.rollback();
                            return FileResult::Cancelled;
                        }
                        SegmentedOutcome::NextUrl(reason) => {
                            credit.rollback();
                            last_reason = switched_source_reason(reason, has_other_candidate);
                            seg_fall_to_next_url = true;
                            break;
                        }
                        SegmentedOutcome::Retry {
                            reason,
                            delay_override,
                            connect_failed,
                        } => {
                            credit.rollback();
                            last_reason = reason;
                            seg_attempt += 1;
                            if connect_failed && has_other_candidate {
                                seg_fall_to_next_url = true;
                                break;
                            }
                            if seg_attempt >= ATTEMPTS_PER_URL {
                                // 若分段异常（例如非 Range 异常），让单流引擎最后兜底试一次
                                seg_fall_to_single_stream = !has_other_candidate;
                                break;
                            }
                            let delay = delay_override.unwrap_or(RETRY_BASE_DELAY);
                            tokio::select! {
                                () = tokio::time::sleep(delay) => {}
                                () = cancel.cancelled() => return FileResult::Cancelled,
                            }
                        }
                    }
                }
                if seg_fall_to_next_url {
                    index += 1;
                    if index == candidate_urls.len() && !tried_degraded_deferred.is_empty() {
                        candidate_urls.append(&mut tried_degraded_deferred);
                    }
                    continue;
                }
                if !seg_fall_to_single_stream {
                    index += 1;
                    if index == candidate_urls.len() && !tried_degraded_deferred.is_empty() {
                        candidate_urls.append(&mut tried_degraded_deferred);
                    }
                    continue;
                }
                // 分段失败切入单流前清理 `.part.s*` 与 `.part.meta`，防止大文件孤儿分片长期占盘
                segmented::clean_segment_artifacts(&item.path, cancel).await;
            }

            let mut use_spare = false;
            let mut attempt = 0u32;
            let mut credit = Credit { counters, bytes: 0 };
            while attempt < ATTEMPTS_PER_URL {
                total_attempts += 1;
                let attempt_started = Instant::now();
                let host_sni_blocked =
                    url_host(&cand.url).is_some_and(|h| doh.is_some_and(|d| d.is_sni_blocked(&h)));
                let hedge_delay = if crate::edge_opt::TAIL_HEDGING && attempt == 0 && !use_spare {
                    self.engine.as_ref().and_then(|eng| {
                        tail_hedger.eligible_delay(
                            eng.is_metered(),
                            eng.effective_speed_limit_kib(),
                            item.size,
                            host_sni_blocked,
                        )
                    })
                } else {
                    None
                };

                let attempt_outcome = if let Some(delay) = hedge_delay {
                    match self
                        .attempt_hedged_small(
                            &cand,
                            item,
                            cancel,
                            counters,
                            &mut credit,
                            delay,
                            tail_hedger,
                        )
                        .await
                    {
                        Some(res) => res,
                        None => {
                            self.attempt(
                                &cand,
                                item,
                                cancel,
                                &mut credit,
                                use_spare,
                                stall_strikes,
                                attempt == 0 && has_other_candidate,
                            )
                            .await
                        }
                    }
                } else {
                    self.attempt(
                        &cand,
                        item,
                        cancel,
                        &mut credit,
                        use_spare,
                        stall_strikes,
                        attempt == 0 && has_other_candidate,
                    )
                    .await
                };

                match attempt_outcome {
                    Ok(received) => {
                        let elapsed_secs = attempt_started.elapsed().as_secs_f64();
                        if item.size.is_some_and(|s| s <= TAIL_HEDGE_MAX_FILE_BYTES) {
                            tail_hedger.record_small_completion_ms(elapsed_secs * 1000.0);
                        }
                        if received >= 512 * 1024
                            && elapsed_secs >= 1.5
                            && let Some(engine) = &self.engine
                            && let Some(optimizer) = engine.edge_switching()
                            && let Some(host) = url_host(&cand.url)
                        {
                            optimizer.on_window_throughput(
                                engine,
                                &host,
                                &cand.url,
                                received as f64 / elapsed_secs,
                                None,
                            );
                        }
                        if let Some(expected) = item.size {
                            credit.sync_to(expected);
                        }
                        counters.done_files.fetch_add(1, Ordering::Relaxed);
                        if index > 0 {
                            counters.fallbacks.fetch_add(1, Ordering::Relaxed);
                            if let Some(e) = &self.engine {
                                e.metrics().record_fallback();
                            }
                        }
                        counters
                            .received_bytes
                            .fetch_add(received, Ordering::Relaxed);
                        counters.mark_dirty();
                        tracing::debug!(path = %item.path.display(), url = %cand.url, "下载完成");
                        return FileResult::Downloaded;
                    }
                    Err(AttemptError::Paused) => {
                        if let Some(p) = &self.pause
                            && !p.wait_resumed(cancel).await
                        {
                            credit.rollback();
                            return FileResult::Cancelled;
                        }
                        // 暂停恢复后保留已写入 .part 的进度，由 attempt 差值对齐零回弹
                        continue;
                    }
                    Err(AttemptError::Cancelled) => {
                        credit.rollback();
                        return FileResult::Cancelled;
                    }
                    Err(AttemptError::NextUrl {
                        reason,
                        diagnosis,
                        http_status,
                    }) => {
                        credit.rollback();
                        let reason = switched_source_reason(reason, has_other_candidate);
                        tracing::debug!(url = %cand.url, reason, "换下一个下载地址");
                        last_reason = reason;
                        if diagnosis.is_some() {
                            last_diag = diagnosis;
                        }
                        if http_status.is_some() {
                            last_http_status = http_status;
                        }
                        break;
                    }
                    Err(AttemptError::Retry {
                        reason,
                        delay_override,
                        use_spare_next,
                        stall_bump,
                        connect_failed,
                        diagnosis,
                        http_status,
                    }) => {
                        credit.rollback();
                        tracing::debug!(url = %cand.url, attempt, reason, "下载失败，准备重试");
                        last_reason = reason;
                        if diagnosis.is_some() {
                            last_diag = diagnosis;
                        }
                        if http_status.is_some() {
                            last_http_status = http_status;
                        }
                        use_spare = use_spare_next;
                        if stall_bump {
                            stall_strikes = stall_strikes.saturating_add(1);
                        }
                        // 有备选源且当前源连 TCP/TLS 都建连失败时，绝不在死源上浪费第二次 5s 超时，立刻切换备选源
                        if connect_failed && has_other_candidate {
                            break;
                        }
                        attempt += 1;
                        if attempt < ATTEMPTS_PER_URL {
                            let delay = delay_override
                                .unwrap_or_else(|| RETRY_BASE_DELAY * 2u32.pow(attempt - 1));
                            tokio::select! {
                                () = tokio::time::sleep(delay) => {}
                                () = cancel.cancelled() => return FileResult::Cancelled,
                            }
                        }
                    }
                }
            }
            index += 1;
            if index == candidate_urls.len() && !tried_degraded_deferred.is_empty() {
                candidate_urls.append(&mut tried_degraded_deferred);
            }
        }

        if let (Some(engine), Some(diag)) = (&self.engine, last_diag.as_ref()) {
            engine.metrics().set_diagnosis(Some(diag.clone()));
        }
        let cause = last_diag
            .as_ref()
            .map_or(RootCauseKind::Unknown, |d| d.cause);
        let resumable = part_path(&item.path).is_file() || has_resumable_artifacts(&item.path);
        tracing::warn!(path = %item.path.display(), reason = %last_reason, "文件下载失败");
        FileResult::Failed(Box::new(FileFailure {
            path: item.path.clone(),
            reason: last_reason,
            item: Some(item.clone()),
            cause,
            diagnosis: last_diag,
            attempts: total_attempts.max(1),
            last_http_status,
            has_resumable_part: resumable,
        }))
    }

    pub(super) fn select_client(&self, item: &DownloadItem, use_spare: bool) -> Client {
        let Some(engine) = &self.engine else {
            return self.client.clone();
        };
        let bundle = engine.bundle();
        if use_spare {
            bundle.spare
        } else if item.size.is_some_and(|s| s <= SMALL_FILE_THRESHOLD as u64) {
            bundle.next_h2_download(engine.next_h2_shard())
        } else {
            bundle.h1_segmented
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn attempt(
        &self,
        cand: &PlannedCandidate,
        item: &DownloadItem,
        cancel: &CancellationToken,
        credit: &mut Credit<'_>,
        use_spare: bool,
        stall_strikes: usize,
        allow_slow_reroll: bool,
    ) -> Result<u64, AttemptError> {
        let url = cand.url.as_str();
        let part = part_path(&item.path);
        let etag_sidecar = part_etag_path(&item.path);
        if let Some(parent) = item.path.parent() {
            fs::create_dir_all(parent)
                .await
                .map_err(|e| AttemptError::retry(format!("无法创建目录：{e}")))?;
        }

        let partial_size = fs::metadata(&part).await.ok().map(|m| m.len());
        let mut resume_from = partial_size.unwrap_or(0);
        if let Some(size) = item.size {
            if partial_size == Some(size) {
                credit.sync_to(resume_from);
                finish_file(&part, item, None, self.engine.as_deref(), cancel).await?;
                return Ok(0);
            }
            if resume_from > size {
                remove_quietly(&part, cancel).await;
                remove_quietly(&etag_sidecar, cancel).await;
                resume_from = 0;
            }
        }
        let (saved_etag, saved_lm) = if resume_from > 0 {
            read_part_validators(&etag_sidecar).await
        } else {
            (None, None)
        };
        let if_range_val = saved_etag.clone().or_else(|| saved_lm.clone());

        if let Some(p) = &self.pause
            && p.is_paused()
        {
            return Err(AttemptError::Paused);
        }

        let _transfer_guard = self.engine.as_ref().map(|e| e.metrics().begin_transfer());
        let _net_permit = if let Some(engine) = &self.engine {
            Some(
                engine
                    .acquire_net(self.priority, cancel)
                    .await
                    .ok_or(AttemptError::Cancelled)?,
            )
        } else {
            None
        };
        let _h2_guard = self.engine.as_ref().map(|e| e.metrics().begin_h2_stream());

        let client = self.select_client(item, use_spare);
        let range_val = (resume_from > 0).then(|| format!("bytes={resume_from}-"));
        let req_host = url_host(url);
        let req_started = Instant::now();

        let send_fut = send_attempt_request(
            &client,
            cand,
            range_val.as_deref(),
            if_range_val.as_deref(),
            self.host_header.as_ref(),
            self.engine.as_deref(),
        );
        let (response, final_url) = tokio::select! {
            res = send_fut => match res {
                Ok(ok) => ok,
                Err(err) => {
                    return Err(classify_send_request_error(
                        err,
                        req_host.as_deref(),
                        cand,
                        self.engine.as_deref(),
                    ));
                }
            },
            () = async {
                if let Some(p) = &self.pause {
                    p.paused_signal().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => return Err(AttemptError::Paused),
            () = cancel.cancelled() => return Err(AttemptError::Cancelled),
        };

        let _ = (req_started, allow_slow_reroll);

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
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            remove_quietly(&part, cancel).await;
            return Err(AttemptError::retry("续传位置无效，改为从头下载"));
        }
        if !(status == StatusCode::PARTIAL_CONTENT && resume_from > 0) && !status.is_success() {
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

        let resuming = status == StatusCode::PARTIAL_CONTENT && resume_from > 0;
        let resp_etag = header_str(response.headers(), header::ETAG);
        let resp_lm = header_str(response.headers(), header::LAST_MODIFIED);
        if resuming {
            let range_header = response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range);
            let range_ok = matches!(
                range_header,
                Some((start, _, total)) if start == resume_from && total.is_none_or(|t| item.size.is_none_or(|exp| t == exp))
            );
            let validator_ok = validator_matches(
                saved_etag.as_deref(),
                saved_lm.as_deref(),
                resp_etag.as_deref(),
                resp_lm.as_deref(),
            );
            if !range_ok || !validator_ok {
                remove_quietly(&part, cancel).await;
                remove_quietly(&etag_sidecar, cancel).await;
                return Err(AttemptError::retry(
                    "续传范围或远端 ETag 校验不一致，重置从头下载",
                ));
            }
        } else {
            resume_from = 0;
            remove_quietly(&etag_sidecar, cancel).await;
        }

        // 首包 HTML 劫持防线（响应头判定）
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

        let server_content_len = response.content_length();
        let expected_total = item
            .size
            .or_else(|| server_content_len.map(|len| resume_from.saturating_add(len)));

        // RAM 快车道决策：无续传 + 小文件 + 64 MiB 内存预算（预算满时自动退回流式写盘）
        let mem_permit = if !resuming && item.size.is_none_or(|s| s <= SMALL_FILE_THRESHOLD as u64)
        {
            match &self.engine {
                Some(engine) => engine.mem_budget.clone().try_acquire_owned().ok(),
                None => None,
            }
        } else {
            None
        };
        let use_ram_initially = !resuming
            && item.size.is_none_or(|s| s <= SMALL_FILE_THRESHOLD as u64)
            && (self.engine.is_none() || mem_permit.is_some());

        enum Sink {
            Ram(Vec<u8>, Option<tokio::sync::OwnedSemaphorePermit>),
            Disk(BufWriter<fs::File>),
        }

        impl Sink {
            async fn flush_for_resume(self, part: &Path, engine: Option<&DownloadEngine>) {
                match self {
                    Self::Ram(buf, _permit) => {
                        if let Some(e) = engine {
                            e.metrics().sub_mem_bytes(buf.len());
                        }
                        if !buf.is_empty() {
                            let _ = fs::write(part, &buf).await;
                        }
                    }
                    Self::Disk(mut writer) => {
                        let _ = writer.flush().await;
                    }
                }
            }
        }

        let mut sink = if use_ram_initially {
            credit.sync_to(0);
            Sink::Ram(
                Vec::with_capacity(item.size.unwrap_or(0).min(64 * 1024) as usize),
                mem_permit,
            )
        } else if resuming {
            credit.sync_to(resume_from);
            let file = fs::OpenOptions::new()
                .append(true)
                .open(&part)
                .await
                .map_err(|e| AttemptError::retry(format!("无法写入临时文件：{e}")))?;
            Sink::Disk(BufWriter::with_capacity(WRITE_BUF_BYTES, file))
        } else {
            credit.sync_to(0);
            let file = fs::File::create(&part)
                .await
                .map_err(|e| AttemptError::retry(format!("无法写入临时文件：{e}")))?;
            Sink::Disk(BufWriter::with_capacity(WRITE_BUF_BYTES, file))
        };

        let mut live_hashers =
            (!resuming && item.has_strong_hash()).then(|| LiveHashers::from_item(item));
        let mut written = resume_from;
        let mut sniff_buf = Vec::with_capacity(512);
        let mut sniff_checked = !is_binary || resuming;
        let stall_timeout = Duration::from_secs(
            STALL_TIMEOUTS_SECS[stall_strikes.min(STALL_TIMEOUTS_SECS.len() - 1)],
        );

        let mut body = response.bytes_stream();
        loop {
            let next = tokio::select! {
                step = tokio::time::timeout(stall_timeout, body.next()) => match step {
                    Ok(item_next) => item_next,
                    Err(_) => {
                        sink.flush_for_resume(&part, self.engine.as_deref()).await;
                        save_part_validators(&etag_sidecar, resp_etag.as_deref(), resp_lm.as_deref()).await;
                        return Err(AttemptError::Retry {
                            reason: "接收数据长时间停滞，准备重连".to_owned(),
                            delay_override: Some(Duration::from_millis(200)),
                            use_spare_next: true,
                            stall_bump: true,
                            connect_failed: false,
                            diagnosis: None,
                            http_status: None,
                        });
                    }
                },
                () = async {
                    if let Some(p) = &self.pause {
                        p.paused_signal().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    sink.flush_for_resume(&part, self.engine.as_deref()).await;
                    save_part_validators(&etag_sidecar, resp_etag.as_deref(), resp_lm.as_deref()).await;
                    return Err(AttemptError::Paused);
                }
                () = cancel.cancelled() => {
                    sink.flush_for_resume(&part, self.engine.as_deref()).await;
                    save_part_validators(&etag_sidecar, resp_etag.as_deref(), resp_lm.as_deref()).await;
                    return Err(AttemptError::Cancelled);
                }
            };

            match next {
                None => break,
                Some(Err(error)) => {
                    sink.flush_for_resume(&part, self.engine.as_deref()).await;
                    save_part_validators(&etag_sidecar, resp_etag.as_deref(), resp_lm.as_deref())
                        .await;
                    return Err(AttemptError::retry(format!("下载中断：{error}")));
                }
                Some(Ok(chunk)) => {
                    if let Some(engine) = &self.engine
                        && !engine.throttle().consume(chunk.len(), cancel).await
                    {
                        sink.flush_for_resume(&part, self.engine.as_deref()).await;
                        save_part_validators(
                            &etag_sidecar,
                            resp_etag.as_deref(),
                            resp_lm.as_deref(),
                        )
                        .await;
                        return Err(AttemptError::Cancelled);
                    }
                    if !sniff_checked && sniff_buf.len() < 512 {
                        let need = (512 - sniff_buf.len()).min(chunk.len());
                        sniff_buf.extend_from_slice(&chunk[..need]);
                        if looks_like_html_payload(&sniff_buf) {
                            drop(sink);
                            remove_quietly(&part, cancel).await;
                            remove_quietly(&etag_sidecar, cancel).await;
                            let reason = format!("{STRUCTURE_MISMATCH}下载源返回了 HTML 劫持页面");
                            return Err(AttemptError::NextUrl {
                                diagnosis: Some(FailureDiagnosis::integrity_mismatch(
                                    req_host.clone(),
                                    reason.clone(),
                                )),
                                reason,
                                http_status: None,
                            });
                        }
                        if sniff_buf.len() >= 16 {
                            sniff_checked = true;
                        }
                    }

                    if let Some(hashers) = live_hashers.as_mut() {
                        hashers.update(&chunk);
                    }

                    // RAM 超限 1 MiB 无缝溢出到磁盘 `.part`
                    sink = match sink {
                        Sink::Ram(mut buf, mem_p) => {
                            if buf.len().saturating_add(chunk.len()) <= SMALL_FILE_THRESHOLD {
                                if let Some(engine) = &self.engine {
                                    engine.metrics().add_mem_bytes(chunk.len());
                                }
                                buf.extend_from_slice(&chunk);
                                Sink::Ram(buf, mem_p)
                            } else {
                                if let Some(engine) = &self.engine {
                                    engine.metrics().sub_mem_bytes(buf.len());
                                }
                                let file = fs::File::create(&part).await.map_err(|e| {
                                    AttemptError::retry(format!("无法写入临时文件：{e}"))
                                })?;
                                let mut writer = BufWriter::with_capacity(WRITE_BUF_BYTES, file);
                                writer
                                    .write_all(&buf)
                                    .await
                                    .map_err(|e| AttemptError::retry(format!("写入失败：{e}")))?;
                                writer
                                    .write_all(&chunk)
                                    .await
                                    .map_err(|e| AttemptError::retry(format!("写入失败：{e}")))?;
                                drop(mem_p);
                                Sink::Disk(writer)
                            }
                        }
                        Sink::Disk(mut writer) => {
                            writer
                                .write_all(&chunk)
                                .await
                                .map_err(|e| AttemptError::retry(format!("写入失败：{e}")))?;
                            Sink::Disk(writer)
                        }
                    };

                    let len = chunk.len() as u64;
                    written += len;
                    credit.add(len);
                    credit
                        .counters
                        .live_received
                        .fetch_add(len, Ordering::Relaxed);
                    if let Some(engine) = &self.engine {
                        engine.metrics().record_rx(len);
                    }
                    if item.size.is_some_and(|size| written > size) {
                        drop(sink);
                        remove_quietly(&part, cancel).await;
                        remove_quietly(&etag_sidecar, cancel).await;
                        let reason = "收到的内容比预期大，可能不是正确的文件".to_owned();
                        return Err(AttemptError::retry(reason));
                    }
                }
            }
        }

        let live_hashes = live_hashers.map(LiveHashers::finalize);

        match sink {
            Sink::Ram(buf, _mem_p) => {
                let ram_len = buf.len();
                let cleanup_ram = || {
                    if let Some(engine) = &self.engine {
                        engine.metrics().sub_mem_bytes(ram_len);
                    }
                };
                if !sniff_checked && looks_like_html_payload(&buf) {
                    cleanup_ram();
                    let reason = format!("{STRUCTURE_MISMATCH}下载源返回了 HTML 劫持页面");
                    return Err(AttemptError::NextUrl {
                        diagnosis: Some(FailureDiagnosis::integrity_mismatch(
                            req_host.clone(),
                            reason.clone(),
                        )),
                        reason,
                        http_status: None,
                    });
                }
                if let Some(expected) = expected_total
                    && buf.len() as u64 != expected
                {
                    cleanup_ram();
                    let reason = format!(
                        "{SIZE_MISMATCH}应为 {expected} 字节，实际 {} 字节",
                        buf.len()
                    );
                    return Err(AttemptError::retry(reason));
                }
                if let Some(computed) = &live_hashes
                    && let Err(reason) = computed.verify_item(item)
                {
                    cleanup_ram();
                    return Err(AttemptError::retry(reason));
                }
                if !item.has_strong_hash()
                    && let Err(reason) = verify_structure_bytes(&buf, &item.path)
                {
                    cleanup_ram();
                    return Err(AttemptError::retry(reason));
                }

                cleanup_ram();
                commit_ram_buffer_to_disk(item, &part, &buf, self.engine.as_deref(), cancel)
                    .await?;
            }
            Sink::Disk(mut writer) => {
                writer
                    .flush()
                    .await
                    .map_err(|e| AttemptError::retry(format!("写入失败：{e}")))?;
                drop(writer);
                if let Some(expected) = expected_total
                    && written != expected
                {
                    remove_quietly(&part, cancel).await;
                    remove_quietly(&etag_sidecar, cancel).await;
                    let reason =
                        format!("{SIZE_MISMATCH}应为 {expected} 字节，实际 {written} 字节");
                    return Err(AttemptError::retry(reason));
                }
                let precomputed = live_hashes.unwrap_or_default();
                finish_file_with_hashes(&part, item, &precomputed, self.engine.as_deref(), cancel)
                    .await?;
            }
        }

        let received = written - resume_from;
        Ok(received)
    }
}

/// 「（已切换备选源）」只在后面确实还有地址可换时才写；只有一个地址时照实说失败原因。
fn switched_source_reason(reason: String, has_other_candidate: bool) -> String {
    if has_other_candidate {
        format!("{reason}（已切换备选源）")
    } else {
        reason
    }
}
