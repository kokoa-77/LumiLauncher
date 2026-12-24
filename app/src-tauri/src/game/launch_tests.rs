use super::resolve_preflight_java_major;
use launcher_core::java::{JavaArch, JavaInstall, JavaOrigin};
use std::path::PathBuf;

fn fake_java(home: &str, version: &str, major: u32) -> JavaInstall {
    JavaInstall {
        home: PathBuf::from(home),
        executable: PathBuf::from(home).join("bin/java"),
        version: version.to_owned(),
        major,
        is_64bit: true,
        arch: JavaArch::X64,
        origin: JavaOrigin::System,
        vendor: Some("Adoptium".to_owned()),
    }
}

#[test]
fn auto_java_missing_required_does_not_pick_unrelated_java_26() {
    let installs = vec![fake_java("/opt/jdk-26", "26.0.2", 26)];
    assert_eq!(resolve_preflight_java_major(None, &installs, 21), None);
}

#[test]
fn auto_java_with_matching_java_21_selects_21() {
    let installs = vec![
        fake_java("/opt/jdk-26", "26.0.2", 26),
        fake_java("/opt/jdk-21", "21.0.7", 21),
    ];
    assert_eq!(resolve_preflight_java_major(None, &installs, 21), Some(21));
}

#[test]
fn pinned_java_26_is_reported_for_preflight() {
    let j26 = fake_java("/opt/jdk-26", "26.0.2", 26);
    let j26_id = j26.id();
    let installs = vec![j26, fake_java("/opt/jdk-21", "21.0.7", 21)];
    assert_eq!(
        resolve_preflight_java_major(Some(&j26_id), &installs, 21),
        Some(26)
    );
}

#[test]
fn guards_server_quick_play_and_omits_ephemeral_link_records() {
    let recorded =
        super::resolve_quick_play("1.12.2", None, Some(" 127.0.0.1:25565 ".into()), true);
    assert_eq!(
        recorded.launch,
        Some(launcher_core::launch::QuickPlay::Server(
            "127.0.0.1:25565".into()
        ))
    );
    assert_eq!(
        recorded.record,
        Some(launcher_core::launch::QuickPlayRecord::Server {
            address: "127.0.0.1:25565".into()
        })
    );

    // 1.21.1 与 1.12.2 联机临时回环服：启动仍直连，但记录永不保存该地址
    for ver in ["1.21.1", "1.12.2"] {
        let ephemeral =
            super::resolve_quick_play(ver, None, Some(" 127.0.0.1:45678 ".into()), false);
        assert_eq!(
            ephemeral.launch,
            Some(launcher_core::launch::QuickPlay::Server(
                "127.0.0.1:45678".into()
            ))
        );
        assert_eq!(ephemeral.record, None);
    }

    assert_eq!(
        super::resolve_quick_play("1.7.1", None, Some("127.0.0.1:25565".into()), true).launch,
        None
    );
    assert_eq!(
        super::resolve_quick_play("1.21.1", None, Some("   ".into()), true).launch,
        None
    );
}

#[test]
fn ephemeral_link_launch_writes_null_quick_play_on_disk() {
    use launcher_core::launch::{LaunchOutcome, LaunchRecord, RecordEnd, RecordWriter, record};

    let dir = tempfile::tempdir().expect("创建临时目录");
    let resolved = super::resolve_quick_play("1.21.1", None, Some("127.0.0.1:45678".into()), false);
    assert!(resolved.launch.is_some());
    assert!(resolved.record.is_none());

    let started = LaunchRecord::start(
        1_700_000_000_000.0,
        "1.21.1".to_owned(),
        None,
        resolved.record,
        &[],
    );
    let writer = RecordWriter::begin(dir.path(), started).expect("初始化启动记录");
    let id = writer.id().to_owned();
    let _done = writer.finish(RecordEnd {
        ended_at: 1_700_000_005_000.0,
        outcome: LaunchOutcome::Exited,
        exit_code: Some(0),
        reached_world: true,
        reached_main_menu: true,
        error: None,
        crash_report: None,
        timings: None,
        log_warnings: Vec::new(),
    });

    let json_path = record::records_dir(dir.path()).join(format!("{id}.json"));
    let raw = std::fs::read_to_string(&json_path).expect("读取启动记录 JSON");
    let parsed: serde_json::Value = serde_json::from_str(&raw).expect("解析启动记录 JSON");
    assert!(parsed["quickPlay"].is_null());
    assert!(!raw.contains("127.0.0.1:45678"));
}

#[test]
fn link_play_auth_blocked_payload_redacts_ephemeral_loopback_address() {
    let normal = super::build_launch_auth_blocked(&super::LaunchRequest {
        instance_id: "inst-1".to_owned(),
        world: None,
        server: Some("play.lumi.example".to_owned()),
        memory_mb: Some(4096),
        record_quick_play: true,
        link_play: false,
    });
    assert!(!normal.link_play);
    assert_eq!(normal.server_address.as_deref(), Some("play.lumi.example"));

    let link = super::build_launch_auth_blocked(&super::LaunchRequest {
        instance_id: "inst-1".to_owned(),
        world: None,
        server: Some("127.0.0.1:45678".to_owned()),
        memory_mb: Some(4096),
        record_quick_play: false,
        link_play: true,
    });
    assert!(link.link_play);
    assert_eq!(link.server_address, None);
    assert_eq!(link.memory_mb, Some(4096));
}

#[test]
fn cap_ipc_log_batch_keeps_tail_and_reports_dropped_count() {
    let make = |i: usize| super::LogLine {
        level: super::LogLevel::Info,
        thread: Some("main".to_owned()),
        message: format!("line-{i}"),
    };
    let small: Vec<_> = (0..5).map(make).collect();
    assert_eq!(super::cap_ipc_log_batch(small.clone(), 5).len(), 5);
    assert_eq!(super::cap_ipc_log_batch(small, 10)[0].message, "line-0");

    let burst: Vec<_> = (0..250).map(make).collect();
    let capped = super::cap_ipc_log_batch(burst, 200);
    assert_eq!(capped.len(), 200);
    assert_eq!(capped[0].level, super::LogLevel::Warn);
    assert!(capped[0].message.contains("51"), "{}", capped[0].message);
    assert_eq!(capped[1].message, "line-51");
    assert_eq!(capped[199].message, "line-249");
}

#[test]
fn offline_grace_scope_blocks_servers_and_link_and_maps_missing_files() {
    use launcher_core::install::InstallError;
    use launcher_core::launch::LaunchError;
    use launcher_core::meta::MetaError;
    use launcher_core::net::{DownloadError, FileFailure};

    assert!(super::allows_offline_grace(
        false,
        None,
        false,
        "--fullscreen"
    ));
    assert!(super::allows_offline_grace(
        false,
        Some(&super::QuickPlay::World("MyWorld".into())),
        false,
        ""
    ));
    assert!(!super::allows_offline_grace(
        false,
        Some(&super::QuickPlay::Server("play.example.com".into())),
        true,
        ""
    ));
    assert!(!super::allows_offline_grace(false, None, true, ""));
    assert!(!super::allows_offline_grace(true, None, false, ""));
    for mp in [
        "--server play.example.com --port 25565",
        "-server=play.example.com",
        "--quickPlayMultiplayer play.example.com:25565",
        "--quickPlayRealms=12345",
    ] {
        assert!(!super::allows_offline_grace(false, None, false, mp), "{mp}");
    }

    let missing_ver =
        LaunchError::Install(InstallError::Meta(MetaError::NotFound("1.21.1".into())));
    let missing_lib = LaunchError::Install(InstallError::Download(DownloadError::Failed(vec![
        FileFailure::simple("a.jar".into(), "offline".into()),
    ])));
    let cancelled = LaunchError::Install(InstallError::Download(DownloadError::Cancelled));
    assert!(super::is_offline_missing_files_error(&missing_ver));
    assert!(super::is_offline_missing_files_error(&missing_lib));
    assert!(!super::is_offline_missing_files_error(&cancelled));

    let mapped = super::map_offline_grace_prepare_error(
        true,
        true,
        super::AppError::new("download.failed", "raw").with_detail("offline detail"),
    );
    assert_eq!(mapped.code, "launch.offline_missing_files");
    assert!(mapped.message.contains("离线宽限模式"));
    assert!(mapped.message.contains("缺少部分游戏文件"));
    assert_eq!(mapped.detail.as_deref(), Some("offline detail"));

    let passthrough = super::map_offline_grace_prepare_error(
        false,
        true,
        super::AppError::new("download.failed", "raw"),
    );
    assert_eq!(passthrough.code, "download.failed");
}
