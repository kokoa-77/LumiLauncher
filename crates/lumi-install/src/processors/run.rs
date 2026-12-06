//! 跑外部 Java 处理器：等结果、能取消、有时限。

use std::io;
use std::process::Output;
use std::time::Duration;

use tokio::process::Command;
use tokio_util::sync::CancellationToken;

/// 单个处理器最长跑多久。现在最慢的一个在开发机上 7 秒，老电脑留足余量。
pub(super) const PROCESSOR_TIMEOUT: Duration = Duration::from_secs(20 * 60);

pub(super) enum RunEnd {
    Cancelled,
    TimedOut,
    Spawn(io::Error),
}

/// 起进程并等它结束。取消或超时都会丢掉这个 future，子进程跟着被结束（`kill_on_drop`）。
pub(super) async fn output_within(
    command: &mut Command,
    cancel: &CancellationToken,
    limit: Duration,
) -> Result<Output, RunEnd> {
    tokio::select! {
        output = command.output() => output.map_err(RunEnd::Spawn),
        () = cancel.cancelled() => Err(RunEnd::Cancelled),
        () = tokio::time::sleep(limit) => Err(RunEnd::TimedOut),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// 睡几秒、再写一个标记文件的命令；进程被杀了就不会有标记文件
    fn sleepy(marker: &std::path::Path) -> Command {
        #[cfg(windows)]
        let mut command = {
            let mut c = Command::new("cmd");
            c.arg("/C").arg(format!(
                "ping -n 4 127.0.0.1 >nul & echo done> \"{}\"",
                marker.display()
            ));
            c
        };
        #[cfg(not(windows))]
        let mut command = {
            let mut c = Command::new("sh");
            c.arg("-c")
                .arg(format!("sleep 3; touch '{}'", marker.display()));
            c
        };
        command.kill_on_drop(true);
        command
    }

    #[tokio::test]
    async fn a_stuck_process_is_stopped_at_the_time_limit() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("finished");
        let mut command = sleepy(&marker);
        let started = Instant::now();

        let result = output_within(
            &mut command,
            &CancellationToken::new(),
            Duration::from_millis(200),
        )
        .await;

        assert!(matches!(result, Err(RunEnd::TimedOut)), "超时要报超时");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "要在时限附近返回，不是等进程自己结束"
        );
        drop(command);
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(!marker.exists(), "超时后进程已被结束，不会再往下做");
    }
}
