use std::collections::VecDeque;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::diagnosis::FailureDiagnosis;

use super::{RATE_MIN_SPAN, RATE_WINDOW};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum JobState {
    Running,
    Paused,
    Succeeded,
    Failed,
    Cancelled,
    /// 启动器关掉时还没做完（只出现在以前的历史里）
    Interrupted,
}

impl JobState {
    pub fn is_finished(self) -> bool {
        !matches!(self, JobState::Running | JobState::Paused)
    }
}

/// 独立于 `CancellationToken` 的真暂停控制器：暂停时释放全部网络/磁盘/内存信号量。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Running,
    Paused,
}

#[derive(Clone)]
pub struct PauseControl {
    tx: watch::Sender<RunState>,
}

impl PauseControl {
    pub fn new() -> Self {
        let (tx, _) = watch::channel(RunState::Running);
        Self { tx }
    }

    pub fn pause(&self) {
        let _ = self.tx.send_replace(RunState::Paused);
    }

    pub fn resume(&self) {
        let _ = self.tx.send_replace(RunState::Running);
    }

    pub fn is_paused(&self) -> bool {
        *self.tx.borrow() == RunState::Paused
    }

    /// 当任务从 `Running` 切到 `Paused` 时立即唤醒（若当前已暂停则直接返回）。
    pub async fn paused_signal(&self) {
        let mut rx = self.tx.subscribe();
        while *rx.borrow_and_update() != RunState::Paused {
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// 阻塞直到恢复运行；若等待期间被取消则返回 `false`。
    pub async fn wait_resumed(&self, cancel: &CancellationToken) -> bool {
        let mut rx = self.tx.subscribe();
        while *rx.borrow_and_update() == RunState::Paused {
            tokio::select! {
                res = rx.changed() => {
                    if res.is_err() {
                        return false;
                    }
                }
                () = cancel.cancelled() => return false,
            }
        }
        !cancel.is_cancelled()
    }
}

impl Default for PauseControl {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct JobProgress {
    /// 已完成量（字节或个数，看 `unit`）。用 f64 是为了前端不丢精度又能直接显示。
    pub done: f64,
    /// 总量；未知时为空（显示为不确定进度条）。
    pub total: Option<f64>,
    pub unit: ProgressUnit,
    /// 当前步骤的说明，例如「正在下载资源文件」。
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ProgressUnit {
    Bytes,
    Items,
}

/// 任务从哪下载东西（下载历史按它筛选）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum JobSource {
    /// 游戏本体、加载器
    Game,
    Java,
    Modrinth,
    CurseForge,
    /// 本地文件：拖进来的、导入的整合包、世界备份、导出、复制实例
    Local,
    #[default]
    Other,
}

/// 做过的一步
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct JobStep {
    pub label: String,
    /// 开始这一步的时间（毫秒级 Unix 时间戳）
    pub at: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct JobSnapshot {
    pub id: String,
    pub key: String,
    pub title: String,
    pub state: JobState,
    pub progress: JobProgress,
    /// 给用户看的失败原因（中文人话）。
    pub error: Option<String>,
    /// 毫秒级 Unix 时间戳。
    pub started_at: f64,
    pub finished_at: Option<f64>,
    pub source: JobSource,
    /// 属于哪个实例（新建实例、导入整合包的做完才知道）
    pub instance_id: Option<String>,
    /// 显示用的图标（模组、整合包的图标地址）
    pub icon_url: Option<String>,
    /// 做过的每一步，最早的在前
    pub steps: Vec<JobStep>,
    /// 每秒完成多少（单位同 `progress.unit`）；刚开始、换步骤、结束后为空
    pub speed: Option<f64>,
    /// 预计还要多少秒；不知道总量或还没速度时为空
    pub eta: Option<f64>,
    /// 失败或取消后能不能「重试」
    pub retryable: bool,
    /// 有几个文件第一个候选地址下不下来、换了备用地址才下好
    pub fallbacks: u32,
    /// 失败的文件数量（供「仅重试失败 (N)」使用）
    #[serde(default)]
    pub failed_count: u32,
    /// 本地水合或同盘硬链接复用的字节数
    #[serde(default)]
    pub reused_bytes: f64,
    /// 本地水合或同盘硬链接复用的文件数
    #[serde(default)]
    pub reused_files: u32,
    /// 结构化六层根因诊断（供驾驶舱一键自愈卡片显示）
    #[serde(default)]
    pub diagnosis: Option<FailureDiagnosis>,
}

/// 开任务时说明它是什么
#[derive(Debug, Clone, Default)]
pub struct JobMeta {
    pub source: JobSource,
    pub instance_id: Option<String>,
    pub icon_url: Option<String>,
    /// 「重试」配方（应用壳定格式）
    pub retry: Option<serde_json::Value>,
    /// 不记进下载历史（启动游戏前的准备）
    pub transient: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobError {
    #[error("同一个任务正在进行中（{key}）")]
    AlreadyRunning { key: String, id: String },
}

/// 按最近一段时间的进度算速度
#[derive(Default)]
pub(super) struct Rate {
    samples: VecDeque<(Instant, f64)>,
}

impl Rate {
    pub(super) fn reset(&mut self) {
        self.samples.clear();
    }

    /// 记一次计数（下载时是真从网络收到的字节，见 [`super::JobHandle::set_download_progress`]；
    /// 别的任务就是完成量），`remaining` 是还剩多少。返回（速度，预计剩余秒数）；还算不出或者没在动时都为空
    pub(super) fn sample(
        &mut self,
        now: Instant,
        counter: f64,
        remaining: Option<f64>,
    ) -> (Option<f64>, Option<f64>) {
        // 计数往回走了（重试时退回已计的字节）：重新算
        if self.samples.back().is_some_and(|&(_, last)| counter < last) {
            self.samples.clear();
        }
        let done = counter;
        self.samples.push_back((now, done));
        // 只留窗口里的（至少留两次，进度报得很稀时也算得出来）
        while self.samples.len() > 2
            && self
                .samples
                .front()
                .is_some_and(|&(at, _)| now.duration_since(at) > RATE_WINDOW)
        {
            self.samples.pop_front();
        }
        let Some(&(first_at, first_done)) = self.samples.front() else {
            return (None, None);
        };
        let span = now.duration_since(first_at);
        if span < RATE_MIN_SPAN {
            return (None, None);
        }
        let speed = (done - first_done) / span.as_secs_f64();
        if speed <= 0.0 {
            return (None, None);
        }
        (Some(speed), remaining.map(|left| left.max(0.0) / speed))
    }
}
