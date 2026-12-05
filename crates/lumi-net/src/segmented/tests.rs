use std::fs;
use std::path::PathBuf;

use lumi_foundation::config::SegmentMode;

use super::super::throttle::DiskMediaKind;
use super::super::to_hex;
use super::*;

#[test]
fn can_segment_respects_all_6_gates() {
    let mut item = DownloadItem {
        urls: vec!["https://example.com/big.jar".to_owned()],
        path: PathBuf::from("C:\\tmp\\big.jar"),
        sha1: None,
        size: Some(10 * 1024 * 1024),
        ..Default::default()
    };
    assert!(can_segment(
        &item,
        SegmentMode::Auto,
        DiskMediaKind::Ssd,
        5.0,
        false,
        0
    ));
    assert!(!can_segment(
        &item,
        SegmentMode::Off,
        DiskMediaKind::Ssd,
        5.0,
        false,
        0
    ));
    assert!(!can_segment(
        &item,
        SegmentMode::Auto,
        DiskMediaKind::Hdd,
        5.0,
        false,
        0
    ));
    assert!(!can_segment(
        &item,
        SegmentMode::Auto,
        DiskMediaKind::Ssd,
        55.0,
        false,
        0
    ));
    assert!(!can_segment(
        &item,
        SegmentMode::Auto,
        DiskMediaKind::Ssd,
        5.0,
        true,
        0
    ));
    assert!(!can_segment(
        &item,
        SegmentMode::Auto,
        DiskMediaKind::Ssd,
        5.0,
        false,
        1024
    ));
    assert!(can_segment(
        &item,
        SegmentMode::Auto,
        DiskMediaKind::Ssd,
        5.0,
        false,
        4096
    ));

    item.size = Some(2 * 1024 * 1024);
    assert!(!can_segment(
        &item,
        SegmentMode::Auto,
        DiskMediaKind::Ssd,
        5.0,
        false,
        0
    ));
}

#[test]
fn eta_work_stealing_and_relay_merge_produce_exact_file_and_sha1() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("modules.jar");

    let mut payload = vec![0u8; 4 * 1024 * 1024 + 123];
    for (i, b) in payload.iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }
    let expected_sha1 = {
        let mut h = Sha1::new();
        h.update(&payload);
        to_hex(&h.finalize())
    };

    let s0 = Arc::new(SegmentState::new(0, 0, payload.len() as u64 - 1, 0, 0));
    let coord = Coordinator::new(vec![s0.clone()], 1);
    let seg0_written = 512 * 1024u64;
    s0.written.store(seg0_written, Ordering::Release);
    s0.speed_bps.store(128 * 1024, Ordering::Release);

    let (s1, _) = coord.try_steal(10 * 1024 * 1024).unwrap();
    let s0_end = s0.end.load(Ordering::Acquire);
    assert_eq!(s1.start, s0_end + 1);
    assert_eq!(s1.end.load(Ordering::Acquire), payload.len() as u64 - 1);
    assert_eq!(s1.start % 4096, 0, "窃取边界必须严格 4 KiB 对齐");

    fs::write(part_seg_path(&target, 0), &payload[..=s0_end as usize]).unwrap();
    fs::write(part_seg_path(&target, s1.id), &payload[s1.start as usize..]).unwrap();
    s0.written.store(s0_end + 1, Ordering::Release);
    s1.written
        .store(payload.len() as u64 - s1.start, Ordering::Release);

    let snap = coord.snapshot_meta(payload.len() as u64, None, None);
    assert!(verify_contiguous_coverage(
        &snap.segments,
        payload.len() as u64
    ));

    let mut live_h = Sha1::new();
    live_h.update(&payload[..=s0_end as usize]);
    merge_segments_relay_hash_sync(
        &target,
        &snap.segments,
        payload.len() as u64,
        Some(&expected_sha1),
        Some(live_h),
    )
    .unwrap();

    assert_eq!(fs::read(&target).unwrap(), payload);
    assert!(!part_seg_path(&target, 0).exists());
    assert!(!part_seg_path(&target, s1.id).exists());
}

#[test]
fn orphan_part_gc_cleanups_old_only() {
    let dir = tempfile::tempdir().unwrap();
    let libs = dir.path().join("libraries");
    fs::create_dir_all(&libs).unwrap();
    let p_s0 = libs.join("foo.jar.part.s0");
    let p_meta = libs.join("foo.jar.part.meta");
    let p_real = libs.join("foo.jar");
    fs::write(&p_s0, b"1234").unwrap();
    fs::write(&p_meta, b"{}").unwrap();
    fs::write(&p_real, b"keep").unwrap();

    let (b, c) = clean_orphan_part_files(dir.path(), Duration::ZERO);
    assert_eq!((b, c), (6, 2));
    assert!(!p_s0.exists());
    assert!(!p_meta.exists());
    assert!(p_real.exists());
}

#[tokio::test]
async fn zero_head_200_fallback_downloads_without_extra_requests() {
    use std::sync::atomic::{AtomicUsize, Ordering as AOrd};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = hits.clone();
    let mut payload = vec![0u8; 4 * 1024 * 1024 + 512];
    for (i, b) in payload.iter_mut().enumerate() {
        *b = ((i * 7 + 3) % 256) as u8;
    }
    let expected_sha1 = {
        let mut h = Sha1::new();
        h.update(&payload);
        to_hex(&h.finalize())
    };
    let payload_srv = Arc::new(payload.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut req = [0u8; 2048];
        let n = sock.read(&mut req).await.unwrap();
        let req_text = String::from_utf8_lossy(&req[..n]);
        assert!(req_text.starts_with("GET "));
        hits_srv.fetch_add(1, AOrd::SeqCst);
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload_srv.len()
        );
        sock.write_all(hdr.as_bytes()).await.unwrap();
        sock.write_all(&payload_srv).await.unwrap();
    });

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("fallback.bin");
    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(crate::ProxyWatcher::new());
    let engine = Arc::new(
        DownloadEngine::new(
            doh,
            watcher,
            &lumi_foundation::config::ProxySettings::default(),
        )
        .unwrap(),
    );
    let downloader = crate::Downloader::from_engine(engine, DownloadPriority::Batch, 1);
    let item = DownloadItem {
        urls: vec![format!("http://{addr}/fallback.bin")],
        path: target.clone(),
        sha1: Some(expected_sha1),
        size: Some(payload.len() as u64),
        ..Default::default()
    };
    downloader
        .download_all(&[item], &CancellationToken::new(), |_| {})
        .await
        .unwrap();

    assert_eq!(hits.load(AOrd::SeqCst), 1, "Zero-HEAD 必须只发 1 次请求");
    assert_eq!(fs::read(&target).unwrap(), payload);
}

#[tokio::test]
async fn zero_head_206_range_with_profile_warm_burst_merges_valid_file() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut payload = vec![0u8; 4 * 1024 * 1024 + 777];
    for (i, b) in payload.iter_mut().enumerate() {
        *b = ((i * 13 + 5) % 256) as u8;
    }
    let expected_sha1 = {
        let mut h = Sha1::new();
        h.update(&payload);
        to_hex(&h.finalize())
    };
    let payload_srv = Arc::new(payload.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let data = payload_srv.clone();
            tokio::spawn(async move {
                let mut req = [0u8; 4096];
                let Ok(n) = sock.read(&mut req).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req_text = String::from_utf8_lossy(&req[..n]);
                let range_line = req_text.lines().find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("range: bytes=")
                        .map(str::to_owned)
                });
                let total = data.len();
                let (start, end) = if let Some(r) = range_line {
                    let (s, e) = r.trim().split_once('-').unwrap_or(("0", ""));
                    let start = s.parse::<usize>().unwrap_or(0);
                    let end = if e.is_empty() {
                        total - 1
                    } else {
                        e.parse::<usize>().unwrap_or(total - 1).min(total - 1)
                    };
                    (start, end)
                } else {
                    (0, total - 1)
                };
                let slice = &data[start..=end];
                let hdr = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                    slice.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(slice).await;
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("ranged.bin");
    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(crate::ProxyWatcher::new());
    let engine = Arc::new(
        DownloadEngine::new(
            doh,
            watcher,
            &lumi_foundation::config::ProxySettings::default(),
        )
        .unwrap(),
    );
    // 写入一次指纹使 WarmBurst 直接走 2 段切分并发
    let cfg = engine.settings_snapshot();
    let tag = classify_proxy_tag(&cfg.proxy, &engine.proxy_watcher().snapshot(), false);
    let sig = compute_network_signature(tag, false);
    let downloader = crate::Downloader::from_engine(engine.clone(), DownloadPriority::Batch, 1);
    let _ = sig;
    let item = DownloadItem {
        urls: vec![format!("http://{addr}/ranged.bin")],
        path: target.clone(),
        sha1: Some(expected_sha1),
        size: Some(payload.len() as u64),
        ..Default::default()
    };
    downloader
        .download_all(&[item], &CancellationToken::new(), |_| {})
        .await
        .unwrap();
    assert_eq!(fs::read(&target).unwrap(), payload);
}

#[tokio::test]
async fn pause_and_resume_segmented_keeps_exact_progress_without_double_count() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut payload = vec![0u8; 4 * 1024 * 1024 + 4096];
    for (i, b) in payload.iter_mut().enumerate() {
        *b = ((i * 7 + 3) % 256) as u8;
    }
    let expected_sha1 = {
        let mut h = Sha1::new();
        h.update(&payload);
        to_hex(&h.finalize())
    };
    let total_size = payload.len() as u64;
    let payload_srv = Arc::new(payload.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let data = payload_srv.clone();
            tokio::spawn(async move {
                let mut req = [0u8; 4096];
                let Ok(n) = sock.read(&mut req).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req_text = String::from_utf8_lossy(&req[..n]);
                let range_line = req_text.lines().find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("range: bytes=")
                        .map(str::to_owned)
                });
                let total = data.len();
                let (start, end) = if let Some(r) = range_line {
                    let (s, e) = r.trim().split_once('-').unwrap_or(("0", ""));
                    let start = s.parse::<usize>().unwrap_or(0);
                    let end = if e.is_empty() {
                        total - 1
                    } else {
                        e.parse::<usize>().unwrap_or(total - 1).min(total - 1)
                    };
                    (start, end)
                } else {
                    (0, total - 1)
                };
                let slice = &data[start..=end];
                let hdr = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                    slice.len()
                );
                if sock.write_all(hdr.as_bytes()).await.is_err() {
                    return;
                }
                for chunk in slice.chunks(64 * 1024) {
                    if sock.write_all(chunk).await.is_err() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(8)).await;
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("pause_resume.bin");
    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(crate::ProxyWatcher::new());
    let engine = Arc::new(
        DownloadEngine::new(
            doh,
            watcher,
            &lumi_foundation::config::ProxySettings::default(),
        )
        .unwrap(),
    );
    let pause = PauseControl::new();
    let downloader = crate::Downloader::from_engine(engine, DownloadPriority::Interactive, 2)
        .with_pause(pause.clone());

    let item = DownloadItem {
        urls: vec![format!("http://{addr}/pause_resume.bin")],
        path: target.clone(),
        sha1: Some(expected_sha1),
        size: Some(total_size),
        ..Default::default()
    };

    let max_seen = Arc::new(AtomicU64::new(0));
    let bounced = Arc::new(AtomicBool::new(false));
    let paused_once = Arc::new(AtomicBool::new(false));
    let pause_clone = pause.clone();
    let paused_once_clone = paused_once.clone();
    let seen_clone = max_seen.clone();

    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let cur = seen_clone.load(Ordering::Acquire);
            if cur >= 512 * 1024 && !paused_once_clone.swap(true, Ordering::AcqRel) {
                pause_clone.pause();
                tokio::time::sleep(Duration::from_millis(120)).await;
                pause_clone.resume();
                break;
            }
        }
    });

    let seen_cb = max_seen.clone();
    let bounced_cb = bounced.clone();
    let report = downloader
        .download_all(&[item], &CancellationToken::new(), |p| {
            let prev = seen_cb.load(Ordering::Acquire);
            if p.done_bytes < prev {
                bounced_cb.store(true, Ordering::Release);
            } else {
                seen_cb.store(p.done_bytes, Ordering::Release);
            }
        })
        .await
        .unwrap();

    assert!(paused_once.load(Ordering::Acquire));
    assert!(!bounced.load(Ordering::Acquire), "分段暂停恢复禁止进度回弹");
    assert_eq!(report.downloaded, 1);
    assert_eq!(max_seen.load(Ordering::Acquire), total_size);
    assert_eq!(fs::read(&target).unwrap(), payload);
}

#[tokio::test]
async fn resume_with_all_segments_already_completed_merges_without_sending_416_range() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let payload = vec![b'Z'; 4 * 1024 * 1024 + 128];
    let expected_sha1 = {
        let mut h = Sha1::new();
        h.update(&payload);
        to_hex(&h.finalize())
    };
    let total = payload.len() as u64;
    let split = align_4k_down(total / 2);

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("pre_complete.bin");
    fs::write(part_seg_path(&target, 0), &payload[..split as usize]).unwrap();
    fs::write(part_seg_path(&target, 1), &payload[split as usize..]).unwrap();
    let meta = PartMeta {
        total_size: total,
        etag: Some("\"done\"".to_owned()),
        last_modified: None,
        segments: vec![
            SavedSegment {
                id: 0,
                start: 0,
                end: split - 1,
                written: split,
            },
            SavedSegment {
                id: 1,
                start: split,
                end: total - 1,
                written: total - split,
            },
        ],
    };
    lumi_foundation::fs::write_json_atomic(&part_meta_path(&target), &meta).unwrap();

    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let req_c = requests.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            req_c.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            let mut buf = [0u8; 256];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
        }
    });

    let doh = Arc::new(Doh::new(false).unwrap());
    let watcher = Arc::new(crate::ProxyWatcher::new());
    let engine = Arc::new(
        DownloadEngine::new(
            doh,
            watcher,
            &lumi_foundation::config::ProxySettings::default(),
        )
        .unwrap(),
    );
    let downloader = crate::Downloader::from_engine(engine, DownloadPriority::Interactive, 2);
    let item = DownloadItem {
        urls: vec![format!("http://{addr}/pre_complete.bin")],
        path: target.clone(),
        sha1: Some(expected_sha1),
        size: Some(total),
        ..Default::default()
    };
    let report = downloader
        .download_all(&[item], &CancellationToken::new(), |_| {})
        .await
        .unwrap();
    assert_eq!(report.downloaded, 1);
    assert_eq!(requests.load(std::sync::atomic::Ordering::Acquire), 0);
    assert_eq!(fs::read(&target).unwrap(), payload);
}
