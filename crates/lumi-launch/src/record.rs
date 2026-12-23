//! 每次启动的完整记录。
//!
//! 每个实例在 `instances/<实例>/Lumi/launches/` 下最多留 [`KEEP`] 次：
//!
//! ```text
//! launches/
//! ├─ <编号>.json        概要：什么时候、什么版本、用的 Java 和内存、当时的模组、怎么结束的
//! ├─ <编号>.log         游戏的完整输出（脱敏），一行一条，和游戏自己的 latest.log 长得一样
//! └─ <编号>.crash.txt   崩溃报告的副本（崩溃了才有）
//! ```
//!
//! 为什么要自己存：游戏的 `latest.log` 每次启动都会被覆盖，启动器内存里也只留最近 5000 行。
//! 诊断包从这里读取指定的一次启动。

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::log::{LogLevel, LogLine};
use lumi_content::{ContentItem, IdentitySource};
use lumi_foundation::fs::{UnsafePath, read_json, safe_join, write_atomic, write_json_atomic};
use lumi_foundation::redact::redact;
use lumi_instance::META_DIR;

/// 每个实例保留最近几次
pub const KEEP: usize = 20;
const RECORDS_DIR: &str = "launches";
/// 一次的输出超过这么大就不再往文件里写，只留最后 [`TAIL_ENTRIES`] 条，结束时补在后面
const MAX_LOG_BYTES: u64 = 64 * 1024 * 1024;
const TAIL_ENTRIES: usize = 5000;
/// 崩溃报告最多复制这么多（正常的崩溃报告几十 KB）
const MAX_CRASH_REPORT: u64 = 4 * 1024 * 1024;
/// JVM `hs_err_pid*.log` 最多复制这么多
const MAX_HS_ERR_BYTES: u64 = 2 * 1024 * 1024;
/// 游戏把崩溃报告写在实例的这个文件夹里
const CRASH_REPORTS: &str = "crash-reports";

/// 记录放在哪：`<实例游戏目录>/Lumi/launches`
pub fn records_dir(instance_dir: &Path) -> PathBuf {
    instance_dir.join(META_DIR).join(RECORDS_DIR)
}

/// 这一次是怎么结束的（定义于 `lumi_foundation::launch_meta` 供跨领域共享）。
pub use lumi_foundation::launch_meta::LaunchOutcome;

/// 直接进的世界或服务器
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum QuickPlayRecord {
    World { folder: String },
    Server { address: String },
}

impl From<&super::args::QuickPlay> for QuickPlayRecord {
    fn from(quick_play: &super::args::QuickPlay) -> Self {
        match quick_play {
            super::args::QuickPlay::World(folder) => QuickPlayRecord::World {
                folder: folder.clone(),
            },
            super::args::QuickPlay::Server(address) => QuickPlayRecord::Server {
                address: address.clone(),
            },
        }
    }
}

/// 启动那一刻装着的一个模组
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct RecordedMod {
    pub title: String,
    pub version: Option<String>,
    pub file_name: String,
    pub enabled: bool,
    pub source: Option<IdentitySource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

impl From<&ContentItem> for RecordedMod {
    fn from(item: &ContentItem) -> Self {
        Self {
            title: item.title.clone(),
            version: item.version_number.clone(),
            file_name: item.file_name.clone(),
            enabled: item.enabled,
            source: item.source,
            dir: item.mod_dir.clone(),
        }
    }
}

/// 启动各阶段耗时分解（毫秒）
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LaunchTimings {
    pub prepare_ms: Option<u32>,
    pub spawn_to_window_ms: Option<u32>,
    pub spawn_to_menu_ms: Option<u32>,
    pub spawn_to_world_ms: Option<u32>,
}

/// 一次启动的概要（`<编号>.json`，也原样给界面）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LaunchRecord {
    /// 编号：开始时间（毫秒）+ 短随机串，按字符串排就是按时间排
    pub id: String,
    pub started_at: f64,
    pub ended_at: Option<f64>,
    pub game_version: String,
    /// 例如「NeoForge 21.1.265」；原版为空
    pub loader: Option<String>,
    /// 用的哪个 Java（只用来显示，界面不会传回来）
    pub java_path: Option<String>,
    pub java_version: Option<String>,
    /// 给游戏的最大内存（MB）
    pub memory_mb: Option<u32>,
    pub quick_play: Option<QuickPlayRecord>,
    /// 启动那一刻装着的模组（按名字排好）
    pub mods: Vec<RecordedMod>,
    pub outcome: LaunchOutcome,
    pub exit_code: Option<i32>,
    /// 这一次进没进过世界
    pub reached_world: bool,
    /// 这一次是否抵达过主菜单
    #[serde(default)]
    pub reached_main_menu: bool,
    /// 辅助加载器或桥接（例如 OptiFine / LiteLoader / Cleanroom / lwjgl3ify）
    #[serde(default)]
    pub auxiliary_loaders: Vec<String>,
    /// 已脱敏的启动 JVM 参数列表
    #[serde(default)]
    pub jvm_args: Vec<String>,
    /// 启动 classpath 去重与 ASM 版本摘要
    #[serde(default)]
    pub classpath_summary: Option<lumi_install::ClasspathDiagSummary>,
    /// 启动阶段耗时（准备/窗口/主菜单/世界）
    #[serde(default)]
    pub timings: Option<LaunchTimings>,
    /// 关键运行期告警摘录（已脱敏、去重）
    #[serde(default)]
    pub log_warnings: Vec<String>,
    /// 没启动起来时的原因（中文人话）
    pub error: Option<String>,
    /// 准备失败时的稳定错误编号。旧记录没有这一项。
    #[serde(default)]
    pub error_code: Option<String>,
    /// 有没有复制到崩溃报告
    pub has_crash_report: bool,
    /// 有没有采集到本次启动产生的 JVM `hs_err_pid*.log`
    #[serde(default)]
    pub has_hs_err: bool,
    /// 游戏一共输出了几条
    pub log_lines: u32,
    /// 输出太长，中间省略了几条
    pub omitted_lines: u32,
}

impl LaunchRecord {
    /// 刚开始启动时的记录（Java、内存在准备好以后补上）
    pub fn start(
        started_at: f64,
        game_version: String,
        loader: Option<String>,
        quick_play: Option<QuickPlayRecord>,
        mods: &[ContentItem],
    ) -> Self {
        let mut mods: Vec<RecordedMod> = mods.iter().map(RecordedMod::from).collect();
        mods.sort_by_key(|m| m.title.to_lowercase());
        let random = uuid::Uuid::new_v4().simple().to_string();
        Self {
            id: format!("{:013}-{}", started_at.max(0.0) as u64, &random[..6]),
            started_at,
            ended_at: None,
            game_version,
            loader,
            java_path: None,
            java_version: None,
            memory_mb: None,
            quick_play,
            mods,
            outcome: LaunchOutcome::Running,
            exit_code: None,
            reached_world: false,
            reached_main_menu: false,
            auxiliary_loaders: Vec::new(),
            jvm_args: Vec::new(),
            classpath_summary: None,
            timings: None,
            log_warnings: Vec::new(),
            error: None,
            error_code: None,
            has_crash_report: false,
            has_hs_err: false,
            log_lines: 0,
            omitted_lines: 0,
        }
    }
}

/// 结束时补上的信息
#[derive(Debug, Clone)]
pub struct RecordEnd {
    pub ended_at: f64,
    pub outcome: LaunchOutcome,
    pub exit_code: Option<i32>,
    pub reached_world: bool,
    pub reached_main_menu: bool,
    pub error: Option<String>,
    /// 游戏输出里写的崩溃报告位置（只认实例自己 `crash-reports` 里的文件）
    pub crash_report: Option<String>,
    pub timings: Option<LaunchTimings>,
    pub log_warnings: Vec<String>,
}

/// 一次启动的记录正在写。
pub struct RecordWriter {
    dir: PathBuf,
    instance_dir: PathBuf,
    record: LaunchRecord,
    log: Option<BufWriter<File>>,
    written: u64,
    /// 写满以后的最后几条（结束时补在文件末尾）
    tail: VecDeque<String>,
    started: Instant,
    started_wall: std::time::SystemTime,
    max_bytes: u64,
    tail_cap: usize,
}

impl RecordWriter {
    /// 开始记一次启动：先删掉太旧的记录（只留最近 [`KEEP`] 次，包括这一次），再写概要、开日志文件。
    pub fn begin(instance_dir: &Path, record: LaunchRecord) -> std::io::Result<Self> {
        let dir = records_dir(instance_dir);
        std::fs::create_dir_all(&dir)?;
        prune(&dir, KEEP.saturating_sub(1));
        let log = File::create(dir.join(format!("{}.log", record.id)))?;
        let writer = Self {
            dir,
            instance_dir: instance_dir.to_path_buf(),
            record,
            log: Some(BufWriter::with_capacity(64 * 1024, log)),
            written: 0,
            tail: VecDeque::new(),
            started: Instant::now(),
            started_wall: std::time::SystemTime::now(),
            max_bytes: MAX_LOG_BYTES,
            tail_cap: TAIL_ENTRIES,
        };
        writer.save();
        Ok(writer)
    }

    pub fn id(&self) -> &str {
        &self.record.id
    }

    /// 准备好了：记下用的 Java 和内存
    pub fn set_launch(&mut self, java_path: &Path, java_version: &str, memory_mb: u32) {
        self.record.java_path = Some(java_path.display().to_string());
        self.record.java_version = Some(java_version.to_owned());
        self.record.memory_mb = Some(memory_mb);
        self.save();
    }

    pub fn set_prepared_meta(
        &mut self,
        auxiliary_loaders: Vec<String>,
        jvm_args: Vec<String>,
        classpath_summary: Option<lumi_install::ClasspathDiagSummary>,
    ) {
        self.record.auxiliary_loaders = auxiliary_loaders;
        self.record.jvm_args = jvm_args;
        self.record.classpath_summary = classpath_summary;
        self.save();
    }

    pub fn set_failure_code(&mut self, code: &str) {
        self.record.error_code = Some(code.to_owned());
    }

    pub fn mark_reached_main_menu(&mut self) {
        if !self.record.reached_main_menu {
            self.record.reached_main_menu = true;
            self.save();
        }
    }

    /// 这一次进过世界（立刻写进概要：启动器中途被关掉也知道进过）
    pub fn mark_reached_world(&mut self) {
        if !self.record.reached_world {
            self.record.reached_world = true;
            self.save();
        }
    }

    /// 追加一批游戏输出（脱敏后写入）。写文件失败只记一次日志，之后不再写，不影响游戏。
    pub fn append(&mut self, lines: &[LogLine]) {
        if lines.is_empty() {
            return;
        }
        let elapsed = self.started.elapsed().as_secs();
        for line in lines {
            self.collect_warning(line);
            let entry = format_entry(elapsed, line);
            self.record.log_lines = self.record.log_lines.saturating_add(1);
            self.written += entry.len() as u64 + 1;
            if self.written <= self.max_bytes {
                self.write_entry(&entry);
            } else {
                self.tail.push_back(entry);
                if self.tail.len() > self.tail_cap {
                    self.tail.pop_front();
                    self.record.omitted_lines = self.record.omitted_lines.saturating_add(1);
                }
            }
        }
        // 每批都落盘：启动器中途被关掉，已经写的也还在
        if let Some(log) = &mut self.log
            && let Err(error) = log.flush()
        {
            tracing::warn!(%error, "写启动记录失败，这一次后面的输出不再记录");
            self.log = None;
        }
    }

    fn collect_warning(&mut self, line: &LogLine) {
        if !matches!(
            line.level,
            LogLevel::Warn | LogLevel::Error | LogLevel::Fatal
        ) {
            return;
        }
        let msg = &line.message;
        if super::log::is_jvm_class_load(msg)
            || is_noisy_mixin_probe(line.level, msg)
            || is_stacktrace_continuation(msg)
        {
            return;
        }
        let high_signal = is_high_signal_warning(msg);
        if self.record.log_warnings.len() >= 25 && !high_signal {
            return;
        }
        let snippet = redact(msg).trim().chars().take(240).collect::<String>();
        if snippet.is_empty() || self.record.log_warnings.contains(&snippet) {
            return;
        }
        if self.record.log_warnings.len() >= 25 {
            if let Some(pos) = self
                .record
                .log_warnings
                .iter()
                .position(|existing| !is_high_signal_warning(existing))
            {
                self.record.log_warnings.remove(pos);
            } else {
                return;
            }
        }
        self.record.log_warnings.push(snippet);
    }

    fn write_entry(&mut self, entry: &str) {
        let Some(log) = &mut self.log else { return };
        if let Err(error) = writeln!(log, "{entry}") {
            tracing::warn!(%error, "写启动记录失败，这一次后面的输出不再记录");
            self.log = None;
        }
    }

    /// 结束：补上省略后的最后几条、复制崩溃报告、写好概要。返回最终的概要。
    pub fn finish(self, end: RecordEnd) -> LaunchRecord {
        self.finish_with_redactor(end, |text| redact(text).into_owned())
    }

    /// 保存带游戏进程的记录，同时从崩溃报告中移除这次启动的完整游戏令牌。
    pub fn finish_with_launch(
        self,
        end: RecordEnd,
        launch: &super::PreparedLaunch,
    ) -> LaunchRecord {
        self.finish_with_redactor(end, |text| launch.redact_output(text).into_owned())
    }

    fn finish_with_redactor(
        mut self,
        end: RecordEnd,
        redact_report: impl Fn(&str) -> String,
    ) -> LaunchRecord {
        if !self.tail.is_empty() {
            let note = LogLine {
                level: LogLevel::Warn,
                thread: Some("启动器".to_owned()),
                message: format!(
                    "输出太长，中间省略了 {} 条（只留开头和最后 {} 条）",
                    self.record.omitted_lines,
                    self.tail.len()
                ),
            };
            let note = format_entry(self.started.elapsed().as_secs(), &note);
            self.write_entry(&note);
            let tail = std::mem::take(&mut self.tail);
            for entry in &tail {
                self.write_entry(entry);
            }
        }
        if let Some(mut log) = self.log.take()
            && let Err(error) = log.flush()
        {
            tracing::warn!(%error, "写启动记录失败");
        }

        if let Some(printed) = end.crash_report.as_deref() {
            self.record.has_crash_report = self.copy_crash_report(printed, &redact_report);
        }
        if matches!(end.outcome, LaunchOutcome::Crashed | LaunchOutcome::Failed)
            || end.exit_code.is_some_and(|c| c != 0)
        {
            self.record.has_hs_err = self.copy_hs_err(&redact_report);
        }
        self.record.ended_at = Some(end.ended_at);
        self.record.outcome = end.outcome;
        self.record.exit_code = end.exit_code;
        self.record.reached_world |= end.reached_world;
        self.record.reached_main_menu |= end.reached_main_menu;
        self.record.error = end.error;
        if let Some(timings) = end.timings {
            self.record.timings = Some(timings);
        }
        for warn in end.log_warnings {
            if self.record.log_warnings.len() >= 25 {
                break;
            }
            let cleaned = redact(&warn).trim().to_owned();
            if !cleaned.is_empty() && !self.record.log_warnings.contains(&cleaned) {
                self.record.log_warnings.push(cleaned);
            }
        }
        self.save();
        self.record
    }

    fn copy_crash_report(&self, printed: &str, redact_report: impl FnOnce(&str) -> String) -> bool {
        let Some(source) = crash_report_in(&self.instance_dir, printed) else {
            tracing::warn!(report = %printed, "崩溃报告不在实例的 crash-reports 里，不复制");
            return false;
        };
        let text = match read_limited(&source, MAX_CRASH_REPORT) {
            Ok(text) => text,
            Err(error) => {
                tracing::warn!(%error, report = %source.display(), "读取崩溃报告失败");
                return false;
            }
        };
        let target = self.dir.join(format!("{}.crash.txt", self.record.id));
        match write_atomic(&target, redact_report(&text).as_bytes()) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "复制崩溃报告失败");
                false
            }
        }
    }

    fn copy_hs_err(&self, redact_report: impl Fn(&str) -> String) -> bool {
        let cutoff = self
            .started_wall
            .checked_sub(std::time::Duration::from_secs(2))
            .unwrap_or(self.started_wall);
        let Ok(entries) = std::fs::read_dir(&self.instance_dir) else {
            return false;
        };
        let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            let lower = name_str.to_ascii_lowercase();
            if !(lower.starts_with("hs_err_pid") && lower.ends_with(".log")) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.file_type().is_file() {
                continue;
            }
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if modified < cutoff {
                continue;
            }
            if newest
                .as_ref()
                .is_none_or(|(best_time, _)| modified > *best_time)
            {
                newest = Some((modified, entry.path()));
            }
        }
        let Some((_, source)) = newest else {
            return false;
        };
        let text = match read_limited(&source, MAX_HS_ERR_BYTES) {
            Ok(text) => text,
            Err(error) => {
                tracing::warn!(%error, file = %source.display(), "读取 hs_err 日志失败");
                return false;
            }
        };
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from);
        let redacted = redact_report(&text);
        let sanitized = lumi_foundation::redact::sanitize_diagnostic_text(
            &redacted,
            &lumi_foundation::redact::SanitizeOptions {
                game_dir: Some(&self.instance_dir),
                home_dir: home.as_deref(),
                server_address: None,
                strip_chat: false,
            },
        );
        let target = self.dir.join(format!("{}.hs_err.log", self.record.id));
        match write_atomic(&target, sanitized.as_bytes()) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "保存 hs_err 日志失败");
                false
            }
        }
    }

    fn save(&self) {
        let path = self.dir.join(format!("{}.json", self.record.id));
        if let Err(error) = write_json_atomic(&path, &self.record) {
            tracing::warn!(%error, "保存启动记录失败");
        }
    }
}

/// 游戏输出里写的崩溃报告位置 → 实例 `crash-reports` 里同名的文件（只取文件名，不信任前面的路径）
fn crash_report_in(instance_dir: &Path, printed: &str) -> Option<PathBuf> {
    let name = printed
        .trim()
        .rsplit(['/', '\\'])
        .next()
        .filter(|n| !n.is_empty())?;
    let path = safe_join(&instance_dir.join(CRASH_REPORTS), name).ok()?;
    path.is_file().then_some(path)
}

fn read_limited(path: &Path, max: u64) -> std::io::Result<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    File::open(path)?.take(max).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// 一条输出写成一行：`[时:分:秒] [线程/级别]: 内容`。时间从启动开始算。
/// 内容里的换行（报错的调用栈）原样写，读回来时没有这个开头的行算上一条的续行。
fn format_entry(elapsed_secs: u64, line: &LogLine) -> String {
    let (h, m, s) = (
        elapsed_secs / 3600,
        elapsed_secs / 60 % 60,
        elapsed_secs % 60,
    );
    let thread = line.thread.as_deref().unwrap_or("");
    let level = level_name(line.level);
    let text = format!(
        "[{h:02}:{m:02}:{s:02}] [{thread}/{level}]: {}",
        line.message.trim_end()
    );
    redact(&text).into_owned()
}

fn is_noisy_mixin_probe(level: LogLevel, msg: &str) -> bool {
    if level != LogLevel::Warn {
        return false;
    }
    if msg.contains("[mixin/]") && msg.contains("Error loading class:") {
        return true;
    }
    msg.contains("Reference map ") && msg.contains(" could not be read.")
}

fn is_stacktrace_continuation(msg: &str) -> bool {
    let trimmed = msg.trim_start();
    trimmed.starts_with("at ") || (trimmed.starts_with("... ") && trimmed.ends_with(" more"))
}

fn is_high_signal_warning(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("discovered 0 total mod(s)")
        || lower.contains("found 0 mods")
        || lower.contains("unsupported class file major version")
        || lower.contains("unsupported mixin class version")
        || lower.contains("invalidmixinexception")
        || lower.contains("mixinapplyerror")
        || lower.contains("agentloadexception")
        || lower.contains("agent jar not found")
        || lower.contains("error opening zip file or jar manifest missing")
        || lower.contains("exception_access_violation")
        || lower.contains("problematic frame:")
        || lower.contains("outofmemoryerror")
        || lower.contains("a mod crashed on startup")
}

fn level_name(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Trace => "TRACE",
        LogLevel::Debug => "DEBUG",
        LogLevel::Info => "INFO",
        LogLevel::Warn => "WARN",
        LogLevel::Error => "ERROR",
        LogLevel::Fatal => "FATAL",
    }
}

fn parse_level(text: &str) -> Option<LogLevel> {
    Some(match text {
        "TRACE" => LogLevel::Trace,
        "DEBUG" => LogLevel::Debug,
        "INFO" => LogLevel::Info,
        "WARN" => LogLevel::Warn,
        "ERROR" => LogLevel::Error,
        "FATAL" => LogLevel::Fatal,
        _ => return None,
    })
}

/// 读回 [`format_entry`] 写的一行；不是这个格式时返回 `None`（续行）
fn parse_entry(line: &str) -> Option<LogLine> {
    let rest = line.strip_prefix('[')?;
    let (time, rest) = rest.split_once("] [")?;
    if time.len() < 8 || !time.bytes().all(|b| b.is_ascii_digit() || b == b':') {
        return None;
    }
    let (tag, message) = rest.split_once("]: ")?;
    let (thread, level) = tag.rsplit_once('/')?;
    Some(LogLine {
        level: parse_level(level)?,
        thread: (!thread.is_empty()).then(|| thread.to_owned()),
        message: message.to_owned(),
    })
}

/// 界面看一次启动的输出
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct RecordLog {
    pub lines: Vec<LogLine>,
    /// 文件里一共几条
    pub total: u32,
    /// 太多了只给最后的这些，前面跳过了几条（完整的在文件里）
    pub skipped: u32,
}

/// 编号只认 [`LaunchRecord::start`] 生成的样子（数字、小写字母、`-`），再经过 `safe_join`
pub(super) fn record_file(dir: &Path, id: &str, suffix: &str) -> Result<PathBuf, UnsafePath> {
    let valid = !id.is_empty()
        && id.len() <= 40
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase() || b == b'-');
    if !valid {
        return Err(UnsafePath::InvalidName(id.to_owned()));
    }
    safe_join(dir, &format!("{id}{suffix}"))
}

/// 一次启动的游戏输出文件（「在文件夹中显示」用）
pub fn log_file(instance_dir: &Path, id: &str) -> Result<PathBuf, UnsafePath> {
    record_file(&records_dir(instance_dir), id, ".log")
}

/// 日志尾部窗口字节上限：文件超过 4 MiB 时直接 Seek 到尾部 4 MiB 流式读取，
/// 彻底避免 50–64 MiB 大日志一次性 `fs::read` 冲出 180–280 MB 堆峰值。
const LOG_TAIL_WINDOW_BYTES: u64 = 4 * 1024 * 1024;

/// 读一次启动的输出，最多给最后 `max` 条（流式读取 + 有界环形队列）。
pub fn read_log(instance_dir: &Path, id: &str, max: usize) -> std::io::Result<RecordLog> {
    let path = log_file(instance_dir, id).map_err(std::io::Error::other)?;
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RecordLog {
                lines: Vec::new(),
                total: 0,
                skipped: 0,
            });
        }
        Err(error) => return Err(error),
    };

    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let truncated_head = file_len > LOG_TAIL_WINDOW_BYTES;
    if truncated_head {
        file.seek(SeekFrom::End(-(LOG_TAIL_WINDOW_BYTES as i64)))?;
    }

    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut raw_buf = Vec::with_capacity(512);
    // 若从文件中间 Seek 进来，丢弃第一段可能被腰斩的残缺行
    if truncated_head {
        let _ = reader.read_until(b'\n', &mut raw_buf)?;
        raw_buf.clear();
    }

    let cap = max.min(8_192);
    let mut ring: VecDeque<LogLine> = VecDeque::with_capacity(cap);
    let mut total: usize = 0;

    loop {
        raw_buf.clear();
        let n = reader.read_until(b'\n', &mut raw_buf)?;
        if n == 0 {
            break;
        }
        while matches!(raw_buf.last(), Some(b'\n' | b'\r')) {
            raw_buf.pop();
        }
        let raw = String::from_utf8_lossy(&raw_buf);
        match parse_entry(&raw) {
            Some(line) => {
                total = total.saturating_add(1);
                if max > 0 {
                    if ring.len() == max {
                        ring.pop_front();
                    }
                    ring.push_back(line);
                }
            }
            None => match ring.back_mut() {
                Some(last) => {
                    last.message.push('\n');
                    last.message.push_str(&raw);
                }
                None => {
                    total = total.saturating_add(1);
                    if max > 0 {
                        ring.push_back(LogLine {
                            level: LogLevel::Info,
                            thread: None,
                            message: raw.into_owned(),
                        });
                    }
                }
            },
        }
    }

    let lines: Vec<LogLine> = ring.into_iter().collect();
    let mut skipped = total.saturating_sub(lines.len());
    if truncated_head && skipped == 0 {
        // 头部字节已被窗口跳过，至少标记 1 条告知前端「前文已省略」
        skipped = 1;
        total = total.saturating_add(1);
    }
    Ok(RecordLog {
        lines,
        total: u32::try_from(total).unwrap_or(u32::MAX),
        skipped: u32::try_from(skipped).unwrap_or(u32::MAX),
    })
}

/// 一次启动复制下来的崩溃报告；没有时返回 `None`。
pub fn read_crash_report(instance_dir: &Path, id: &str) -> std::io::Result<Option<String>> {
    let path =
        record_file(&records_dir(instance_dir), id, ".crash.txt").map_err(std::io::Error::other)?;
    match read_limited(&path, MAX_CRASH_REPORT) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// 最近的记录，新的在前。`running` 是现在正在运行的那一次的编号：
/// 其他还写着「运行中」的，是启动器中途被关掉了，改成「不知道结局」。读不了的跳过并记日志。
pub fn list(instance_dir: &Path, running: Option<&str>) -> Vec<LaunchRecord> {
    let dir = records_dir(instance_dir);
    let mut records: Vec<LaunchRecord> = record_ids(&dir)
        .into_iter()
        .filter_map(|id| {
            let path = dir.join(format!("{id}.json"));
            match read_json::<LaunchRecord>(&path) {
                Ok(record) => record,
                Err(error) => {
                    tracing::warn!(%error, file = %path.display(), "读取启动记录失败，跳过");
                    None
                }
            }
        })
        .collect();
    for record in &mut records {
        if record.outcome == LaunchOutcome::Running && running != Some(record.id.as_str()) {
            record.outcome = LaunchOutcome::Interrupted;
        }
    }
    records.sort_by(|a, b| b.started_at.total_cmp(&a.started_at));
    records
}

/// 文件夹里所有记录的编号（从小到大，也就是从旧到新）
fn record_ids(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut ids: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            e.file_name()
                .to_str()
                .and_then(|n| n.strip_suffix(".json"))
                .map(str::to_owned)
        })
        .filter(|id| record_file(dir, id, ".json").is_ok())
        .collect();
    ids.sort();
    ids
}

/// 只留最新的 `keep` 次，旧的连同输出、崩溃报告一起删
fn prune(dir: &Path, keep: usize) {
    let ids = record_ids(dir);
    let extra = ids.len().saturating_sub(keep);
    for id in &ids[..extra] {
        for suffix in [".json", ".log", ".crash.txt", ".hs_err.log"] {
            let path = dir.join(format!("{id}{suffix}"));
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    tracing::warn!(%error, file = %path.display(), "删除旧的启动记录失败")
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "record_tests.rs"]
mod tests;
