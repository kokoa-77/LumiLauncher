//! 用真实诊断包（`tests/corpus/diag-*`）喂故障诊断，检查「可疑模组」（#20）。

#![allow(clippy::expect_used)]

use std::fs;
use std::path::PathBuf;

use lumi_launch::LaunchRecord;
use lumi_launch::diagnostics::{CrashDiagnosis, analyze};

fn sample_file(sample: &str, name: &str) -> String {
    let path: PathBuf = [env!("CARGO_MANIFEST_DIR"), "tests", "corpus", sample, name]
        .iter()
        .collect();
    fs::read_to_string(&path).expect("样本文件存在")
}

/// 诊断包里的 `record.json` 是导出的摘要，不是完整的 `LaunchRecord`，这里按它重建分析要用的几项。
fn diagnose_sample(sample: &str) -> CrashDiagnosis {
    let summary: serde_json::Value =
        serde_json::from_str(&sample_file(sample, "record.json")).expect("record.json 能解析");
    let text_of = |key: &str| summary[key].as_str().map(str::to_owned);
    let mut record = LaunchRecord::start(
        summary["startedAt"].as_f64().unwrap_or_default(),
        text_of("gameVersion").unwrap_or_default(),
        text_of("loader"),
        None,
        &[],
    );
    record.java_version = text_of("javaVersion");
    record.exit_code = summary["exitCode"]
        .as_i64()
        .and_then(|c| i32::try_from(c).ok());
    let text = [
        sample_file(sample, "crash-report.txt"),
        sample_file(sample, "game.log"),
    ]
    .join(
        "
",
    );
    analyze(&text, None, Some(&record))
}

/// 样本自己的崩溃（`ExceptionInInitializerError`）没有规则能认出涉事模组，诊断是「未知」、可疑模组为空。
/// 这条锁住这一点：别因为解码改动让没把握的崩溃凭空冒出可疑模组。
#[test]
fn sample_without_a_matching_rule_has_no_suspects() {
    let diag = diagnose_sample("diag-dcfe35");
    assert!(diag.suspects.is_empty(), "{:?}", diag.suspects);
}

/// 栈行取自样本崩溃报告（文件名被网址编码成 `%5B…%5D%20…`），前面补一行能触发规则的混入冲突，
/// 这样才会去栈行里找模组文件名；#20：可疑模组要写成能和已安装模组对上的原文件名。
#[test]
fn url_encoded_mod_file_names_are_decoded_in_suspects() {
    let report = sample_file("diag-dcfe35", "crash-report.txt");
    let stack: Vec<&str> = report
        .lines()
        .filter(|line| line.contains("%5B一键背包整理Next%5D"))
        .take(3)
        .collect();
    assert_eq!(stack.len(), 3, "样本里要有这几行栈");
    let text = format!(
        "org.spongepowered.asm.mixin.transformer.throwables.InvalidMixinException: bad
{}",
        stack.join(
            "
"
        )
    );
    let diag = analyze(&text, None, None);
    assert!(
        diag.suspects
            .iter()
            .any(|s| s == "[一键背包整理Next] InventoryProfilesNext-neoforge-1.21.1-2.2.5.jar"),
        "应当出现解码后的完整文件名：{:?}",
        diag.suspects
    );
    assert!(
        diag.suspects.iter().all(|s| !s.contains('%')),
        "{:?}",
        diag.suspects
    );
}
