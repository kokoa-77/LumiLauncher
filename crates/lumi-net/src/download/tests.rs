use super::*;

#[test]
fn host_header_only_goes_to_listed_hosts() {
    let header = HostHeader {
        hosts: &["edge.forgecdn.net"],
        name: "x-api-key",
        value: Secret::new("k".to_owned()),
    };
    assert!(header.applies_to("https://edge.forgecdn.net/files/1/2/a.jar"));
    assert!(header.applies_to("https://EDGE.forgecdn.net:443/files/a.jar"));
    for other in [
        "http://edge.forgecdn.net/files/a.jar",
        "https://edge.forgecdn.net.evil.com/a.jar",
        "https://evil.com/edge.forgecdn.net/a.jar",
        "https://user@evil.com/a.jar",
        "https://cdn.modrinth.com/a.jar",
    ] {
        assert!(!header.applies_to(other), "{other}");
    }
}

#[test]
fn part_file_sits_next_to_the_target() {
    assert_eq!(
        part_path(Path::new("a/b/client.jar")),
        PathBuf::from("a/b/client.jar.part")
    );
}

#[test]
fn retry_only_transient_statuses() {
    assert!(is_retryable(StatusCode::SERVICE_UNAVAILABLE));
    assert!(is_retryable(StatusCode::TOO_MANY_REQUESTS));
    assert!(!is_retryable(StatusCode::NOT_FOUND));
    assert!(!is_retryable(StatusCode::FORBIDDEN));
}

#[test]
fn structure_checks_catch_corrupt_jar_json_xml_and_accept_valid() {
    use std::io::Write;
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("META-INF/MANIFEST.MF", options).unwrap();
        zip.write_all(b"Manifest-Version: 1.0\n").unwrap();
        zip.finish().unwrap();
    }
    let valid_zip = cursor.into_inner();
    assert!(verify_structure_bytes(&valid_zip, Path::new("mod.jar")).is_ok());

    let mut truncated = valid_zip.clone();
    truncated.truncate(valid_zip.len() - 10);
    assert!(verify_structure_bytes(&truncated, Path::new("mod.jar")).is_err());

    assert!(verify_structure_bytes(br#"{"ok":true}"#, Path::new("m.json")).is_ok());
    assert!(verify_structure_bytes(br#"{"ok":"#, Path::new("m.json")).is_err());
    assert!(
        verify_structure_bytes(b"<metadata></metadata>", Path::new("maven-metadata.xml")).is_ok()
    );
    assert!(
        verify_structure_bytes(b"<!DOCTYPE html><html>", Path::new("maven-metadata.xml")).is_err()
    );
}

#[tokio::test]
async fn engine_reserves_interactive_slots_under_batch_saturation() {
    let doh = Arc::new(Doh::new(true).unwrap());
    let watcher = Arc::new(ProxyWatcher::new());
    let engine = Arc::new(DownloadEngine::new(doh, watcher, &ProxySettings::default()).unwrap());
    let cancel = CancellationToken::new();

    let mut batch_permits = Vec::new();
    for _ in 0..BATCH_NET_SLOTS {
        batch_permits.push(
            engine
                .acquire_net(DownloadPriority::Batch, &cancel)
                .await
                .unwrap(),
        );
    }
    assert_eq!(engine.net_batch_sem().available_permits(), 0);
    assert!(engine.net_total_sem().available_permits() >= 16);

    // Interactive 仍能立即拿到连接许可，不被 Batch 饿死
    let interactive = tokio::time::timeout(
        Duration::from_millis(100),
        engine.acquire_net(DownloadPriority::Interactive, &cancel),
    )
    .await
    .unwrap();
    assert!(interactive.is_some());
}

#[tokio::test]
async fn downloads_an_empty_file_without_a_partial_file() {
    use tokio::io::AsyncReadExt;

    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let serve = tokio::spawn(async move {
        let (mut socket, _) = server.accept().await.unwrap();
        let mut request = [0; 4096];
        assert!(socket.read(&mut request).await.unwrap() > 0);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("empty");
    let item = DownloadItem {
        urls: vec![format!("http://{address}/empty")],
        path: path.clone(),
        sha1: Some("da39a3ee5e6b4b0d3255bfef95601890afd80709".to_owned()),
        size: Some(0),
        ..Default::default()
    };
    let downloader = Downloader::new(Client::builder().no_proxy().build().unwrap(), 1);
    downloader
        .download_all(&[item], &CancellationToken::new(), |_| {})
        .await
        .unwrap();
    serve.await.unwrap();
    assert!(fs::read(path).await.unwrap().is_empty());
}

#[tokio::test]
async fn sha1_of_known_content() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hello.txt");
    std::fs::write(&path, b"hello").unwrap();
    assert_eq!(
        sha1_file(&path).await.unwrap(),
        "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d"
    );
}

#[tokio::test]
async fn disk_ewma_normalizes_large_merges_and_debounces_backpressure() {
    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(ProxyWatcher::new());
    let engine = DownloadEngine::new(doh, watcher, &ProxySettings::default()).unwrap();

    // 64 MiB 合并耗时 200ms ≈ 3.125 ms/MiB，绝不应把 SSD 误判为 >= 50ms 慢盘背压
    for _ in 0..8 {
        engine.record_disk_write_ms(200.0, 64 * 1024 * 1024);
    }
    assert!(engine.disk_ewma_ms() < 10.0);
    let snap_fast = engine.runtime_metrics();
    assert!(
        !snap_fast
            .recent_events
            .iter()
            .any(|e| e.kind == TransferMetricEventKind::DiskBackpressure)
    );

    // 真正慢盘（20 MiB 耗时 3000ms = 150 ms/MiB）跨过阈值，10s 冷却期内只推一条事件
    for _ in 0..10 {
        engine.record_disk_write_ms(3000.0, 20 * 1024 * 1024);
    }
    assert!(engine.disk_ewma_ms() >= 50.0);
    let snap_slow = engine.runtime_metrics();
    let count = snap_slow
        .recent_events
        .iter()
        .filter(|e| e.kind == TransferMetricEventKind::DiskBackpressure)
        .count();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn pause_resume_mixed_batch_has_zero_bounce_and_exact_total() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut small_data = vec![0u8; 700 * 1024];
    let mut big_data = vec![0u8; 4 * 1024 * 1024 + 8192];
    for (i, b) in small_data.iter_mut().enumerate() {
        *b = ((i * 5 + 1) % 256) as u8;
    }
    for (i, b) in big_data.iter_mut().enumerate() {
        *b = ((i * 11 + 7) % 256) as u8;
    }
    let small_sha1 = {
        let mut h = Sha1::new();
        h.update(&small_data);
        super::super::to_hex(&h.finalize())
    };
    let big_sha1 = {
        let mut h = Sha1::new();
        h.update(&big_data);
        super::super::to_hex(&h.finalize())
    };
    let total_expected = (small_data.len() + big_data.len()) as u64;
    let small_srv = Arc::new(small_data.clone());
    let big_srv = Arc::new(big_data.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let s_data = small_srv.clone();
            let b_data = big_srv.clone();
            tokio::spawn(async move {
                let mut req = [0u8; 4096];
                let Ok(n) = sock.read(&mut req).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req_text = String::from_utf8_lossy(&req[..n]);
                let first_line = req_text.lines().next().unwrap_or("");
                let data = if first_line.contains("/small.jar") {
                    s_data
                } else {
                    b_data
                };
                let total = data.len();
                let range_line = req_text.lines().find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("range: bytes=")
                        .map(str::to_owned)
                });
                let (hdr, slice) = if let Some(r) = range_line {
                    let (s, e) = r.trim().split_once('-').unwrap_or(("0", ""));
                    let start = s.parse::<usize>().unwrap_or(0);
                    let end = if e.is_empty() {
                        total - 1
                    } else {
                        e.parse::<usize>().unwrap_or(total - 1).min(total - 1)
                    };
                    let slice = &data[start..=end];
                    let hdr = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nETag: \"mix-v1\"\r\nConnection: close\r\n\r\n",
                        slice.len()
                    );
                    (hdr, slice)
                } else {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nETag: \"mix-v1\"\r\nConnection: close\r\n\r\n"
                    );
                    (hdr, data.as_slice())
                };
                if sock.write_all(hdr.as_bytes()).await.is_err() {
                    return;
                }
                for chunk in slice.chunks(32 * 1024) {
                    if sock.write_all(chunk).await.is_err() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(6)).await;
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let small_path = dir.path().join("small.jar");
    let big_path = dir.path().join("big.jar");
    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(ProxyWatcher::new());
    let engine = Arc::new(DownloadEngine::new(doh, watcher, &ProxySettings::default()).unwrap());
    let pause = PauseControl::new();
    let downloader =
        Downloader::from_engine(engine, DownloadPriority::Interactive, 2).with_pause(pause.clone());

    let items = vec![
        DownloadItem {
            urls: vec![format!("http://{addr}/small.jar")],
            path: small_path.clone(),
            sha1: Some(small_sha1),
            size: Some(small_data.len() as u64),
            ..Default::default()
        },
        DownloadItem {
            urls: vec![format!("http://{addr}/big.jar")],
            path: big_path.clone(),
            sha1: Some(big_sha1),
            size: Some(big_data.len() as u64),
            ..Default::default()
        },
    ];

    let max_seen = Arc::new(AtomicU64::new(0));
    let bounced = Arc::new(AtomicBool::new(false));
    let pause_cycles = Arc::new(AtomicU32::new(0));
    let p_ctrl = pause.clone();
    let seen_clone = max_seen.clone();
    let cycles_clone = pause_cycles.clone();
    tokio::spawn(async move {
        for threshold in [300 * 1024, 1500 * 1024] {
            loop {
                tokio::time::sleep(Duration::from_millis(25)).await;
                if seen_clone.load(Ordering::Acquire) >= threshold {
                    p_ctrl.pause();
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    p_ctrl.resume();
                    cycles_clone.fetch_add(1, Ordering::AcqRel);
                    break;
                }
            }
        }
    });

    let seen_cb = max_seen.clone();
    let bounced_cb = bounced.clone();
    let report = downloader
        .download_all(&items, &CancellationToken::new(), |p| {
            let prev = seen_cb.load(Ordering::Acquire);
            if p.done_bytes < prev {
                bounced_cb.store(true, Ordering::Release);
            } else {
                seen_cb.store(p.done_bytes, Ordering::Release);
            }
        })
        .await
        .unwrap();

    assert_eq!(pause_cycles.load(Ordering::Acquire), 2);
    assert!(
        !bounced.load(Ordering::Acquire),
        "暂停/恢复绝不允许进度回弹"
    );
    assert_eq!(max_seen.load(Ordering::Acquire), total_expected);
    assert_eq!(report.downloaded, 2);
    assert_eq!(std::fs::read(&small_path).unwrap(), small_data);
    assert_eq!(std::fs::read(&big_path).unwrap(), big_data);
}

#[tokio::test]
async fn tampered_source_and_ssrf_redirect_are_blocked_and_fallback() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let good_payload = b"PK\x03\x04valid_official_jar_payload".to_vec();
    let good_sha1 = {
        let mut h = Sha1::new();
        h.update(&good_payload);
        to_hex(&h.finalize())
    };

    let bad_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bad_addr = bad_listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = bad_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("/");
                if path == "/ssrf" {
                    let _ = sock
                        .write_all(b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                } else if path == "/html" {
                    let body = b"<!doctype html><html><body>hijack</body></html>";
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                } else {
                    let evil = b"PK\x03\x04corrupted_mirror_bytes_xxx";
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        evil.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(evil).await;
                }
            });
        }
    });

    let ok_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ok_addr = ok_listener.local_addr().unwrap();
    let ok_bytes = good_payload.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = ok_listener.accept().await {
            let data = ok_bytes.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    data.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(&data).await;
            });
        }
    });

    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(ProxyWatcher::new());
    let engine = Arc::new(DownloadEngine::new(doh, watcher, &ProxySettings::default()).unwrap());
    let downloader = Downloader::from_engine(engine.clone(), DownloadPriority::Interactive, 2);

    let dir = tempfile::tempdir().unwrap();
    let out1 = dir.path().join("recovered.jar");
    let report = downloader
        .download_all(
            &[DownloadItem {
                urls: vec![
                    format!("http://{bad_addr}/html"),
                    format!("http://{bad_addr}/ssrf"),
                    format!("http://{bad_addr}/tamper"),
                    format!("http://{ok_addr}/ok.jar"),
                ],
                path: out1.clone(),
                sha1: Some(good_sha1),
                size: Some(good_payload.len() as u64),
                ..Default::default()
            }],
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(report.downloaded, 1);
    assert_eq!(std::fs::read(&out1).unwrap(), good_payload);
    assert!(engine.runtime_metrics().fallbacks >= 1);
}

/// 整改阶段 5 冻结批尾对冲：一批 5 个小文件、最后一个第一次请求卡 5 秒，
/// 也不再另开连接去抢（对冲次数为 0），文件照样等到下完、校验通过。
#[tokio::test]
async fn batch_tail_hedge_stays_off_while_frozen() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let payloads: Vec<Vec<u8>> = (0..5)
        .map(|idx| vec![b'A' + idx as u8; 16 * 1024])
        .collect();
    let sha1s: Vec<String> = payloads
        .iter()
        .map(|p| {
            let mut h = Sha1::new();
            h.update(p);
            to_hex(&h.finalize())
        })
        .collect();

    let srv_payloads = Arc::new(payloads.clone());
    let f4_requests = Arc::new(AtomicUsize::new(0));
    let f4_req_srv = f4_requests.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let payloads_c = srv_payloads.clone();
            let f4_c = f4_req_srv.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let Ok(n) = sock.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("/f0");
                let idx: usize = path.trim_start_matches("/f").parse().unwrap_or(0);
                if idx == 4 {
                    let nth = f4_c.fetch_add(1, Ordering::AcqRel);
                    if nth == 0 {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                }
                let body = &payloads_c[idx];
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(body).await;
            });
        }
    });

    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(ProxyWatcher::new());
    let engine = Arc::new(DownloadEngine::new(doh, watcher, &ProxySettings::default()).unwrap());
    engine.set_tail_hedge_delay_override(Some(Duration::from_millis(80)));
    let downloader = Downloader::from_engine(engine.clone(), DownloadPriority::Interactive, 4);

    let dir = tempfile::tempdir().unwrap();
    let items: Vec<DownloadItem> = (0..5)
        .map(|i| DownloadItem {
            urls: vec![format!("http://{addr}/f{i}")],
            path: dir.path().join(format!("f{i}.bin")),
            sha1: Some(sha1s[i].clone()),
            size: Some(payloads[i].len() as u64),
            ..Default::default()
        })
        .collect();
    let total_expected: u64 = payloads.iter().map(|p| p.len() as u64).sum();

    let started = Instant::now();
    let last_done = Arc::new(AtomicU64::new(0));
    let last_done_cb = last_done.clone();
    let report = downloader
        .download_all(&items, &CancellationToken::new(), |p| {
            last_done_cb.store(p.done_bytes, Ordering::Release);
        })
        .await
        .unwrap();
    let elapsed = started.elapsed();

    assert_eq!(engine.tail_hedges_launched(), 0, "冻结期间不发对冲请求");
    assert_eq!(engine.tail_hedges_won(), 0);
    assert!(
        elapsed >= Duration::from_secs(4),
        "没有对冲，就要等卡住的那次请求自己回来，实际耗时 {elapsed:?}"
    );
    assert_eq!(report.downloaded, 5);
    assert_eq!(last_done.load(Ordering::Acquire), total_expected);
    for (i, expected) in payloads.iter().enumerate() {
        assert_eq!(&std::fs::read(&items[i].path).unwrap(), expected);
    }
}

#[tokio::test]
async fn batch_tail_hedge_is_strictly_zero_when_metered_or_throttled() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let payloads: Vec<Vec<u8>> = (0..5).map(|idx| vec![b'K' + idx as u8; 8 * 1024]).collect();
    let sha1s: Vec<String> = payloads
        .iter()
        .map(|p| {
            let mut h = Sha1::new();
            h.update(p);
            to_hex(&h.finalize())
        })
        .collect();

    let srv_payloads = Arc::new(payloads.clone());
    let slow_requests = Arc::new(AtomicUsize::new(0));
    let slow_req_srv = slow_requests.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let payloads_c = srv_payloads.clone();
            let slow_c = slow_req_srv.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let Ok(n) = sock.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split_whitespace().nth(1).unwrap_or("/f0");
                let idx: usize = path.trim_start_matches("/f").parse().unwrap_or(0);
                if idx == 4 {
                    slow_c.fetch_add(1, Ordering::AcqRel);
                    tokio::time::sleep(Duration::from_millis(220)).await;
                }
                let body = &payloads_c[idx];
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(body).await;
            });
        }
    });

    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(ProxyWatcher::new());
    let engine = Arc::new(DownloadEngine::new(doh, watcher, &ProxySettings::default()).unwrap());
    engine.set_tail_hedge_delay_override(Some(Duration::from_millis(40)));
    let downloader = Downloader::from_engine(engine.clone(), DownloadPriority::Interactive, 4);

    // Case A: 计费网络严格 0 对冲
    engine.set_metered(true);
    let dir_a = tempfile::tempdir().unwrap();
    let items_a: Vec<DownloadItem> = (0..5)
        .map(|i| DownloadItem {
            urls: vec![format!("http://{addr}/f{i}")],
            path: dir_a.path().join(format!("a_{i}.bin")),
            sha1: Some(sha1s[i].clone()),
            size: Some(payloads[i].len() as u64),
            ..Default::default()
        })
        .collect();
    let rep_a = downloader
        .download_all(&items_a, &CancellationToken::new(), |_| {})
        .await
        .unwrap();
    assert_eq!(rep_a.downloaded, 5);
    assert_eq!(slow_requests.load(Ordering::Acquire), 1);
    assert_eq!(engine.tail_hedges_launched(), 0);

    // Case B: 限速模式严格 0 对冲
    engine.set_metered(false);
    let cfg = DownloadSettings {
        speed_limit_kib_per_sec: 4096,
        ..DownloadSettings::default()
    };
    engine.apply_settings(&cfg);

    let dir_b = tempfile::tempdir().unwrap();
    let items_b: Vec<DownloadItem> = (0..5)
        .map(|i| DownloadItem {
            urls: vec![format!("http://{addr}/f{i}")],
            path: dir_b.path().join(format!("b_{i}.bin")),
            sha1: Some(sha1s[i].clone()),
            size: Some(payloads[i].len() as u64),
            ..Default::default()
        })
        .collect();
    let rep_b = downloader
        .download_all(&items_b, &CancellationToken::new(), |_| {})
        .await
        .unwrap();
    assert_eq!(rep_b.downloaded, 5);
    assert_eq!(slow_requests.load(Ordering::Acquire), 2);
    assert_eq!(engine.tail_hedges_launched(), 0);
}

#[tokio::test]
async fn disk_pool_hot_update_never_deadlocks_acquire_many() {
    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(ProxyWatcher::new());
    let engine = Arc::new(DownloadEngine::new(doh, watcher, &ProxySettings::default()).unwrap());

    let mut slow_cfg = DownloadSettings {
        disk_write_mode: DiskWriteMode::Manual,
        max_disk_writers: 4,
        ..DownloadSettings::default()
    };
    engine.apply_settings(&slow_cfg);
    engine.record_disk_write_ms(200.0, 1024);

    slow_cfg.max_disk_writers = 32;
    engine.apply_settings(&slow_cfg);

    let cancel = CancellationToken::new();
    let permit = tokio::time::timeout(Duration::from_millis(200), engine.acquire_disk(&cancel))
        .await
        .expect("disk pool hot update must not deadlock acquire_many_owned");
    assert!(permit.is_some());
}

#[tokio::test]
async fn concurrent_downloads_to_same_path_serialize_without_corruption() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut payload = vec![0u8; 1500 * 1024];
    for (i, b) in payload.iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }
    let expected_sha1 = {
        let mut h = Sha1::new();
        h.update(&payload);
        to_hex(&h.finalize())
    };
    let srv_payload = Arc::new(payload.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let data = srv_payload.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 512];
                let _ = sock.read(&mut buf).await;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    data.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(&data).await;
            });
        }
    });

    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(ProxyWatcher::new());
    let engine = Arc::new(DownloadEngine::new(doh, watcher, &ProxySettings::default()).unwrap());
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("shared-lib.jar");
    let item = DownloadItem {
        urls: vec![format!("http://{addr}/shared-lib.jar")],
        path: target.clone(),
        sha1: Some(expected_sha1),
        size: Some(payload.len() as u64),
        ..Default::default()
    };
    let dl1 = Downloader::from_engine(engine.clone(), DownloadPriority::Interactive, 2);
    let dl2 = Downloader::from_engine(engine, DownloadPriority::Batch, 2);
    let c = CancellationToken::new();
    let (r1, r2) = tokio::join!(
        dl1.download_all(std::slice::from_ref(&item), &c, |_| {}),
        dl2.download_all(std::slice::from_ref(&item), &c, |_| {}),
    );
    let r1 = r1.unwrap();
    let r2 = r2.unwrap();
    assert_eq!(r1.downloaded + r2.downloaded, 1);
    assert_eq!(r1.skipped + r2.skipped, 1);
    assert_eq!(std::fs::read(&target).unwrap(), payload);
    assert!(!part_path(&target).exists());
}

#[tokio::test]
async fn single_stream_resume_skips_html_sniff_on_middle_bytes_and_validates_etag() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut payload = vec![b'A'; 128];
    payload.extend_from_slice(b"<!DOCTYPE html>embedded-text-in-mod-jar");
    payload.resize(2048, b'B');
    let expected_sha1 = {
        let mut h = Sha1::new();
        h.update(&payload);
        to_hex(&h.finalize())
    };
    let srv_payload = Arc::new(payload.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let data = srv_payload.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let has_range = req.to_ascii_lowercase().contains("range: bytes=128-");
                if has_range {
                    let tail = &data[128..];
                    let hdr = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 128-{}/{}\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                        data.len() - 1,
                        data.len(),
                        tail.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(tail).await;
                } else {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                        data.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(&data).await;
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("mod-with-html-docs.jar");
    std::fs::write(part_path(&target), &payload[..128]).unwrap();
    std::fs::write(part_etag_path(&target), "\"v1\"\n").unwrap();

    let client = crate::build_client().unwrap();
    let dl = Downloader::new(client, 1);
    let item = DownloadItem {
        urls: vec![format!("http://{addr}/mod.jar")],
        path: target.clone(),
        sha1: Some(expected_sha1),
        size: Some(payload.len() as u64),
        ..Default::default()
    };
    let rep = dl
        .download_all(&[item], &CancellationToken::new(), |_| {})
        .await
        .unwrap();
    assert_eq!(rep.downloaded, 1);
    assert_eq!(std::fs::read(&target).unwrap(), payload);
    assert!(!part_etag_path(&target).exists());
}

#[test]
fn custom_mirror_root_enforces_https_ssrf_allowlist_and_excludes_credentials() {
    assert_eq!(
        mirror_candidate_url(
            "https://mirror.example.org/cache/",
            "https://cdn.modrinth.com/data/abc/versions/1.0/mod.jar?x=1"
        )
        .as_deref(),
        Some("https://mirror.example.org/cache/cdn.modrinth.com/data/abc/versions/1.0/mod.jar?x=1")
    );
    // 拒绝私网/非 HTTPS 自定义端点
    assert_eq!(
        mirror_candidate_url(
            "http://mirror.example.org/cache",
            "https://cdn.modrinth.com/data/mod.jar"
        ),
        None
    );
    assert_eq!(
        mirror_candidate_url(
            "https://127.0.0.1/cache",
            "https://cdn.modrinth.com/data/mod.jar"
        ),
        None
    );
    // 绝不映射到认证或 CurseForge/非白名单官方域名
    assert_eq!(
        mirror_candidate_url(
            "https://mirror.example.org/cache",
            "https://api.curseforge.com/v1/mods/432"
        ),
        None
    );
    assert_eq!(
        mirror_candidate_url(
            "https://mirror.example.org/cache",
            "https://login.live.com/oauth20_token.srf"
        ),
        None
    );

    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(ProxyWatcher::new());
    let engine = Arc::new(DownloadEngine::new(doh, watcher, &ProxySettings::default()).unwrap());
    let cfg = DownloadSettings {
        custom_mirror_root: Some("https://mirror.example.org/mc".to_owned()),
        ..DownloadSettings::default()
    };
    engine.apply_settings(&cfg);

    // 带认证头（CurseForge Key）时绝不插入镜像
    let cf_dl = Downloader::from_engine(engine.clone(), DownloadPriority::Interactive, 1)
        .with_host_header(Some(HostHeader {
            hosts: &["edge.forgecdn.net"],
            name: "x-api-key",
            value: Secret::new("secret".to_owned()),
        }));
    let cf_item = DownloadItem {
        urls: vec!["https://cdn.modrinth.com/data/x.jar".to_owned()],
        path: PathBuf::from("x.jar"),
        sha1: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
        size: Some(12),
        ..Default::default()
    };
    let planned_cf = cf_dl.plan_download_candidates(&cf_item);
    assert_eq!(planned_cf.len(), 1);
    assert!(!planned_cf[0].url.contains("mirror.example.org"));

    // 无强哈希文件绝不插入镜像
    let pub_dl = Downloader::from_engine(engine, DownloadPriority::Interactive, 1);
    let unhashed = DownloadItem {
        sha1: None,
        ..cf_item.clone()
    };
    let planned_unhashed = pub_dl.plan_download_candidates(&unhashed);
    assert_eq!(planned_unhashed.len(), 1);

    // 有强哈希且无认证头的公开资源：镜像排在官方源前（官方源兜底保留）
    let planned_ok = pub_dl.plan_download_candidates(&cf_item);
    assert_eq!(planned_ok.len(), 2);
    assert!(
        planned_ok[0]
            .url
            .starts_with("https://mirror.example.org/mc/")
    );
    assert!(planned_ok[1].url.starts_with("https://cdn.modrinth.com/"));

    // 仅携带 SHA-256 或 SHA-512 也视为强哈希，可走自定义镜像并由校验防篡改
    let sha256_only = DownloadItem {
        sha1: None,
        sha256: Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned()),
        ..cf_item.clone()
    };
    assert_eq!(pub_dl.plan_download_candidates(&sha256_only).len(), 2);
}

#[tokio::test]
async fn sha256_and_sha512_verify_and_reject_tamper() {
    use tokio::io::AsyncReadExt;

    let small_payload = b"hello lumi sha256 ram fast path".to_vec();
    let expected_sha256 = {
        let mut hs = LiveHashers::new(false, true, false);
        hs.update(&small_payload);
        hs.finalize().sha256.unwrap()
    };
    let mut big_payload = vec![0x5Au8; 1_250_000];
    big_payload[123] = 0xAB;
    let expected_sha512 = {
        let mut hs = LiveHashers::new(false, false, true);
        hs.update(&big_payload);
        hs.finalize().sha512.unwrap()
    };

    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = server.local_addr().unwrap();
    let s_payload = small_payload.clone();
    let b_payload = big_payload.clone();
    let serve = tokio::spawn(async move {
        for _ in 0..8 {
            let Ok((mut socket, _)) = server.accept().await else {
                break;
            };
            let sp = s_payload.clone();
            let bp = b_payload.clone();
            tokio::spawn(async move {
                let mut req = [0u8; 4096];
                let n = socket.read(&mut req).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&req[..n]);
                let body = if head.contains("/ram-ok") || head.contains("/ram-bad") {
                    sp
                } else {
                    bp
                };
                let resp_head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(resp_head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let dl = Downloader::new(Client::builder().no_proxy().build().unwrap(), 2);

    // 1) RAM 快车道 SHA-256 校验通过与篡改拦截
    let ram_ok = dir.path().join("ram-ok.bin");
    dl.download_all(
        &[DownloadItem {
            urls: vec![format!("http://{addr}/ram-ok")],
            path: ram_ok.clone(),
            sha256: Some(expected_sha256.clone()),
            size: Some(small_payload.len() as u64),
            ..Default::default()
        }],
        &CancellationToken::new(),
        |_| {},
    )
    .await
    .unwrap_or_else(|e| panic!("ram-ok failed: {e:?}"));
    assert_eq!(fs::read(&ram_ok).await.unwrap(), small_payload);

    let ram_bad = dir.path().join("ram-bad.bin");
    let err = dl
        .download_all(
            &[DownloadItem {
                urls: vec![format!("http://{addr}/ram-bad")],
                path: ram_bad.clone(),
                sha256: Some("0".repeat(64)),
                size: Some(small_payload.len() as u64),
                ..Default::default()
            }],
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();
    let DownloadError::Failed(failures) = err else {
        panic!("expected Failed, got {err:?}");
    };
    assert!(failures[0].reason.contains("SHA-256"), "{failures:?}");
    assert!(failures[0].is_integrity_mismatch());
    assert!(!ram_bad.exists());

    // 2) >1 MiB 溢出磁盘通道 SHA-512 校验通过与篡改拦截
    let disk_ok = dir.path().join("disk-ok.bin");
    dl.download_all(
        &[DownloadItem {
            urls: vec![format!("http://{addr}/disk-ok")],
            path: disk_ok.clone(),
            sha512: Some(expected_sha512),
            size: Some(big_payload.len() as u64),
            ..Default::default()
        }],
        &CancellationToken::new(),
        |_| {},
    )
    .await
    .unwrap_or_else(|e| panic!("disk-ok failed: {e:?}"));
    assert_eq!(fs::read(&disk_ok).await.unwrap(), big_payload);

    let disk_bad = dir.path().join("disk-bad.bin");
    let err512 = dl
        .download_all(
            &[DownloadItem {
                urls: vec![format!("http://{addr}/disk-bad")],
                path: disk_bad.clone(),
                sha512: Some("f".repeat(128)),
                size: Some(big_payload.len() as u64),
                ..Default::default()
            }],
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap_err();
    let DownloadError::Failed(failures512) = err512 else {
        panic!("expected Failed, got {err512:?}");
    };
    assert!(failures512[0].reason.contains("SHA-512"), "{failures512:?}");
    assert!(failures512[0].is_integrity_mismatch());
    assert!(!disk_bad.exists());

    serve.abort();
}

/// 2026-12-05 阶段 1 真机日志：只有一个地址的文件连不上，失败原因却写「（已切换备选源）」。
#[tokio::test]
async fn single_url_failure_does_not_claim_a_switched_source() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);

    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(ProxyWatcher::new());
    let engine = Arc::new(DownloadEngine::new(doh, watcher, &ProxySettings::default()).unwrap());
    let downloader = Downloader::from_engine(engine, DownloadPriority::Interactive, 1);
    let dir = tempfile::tempdir().unwrap();
    let result = downloader
        .download_all(
            &[DownloadItem {
                urls: vec![format!("https://127.0.0.1:{port}/jvm.lib")],
                path: dir.path().join("jvm.lib"),
                sha1: Some("aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d".to_owned()),
                size: Some(5),
                ..Default::default()
            }],
            &CancellationToken::new(),
            |_| {},
        )
        .await;
    let Err(DownloadError::Failed(failures)) = result else {
        panic!("应当下载失败：{result:?}");
    };
    assert_eq!(failures.len(), 1);
    assert!(
        !failures[0].reason.contains("已切换备选源"),
        "{}",
        failures[0].reason
    );
}

/// 阶段 2（方案 B）：填了自定义下载端点后，Forge 安装器、安装器里列的库文件、Mojang 映射文件
/// 这些带官方哈希的大文件先走端点、官方兜底；`.sha1`、版本清单这类「官方哈希的来源」没有哈希，
/// 永远只走官方。端点给了错文件时删掉换下一个地址，由
/// `tampered_source_and_ssrf_redirect_are_blocked_and_fallback` 覆盖（端点必须是公网 HTTPS，测试里起不了）。
#[test]
fn forge_files_use_the_custom_endpoint_but_hash_sources_stay_official() {
    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(ProxyWatcher::new());
    let engine = Arc::new(DownloadEngine::new(doh, watcher, &ProxySettings::default()).unwrap());
    engine.apply_settings(&DownloadSettings {
        custom_mirror_root: Some("https://mirror.example.org/mc".to_owned()),
        ..DownloadSettings::default()
    });
    let dl = Downloader::from_engine(engine, DownloadPriority::Batch, 1);
    let hashed = |url: &str| DownloadItem {
        urls: vec![url.to_owned()],
        path: PathBuf::from("f"),
        sha1: Some("0123456789abcdef0123456789abcdef01234567".to_owned()),
        ..Default::default()
    };

    for official in [
        "https://maven.minecraftforge.net/net/minecraftforge/forge/1.20.1-47.4.28/forge-1.20.1-47.4.28-installer.jar",
        "https://maven.minecraftforge.net/net/minecraftforge/fmlcore/1.20.1-47.4.28/fmlcore-1.20.1-47.4.28.jar",
        "https://piston-data.mojang.com/v1/objects/0123456789abcdef0123456789abcdef01234567/client.txt",
    ] {
        let planned: Vec<String> = dl
            .plan_download_candidates(&hashed(official))
            .into_iter()
            .map(|c| c.url)
            .collect();
        assert!(
            planned[0].starts_with("https://mirror.example.org/mc/"),
            "{planned:?}"
        );
        assert!(
            planned.iter().any(|u| u == official),
            "官方地址要留着兜底：{planned:?}"
        );
    }

    for hash_source in [
        "https://maven.minecraftforge.net/net/minecraftforge/forge/1.20.1-47.4.28/forge-1.20.1-47.4.28-installer.jar.sha1",
        "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json",
    ] {
        let item = DownloadItem {
            sha1: None,
            ..hashed(hash_source)
        };
        let planned = dl.plan_download_candidates(&item);
        assert!(
            planned
                .iter()
                .all(|c| !c.url.contains("mirror.example.org")),
            "{hash_source} 不能走端点"
        );
    }
}

/// 阶段 2 计划 2.6：失败后点重试是整个任务重来，已经下好、哈希对得上的文件
/// （安装器留在 `.mcl-tmp`、原版 jar、模组）靠这一步跳过，不再发请求。
#[tokio::test]
async fn retry_does_not_download_finished_files_again() {
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let payload = b"PK\x03\x04installer".to_vec();
    let expected_sha1 = {
        let mut h = Sha1::new();
        h.update(&payload);
        to_hex(&h.finalize())
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let body = payload.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            counter.fetch_add(1, AtomicOrdering::SeqCst);
            let data = body.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    data.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(&data).await;
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let item = DownloadItem {
        urls: vec![format!("http://{addr}/installer.jar")],
        path: dir.path().join(".mcl-tmp").join("installer.jar"),
        sha1: Some(expected_sha1),
        size: None,
        ..Default::default()
    };
    let client = Client::builder().no_proxy().build().unwrap();
    let first = Downloader::new(client.clone(), 1)
        .download_all(
            std::slice::from_ref(&item),
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(first.downloaded, 1);
    assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);

    let retry = Downloader::new(client, 1)
        .download_all(
            std::slice::from_ref(&item),
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();
    assert_eq!(retry.skipped, 1);
    assert_eq!(hits.load(AtomicOrdering::SeqCst), 1, "重试时不应再请求");
}

/// 整改阶段 5 冻结官方 CDN 节点比测与切换：引擎对下载路径不交出比测器，
/// 三个调用点（单流吞吐窗口、分段吞吐窗口里的评估和发起比测）都从这一个入口走。
/// 真的比测只对 HTTPS 的官方 CDN 域名发生，本地假服务器触发不了，所以锁住入口。
#[test]
fn edge_pop_switching_is_off_while_frozen() {
    let doh = Arc::new(Doh::new(true).unwrap());
    let watcher = Arc::new(ProxyWatcher::new());
    let engine = DownloadEngine::new(doh, watcher, &ProxySettings::default()).unwrap();
    assert!(engine.edge_switching().is_none());
}
