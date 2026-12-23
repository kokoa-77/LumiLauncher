use super::*;

fn line(level: LogLevel, thread: Option<&str>, message: &str) -> LogLine {
    LogLine {
        level,
        thread: thread.map(str::to_owned),
        message: message.to_owned(),
    }
}

fn record(at: f64) -> LaunchRecord {
    LaunchRecord::start(
        at,
        "1.21.1".into(),
        Some("NeoForge 21.1.265".into()),
        Some(QuickPlayRecord::World {
            folder: "新的世界".into(),
        }),
        &[],
    )
}

fn end(outcome: LaunchOutcome) -> RecordEnd {
    RecordEnd {
        ended_at: 2.0,
        outcome,
        exit_code: Some(0),
        reached_world: true,
        reached_main_menu: true,
        error: None,
        crash_report: None,
        timings: None,
        log_warnings: Vec::new(),
    }
}

#[test]
fn output_round_trips_with_threads_levels_and_stack_traces() {
    let dir = tempfile::tempdir().unwrap();
    let mut writer = RecordWriter::begin(dir.path(), record(1.0)).unwrap();
    let lines = [
        line(LogLevel::Info, Some("Render thread"), "Setting user: Steve"),
        line(
            LogLevel::Error,
            Some("Worker-Main-1"),
            "boom\njava.lang.RuntimeException: x\n\tat a.b(C.java:1)",
        ),
        line(LogLevel::Warn, None, "WARN StatusConsoleListener 没有线程"),
        line(
            LogLevel::Info,
            Some("Render thread"),
            "带 [方括号] 和 a/b: 的内容",
        ),
    ];
    writer.append(&lines);
    let id = writer.id().to_owned();
    let done = writer.finish(end(LaunchOutcome::Exited));
    assert_eq!(done.log_lines, 4);
    assert_eq!(done.outcome, LaunchOutcome::Exited);

    let log = read_log(dir.path(), &id, 100).unwrap();
    assert_eq!(log.total, 4);
    assert_eq!(log.skipped, 0);
    assert_eq!(log.lines, lines);
}

#[test]
fn tokens_are_redacted() {
    let dir = tempfile::tempdir().unwrap();
    let mut writer = RecordWriter::begin(dir.path(), record(1.0)).unwrap();
    writer.append(&[line(
        LogLevel::Info,
        Some("main"),
        "args: --accessToken abc123 --username Steve",
    )]);
    let id = writer.id().to_owned();
    writer.finish(end(LaunchOutcome::Exited));
    let text = std::fs::read_to_string(log_file(dir.path(), &id).unwrap()).unwrap();
    assert!(!text.contains("abc123"), "{text}");
    assert!(text.contains("<redacted>"));
}

#[test]
fn long_output_keeps_the_head_and_the_tail() {
    let dir = tempfile::tempdir().unwrap();
    let mut writer = RecordWriter::begin(dir.path(), record(1.0)).unwrap();
    writer.max_bytes = 200;
    writer.tail_cap = 3;
    let lines: Vec<LogLine> = (0..20)
        .map(|i| line(LogLevel::Info, Some("t"), &format!("第 {i} 条")))
        .collect();
    writer.append(&lines);
    let id = writer.id().to_owned();
    let done = writer.finish(end(LaunchOutcome::Crashed));
    assert_eq!(done.log_lines, 20);

    let log = read_log(dir.path(), &id, 1000).unwrap();
    let messages: Vec<&str> = log.lines.iter().map(|l| l.message.as_str()).collect();
    assert_eq!(messages.first(), Some(&"第 0 条"));
    assert_eq!(
        &messages[messages.len() - 3..],
        ["第 17 条", "第 18 条", "第 19 条"]
    );
    let note = messages[messages.len() - 4];
    assert!(
        note.contains(&format!("省略了 {} 条", done.omitted_lines)),
        "{note}"
    );
    let head = messages.len() - 4;
    assert_eq!(head as u32 + done.omitted_lines + 3, 20);
}

#[test]
fn read_log_gives_only_the_last_lines_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let mut writer = RecordWriter::begin(dir.path(), record(1.0)).unwrap();
    let lines: Vec<LogLine> = (0..10)
        .map(|i| line(LogLevel::Info, None, &i.to_string()))
        .collect();
    writer.append(&lines);
    let id = writer.id().to_owned();
    writer.finish(end(LaunchOutcome::Exited));
    let log = read_log(dir.path(), &id, 4).unwrap();
    assert_eq!((log.total, log.skipped), (10, 6));
    assert_eq!(log.lines[0].message, "6");
}

#[test]
fn keeps_only_the_latest_twenty() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..25 {
        let writer = RecordWriter::begin(dir.path(), record(1_000.0 + f64::from(i))).unwrap();
        writer.finish(end(LaunchOutcome::Exited));
    }
    let records = list(dir.path(), None);
    assert_eq!(records.len(), KEEP);
    assert_eq!(records[0].started_at, 1_024.0, "新的在前");
    assert_eq!(records[KEEP - 1].started_at, 1_005.0);
    let logs = std::fs::read_dir(records_dir(dir.path()))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".log"))
        .count();
    assert_eq!(logs, KEEP, "旧记录的输出也删了");
}

#[test]
fn stale_running_records_become_interrupted() {
    let dir = tempfile::tempdir().unwrap();
    let old = RecordWriter::begin(dir.path(), record(1.0)).unwrap();
    let old_id = old.id().to_owned();
    drop(old); // 启动器中途被关掉：没有 finish
    let now = RecordWriter::begin(dir.path(), record(2.0)).unwrap();
    let now_id = now.id().to_owned();

    let records = list(dir.path(), Some(&now_id));
    let outcome = |id: &str| records.iter().find(|r| r.id == id).unwrap().outcome;
    assert_eq!(outcome(&now_id), LaunchOutcome::Running);
    assert_eq!(outcome(&old_id), LaunchOutcome::Interrupted);
}

#[test]
fn copies_crash_reports_only_from_the_instance() {
    let dir = tempfile::tempdir().unwrap();
    let reports = dir.path().join(CRASH_REPORTS);
    std::fs::create_dir_all(&reports).unwrap();
    std::fs::write(
        reports.join("crash-2026-11-12_15.00.00-client.txt"),
        "---- Minecraft Crash Report ----\n--accessToken secret",
    )
    .unwrap();

    let writer = RecordWriter::begin(dir.path(), record(1.0)).unwrap();
    let id = writer.id().to_owned();
    let mut crashed = end(LaunchOutcome::Crashed);
    crashed.crash_report =
        Some(r"D:\somewhere\else\crash-reports\crash-2026-11-12_15.00.00-client.txt".into());
    let done = writer.finish(crashed);
    assert!(
        done.has_crash_report,
        "按文件名在实例自己的 crash-reports 里找"
    );
    let text = read_crash_report(dir.path(), &id).unwrap().unwrap();
    assert!(text.starts_with("---- Minecraft Crash Report ----"));
    assert!(!text.contains("secret"));

    let writer = RecordWriter::begin(dir.path(), record(2.0)).unwrap();
    let mut outside = end(LaunchOutcome::Crashed);
    outside.crash_report = Some(r"C:\Windows\win.ini".into());
    assert!(!writer.finish(outside).has_crash_report);
    assert_eq!(crash_report_in(dir.path(), "..\\..\\secret.txt"), None);
}

#[test]
fn masks_the_game_token_in_the_saved_report_and_export() {
    use std::io::{Cursor, Read};
    use std::time::Duration;

    use crate::{PreparedLaunch, diagnostics};
    use lumi_auth::{LaunchAccount, LaunchAuthority};

    let dir = tempfile::tempdir().unwrap();
    let reports = dir.path().join(CRASH_REPORTS);
    std::fs::create_dir_all(&reports).unwrap();
    let report_name = "crash-2026-11-12_15.00.00-client.txt";
    std::fs::write(
        reports.join(report_name),
        "---- Minecraft Crash Report ----\nplain game token fixture-game-token",
    )
    .unwrap();

    let account = LaunchAccount::for_test(
        &LaunchAuthority::default(),
        Instant::now() + Duration::from_secs(60),
    );
    let launch = PreparedLaunch::fixture(
        account,
        PathBuf::from("not-a-test-executable"),
        vec![],
        dir.path().to_path_buf(),
        vec![],
    );
    let writer = RecordWriter::begin(dir.path(), record(1.0)).unwrap();
    let id = writer.id().to_owned();
    let mut crashed = end(LaunchOutcome::Crashed);
    crashed.crash_report = Some(report_name.to_owned());
    assert!(writer.finish_with_launch(crashed, &launch).has_crash_report);

    let report = read_crash_report(dir.path(), &id).unwrap().unwrap();
    assert!(report.contains("plain game token <redacted>"));
    assert!(!report.contains("fixture-game-token"));

    let archive = diagnostics::export(dir.path(), &id, None).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(archive)).unwrap();
    let mut report = String::new();
    zip.by_name("crash-report.txt")
        .unwrap()
        .read_to_string(&mut report)
        .unwrap();
    assert!(report.contains("plain game token <redacted>"));
    assert!(!report.contains("fixture-game-token"));
}

#[test]
fn rejects_record_ids_that_are_not_ours() {
    let dir = tempfile::tempdir().unwrap();
    for bad in ["", "../x", "..\\x", "C:x", "abc.json", "ABC"] {
        assert!(log_file(dir.path(), bad).is_err(), "{bad}");
    }
    assert!(log_file(dir.path(), "1731400000000-ab12cd").is_ok());
}

#[test]
fn collects_fresh_hs_err_sanitizes_and_includes_in_diagnostic_zip() {
    use std::io::{Cursor, Read};
    use std::time::{Duration, SystemTime};

    use crate::diagnostics;

    let dir = tempfile::tempdir().unwrap();
    let old_path = dir.path().join("hs_err_pid999.log");
    std::fs::write(&old_path, "old hs_err").unwrap();
    let old_time = SystemTime::now() - Duration::from_secs(120);
    std::fs::File::options()
        .write(true)
        .open(&old_path)
        .unwrap()
        .set_modified(old_time)
        .unwrap();

    let mut writer = RecordWriter::begin(dir.path(), record(1.0)).unwrap();
    writer.started_wall = SystemTime::now() - Duration::from_secs(1);
    let id = writer.id().to_owned();
    let fresh_path = dir.path().join("hs_err_pid1234.log");
    std::fs::write(
        &fresh_path,
        concat!(
            "# A fatal error has been detected by the Java Runtime Environment:\n",
            "# C  [nvoglv64.dll+0x12345]\n",
            "USERNAME=Alice\n",
            "COMPUTERNAME=GAMING-PC\n",
            "ip=10.2.3.4\n",
            "OS: Windows 10.0.22631.4\n",
        ),
    )
    .unwrap();
    let done = writer.finish(end(LaunchOutcome::Crashed));
    assert!(done.has_hs_err, "应采集本次启动新生成的 hs_err 日志");

    let archive = diagnostics::export(dir.path(), &id, None).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(archive)).unwrap();
    let mut hs_text = String::new();
    zip.by_name("hs_err.log")
        .unwrap()
        .read_to_string(&mut hs_text)
        .unwrap();
    assert!(!hs_text.contains("Alice"), "{hs_text}");
    assert!(!hs_text.contains("GAMING-PC"), "{hs_text}");
    assert!(!hs_text.contains("10.2.3.4"), "{hs_text}");
    assert!(!hs_text.contains("old hs_err"), "{hs_text}");
    assert!(hs_text.contains("Windows 10.0.22631.4"), "{hs_text}");
    assert!(hs_text.contains("nvoglv64.dll"), "{hs_text}");
    let mut rec_json = String::new();
    zip.by_name("record.json")
        .unwrap()
        .read_to_string(&mut rec_json)
        .unwrap();
    assert!(rec_json.contains("\"hasHsErr\": true"), "{rec_json}");
}

#[test]
fn ignores_stale_hs_err_and_prunes_hs_err_files() {
    use std::time::{Duration, SystemTime};

    let dir = tempfile::tempdir().unwrap();
    let old_path = dir.path().join("hs_err_pid111.log");
    std::fs::write(&old_path, "stale").unwrap();
    let mut writer = RecordWriter::begin(dir.path(), record(1.0)).unwrap();
    writer.started_wall = SystemTime::now() + Duration::from_secs(60);
    let done = writer.finish(end(LaunchOutcome::Crashed));
    assert!(!done.has_hs_err, "早于本次启动的 hs_err 不应误采集");

    let mut latest_id = String::new();
    for i in 0..=KEEP {
        let w = RecordWriter::begin(
            dir.path(),
            record(100.0 + f64::from(u32::try_from(i).unwrap())),
        )
        .unwrap();
        let id = w.id().to_owned();
        if i == 0 {
            std::fs::write(
                records_dir(dir.path()).join(format!("{id}.hs_err.log")),
                "x",
            )
            .unwrap();
            latest_id = id;
        }
        w.finish(end(LaunchOutcome::Exited));
    }
    assert!(
        !records_dir(dir.path())
            .join(format!("{latest_id}.hs_err.log"))
            .exists(),
        "超出 KEEP 的旧记录应同步清理 .hs_err.log"
    );
}

#[test]
fn collect_warning_skips_java_stacktrace_frames_and_keeps_exception_headers() {
    let dir = tempfile::tempdir().unwrap();
    let mut writer = RecordWriter::begin(dir.path(), record(1.0)).unwrap();
    writer.append(&[
        line(
            LogLevel::Warn,
            None,
            "Caught Exception while in Loader.getResource. java.lang.IllegalArgumentException: name",
        ),
        line(
            LogLevel::Error,
            None,
            "\tat sun.misc.URLClassPath$Loader.findResource(URLClassPath.java:658)",
        ),
        line(LogLevel::Error, None, "\t... 14 more"),
        line(
            LogLevel::Error,
            None,
            "Caused by: java.lang.IllegalStateException: missing resource",
        ),
    ]);
    let done = writer.finish(end(LaunchOutcome::Exited));
    assert_eq!(done.log_warnings.len(), 2);
    assert!(done.log_warnings[0].contains("Caught Exception"));
    assert!(done.log_warnings[1].starts_with("Caused by:"));
}

#[test]
fn collect_warning_prioritizes_mixin_and_javaagent_signals_when_full() {
    let dir = tempfile::tempdir().unwrap();
    let mut writer = RecordWriter::begin(dir.path(), record(1.0)).unwrap();
    let filler: Vec<LogLine> = (0..25)
        .map(|i| {
            line(
                LogLevel::Warn,
                Some("main"),
                &format!("Routine warning #{i}"),
            )
        })
        .collect();
    writer.append(&filler);
    writer.append(&[
        line(
            LogLevel::Warn,
            Some("main"),
            "Error loading config: Unsupported mixin class version",
        ),
        line(
            LogLevel::Error,
            Some("main"),
            "Error opening zip file or JAR manifest missing : mods/lightload-1.0.1.jar",
        ),
    ]);
    let done = writer.finish(end(LaunchOutcome::Exited));
    assert_eq!(done.log_warnings.len(), 25);
    assert!(
        done.log_warnings
            .iter()
            .any(|w| w.contains("Unsupported mixin class version"))
    );
    assert!(
        done.log_warnings
            .iter()
            .any(|w| w.contains("Error opening zip file or JAR manifest missing"))
    );
}
