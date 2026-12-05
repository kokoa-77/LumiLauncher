//! 游戏日志解析。
//!
//! 用官方日志配置启动时，游戏往控制台输出 log4j 的 XML 事件（一条日志跨多行）；
//! 没用日志配置的老版本输出普通文本 `[12:00:00] [Render thread/INFO]: ...`。两种都要支持。

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum LogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl LogLevel {
    fn parse(text: &str) -> Option<Self> {
        Some(match text.trim().to_ascii_uppercase().as_str() {
            "TRACE" => LogLevel::Trace,
            "DEBUG" => LogLevel::Debug,
            "INFO" => LogLevel::Info,
            "WARN" | "WARNING" => LogLevel::Warn,
            "ERROR" => LogLevel::Error,
            "FATAL" => LogLevel::Fatal,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    pub level: LogLevel,
    pub thread: Option<String>,
    pub message: String,
}

/// 把一行原始输出转成文字：先按 UTF-8，失败再按 GBK（中文 Windows 的默认编码）。
pub fn decode_line(bytes: &[u8]) -> String {
    let trimmed = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
    match std::str::from_utf8(trimmed) {
        Ok(text) => text.to_owned(),
        Err(_) => encoding_rs::GBK.decode(trimmed).0.into_owned(),
    }
}

/// 逐行喂进来，凑够一条完整日志就吐出来。
#[derive(Debug, Default)]
pub struct LogParser {
    pending: Option<String>,
}

impl LogParser {
    pub fn push_line(&mut self, line: &str) -> Option<LogLine> {
        if let Some(buffer) = &mut self.pending {
            buffer.push('\n');
            buffer.push_str(line);
            if line.contains("</log4j:Event>") {
                let event = self.pending.take().unwrap_or_default();
                return Some(parse_xml_event(&event));
            }
            return None;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("<log4j:Event") {
            if trimmed.contains("</log4j:Event>") {
                return Some(parse_xml_event(trimmed));
            }
            self.pending = Some(trimmed.to_owned());
            return None;
        }
        if line.trim().is_empty() {
            return None;
        }
        Some(parse_plain_line(line))
    }
}

fn parse_xml_event(event: &str) -> LogLine {
    let header_end = event.find('>').unwrap_or(event.len());
    let header = &event[..header_end];
    let level = attribute(header, "level")
        .and_then(|l| LogLevel::parse(&l))
        .unwrap_or(LogLevel::Info);
    let thread = attribute(header, "thread");
    let mut message =
        cdata_between(event, "<log4j:Message>", "</log4j:Message>").unwrap_or_default();
    if let Some(throwable) = cdata_between(event, "<log4j:Throwable>", "</log4j:Throwable>") {
        message.push('\n');
        message.push_str(&throwable);
    }
    LogLine {
        level,
        thread,
        message,
    }
}

/// `[12:00:00] [Render thread/INFO]: 消息`、Forge/NeoForge 三段式 `[16:32:54] [main/WARN] [mixin/]: 消息`
/// 以及 Log4j2 日期格式 `2026-12-02 16:32:48,990 main WARN 消息`。
fn parse_plain_line(line: &str) -> LogLine {
    if let Some(parsed) = parse_bracketed_line(line) {
        return parsed;
    }
    if let Some(parsed) = parse_log4j_dated_line(line) {
        return parsed;
    }
    LogLine {
        level: guess_level(line),
        thread: None,
        message: line.to_owned(),
    }
}

/// 解析 `[时间] [线程/级别]: 正文` 与 Forge/NeoForge `[时间] [线程/级别] [日志器/]: 正文`。
fn parse_bracketed_line(line: &str) -> Option<LogLine> {
    let rest = line.strip_prefix('[')?;
    let (time, after_time) = rest.split_once("] [")?;
    if time.is_empty()
        || time.len() > 24
        || !time
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b':' | b'.' | b'-' | b' '))
    {
        return None;
    }
    let (tag, after_tag) = after_time.split_once(']')?;
    let (thread, level_str) = tag.rsplit_once('/')?;
    let level = LogLevel::parse(level_str)?;
    let thread_opt = (!thread.trim().is_empty()).then(|| thread.to_owned());

    if let Some(message) = after_tag.strip_prefix(": ") {
        return Some(LogLine {
            level,
            thread: thread_opt,
            message: message.to_owned(),
        });
    }
    if after_tag == ":" {
        return Some(LogLine {
            level,
            thread: thread_opt,
            message: String::new(),
        });
    }

    // Forge / ModLauncher 多段格式：` [mixin/]: ...`、` [cp.mo.mo.Launcher/MODLAUNCHER]: ...`
    let tail = after_tag.strip_prefix(' ')?;
    let mut scan = tail;
    let mut saw_logger = false;
    while let Some(after_open) = scan.strip_prefix('[') {
        let (_, after_close) = after_open.split_once(']')?;
        saw_logger = true;
        if after_close.starts_with(": ") || after_close == ":" {
            return Some(LogLine {
                level,
                thread: thread_opt,
                message: tail.to_owned(),
            });
        }
        scan = after_close.strip_prefix(' ')?;
    }
    if saw_logger && (scan.starts_with(": ") || scan == ":") {
        return Some(LogLine {
            level,
            thread: thread_opt,
            message: tail.to_owned(),
        });
    }
    None
}

/// 解析 Log4j2 常见日期开头日志：
/// - 标准：`2026-12-02 16:32:48,990 main WARN Advanced terminal features...`
/// - 旧版 Log4j 2.0-beta9 省略线程名：`2026-12-05 00:54:19,378 WARN Caught Exception...`
fn parse_log4j_dated_line(line: &str) -> Option<LogLine> {
    let bytes = line.as_bytes();
    if bytes.len() < 25 {
        return None;
    }
    let is_date = bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit)
        && bytes[10] == b' '
        && bytes[11..13].iter().all(u8::is_ascii_digit)
        && bytes[13] == b':'
        && bytes[14..16].iter().all(u8::is_ascii_digit)
        && bytes[16] == b':'
        && bytes[17..19].iter().all(u8::is_ascii_digit)
        && matches!(bytes[19], b',' | b'.')
        && bytes[20..23].iter().all(u8::is_ascii_digit)
        && bytes[23] == b' ';
    if !is_date {
        return None;
    }
    let rest = line[24..].trim_start();
    let (first, after_first) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    if let Some(level) = LogLevel::parse(first) {
        return Some(LogLine {
            level,
            thread: None,
            message: after_first.trim_start().to_owned(),
        });
    }
    let after_thread = after_first.trim_start();
    let (level_str, message) = after_thread
        .split_once(char::is_whitespace)
        .unwrap_or((after_thread, ""));
    let level = LogLevel::parse(level_str)?;
    Some(LogLine {
        level,
        thread: (!first.is_empty()).then(|| first.to_owned()),
        message: message.trim_start().to_owned(),
    })
}

fn has_error_token(lower: &str) -> bool {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .any(|tok| {
            matches!(tok, "error" | "fatal" | "exception")
                || tok.ends_with("error")
                || tok.ends_with("exception")
        })
}

fn has_warn_token(lower: &str) -> bool {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .any(|tok| matches!(tok, "warn" | "warning"))
}

/// 没有格式的输出（例如 Java 自己报错）按关键字猜级别。
/// 优先识别 OpenJDK 统一日志（JEP 158）、Java 8 类加载跟踪行及行首明确带级别词的输出。
fn guess_level(line: &str) -> LogLevel {
    if let Some(level) = parse_jvm_unified_level(line) {
        return level;
    }
    if is_jvm_class_load(line) {
        return LogLevel::Info;
    }
    if let Some(first) = line.split_whitespace().next() {
        let token = first.trim_matches(|c: char| matches!(c, '[' | ']' | ':'));
        if let Some(level) = LogLevel::parse(token) {
            return level;
        }
    }
    let lower = line.to_ascii_lowercase();
    let trimmed = line.trim_start();
    if trimmed.starts_with("at ")
        || trimmed.starts_with("Caused by:")
        || trimmed.starts_with("Exception in thread ")
        || has_error_token(&lower)
    {
        LogLevel::Error
    } else if has_warn_token(&lower) {
        LogLevel::Warn
    } else {
        LogLevel::Info
    }
}

/// 剥离 `[HH:MM:SS] [线程/级别]: ` 或 `[HH:MM:SS] [线程/级别] [日志器/]: ` 前缀，兼容原始输出与归档日志行。
fn strip_log_prefix(line: &str) -> &str {
    let trimmed = line.trim_start();
    let Some(rest) = trimmed.strip_prefix('[') else {
        return trimmed;
    };
    let Some((_, after_time)) = rest.split_once("] [") else {
        return trimmed;
    };
    let Some((tag, after_tag)) = after_time.split_once(']') else {
        return trimmed;
    };
    if !tag.contains('/') {
        return trimmed;
    }
    if let Some(message) = after_tag.strip_prefix(": ") {
        return message.trim_start();
    }
    if let Some(tail) = after_tag.strip_prefix(' ')
        && tail.starts_with('[')
    {
        return tail.trim_start();
    }
    trimmed
}

/// 识别 OpenJDK 统一日志（JEP 158，如 `[0.061s][info][class,load] ...` 或 `[warning][gc] ...`）：
/// 行首由两个以上紧贴的 `[...]` 装饰器组成，后接空白与正文，且其中含明确的日志级别段。
fn parse_jvm_unified_level(line: &str) -> Option<LogLevel> {
    let mut rest = line.trim_start();
    if !rest.starts_with('[') {
        return None;
    }
    let mut count = 0usize;
    let mut found_level = None;
    while let Some(after_open) = rest.strip_prefix('[') {
        let (inside, after_close) = after_open.split_once(']')?;
        count += 1;
        if found_level.is_none() {
            found_level = LogLevel::parse(inside);
        }
        rest = after_close;
        if !rest.starts_with('[') {
            break;
        }
    }
    if count >= 2 && rest.starts_with(char::is_whitespace) {
        found_level
    } else {
        None
    }
}

/// 判断是否为 JVM `-verbose:class` / `-Xlog:class+load` 打印的类加载跟踪行
/// （兼容 Java 8 `[Loaded ... from ...]` 与 Java 9+ JEP 158 `[...][class,load] ...`）。
pub(crate) fn is_jvm_class_load(line: &str) -> bool {
    let payload = strip_log_prefix(line).trim_end();
    if payload.starts_with("[Loaded ") && payload.ends_with(']') && payload.contains(" from ") {
        return true;
    }
    let mut rest = payload;
    if !rest.starts_with('[') {
        return false;
    }
    let mut count = 0usize;
    let mut has_class_load_tag = false;
    while let Some(after_open) = rest.strip_prefix('[') {
        let Some((inside, after_close)) = after_open.split_once(']') else {
            return false;
        };
        count += 1;
        let mut has_class = false;
        let mut has_load = false;
        for tag in inside.split(',').map(str::trim) {
            if tag.eq_ignore_ascii_case("class") {
                has_class = true;
            } else if tag.eq_ignore_ascii_case("load") {
                has_load = true;
            }
        }
        if has_class && has_load {
            has_class_load_tag = true;
        }
        rest = after_close;
        if !rest.starts_with('[') {
            break;
        }
    }
    count >= 2 && has_class_load_tag && rest.starts_with(char::is_whitespace)
}

fn attribute(header: &str, name: &str) -> Option<String> {
    let start = header.find(&format!(" {name}=\""))? + name.len() + 3;
    let end = header[start..].find('"')? + start;
    Some(unescape(&header[start..end]))
}

fn cdata_between(event: &str, open: &str, close: &str) -> Option<String> {
    let start = event.find(open)? + open.len();
    let end = event[start..].find(close)? + start;
    let inner = event[start..end].trim();
    let content = inner
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
        .map(|s| s.replace("]]]]><![CDATA[>", "]]>"))
        .unwrap_or_else(|| unescape(inner));
    Some(content)
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_line_xml_events() {
        let mut parser = LogParser::default();
        let lines = [
            r#"<log4j:Event logger="net.minecraft.client.Minecraft" timestamp="1" level="INFO" thread="Render thread">"#,
            "  <log4j:Message><![CDATA[Setting user: Steve]]></log4j:Message>",
            "</log4j:Event>",
        ];
        assert_eq!(parser.push_line(lines[0]), None);
        assert_eq!(parser.push_line(lines[1]), None);
        let line = parser.push_line(lines[2]).unwrap();
        assert_eq!(line.level, LogLevel::Info);
        assert_eq!(line.thread.as_deref(), Some("Render thread"));
        assert_eq!(line.message, "Setting user: Steve");
    }

    #[test]
    fn includes_throwables_and_unescapes() {
        let event = r#"<log4j:Event logger="x" level="ERROR" thread="Worker &amp; Co"><log4j:Message><![CDATA[boom]]></log4j:Message><log4j:Throwable><![CDATA[java.lang.RuntimeException: x
	at a.b(C.java:1)]]></log4j:Throwable></log4j:Event>"#;
        let line = parse_xml_event(event);
        assert_eq!(line.level, LogLevel::Error);
        assert_eq!(line.thread.as_deref(), Some("Worker & Co"));
        assert!(line.message.starts_with("boom\njava.lang.RuntimeException"));
    }

    #[test]
    fn parses_plain_text_lines() {
        let mut parser = LogParser::default();
        let line = parser
            .push_line("[12:00:01] [Server thread/WARN]: Can't keep up!")
            .unwrap();
        assert_eq!(line.level, LogLevel::Warn);
        assert_eq!(line.thread.as_deref(), Some("Server thread"));
        assert_eq!(line.message, "Can't keep up!");

        let raw = parser
            .push_line("Exception in thread \"main\" java.lang.NoClassDefFoundError")
            .unwrap();
        assert_eq!(raw.level, LogLevel::Error);

        // 实测：NeoForge 的 log4j 打的警告里带「Error」这个词，但行首写明了是 WARN
        let warn = parser
            .push_line("WARN StatusConsoleListener Error parsing URI D:\\mc\\client-1.12.xml")
            .unwrap();
        assert_eq!(warn.level, LogLevel::Warn);
        assert_eq!(parser.push_line("   "), None);
    }

    #[test]
    fn parses_jvm_unified_logging_and_colon_prefixed_warnings() {
        let mut parser = LogParser::default();

        // JEP 158 `-verbose:class` 加载异常类时带 `[info]`，不能因类名含 Error/Exception 误判为 ERROR
        for class_line in [
            "[0.061s][info][class,load] java.lang.Error source: shared objects file",
            "[0.061s][info][class,load] java.lang.OutOfMemoryError source: shared objects file",
            "[0.062s][info   ][class,load] java.lang.RuntimeException source: shared objects file",
            "[Loaded java.lang.OutOfMemoryError from C:\\jre8\\lib\\rt.jar]",
        ] {
            let parsed = parser.push_line(class_line).unwrap();
            assert_eq!(parsed.level, LogLevel::Info, "{class_line}");
            assert!(is_jvm_class_load(class_line), "{class_line}");
        }

        // 归档日志行（含旧版曾误标为 `/ERROR` 的历史记录）也能识别为类加载跟踪
        assert!(is_jvm_class_load(
            "[00:00:05] [/ERROR]: [0.061s][info][class,load] java.lang.OutOfMemoryError source: shared objects file"
        ));
        assert!(!is_jvm_class_load(
            "[00:00:17] [main/ERROR]: java.lang.OutOfMemoryError: Java heap space"
        ));

        let gc_warn = parser
            .push_line("[0.250s][warning][gc,ergo] Heap configuration warning")
            .unwrap();
        assert_eq!(gc_warn.level, LogLevel::Warn);

        let cds_err = parser
            .push_line("[0.012s][error][cds] An error has occurred while processing shared archive")
            .unwrap();
        assert_eq!(cds_err.level, LogLevel::Error);

        // JDK 原生警告以 `WARNING:` 开头，即使正文提到 Exception/Error 也应保持 Warn
        let jdk_warn = parser
            .push_line(
                "WARNING: Reflective mutation of ErrorHandler in ExceptionHelper will be blocked",
            )
            .unwrap();
        assert_eq!(jdk_warn.level, LogLevel::Warn);
    }

    #[test]
    fn parses_forge_three_segment_and_log4j_dated_lines_without_error_misclassification() {
        let mut parser = LogParser::default();

        let forge_warn = parser
            .push_line(
                "[16:32:54] [main/WARN] [mixin/]: Error loading class: mekanism/client/render/entity/RenderFlame (java.lang.ClassNotFoundException)",
            )
            .unwrap();
        assert_eq!(forge_warn.level, LogLevel::Warn);
        assert_eq!(forge_warn.thread.as_deref(), Some("main"));
        assert!(
            forge_warn
                .message
                .starts_with("[mixin/]: Error loading class:")
        );

        let forge_info = parser
            .push_line(
                "[16:32:53] [main/INFO] [ModernFix/]: Loaded configuration file for ModernFix 5.26.2+mc1.20.1",
            )
            .unwrap();
        assert_eq!(forge_info.level, LogLevel::Info);
        assert_eq!(forge_info.thread.as_deref(), Some("main"));

        let stderr_info = parser
            .push_line(
                "[16:32:55] [Thread-0/INFO] [STDERR/]: [java.lang.ThreadGroup:uncaughtException:1077]: java.util.ConcurrentModificationException",
            )
            .unwrap();
        assert_eq!(stderr_info.level, LogLevel::Info);
        assert_eq!(stderr_info.thread.as_deref(), Some("Thread-0"));

        let dated_warn = parser
            .push_line(
                "2026-12-02 16:32:48,990 main WARN Advanced terminal features are not available",
            )
            .unwrap();
        assert_eq!(dated_warn.level, LogLevel::Warn);
        assert_eq!(dated_warn.thread.as_deref(), Some("main"));
        assert!(dated_warn.message.starts_with("Advanced terminal features"));

        let config_line = parser.push_line("SkipErrorChecks: true").unwrap();
        assert_eq!(config_line.level, LogLevel::Info);
    }

    #[test]
    fn parses_log4j_dated_line_without_thread_token() {
        let mut parser = LogParser::default();
        let line = parser
            .push_line(
                "2026-12-05 00:54:19,378 WARN Caught Exception while in Loader.getResource. This may be innocuous. java.lang.IllegalArgumentException: name",
            )
            .unwrap();
        assert_eq!(line.level, LogLevel::Warn);
        assert_eq!(line.thread, None);
        assert_eq!(
            line.message,
            "Caught Exception while in Loader.getResource. This may be innocuous. java.lang.IllegalArgumentException: name"
        );
    }

    #[test]
    fn decodes_utf8_and_gbk() {
        assert_eq!(decode_line("你好\r\n".as_bytes()), "你好");
        let (gbk, _, _) = encoding_rs::GBK.encode("存档");
        assert_eq!(decode_line(&gbk), "存档");
    }
}
