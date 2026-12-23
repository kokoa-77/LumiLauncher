//! 从同一次启动的记录判断常见问题，并导出经过脱敏的本地诊断包。

use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

use serde::Serialize;
use serde_json::json;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::record::{LaunchRecord, QuickPlayRecord, record_file, records_dir};
use lumi_foundation::redact::{SanitizeOptions, sanitize_diagnostic_text};
use lumi_net::RedactedProxySummary;

use super::diagnostics_rules::is_actionable_record;
pub use super::diagnostics_rules::{CrashDiagnosis, analyze, classify};

const LOG_LIMIT: u64 = 2 * 1024 * 1024;
const REPORT_LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum CrashKind {
    Java,
    Memory,
    Dependency,
    Conflict,
    Files,
    QuickPlay,
    Unknown,
}

fn open_record_file(dir: &Path, id: &str, suffix: &str) -> io::Result<File> {
    let base = records_dir(dir);
    let file = record_file(&base, id, suffix).map_err(io::Error::other)?;
    let root = dir.canonicalize()?;
    let base = base.canonicalize()?;
    let file = file.canonicalize()?;
    if !base.starts_with(root) || file.parent() != Some(&base) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "启动记录路径超出实例",
        ));
    }
    File::open(file)
}

fn read_record(dir: &Path, id: &str) -> io::Result<LaunchRecord> {
    let file = open_record_file(dir, id, ".json")?;
    let record: LaunchRecord =
        serde_json::from_reader(file.take(REPORT_LIMIT)).map_err(io::Error::other)?;
    if record.id != id {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "启动记录编号不一致",
        ));
    }
    Ok(record)
}

fn read_text(
    dir: &Path,
    id: &str,
    suffix: &str,
    limit: u64,
    tail: bool,
) -> io::Result<Option<String>> {
    let mut file = match open_record_file(dir, id, suffix) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let size = file.metadata()?.len();
    let clipped = size > limit;
    if tail && clipped {
        file.seek(SeekFrom::Start(size - limit))?;
    }
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let text = match (clipped, tail) {
        (true, true) => {
            let rest = text.split_once('\n').map_or("", |(_, rest)| rest);
            format!("[只保留最近的部分输出]\n{rest}")
        }
        (true, false) => {
            let prefix = text.rsplit_once('\n').map_or("", |(prefix, _)| prefix);
            format!("{prefix}\n[崩溃报告超出导出大小限制]")
        }
        _ => text.into_owned(),
    };
    Ok(Some(text))
}

fn reason_detail_opt(
    record: &LaunchRecord,
    log: Option<&str>,
    report: Option<&str>,
    hs_err: Option<&str>,
) -> Option<CrashDiagnosis> {
    if !is_actionable_record(record) {
        return None;
    }
    let text = [
        record.error.as_deref().unwrap_or_default(),
        report.unwrap_or_default(),
        hs_err.unwrap_or_default(),
        log.unwrap_or_default(),
    ]
    .join("\n");
    Some(analyze(&text, record.error_code.as_deref(), Some(record)))
}

pub fn diagnose(dir: &Path, id: &str) -> io::Result<CrashKind> {
    Ok(diagnose_detail(dir, id)?.kind)
}

/// 分析指定启动记录并返回结构化故障诊断详情（规则、中文人话摘要、关键报错行与涉事模组）。
pub fn diagnose_detail(dir: &Path, id: &str) -> io::Result<CrashDiagnosis> {
    let record = read_record(dir, id)?;
    let log = read_text(dir, id, ".log", LOG_LIMIT, true)?;
    let report = read_text(dir, id, ".crash.txt", REPORT_LIMIT, false)?;
    let hs_err = read_text(dir, id, ".hs_err.log", LOG_LIMIT, false)?;
    Ok(reason_detail_opt(
        &record,
        log.as_deref(),
        report.as_deref(),
        hs_err.as_deref(),
    )
    .unwrap_or_else(|| CrashDiagnosis::unknown(None)))
}

#[derive(Debug, Clone, Default)]
pub struct DiagnosticExportContext<'a> {
    pub home: Option<&'a Path>,
    pub proxy: Option<RedactedProxySummary>,
}

/// 只打包所选启动的摘要和输出（默认无附加代理摘要）。
pub fn export(dir: &Path, id: &str, home: Option<&Path>) -> io::Result<Vec<u8>> {
    export_with_context(dir, id, DiagnosticExportContext { home, proxy: None })
}

/// 只打包所选启动的摘要与经过全面脱敏的运行环境/代理摘要。存档、模组与凭据绝不导出。
pub fn export_with_context(
    dir: &Path,
    id: &str,
    ctx: DiagnosticExportContext<'_>,
) -> io::Result<Vec<u8>> {
    let record = read_record(dir, id)?;
    let log = read_text(dir, id, ".log", LOG_LIMIT, true)?;
    let report = read_text(dir, id, ".crash.txt", REPORT_LIMIT, false)?;
    let hs_err = read_text(dir, id, ".hs_err.log", LOG_LIMIT, false)?;
    let detail = reason_detail_opt(
        &record,
        log.as_deref(),
        report.as_deref(),
        hs_err.as_deref(),
    );
    let server = match &record.quick_play {
        Some(QuickPlayRecord::Server { address }) => Some(address.as_str()),
        _ => None,
    };
    let sanitize = |text: &str| sanitize(text, dir, ctx.home, server);
    let kind = detail.as_ref().map(|d| d.kind);
    let diagnosis_detail = detail.as_ref().map(|d| {
        json!({
            "kind": d.kind,
            "rule": d.rule,
            "summary": d.summary.as_deref().map(sanitize),
            "evidence": d.evidence.as_deref().map(sanitize),
            "suspects": d.suspects.iter().map(|s| sanitize(s)).collect::<Vec<_>>(),
        })
    });
    let mods: Vec<_> = record
        .mods
        .iter()
        .map(|item| {
            let mod_dir = item
                .dir
                .as_deref()
                .map(|d| format!("mods/{d}"))
                .unwrap_or_else(|| "mods".to_owned());
            json!({
                "title": sanitize(&item.title),
                "version": item.version.as_deref().map(sanitize),
                "fileName": sanitize(&item.file_name),
                "dir": sanitize(&mod_dir),
                "enabled": item.enabled,
                "source": item.source,
            })
        })
        .collect();
    let patches = lumi_meta::patches::load_for_instance(dir)
        .ok()
        .flatten()
        .map(|bundle| {
            let items: Vec<_> = bundle
                .patches
                .iter()
                .map(|patch| {
                    json!({
                        "uid": sanitize(&patch.uid),
                        "name": patch.name.as_deref().map(sanitize),
                        "version": patch.version.as_deref().map(sanitize),
                        "mainClass": patch.main_class.as_deref().map(sanitize),
                        "libraryCount": patch.libraries.len(),
                        "mavenFileCount": patch.maven_files.len(),
                        "tweakers": patch.tweakers.iter().map(|t| sanitize(t)).collect::<Vec<_>>(),
                        "compatibleJavaMajors": patch.compatible_java_majors,
                    })
                })
                .collect();
            json!({
                "replaceLwjgl2": bundle.replace_lwjgl2,
                "components": items,
            })
        });
    let exit_code_hex = record
        .exit_code
        .filter(|&code| code < 0)
        .map(|code| format!("0x{:08X}", u32::from_ne_bytes(code.to_ne_bytes())));
    let summary = json!({
        "launcherVersion": env!("CARGO_PKG_VERSION"),
        "startedAt": record.started_at,
        "endedAt": record.ended_at,
        "gameVersion": sanitize(&record.game_version),
        "loader": record.loader.as_deref().map(sanitize),
        "javaPath": record.java_path.as_deref().map(sanitize),
        "javaVersion": record.java_version.as_deref().map(sanitize),
        "memoryMb": record.memory_mb,
        "os": std::env::consts::OS,
        "osVersion": os_version_text().map(|v| sanitize(&v)),
        "arch": std::env::consts::ARCH,
        "auxiliaryLoaders": record.auxiliary_loaders,
        "jvmArgs": record.jvm_args.iter().map(|arg| sanitize(arg)).collect::<Vec<_>>(),
        "classpath": record.classpath_summary,
        "timings": record.timings,
        "logWarnings": record.log_warnings.iter().map(|w| sanitize(w)).collect::<Vec<_>>(),
        "proxy": ctx.proxy,
        "outcome": record.outcome,
        "exitCode": record.exit_code,
        "exitCodeHex": exit_code_hex,
        "reachedMainMenu": record.reached_main_menu,
        "reachedWorld": record.reached_world,
        "error": record.error.as_deref().map(sanitize),
        "errorCode": record.error_code.as_deref().map(sanitize),
        "diagnosis": kind,
        "diagnosisDetail": diagnosis_detail,
        "hasHsErr": record.has_hs_err,
        "patches": patches,
        "mods": mods,
    });
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("record.json", options)
        .map_err(io::Error::other)?;
    serde_json::to_writer_pretty(&mut zip, &summary).map_err(io::Error::other)?;
    if let Some(text) = log {
        zip.start_file("game.log", options)
            .map_err(io::Error::other)?;
        zip.write_all(sanitize(&text).as_bytes())?;
    }
    if let Some(text) = report {
        zip.start_file("crash-report.txt", options)
            .map_err(io::Error::other)?;
        zip.write_all(sanitize(&text).as_bytes())?;
    }
    if let Some(text) = hs_err {
        zip.start_file("hs_err.log", options)
            .map_err(io::Error::other)?;
        zip.write_all(sanitize(&text).as_bytes())?;
    }
    Ok(zip.finish().map_err(io::Error::other)?.into_inner())
}

/// 系统版本的人话描述（例如「Windows 11 Pro」加版本号），只读系统自己报的版本，探测不到就是 `None`。
fn os_version_text() -> Option<String> {
    let name = sysinfo::System::long_os_version().ok();
    let version = sysinfo::System::os_version().ok();
    match (name, version) {
        (Some(name), Some(version)) if !name.contains(&version) => {
            Some(format!("{name} {version}"))
        }
        (Some(name), _) => Some(name),
        (None, version) => version,
    }
}

fn sanitize(text: &str, dir: &Path, home: Option<&Path>, server: Option<&str>) -> String {
    sanitize_diagnostic_text(
        text,
        &SanitizeOptions {
            game_dir: Some(dir),
            home_dir: home,
            server_address: server,
            strip_chat: true,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::{LogLevel, LogLine};
    use crate::record::{LaunchOutcome, LaunchRecord, RecordEnd, RecordWriter};

    #[test]
    fn healthy_main_menu_export_has_null_diagnosis_and_redacted_proxy_summary() {
        let dir = tempfile::tempdir().unwrap();
        let rec = LaunchRecord::start(1000.0, "1.21.1".into(), None, None, &[]);
        let id = rec.id.clone();
        let mut writer = RecordWriter::begin(dir.path(), rec).unwrap();
        writer.set_launch(Path::new("C:/Users/Alice/java.exe"), "21.0.4", 4096);
        writer.set_prepared_meta(vec!["OptiFine".into()], vec!["-Xmx4096M".into()], None);
        writer.append(&[LogLine {
            level: LogLevel::Info,
            thread: Some("Render thread".into()),
            message: "Connecting to 203.0.113.42:25565 with Java 26.0.2.1".into(),
        }]);
        writer.finish(RecordEnd {
            ended_at: 2000.0,
            outcome: LaunchOutcome::Exited,
            exit_code: Some(0),
            reached_world: false,
            reached_main_menu: true,
            error: None,
            crash_report: None,
            timings: None,
            log_warnings: Vec::new(),
        });

        let snap = lumi_net::ProxyWatcher::new().snapshot();
        let bytes = export_with_context(
            dir.path(),
            &id,
            DiagnosticExportContext {
                home: Some(Path::new("C:/Users/Alice")),
                proxy: Some(lumi_net::summarize_proxy(
                    &lumi_foundation::config::ProxySettings {
                        mode: lumi_foundation::config::ProxyMode::Custom,
                        scheme: lumi_foundation::config::ProxyScheme::Http,
                        host: "198.51.100.77".to_owned(),
                        port: 7890,
                    },
                    &snap,
                )),
            },
        )
        .unwrap();

        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut record_json = String::new();
        zip.by_name("record.json")
            .unwrap()
            .read_to_string(&mut record_json)
            .unwrap();
        let val: serde_json::Value = serde_json::from_str(&record_json).unwrap();
        assert_eq!(val["diagnosis"], serde_json::Value::Null);
        assert_eq!(val["reachedMainMenu"], serde_json::Value::Bool(true));
        // #20：诊断包带系统版本；探测不到时是 null，但这一项一定要在
        assert!(val.get("osVersion").is_some(), "record.json 缺 osVersion");
        assert!(!record_json.contains("198.51.100.77"));
        assert!(!record_json.contains("7890"));
        assert!(!record_json.contains("Alice"));
        assert_eq!(val["proxy"]["mode"], "custom");
        assert_eq!(val["proxy"]["protocol"], "http");
        assert_eq!(val["proxy"]["loopback"], false);

        let mut log_txt = String::new();
        zip.by_name("game.log")
            .unwrap()
            .read_to_string(&mut log_txt)
            .unwrap();
        assert!(!log_txt.contains("203.0.113.42"));
        assert!(log_txt.contains("26.0.2.1"));
    }

    #[test]
    fn classifies_invalid_mixin_exception_as_conflict() {
        assert_eq!(
            classify(
                "org.spongepowered.asm.mixin.transformer.throwables.InvalidMixinException: bad",
                None
            ),
            CrashKind::Conflict
        );
    }

    #[test]
    fn analyzes_java_26_class_major_version_and_extracts_suspects() {
        let mut rec = LaunchRecord::start(
            1000.0,
            "1.21.10".into(),
            Some("Fabric 0.20.1".into()),
            None,
            &[],
        );
        rec.java_version = Some("26.0.2.1".to_owned());
        let log = "\
[0.061s][info][class,load] java.lang.OutOfMemoryError source: shared objects file
[00:00:15] [main/ERROR]: Failed to prepare CustomSkinLoader runtime artifacts (CustomSkinLoader-Common.jar) for Fabric
java.lang.IllegalArgumentException: Unsupported class file major version 70
[00:00:16] [main/ERROR]: A mod crashed on startup!
net.fabricmc.loader.impl.FormattedException: java.lang.RuntimeException: Could not execute entrypoint stage 'preLaunch' due to errors, provided by 'c2me' at 'com.ishland.c2me.opts.chunk_access.common.MixinLoad'!
Caused by: org.spongepowered.asm.mixin.transformer.throwables.InvalidMixinException: Mixin transformation of com.mojang.blaze3d.Blaze3D failed
Caused by: org.spongepowered.asm.mixin.transformer.throwables.InvalidMixinException: Unexpecteded: Mixin [amarantine.mixins.json:ExampleMixin from mod amarantine] in phase DEFAULT failed
Caused by: java.lang.IllegalArgumentException: Unsupported class file major version 69";
        let diag = analyze(log, None, Some(&rec));
        assert_eq!(diag.kind, CrashKind::Java);
        assert_eq!(diag.rule.as_deref(), Some("asm_class_version"));
        assert!(diag.summary.as_deref().is_some_and(|s| s.contains("26")));
        assert_eq!(
            diag.suspects.first().map(String::as_str),
            Some("amarantine"),
            "致命根因模组 amarantine 应排在首位：{:?}",
            diag.suspects
        );
        assert!(
            diag.suspects
                .iter()
                .any(|s| s.eq_ignore_ascii_case("CustomSkinLoader")),
            "次要涉事模组 CustomSkinLoader 也应保留：{:?}",
            diag.suspects
        );
        assert!(
            !diag.suspects.iter().any(|s| s.ends_with(".jar")),
            "同名模组与 Common.jar 不应重复列出：{:?}",
            diag.suspects
        );
        assert!(
            !diag.suspects.iter().any(|s| s.eq_ignore_ascii_case("c2me")),
            "入口模组 c2me 不应被 provided by 误抓为嫌疑模组：{:?}",
            diag.suspects
        );
        assert!(diag.evidence.as_deref().is_some_and(|e| e.contains("69")));
    }

    #[test]
    fn analyzes_liteloader_mixin_version_conflict_zero_mods_malformed_json_and_timeout() {
        let mut rec = LaunchRecord::start(
            1000.0,
            "1.8.9".into(),
            Some("Forge 11.15.1".into()),
            None,
            &[],
        );
        rec.auxiliary_loaders = vec!["LiteLoader".to_owned()];
        let lite_log = "org.spongepowered.asm.mixin.transformer.throwables.InvalidMixinException: Unsupported mixin class version 0.8 in sample.mixins.json";
        let lite_diag = analyze(lite_log, None, Some(&rec));
        assert_eq!(lite_diag.kind, CrashKind::Conflict);
        assert_eq!(lite_diag.rule.as_deref(), Some("mixin_version_conflict"));
        assert!(lite_diag.suspects.iter().any(|s| s == "LiteLoader"));

        let zero_diag = analyze("Discovered 0 total mod(s)", None, None);
        assert_eq!(zero_diag.rule.as_deref(), Some("zero_mods_discovered"));

        let json_diag = analyze(
            "com.google.gson.stream.MalformedJsonException: Use JsonReader.setLenient(true)",
            None,
            None,
        );
        assert_eq!(json_diag.kind, CrashKind::Files);
        assert_eq!(json_diag.rule.as_deref(), Some("malformed_json"));

        let net_diag = analyze(
            "java.net.SocketTimeoutException: Read timed out",
            None,
            None,
        );
        assert_eq!(net_diag.rule.as_deref(), Some("network_timeout"));

        let agent_diag = analyze(
            "Error opening zip file or JAR manifest missing : mods/missing-agent.jar\nJVM -javaagent failed",
            None,
            None,
        );
        assert_eq!(agent_diag.rule.as_deref(), Some("javaagent_missing"));
    }

    #[test]
    fn diagnoses_intel_gpu_driver_native_crash_and_skips_liteloader_zero_mods() {
        let gpu_log = "\
[Render thread/WARN]: Shader rendertype_entity_translucent_emissive could not find sampler
#
# A fatal error has been detected by the Java Runtime Environment:
#
#  EXCEPTION_ACCESS_VIOLATION (0xc0000005) at pc=0x00007ff8f6b3cd14, pid=24564, tid=41744
#
# JRE version: Java(TM) SE Runtime Environment (26.0.2.1+1)
# Problematic frame:
# C  [igxelpicd64.dll+0xc2cd14]";
        let gpu_diag = analyze(gpu_log, None, None);
        assert_eq!(gpu_diag.rule.as_deref(), Some("gpu_driver_crash"));
        assert_eq!(gpu_diag.suspects, vec!["igxelpicd64.dll".to_owned()]);
        assert!(
            gpu_diag
                .summary
                .as_deref()
                .is_some_and(|s| s.contains("Intel"))
        );

        let liteloader_with_forge = "\
[Client thread/INFO] [LiteLoader]: Discovered 0 total mod(s), injected 0 tweak(s)
[Client thread/INFO] [FML]: Forge Mod Loader has successfully loaded 10 mods";
        let none_diag = analyze(liteloader_with_forge, None, None);
        assert_ne!(
            none_diag.rule.as_deref(),
            Some("zero_mods_discovered"),
            "LiteLoader 正常提示 0 个 litemod 不应误判为 zero_mods_discovered"
        );
    }

    #[test]
    fn export_includes_mod_dir_and_preserves_utf8_cjk_filenames() {
        let dir = tempfile::tempdir().unwrap();
        let item = lumi_content::ContentItem {
            kind: lumi_content::ContentKind::Mod,
            file_name: "1.8.9/猫薄荷-1.0.2.jar".into(),
            title: "猫薄荷".into(),
            enabled: true,
            size: 123.0,
            project_id: None,
            version_id: None,
            version_number: Some("1.0.2".into()),
            locked: false,
            icon_url: None,
            source: Some(lumi_content::IdentitySource::File),
            is_folder: false,
            author: None,
            author_url: None,
            page_url: None,
            modified: 0.0,
            title_zh: None,
            twin_id: None,
            mod_dir: Some("1.8.9".into()),
            from_pack: false,
        };
        let rec = LaunchRecord::start(
            1000.0,
            "1.8.9".into(),
            Some("Forge 11.15.1".into()),
            None,
            &[item],
        );
        let id = rec.id.clone();
        let writer = RecordWriter::begin(dir.path(), rec).unwrap();
        writer.finish(RecordEnd {
            ended_at: 2000.0,
            outcome: crate::record::LaunchOutcome::Exited,
            exit_code: Some(0),
            reached_world: false,
            reached_main_menu: true,
            error: None,
            crash_report: None,
            timings: None,
            log_warnings: Vec::new(),
        });
        let bytes = export(dir.path(), &id, None).unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut record_json = String::new();
        zip.by_name("record.json")
            .unwrap()
            .read_to_string(&mut record_json)
            .unwrap();
        let val: serde_json::Value = serde_json::from_str(&record_json).unwrap();
        assert_eq!(val["mods"][0]["fileName"], "1.8.9/猫薄荷-1.0.2.jar");
        assert_eq!(val["mods"][0]["dir"], "mods/1.8.9");
    }
}
