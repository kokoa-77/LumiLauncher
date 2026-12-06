//! 「这个实例现在能不能整个动」的判断，不依赖 Tauri，方便直接写测试。
//!
//! 复制、删除、导出、切换版本这类要动整个实例的操作，先问这里：游戏开着、
//! 或者正在往里装东西（任务、目录锁）时不动，并说清楚为什么。

use std::path::{Path, PathBuf};

use launcher_core::jobs::JobRegistry;

use crate::error::AppError;
use crate::turns::{InstanceTurns, Turn};

/// 要动整个实例的那一方：谁、叫什么、实例实际目录在哪、游戏在不在跑。
pub(crate) struct OpTarget<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub dir: Option<&'a Path>,
    pub running: bool,
    /// 复制的目标目录：目录还没建出来也要一起锁住
    pub extra_dir: Option<&'a Path>,
}

/// 拿到就是「这个实例归我了」；丢掉就放手（先放锁，再通知）。
pub(crate) struct InstanceOp {
    turns: Vec<Turn>,
    on_done: Option<Box<dyn FnOnce() + Send>>,
}

impl InstanceOp {
    /// 放手时调一次 `f`（比如通知界面实例列表变了）
    pub(crate) fn notify_on_done(mut self, f: impl FnOnce() + Send + 'static) -> Self {
        self.on_done = Some(Box::new(f));
        self
    }
}

impl Drop for InstanceOp {
    fn drop(&mut self) {
        self.turns.clear();
        if let Some(done) = self.on_done.take() {
            done();
        }
    }
}

impl std::fmt::Debug for InstanceOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstanceOp")
            .field("turns", &self.turns.len())
            .finish_non_exhaustive()
    }
}

pub(crate) struct InstanceGate<'a> {
    pub jobs: &'a JobRegistry,
    pub turns: &'a InstanceTurns,
    /// 按实例 ID 查它的实际游戏目录，用来认出「指向同一个目录」的别的实例上的任务
    pub dir_of: &'a dyn Fn(&str) -> Option<PathBuf>,
}

impl InstanceGate<'_> {
    /// 要动整个实例前先来这里。顺序：
    /// 1. 拿目录锁（复制是源、目标各一把，都是现拿现用，拿不到就放掉已拿的）；
    /// 2. 看游戏在不在跑；
    /// 3. 看这个实例（或指向同一目录的实例）上有没有没做完的任务，不管是哪种任务。
    ///
    /// 锁拿到后一直握在返回的凭证里，查完到动手之间别人插不进来。
    pub(crate) fn begin(
        &self,
        target: &OpTarget<'_>,
        action: &str,
    ) -> Result<InstanceOp, AppError> {
        let name = target.name;
        let mut turns = Vec::new();
        for dir in [target.dir, target.extra_dir].into_iter().flatten() {
            match self.turns.try_take(dir) {
                Some(turn) => turns.push(turn),
                None => {
                    let what = self
                        .active_job(target)
                        .map_or("装东西", |key| job_label(&key));
                    return Err(busy(name, what, action));
                }
            }
        }
        if target.running {
            return Err(AppError::new(
                "instance.busy",
                format!("「{name}」正在运行，先退出游戏再{action}"),
            ));
        }
        if let Some(key) = self.active_job(target) {
            tracing::info!(instance = %target.id, job = %key, action, "实例正忙，先不动");
            return Err(busy(name, job_label(&key), action));
        }
        Ok(InstanceOp {
            turns,
            on_done: None,
        })
    }

    /// 这个实例上没做完的任务的键（任务的实例 ID 一样，或实例所在目录一样）
    fn active_job(&self, target: &OpTarget<'_>) -> Option<String> {
        let own_dir = target.dir.map(crate::turns::directory_key);
        self.jobs
            .list()
            .into_iter()
            .filter(|job| !job.state.is_finished())
            .find(|job| {
                job.key == format!("instance-copy:{}", target.id)
                    || job.instance_id.as_deref().is_some_and(|other| {
                        other == target.id
                            || own_dir.as_ref().is_some_and(|own| {
                                (self.dir_of)(other)
                                    .is_some_and(|dir| crate::turns::directory_key(&dir) == *own)
                            })
                    })
            })
            .map(|job| job.key)
    }
}

fn busy(name: &str, what: &str, action: &str) -> AppError {
    AppError::new(
        "instance.busy",
        format!("「{name}」正在{what}，等它做完再{action}"),
    )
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
    } else if key.starts_with("datapack-install:") {
        "安装数据包"
    } else if key.starts_with("backup:") {
        "备份或恢复世界"
    } else if key.starts_with("repair:") {
        "修复游戏文件"
    } else {
        "安装内容"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher_core::jobs::ProgressUnit;

    fn busy_message(result: Result<InstanceOp, AppError>) -> String {
        let error = result.expect_err("应当被拦下");
        assert_eq!(error.code, "instance.busy");
        error.message
    }

    #[test]
    fn idle_instance_passes() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let dir = tempfile::tempdir().unwrap();
        gate(&jobs, &turns)
            .begin(&target("a", Some(dir.path())), "删除")
            .unwrap();
    }

    #[test]
    fn content_install_blocks() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let _job = jobs
            .start_with(
                "content:a:sodium",
                "装 Sodium",
                ProgressUnit::Bytes,
                meta_of("a"),
            )
            .unwrap();
        let message = busy_message(gate(&jobs, &turns).begin(&target("a", None), "删除"));
        assert_eq!(message, "「甲」正在安装内容，等它做完再删除");
    }

    #[test]
    fn copy_blocks() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let _job = jobs
            .start("instance-copy:a", "复制实例", ProgressUnit::Bytes)
            .unwrap();
        let message = busy_message(gate(&jobs, &turns).begin(&target("a", None), "删除"));
        assert_eq!(message, "「甲」正在复制，等它做完再删除");
    }

    #[test]
    fn running_game_blocks() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let message = busy_message(gate(&jobs, &turns).begin(
            &OpTarget {
                running: true,
                ..target("a", None)
            },
            "复制",
        ));
        assert_eq!(message, "「甲」正在运行，先退出游戏再复制");
    }

    #[test]
    fn held_directory_turn_blocks() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let dir = tempfile::tempdir().unwrap();
        let _turn = turns.try_take(dir.path()).unwrap();
        let message =
            busy_message(gate(&jobs, &turns).begin(&target("a", Some(dir.path())), "导出"));
        assert_eq!(message, "「甲」正在装东西，等它做完再导出");
    }

    fn gate<'a>(jobs: &'a JobRegistry, turns: &'a InstanceTurns) -> InstanceGate<'a> {
        InstanceGate {
            jobs,
            turns,
            dir_of: &|_| None,
        }
    }

    fn target<'a>(id: &'a str, dir: Option<&'a Path>) -> OpTarget<'a> {
        OpTarget {
            id,
            name: "甲",
            dir,
            running: false,
            extra_dir: None,
        }
    }

    #[test]
    fn datapack_install_blocks_delete() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let _job = jobs
            .start_with(
                "datapack-install:a:world:p1",
                "安装数据包",
                ProgressUnit::Bytes,
                meta_of("a"),
            )
            .unwrap();
        let result = gate(&jobs, &turns).begin(&target("a", None), "删除");
        assert!(result.is_err(), "装数据包时不能删除实例");
    }

    #[test]
    fn queued_backup_blocks_delete() {
        // 排队中的备份还没拿到目录锁，只有任务记录
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let dir = tempfile::tempdir().unwrap();
        let _job = jobs
            .start_with(
                "backup:a:world",
                "备份世界",
                ProgressUnit::Bytes,
                meta_of("a"),
            )
            .unwrap();
        let result = gate(&jobs, &turns).begin(&target("a", Some(dir.path())), "删除");
        assert!(result.is_err(), "排队中的备份也算在忙");
    }

    #[test]
    fn check_then_act_cannot_be_interleaved() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};

        let jobs = Arc::new(JobRegistry::new());
        let turns = Arc::new(InstanceTurns::default());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_owned();
        let overlaps = Arc::new(AtomicUsize::new(0));
        for _ in 0..200 {
            let inside = Arc::new(AtomicUsize::new(0));
            let barrier = Arc::new(Barrier::new(2));
            let delete = {
                let (jobs, turns, path) = (jobs.clone(), turns.clone(), path.clone());
                let (inside, barrier, overlaps) =
                    (inside.clone(), barrier.clone(), overlaps.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    if let Ok(_op) = gate(&jobs, &turns).begin(&target("a", Some(&path)), "删除")
                    {
                        if inside.fetch_add(1, Ordering::SeqCst) > 0 {
                            overlaps.fetch_add(1, Ordering::SeqCst);
                        }
                        std::thread::sleep(std::time::Duration::from_micros(200));
                        inside.fetch_sub(1, Ordering::SeqCst);
                    }
                })
            };
            let install = {
                let (turns, path) = (turns.clone(), path.clone());
                let (inside, barrier, overlaps) =
                    (inside.clone(), barrier.clone(), overlaps.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    if let Some(_turn) = turns.try_take(&path) {
                        if inside.fetch_add(1, Ordering::SeqCst) > 0 {
                            overlaps.fetch_add(1, Ordering::SeqCst);
                        }
                        std::thread::sleep(std::time::Duration::from_micros(200));
                        inside.fetch_sub(1, Ordering::SeqCst);
                    }
                })
            };
            delete.join().unwrap();
            install.join().unwrap();
        }
        assert_eq!(
            overlaps.load(Ordering::SeqCst),
            0,
            "删除和安装不能同时在动同一个目录"
        );
    }

    fn meta_of(id: &str) -> launcher_core::jobs::JobMeta {
        launcher_core::jobs::JobMeta {
            instance_id: Some(id.to_owned()),
            ..launcher_core::jobs::JobMeta::default()
        }
    }

    #[test]
    fn delete_is_refused_while_an_install_holds_the_directory() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("mods").join("sodium.jar");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"jar").unwrap();
        let install = turns.try_take(dir.path()).unwrap();
        let refused = gate(&jobs, &turns).begin(&target("a", Some(dir.path())), "删除");
        assert!(refused.is_err());
        assert!(file.exists(), "被拦下时一个文件都不少");
        drop(install);
        assert!(
            gate(&jobs, &turns)
                .begin(&target("a", Some(dir.path())), "删除")
                .is_ok()
        );
    }

    #[tokio::test]
    async fn install_queues_behind_a_copy() {
        let jobs = JobRegistry::new();
        let turns = std::sync::Arc::new(InstanceTurns::default());
        let source = tempfile::tempdir().unwrap();
        let copy = gate(&jobs, &turns)
            .begin(&target("a", Some(source.path())), "复制")
            .unwrap();
        let job = jobs
            .start("content:a:x", "装模组", ProgressUnit::Bytes)
            .unwrap();
        let path = source.path().to_owned();
        let shared = turns.clone();
        let waiting = tokio::spawn(async move { shared.wait(&path, &job).await.is_some() });
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!waiting.is_finished(), "复制没做完，安装只能排队");
        drop(copy);
        assert!(waiting.await.unwrap(), "复制放手后轮到安装");
    }

    #[test]
    fn same_name_copies_cannot_start_twice() {
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let root = tempfile::tempdir().unwrap();
        let (src_a, src_b) = (root.path().join("a"), root.path().join("b"));
        let new_dir = root.path().join("instances").join("copy-new");
        std::fs::create_dir_all(&src_a).unwrap();
        std::fs::create_dir_all(&src_b).unwrap();
        let begin_copy = |id: &'static str, src: &Path| {
            gate(&jobs, &turns).begin(
                &OpTarget {
                    extra_dir: Some(&new_dir),
                    ..target(id, Some(src))
                },
                "复制",
            )
        };
        let first = begin_copy("a", &src_a).unwrap();
        assert!(
            begin_copy("b", &src_b).is_err(),
            "目标 ID 被占，第二个直接被拦"
        );
        assert!(!new_dir.exists(), "被拦下时不留任何东西");
        drop(first);
        assert!(begin_copy("b", &src_b).is_ok());
    }

    #[test]
    fn launch_preparation_blocks_repair_and_delete() {
        // 启动准备期间握着「共享文件」和「实例目录」两把锁：修复拿不到、删除被拦
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let files = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let prep = (
            turns.try_take(files.path()).unwrap(),
            turns.try_take(dir.path()).unwrap(),
        );
        assert!(
            turns.try_take(files.path()).is_none(),
            "修复要的共享锁被占着"
        );
        assert!(
            gate(&jobs, &turns)
                .begin(&target("a", Some(dir.path())), "删除")
                .is_err()
        );
        drop(prep);
        assert!(turns.try_take(files.path()).is_some());
    }

    #[test]
    fn notifies_once_when_the_op_is_released() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let dir = tempfile::tempdir().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let op = gate(&jobs, &turns)
            .begin(&target("a", Some(dir.path())), "删除")
            .unwrap()
            .notify_on_done(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            });
        assert_eq!(calls.load(Ordering::SeqCst), 0, "凭证在手时不通知");
        drop(op);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            turns.try_take(dir.path()).is_some(),
            "通知时锁已经放掉，前端马上刷新也读得到"
        );
    }

    #[test]
    fn refused_begin_does_not_notify() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let jobs = JobRegistry::new();
        let turns = InstanceTurns::default();
        let dir = tempfile::tempdir().unwrap();
        let _held = turns.try_take(dir.path()).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let refused = gate(&jobs, &turns)
            .begin(&target("a", Some(dir.path())), "删除")
            .map(|op| {
                op.notify_on_done(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                })
            });
        assert!(refused.is_err());
        drop(refused);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
