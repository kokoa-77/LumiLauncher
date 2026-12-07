//! 局域网开放日志识别。
//!
//! 根据阶段 0 真机日志实测，兼容三代英文服务端日志格式与 Forge 类名前缀，
//! 并严格屏蔽 `[CHAT]` 聊天消息与模组误报行。

const LAN_OPEN_PREFIXES: &[&str] = &[
    "Published LAN server on port ",
    "Started serving on ",
    "Started on ",
];

/// 从解析后的日志正文（`LogLine.message`）中识别游戏开放局域网的端口号。
pub fn detect_lan_port(message: &str) -> Option<u16> {
    let body = message.trim();
    if body.is_empty() || body.contains("[CHAT]") {
        return None;
    }

    let payload = strip_logger_prefix(body);
    for prefix in LAN_OPEN_PREFIXES {
        if let Some(tail) = payload.strip_prefix(prefix) {
            return parse_strict_port(tail);
        }
    }
    None
}

/// 剥离最多一段合法的日志器类名前缀 `[<logger>]: `（例如 Forge 的 `[net.minecraft....]: `）；
/// 不剥离无冒号的模组标签（如 `[voicechat] `）。
fn strip_logger_prefix(body: &str) -> &str {
    let Some(after_open) = body.strip_prefix('[') else {
        return body;
    };
    let Some((logger, rest)) = after_open.split_once("]: ") else {
        return body;
    };
    let valid_logger = !logger.is_empty()
        && logger
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._$-/".contains(&b));
    if valid_logger {
        rest.trim_start()
    } else {
        body
    }
}

fn parse_strict_port(tail: &str) -> Option<u16> {
    if tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    tail.parse::<u16>().ok().filter(|&port| port != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn corpus_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("corpus")
            .join("lan-logs")
    }

    /// 复现 `lumi_launch::log::LogParser` 剥离 `[HH:MM:SS] [Thread/LEVEL]: ` 的行为，
    /// 保留 Forge 三段式中的 `[logger.Class]: ` 正文前缀。
    fn simulate_log_parser_message(line: &str) -> &str {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix('[') else {
            return trimmed;
        };
        let Some((_, after_time)) = rest.split_once("] [") else {
            return trimmed;
        };
        let Some((_, after_tag)) = after_time.split_once(']') else {
            return trimmed;
        };
        if let Some(msg) = after_tag.strip_prefix(": ") {
            return msg;
        }
        if let Some(tail) = after_tag.strip_prefix(' ')
            && tail.starts_with('[')
        {
            return tail;
        }
        trimmed
    }

    fn collect_ports(file_name: &str) -> Vec<u16> {
        let text = std::fs::read_to_string(corpus_dir().join(file_name)).unwrap();
        text.lines()
            .filter_map(|line| detect_lan_port(simulate_log_parser_message(line)))
            .collect()
    }

    #[test]
    fn detects_ports_across_all_seven_stage0_real_logs() {
        assert_eq!(collect_ports("1.8.9-forge.log"), vec![60346, 60357]);
        assert_eq!(collect_ports("1.12.2-forge.log"), vec![56017, 56027]);
        assert_eq!(collect_ports("1.16.5-fabric.log"), vec![64171, 64194]);
        assert_eq!(collect_ports("1.20.1-fabric.log"), vec![55432, 55603]);
        assert_eq!(
            collect_ports("1.20.1-fabric-modpack.log"),
            vec![52325, 55181, 50833]
        );
        assert_eq!(collect_ports("1.21.11-neoforge.log"), vec![54354, 49638]);
        assert_eq!(collect_ports("26.3-vanilla.log"), vec![63992, 55169]);
    }

    #[test]
    fn ignores_chat_mod_tags_and_trailing_garbage() {
        assert_eq!(detect_lan_port("[CHAT] Started on 25565"), None);
        assert_eq!(
            detect_lan_port("[System] [CHAT] Started serving on 25565"),
            None
        );
        assert_eq!(
            detect_lan_port("[net.minecraft.client.gui.GuiNewChat]: [CHAT] Started on 25565"),
            None
        );
        assert_eq!(
            detect_lan_port("[CHAT] Voice chat 服务器在端口 [52325]"),
            None
        );
        assert_eq!(detect_lan_port("[voicechat] Started on 25565"), None);
        assert_eq!(detect_lan_port("SomeMod: Started on 25565"), None);
        assert_eq!(detect_lan_port("SomeMod Started on 25565"), None);
        assert_eq!(detect_lan_port("Started on 25565 extra"), None);
        assert_eq!(detect_lan_port("Started serving on 0"), None);
        assert_eq!(detect_lan_port("Started serving on 70000"), None);
        assert_eq!(detect_lan_port("Published LAN server on port 63992."), None);
        assert_eq!(detect_lan_port("Published LAN server on port "), None);
        assert_eq!(
            detect_lan_port("[net.minecraft.server.integrated.IntegratedServer]: Started on 56017"),
            Some(56017)
        );
        assert_eq!(
            detect_lan_port("  Published LAN server on port 63992  "),
            Some(63992)
        );
    }
}
