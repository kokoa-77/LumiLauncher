//! 用真实样本（`tests/corpus/`）喂 `SessionTracker`，检查结局判定（#18）。
//! 样本日志是截取过的，`[… 省略 N 行 …]` 那一行不是游戏输出，照样喂进去也无害。

#![allow(clippy::expect_used)]

use std::fs;
use std::path::PathBuf;

use lumi_launch::{GameState, LogParser, SessionTracker};

fn replay(sample: &str, code: Option<i32>) -> GameState {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "tests",
        "corpus",
        sample,
        "game.log",
    ]
    .iter()
    .collect();
    let text = fs::read_to_string(&path).expect("样本日志存在");
    let mut parser = LogParser::default();
    let mut tracker = SessionTracker::default();
    for raw in text.lines() {
        if let Some(line) = parser.push_line(raw) {
            tracker.observe(&line);
        }
    }
    tracker.on_exit(code)
}

/// 进过主菜单、有 `Stopping!`：自己点窗口 × 关掉。退出码是 0 还是 1 都不能记成崩溃
/// （这台机器上是 0，群友 0.8.3 上是 1）。
#[test]
fn closing_the_window_after_the_main_menu_is_never_a_crash() {
    for code in [Some(0), Some(1)] {
        assert_eq!(
            replay("s3-menu-close", code),
            GameState::Exited { code },
            "退出码 {code:?}"
        );
    }
}

/// 进过主菜单、没有崩溃标记，哪怕退出码不是 0 也是正常退出（用户点「结束游戏」时进程被杀，
/// 退出码是 1；最终记「已停止」由 `resolve_outcome` 看用户有没有点结束，不看退出码）。
#[test]
fn a_session_that_reached_the_main_menu_ignores_the_exit_code() {
    assert_eq!(
        replay("s3-end-game", Some(1)),
        GameState::Exited { code: Some(1) }
    );
}

/// 没进过主菜单：加载中游戏卡死、× 点不动，被强制结束，退出码是 0xCFFFFFFF，记崩溃（拍板 1，不变）。
#[test]
fn a_hung_game_killed_while_loading_stays_a_crash() {
    assert!(matches!(
        replay("s3-loading-close", Some(-805_306_369)),
        GameState::Crashed { .. }
    ));
}

/// `diag-4c0910`（GTNH，1.7.10）：启动期 `RFB-Main` 线程抛 `NoSuchMethodError`，游戏根本没起来，
/// 但退出码是 0。没进过主菜单、没有 `Stopping!`，不能记成正常退出。
#[test]
fn exit_code_0_without_ever_reaching_the_main_menu_is_a_crash() {
    assert!(matches!(
        replay("diag-4c0910", Some(0)),
        GameState::Crashed { code: Some(0), .. }
    ));
}

/// 两份真正正常玩完的包，规则改了以后照旧是正常退出。
#[test]
fn healthy_sessions_still_exit_normally() {
    for sample in ["diag-9d25cc", "diag-895f83"] {
        assert_eq!(
            replay(sample, Some(0)),
            GameState::Exited { code: Some(0) },
            "{sample}"
        );
    }
}

/// 加载进度条走到一半，用户点游戏窗口 ×：退出码 0，没进主菜单，也没有 `Stopping!`（真机实测，
/// 加载中关窗口不会打这一句），但日志里没有任何未捕获的异常。这是用户自己关的，不能记崩溃；
/// 区别于 `diag-4c0910`：同样的退出码和日志标记，启动期抛了 `Exception in thread`。
#[test]
fn closing_the_window_while_loading_without_an_exception_is_not_a_crash() {
    assert_eq!(
        replay("s3-loading-user-close", Some(0)),
        GameState::Exited { code: Some(0) }
    );
}
