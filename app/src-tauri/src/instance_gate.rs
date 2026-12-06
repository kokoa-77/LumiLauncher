//! 「这个实例现在能不能整个动」的判断，不依赖 Tauri，方便直接写测试。
//!
//! 复制、删除、导出、切换版本这类要动整个实例的操作，先问这里：游戏开着、
//! 或者正在往里装东西（任务、目录锁）时不动，并说清楚为什么。

use std::path::Path;

use launcher_core::jobs::{JobRegistry, JobState};

use crate::error::AppError;
use crate::turns::InstanceTurns;

/// 判断实例现在是不是空闲。`running` 是游戏有没有在跑，`dir` 是实例实际的游戏目录（读不到时为 `None`）。
pub(crate) fn check_idle(
    jobs: &JobRegistry,
    turns: &InstanceTurns,
    running: bool,
    dir: Option<&Path>,
    id: &str,
    name: &str,
    action: &str,
) -> Result<(), AppError> {
    if running {
        return Err(AppError::new(
            "instance.busy",
            format!("「{name}」正在运行，先退出游戏再{action}"),
        ));
    }
    let busy_keys = [
        format!("launch:{id}"),
        format!("instance-copy:{id}"),
        format!("instance-export:{id}"),
        format!("instance-upgrade:{id}"),
        format!("modpack-update:{id}"),
    ];
    let busy_prefixes = [
        format!("content:{id}:"),
        format!("map-install:{id}:"),
        format!("drop:{id}:"),
    ];
    let busy = jobs.list().into_iter().find(|job| {
        job.state == JobState::Running
            && (busy_keys.contains(&job.key)
                || busy_prefixes.iter().any(|p| job.key.starts_with(p)))
    });
    if busy.is_none() && dir.is_some_and(|dir| turns.is_busy(dir)) {
        return Err(AppError::new(
            "instance.busy",
            format!("「{name}」正在装东西，等它做完再{action}"),
        ));
    }
    if let Some(job) = busy {
        tracing::info!(instance = %id, job = %job.key, action, "实例正忙，先不动");
        return Err(AppError::new(
            "instance.busy",
            format!("「{name}」正在{}，等它做完再{action}", job_label(&job.key)),
        ));
    }
    Ok(())
}

fn job_label(key: &str) -> &'static str {
    if key.starts_with("launch:") {
        "准备启动"
    } else if key.starts_with("instance-copy:") {
        "复制"
    } else if key.starts_with("instance-export:") {
        "导出"
    } else if key.starts_with("instance-upgrade:") {
        "切换版本"
    } else if key.starts_with("modpack-update:") {
        "更新整合包"
    } else {
        "安装内容"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher_core::jobs::ProgressUnit;

    fn busy_message(result: Result<(), AppError>) -> String {
        let error = result.expect_err("应当被拦下");
        assert_eq!(error.code, "instance.busy");
        error.message
    }

    #[test]
    fn idle_instance_passes() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let dir = tempfile::tempdir().unwrap();
        check_idle(&jobs, &turns, false, Some(dir.path()), "a", "甲", "删除").unwrap();
    }

    #[test]
    fn content_install_blocks() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let _job = jobs
            .start("content:a:sodium", "装 Sodium", ProgressUnit::Bytes)
            .unwrap();
        let message = busy_message(check_idle(&jobs, &turns, false, None, "a", "甲", "删除"));
        assert_eq!(message, "「甲」正在安装内容，等它做完再删除");
    }

    #[test]
    fn copy_blocks() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let _job = jobs
            .start("instance-copy:a", "复制实例", ProgressUnit::Bytes)
            .unwrap();
        let message = busy_message(check_idle(&jobs, &turns, false, None, "a", "甲", "删除"));
        assert_eq!(message, "「甲」正在复制，等它做完再删除");
    }

    #[test]
    fn running_game_blocks() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let message = busy_message(check_idle(&jobs, &turns, true, None, "a", "甲", "复制"));
        assert_eq!(message, "「甲」正在运行，先退出游戏再复制");
    }

    #[test]
    fn held_directory_turn_blocks() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let dir = tempfile::tempdir().unwrap();
        let _turn = turns.try_take(dir.path()).unwrap();
        let message = busy_message(check_idle(
            &jobs,
            &turns,
            false,
            Some(dir.path()),
            "a",
            "甲",
            "导出",
        ));
        assert_eq!(message, "「甲」正在装东西，等它做完再导出");
    }
}
