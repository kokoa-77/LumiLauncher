use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use lumi_foundation::now_millis;
use reqwest::Client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::queue::{MAX_QUEUE_EVENTS, QUEUE_FILE, load_queue, save_queue};
use super::*;

fn sample_heartbeat() -> HeartbeatEvent {
    let mut loader_counts = BTreeMap::new();
    loader_counts.insert("fabric".to_owned(), 2);
    HeartbeatEvent {
        app_version: "0.10.1".to_owned(),
        channel: "release".to_owned(),
        portable: false,
        os_name: "Windows".to_owned(),
        os_version: "10.0.22631".to_owned(),
        arch: "x86_64".to_owned(),
        memory_mb: 32768,
        logical_cores: 16,
        gpu_name: "NVIDIA GeForce RTX 4070 ven_10de dev_2786".to_owned(),
        gpu_tier: "high".to_owned(),
        screen_width: 2560,
        screen_height: 1440,
        ui_scale_percent: 100,
        language: "zh-CN".to_owned(),
        theme: "dark".to_owned(),
        effects: "rich".to_owned(),
        reduce_motion: false,
        proxy_mode: "system".to_owned(),
        doh_enabled: true,
        mc_meta_source: "official_only".to_owned(),
        mc_file_source: "official_only".to_owned(),
        modrinth_source: "official_only".to_owned(),
        curseforge_source: "official_only".to_owned(),
        mod_chinese_prefix: false,
        preserve_name_affixes: false,
        instance_count: 3,
        loader_counts,
    }
}

#[test]
fn roundtrips_all_six_event_variants_and_strips_sensitive_data() {
    let mut feat = BTreeMap::new();
    feat.insert("page_home".to_owned(), 4);
    feat.insert("unsafe key!@#".to_owned(), 2);
    feat.insert("zero_val".to_owned(), 0);

    let events = vec![
        TelemetryEvent::AppHeartbeat(sample_heartbeat()),
        TelemetryEvent::AppStartup(StartupEvent {
            first_screen_ms: 420,
            window_width: 1200,
            window_height: 800,
            is_onboarding: false,
            restored_from_tray: false,
            recovered_tx_count: 1,
        }),
        TelemetryEvent::LaunchOutcome(LaunchTelemetryEvent {
            mc_version: "1.21.1".to_owned(),
            loader_kind: "fabric".to_owned(),
            loader_version: "0.16.0".to_owned(),
            aux_loaders: vec!["iris".to_owned()],
            java_major: 21,
            java_source: "managed".to_owned(),
            max_memory_mb: 4096,
            gc_preset: "auto".to_owned(),
            enabled_mods: 42,
            disabled_mods: 3,
            shader_packs: 1,
            resource_packs: 2,
            quick_play_kind: "world".to_owned(),
            preflight_ms: 12,
            prepare_ms: 340,
            spawn_to_menu_ms: Some(12000),
            play_duration_secs: 600,
            exit_code: Some(1),
            outcome: "crashed".to_owned(),
            error_code: "launch.crashed".to_owned(),
            crash_category: "mod_conflict".to_owned(),
            crash_summary: concat!(
                "player=Alice uuid=550e8400-e29b-41d4-a716-446655440000 ",
                "room=LUMI-ABCD-EFGH-1234 path=C",
                r":\Users\Alice\AppData\.minecraft",
            )
            .to_owned(),
        }),
        TelemetryEvent::TransferOutcome(TransferTelemetryEvent {
            action: "install_content".to_owned(),
            platform: "modrinth".to_owned(),
            source_policy: "officialOnly".to_owned(),
            actual_source: "official".to_owned(),
            total_files: 10,
            total_bytes: 102400,
            duration_ms: 500,
            avg_speed_kib_s: 2048,
            retries: 0,
            hash_mismatches: 0,
            segmented: false,
            success: false,
            error_code: "net.status".to_owned(),
            failed_domain: "https://private-mirror.example.org/secret/path.jar".to_owned(),
            http_status: Some(502),
            root_cause: "upstream".to_owned(),
        }),
        TelemetryEvent::FeatureUsage(FeatureUsageEvent { counts: feat }),
        TelemetryEvent::ErrorEvent(ErrorTelemetryEvent {
            source: "backend_cmd".to_owned(),
            boundary: "launch_start".to_owned(),
            error_code: "auth.failed".to_owned(),
            fingerprint: String::new(),
            summary: "Authorization: Bearer SECRET_TOK email=alice@example.com".to_owned(),
        }),
    ];

    for ev in events {
        let clean = ev.sanitized();
        let json = serde_json::to_string(&QueuedEvent {
            event_id: "ev-1".to_owned(),
            occurred_at: 1_733_640_000_000,
            day: utc_day_from_millis(1_733_640_000_000),
            event: clean.clone(),
        })
        .unwrap();

        for secret in [
            "Alice",
            "550e8400",
            "LUMI-ABCD-EFGH-1234",
            "private-mirror.example.org",
            "SECRET_TOK",
            "alice@example.com",
            "ven_10de",
        ] {
            assert!(!json.contains(secret), "泄漏了 {secret}：{json}");
        }
        let decoded: QueuedEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.event, clean);
    }

    assert_eq!(
        classify_telemetry_domain("https://cdn.modrinth.com/data/x"),
        "cdn.modrinth.com"
    );
    assert_eq!(
        classify_telemetry_domain("https://my-private-mirror.example.com/a"),
        "custom"
    );
    assert_eq!(utc_day_from_millis(1_733_616_000_000), "2024-12-08");
}

#[test]
fn enforces_daily_limits_queue_caps_panic_sync_and_disable_wipe() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = TelemetryConfig {
        data_dir: dir.path().to_path_buf(),
        endpoint: None,
        app_version: "0.10.1".to_owned(),
        enabled: true,
        allow_http_for_test: false,
    };
    let client = TelemetryClient::new(cfg, Client::new());

    // 每日心跳仅记 1 次
    assert!(client.record_heartbeat(sample_heartbeat()));
    assert!(!client.record_heartbeat(sample_heartbeat()));
    assert_eq!(client.queued_len(), 1);

    // 同指纹报错每日限 3 次，第 4 次跳过，不同错误不受限
    for _ in 0..3 {
        assert!(client.record_error("backend_cmd", "cmd_a", "e.timeout", "timed out"));
    }
    assert!(!client.record_error("backend_cmd", "cmd_a", "e.timeout", "timed out"));
    assert!(client.record_error("backend_cmd", "cmd_a", "e.other", "different error"));

    // 模拟 250 条写入：触发 200 条上限淘汰
    for i in 0..250 {
        client.record_event(TelemetryEvent::AppStartup(StartupEvent {
            first_screen_ms: i,
            window_width: 1200,
            window_height: 800,
            is_onboarding: false,
            restored_from_tray: false,
            recovered_tx_count: 0,
        }));
    }
    assert_eq!(client.queued_len(), MAX_QUEUE_EVENTS);

    // 同步 panic 写入（且清理后单独验证持久化读取）
    client.set_enabled(false);
    assert_eq!(client.queued_len(), 0);
    assert!(!dir.path().join(QUEUE_FILE).exists());
    assert!(!client.record_error("backend_cmd", "cmd_b", "e.a", "should skip"));

    // 验证 panic 同步落盘：启用开关开启时能写盘并在下次加载时恢复
    let flag = AtomicBool::new(true);
    TelemetryClient::record_panic_sync(
        dir.path(),
        &flag,
        "0.10.1",
        "panicked with LUMI-ABCD-EFGH-1234",
    );
    let loaded = load_queue(dir.path(), now_millis());
    assert_eq!(loaded.len(), 1);
    let json = serde_json::to_string(&loaded[0]).unwrap();
    assert!(!json.contains("LUMI-ABCD-EFGH-1234"));
    assert!(json.contains("rust_panic"));

    // 验证过期清理（8 天前事件被清除）
    let mut old_ev = loaded[0].clone();
    old_ev.occurred_at = now_millis().saturating_sub(8 * 86_400_000);
    save_queue(dir.path(), &[old_ev]);
    assert!(load_queue(dir.path(), now_millis()).is_empty());

    // 验证关闭标志位时不会写 panic 记录
    flag.store(false, Ordering::Relaxed);
    TelemetryClient::record_panic_sync(dir.path(), &flag, "0.10.1", "ignored panic");
    assert!(!dir.path().join(QUEUE_FILE).exists());
}

#[tokio::test]
async fn flushes_batches_with_idempotent_batch_id_across_retries() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let mut seen_batches = Vec::new();
        for attempt in 0..2 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0_u8; 32 * 1024];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(req.contains("POST /v1/batch "), "{req}");
            assert!(req.contains("LumiLauncher/0.10.1"), "{req}");
            let body = req.split("\r\n\r\n").nth(1).unwrap();
            let parsed: BatchPayload = serde_json::from_str(body).unwrap();
            seen_batches.push((parsed.batch_id, parsed.events.len()));

            let status = if attempt == 0 {
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 2\r\n\r\nno"
            } else {
                "HTTP/1.1 202 Accepted\r\nContent-Length: 15\r\n\r\n{\"accepted\":2}"
            };
            sock.write_all(status.as_bytes()).await.unwrap();
        }
        seen_batches
    });

    let cfg = TelemetryConfig {
        data_dir: dir.path().to_path_buf(),
        endpoint: Some(format!("http://{addr}")),
        app_version: "0.10.1".to_owned(),
        enabled: true,
        allow_http_for_test: true,
    };
    let client = TelemetryClient::new(cfg, Client::new());
    client.record_heartbeat(sample_heartbeat());
    let mut usage = BTreeMap::new();
    usage.insert("page_home".to_owned(), 3);
    client.track_features(&usage);
    assert!(client.flush_feature_usage_to_queue());
    assert_eq!(client.queued_len(), 2);

    // 第一次遇到 500：队列保留
    assert_eq!(client.flush_once().await, FlushOutcome::Deferred);
    assert_eq!(client.queued_len(), 2);

    // 模拟退避结束（通过 flush_on_exit 绕过退避窗口再试一次）：复用同一个 batchId，202 后清空队列
    client.flush_on_exit(Duration::from_secs(2)).await;
    assert_eq!(client.queued_len(), 0);

    let batches = server.await.unwrap();
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0].0, batches[1].0, "重传必须复用同一个 batchId");
    assert_eq!(batches[0].1, 2);
}
