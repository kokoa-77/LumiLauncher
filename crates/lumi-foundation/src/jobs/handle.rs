use tokio_util::sync::CancellationToken;

use crate::diagnosis::FailureDiagnosis;

use super::{Change, JobRegistry, JobState, PauseControl, push_step};

/// 正在运行的任务。必须调用 `succeed` / `fail` / `cancelled` 之一结束它；
/// 直接丢弃时会自动收尾。
pub struct JobHandle {
    pub(super) id: String,
    pub(super) registry: JobRegistry,
    pub(super) token: CancellationToken,
    pub(super) pause: PauseControl,
    pub(super) finished: bool,
}

impl std::fmt::Debug for JobHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobHandle")
            .field("id", &self.id)
            .field("finished", &self.finished)
            .finish_non_exhaustive()
    }
}

impl JobHandle {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// 取消令牌，传给下载等子操作。
    pub fn cancel_token(&self) -> CancellationToken {
        self.token.clone()
    }

    pub fn pause_control(&self) -> PauseControl {
        self.pause.clone()
    }

    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    /// 设置进度（会被节流）。
    pub fn set_progress(&self, done: f64, total: Option<f64>) {
        self.registry.update_progress(
            &self.id,
            |p| {
                p.done = done;
                p.total = total;
            },
            None,
            false,
        );
    }

    /// 更新进度和随进度变化的说明（例如「补全文件 12/3998」），和进度一起节流。
    /// 不要用 [`Self::set_message`] 报这类说明：它不节流，几千个文件会刷出几千个事件。
    pub fn set_progress_detail(&self, done: f64, total: Option<f64>, detail: impl Into<String>) {
        let detail = detail.into();
        self.registry.update_progress(
            &self.id,
            |p| {
                p.done = done;
                p.total = total;
                p.message = Some(detail);
            },
            None,
            false,
        );
    }

    /// 下载进度：和 [`Self::set_progress_detail`] 一样，另外给出这次真从网络收到的字节，
    /// 速度只按它算（已经有、直接跳过的文件不会把速度撑到几百 MB/s）
    /// `fallbacks` 是这一步里换了地址才下好的文件数。
    pub fn set_download_progress(
        &self,
        done: f64,
        total: Option<f64>,
        received: f64,
        fallbacks: u32,
        detail: impl Into<String>,
    ) {
        let detail = detail.into();
        self.registry.update_progress(
            &self.id,
            |p| {
                p.done = done;
                p.total = total;
                p.message = Some(detail);
            },
            Some(received),
            false,
        );
        self.registry.modify(&self.id, |record| {
            if fallbacks <= record.fallback_step {
                return Change::None;
            }
            record.fallback_step = fallbacks;
            record.snapshot.fallbacks = record.fallback_base.saturating_add(fallbacks);
            Change::Shown
        });
    }

    /// 切换到新的步骤说明（立即推送，不节流）。只在步骤真的变了时用。也会记成一步。
    pub fn set_message(&self, message: impl Into<String>) {
        let message = message.into();
        self.registry.modify(&self.id, |record| {
            let new_step = push_step(record, &message);
            record.snapshot.progress.message = Some(message);
            if new_step {
                Change::Saved
            } else {
                Change::Shown
            }
        });
    }

    /// 进入某一步（「下载整合包文件」）；和现在这步一样时什么也不做，可以每次报进度前都调。
    pub fn set_step(&self, label: &str) {
        self.registry.modify(&self.id, |record| {
            if push_step(record, label) {
                Change::Saved
            } else {
                Change::None
            }
        });
    }

    /// 知道了属于哪个实例（新建实例、导入整合包时）
    pub fn set_instance(&self, instance_id: impl Into<String>) {
        let instance_id = instance_id.into();
        self.registry.modify(&self.id, |record| {
            record.snapshot.instance_id = Some(instance_id);
            Change::Saved
        });
    }

    /// 换一份重试配方（比如知道了更多能接着做的信息）
    pub fn set_retry(&self, retry: serde_json::Value) {
        self.registry.modify(&self.id, |record| {
            record.retry = Some(retry);
            record.snapshot.retryable = true;
            Change::Saved
        });
    }

    /// 记录本任务中本地零字节水合节省的字节数与文件数。
    pub fn set_reused(&self, bytes: u64, files: u64) {
        self.registry.modify(&self.id, |record| {
            let f = u32::try_from(files).unwrap_or(u32::MAX);
            if record.snapshot.reused_bytes == bytes as f64 && record.snapshot.reused_files == f {
                return Change::None;
            }
            record.snapshot.reused_bytes = bytes as f64;
            record.snapshot.reused_files = f;
            Change::Shown
        });
    }

    pub fn succeed(mut self) {
        self.finished = true;
        self.registry.finish(&self.id, JobState::Succeeded, None);
    }

    /// 以失败结束。`error` 是给用户看的中文说明。
    pub fn fail(mut self, error: impl Into<String>) {
        self.finished = true;
        self.registry
            .finish(&self.id, JobState::Failed, Some(error.into()));
    }

    /// 以结构化诊断与失败计数结束。
    pub fn fail_with_diagnosis(
        mut self,
        error: impl Into<String>,
        failed_count: u32,
        diagnosis: Option<FailureDiagnosis>,
    ) {
        self.finished = true;
        self.registry.finish_with_details(
            &self.id,
            JobState::Failed,
            Some(error.into()),
            failed_count,
            diagnosis,
        );
    }

    pub fn cancelled(mut self) {
        self.finished = true;
        self.registry.finish(&self.id, JobState::Cancelled, None);
    }
}

impl Drop for JobHandle {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        if self.token.is_cancelled() {
            self.registry.finish(&self.id, JobState::Cancelled, None);
        } else {
            self.registry.finish(
                &self.id,
                JobState::Failed,
                Some("任务意外中断，请重试；如果反复出现，请导出诊断包反馈".to_owned()),
            );
        }
    }
}
