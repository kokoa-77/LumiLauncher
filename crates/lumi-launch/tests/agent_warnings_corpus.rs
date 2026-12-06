//! 用真实样本 `issue-19-lightload-agent` 喂启动记录，检查 agent 加载失败的行一定进 `logWarnings`（#19）。

#![allow(clippy::expect_used)]

use std::fs;
use std::path::PathBuf;

use lumi_launch::{
    LaunchOutcome, LaunchRecord, LogLevel, LogLine, LogParser, RecordEnd, RecordWriter,
};

fn sample_lines() -> Vec<LogLine> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "tests",
        "corpus",
        "issue-19-lightload-agent",
        "game.log",
    ]
    .iter()
    .collect();
    let text = fs::read_to_string(&path).expect("样本日志存在");
    let mut parser = LogParser::default();
    text.lines()
        .filter_map(|raw| parser.push_line(raw))
        .collect()
}

/// 前面先有 25 条普通警告把上限占满，样本里的 agent 失败行也不能被挤掉。
#[test]
fn agent_load_failures_survive_a_full_warning_list() {
    let dir = tempfile::tempdir().expect("临时目录");
    let record = LaunchRecord::start(1.0, "1.21.1".into(), None, None, &[]);
    let mut writer = RecordWriter::begin(dir.path(), record).expect("开始记录");
    let filler: Vec<LogLine> = (0..25)
        .map(|i| LogLine {
            level: LogLevel::Warn,
            thread: Some("main".to_owned()),
            message: format!("Routine warning #{i}"),
        })
        .collect();
    writer.append(&filler);
    writer.append(&sample_lines());
    let done = writer.finish(RecordEnd {
        ended_at: 2.0,
        outcome: LaunchOutcome::Exited,
        exit_code: Some(0),
        reached_world: true,
        reached_main_menu: true,
        error: None,
        crash_report: None,
        timings: None,
        log_warnings: Vec::new(),
    });
    assert!(done.log_warnings.len() <= 25);
    for needle in [
        "Error opening zip file or JAR manifest missing",
        "Runtime agent attach failed",
    ] {
        assert!(
            done.log_warnings.iter().any(|w| w.contains(needle)),
            "缺少：{needle}；实际：{:?}",
            done.log_warnings
        );
    }
}

/// 报错没带 `AgentLoadException` 类名时（别的 agent、别的 JDK 版本），`Agent JAR not found`
/// 这句也要认作高信号，不被 25 条普通警告挤掉。
#[test]
fn agent_jar_not_found_alone_survives_a_full_warning_list() {
    let dir = tempfile::tempdir().expect("临时目录");
    let record = LaunchRecord::start(1.0, "1.21.1".into(), None, None, &[]);
    let mut writer = RecordWriter::begin(dir.path(), record).expect("开始记录");
    let filler: Vec<LogLine> = (0..25)
        .map(|i| LogLine {
            level: LogLevel::Warn,
            thread: Some("main".to_owned()),
            message: format!("Routine warning #{i}"),
        })
        .collect();
    writer.append(&filler);
    writer.append(&[LogLine {
        level: LogLevel::Error,
        thread: None,
        message: "[Lightload] Agent JAR not found or no Agent-Class attribute".to_owned(),
    }]);
    let done = writer.finish(RecordEnd {
        ended_at: 2.0,
        outcome: LaunchOutcome::Exited,
        exit_code: Some(0),
        reached_world: true,
        reached_main_menu: true,
        error: None,
        crash_report: None,
        timings: None,
        log_warnings: Vec::new(),
    });
    assert!(
        done.log_warnings
            .iter()
            .any(|w| w.contains("Agent JAR not found")),
        "实际：{:?}",
        done.log_warnings
    );
}
