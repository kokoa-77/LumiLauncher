//! 任务注册表：所有耗时操作（安装、下载、导入整合包、更新模组）都是一个任务。
//!
//! - 同一个 `key`（例如 `install:<实例 ID>`）同时只能有一个任务在跑；
//! - 每个任务可取消（`CancellationToken`）；
//! - 进度推送自动节流（默认每 100 毫秒最多一次），状态变化和完成时立即推送；
//! - `JobHandle` 被丢弃时如果还没结束，会自动标记为「已取消」或「意外中断」，不会留下卡住的任务。
//!
//! 下载中心：
//! - 每个任务记下属于哪个实例、从哪下载（[`JobSource`]）、做过的每一步（[`JobStep`]），
//!   按最近 5 秒的进度统一算速度和预计剩余时间；
//! - 用 [`JobRegistry::with_history`] 打开时，任务写进历史文件（开始、换步骤、结束时写，后台线程写，
//!   不卡调用的人），关掉启动器再打开还在；那时还没做完的记成「已中断」（[`JobState::Interrupted`]）；
//! - 开任务时可以带一份「重试配方」（应用壳自己定格式），失败或取消后凭它再来一次。
//!   配方只存在历史文件里，不发给界面（里面可能有文件路径）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak, mpsc};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::diagnosis::FailureDiagnosis;
use crate::fs::{read_json, write_json_atomic};
use crate::now_millis;

mod handle;
mod model;
pub use handle::JobHandle;
use model::Rate;
pub use model::{
    JobError, JobMeta, JobProgress, JobSnapshot, JobSource, JobState, JobStep, PauseControl,
    ProgressUnit, RunState,
};

/// 下载历史最多留多少条（这次打开后结束的 + 以前的）
pub const MAX_HISTORY: usize = 200;
/// 每个任务最多记多少步（只留最后这些）
const MAX_STEPS: usize = 60;
const DEFAULT_THROTTLE: Duration = Duration::from_millis(100);
const EVENT_CHANNEL_CAPACITY: usize = 256;
/// 算速度用最近多久的进度
const RATE_WINDOW: Duration = Duration::from_secs(5);
/// 至少攒够这么久的进度才报速度（刚开始那一下不准）
const RATE_MIN_SPAN: Duration = Duration::from_millis(300);
const HISTORY_FORMAT: u32 = 1;

struct Record {
    snapshot: JobSnapshot,
    token: CancellationToken,
    pause: PauseControl,
    last_emit: Option<Instant>,
    retry: Option<serde_json::Value>,
    transient: bool,
    /// 完成量涨得多快（算剩余时间：已有文件跳过得快，也算进度）
    rate: Rate,
    /// 网络收到的字节涨得多快（算显示的速度用）
    net: Rate,
    /// 以前几步加起来的换源次数（每一步的下载各自从 0 数）
    fallback_base: u32,
    /// 这一步的换源次数
    fallback_step: u32,
}

/// 历史文件里的一条
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    job: JobSnapshot,
    #[serde(default)]
    retry: Option<serde_json::Value>,
}

#[derive(Serialize)]
struct HistoryFile {
    format: u32,
    jobs: Vec<Stored>,
}

/// 读的时候每条单独解析：哪一条坏了（老版本少字段、手改坏了）只跳过那一条
#[derive(Deserialize)]
struct RawHistory {
    format: u32,
    jobs: Vec<serde_json::Value>,
}

#[derive(Default)]
struct State {
    records: HashMap<String, Record>,
    /// 运行中任务：key → id
    running_keys: HashMap<String, String>,
    /// 已结束任务的 id，按结束顺序排列，用于淘汰旧记录
    finished_order: Vec<String>,
    /// 以前（这次打开之前）的任务，新的在前
    past: Vec<Stored>,
}

struct History {
    path: PathBuf,
    /// 写文件时拿着：先拿它再取快照，后写的一定是更新的状态
    write_lock: Mutex<()>,
    /// 叫后台线程写一次；没有后台线程（测试）时当场写
    wake: Option<mpsc::Sender<()>>,
}

struct Inner {
    state: Mutex<State>,
    events: broadcast::Sender<JobSnapshot>,
    throttle: Duration,
    history: Option<History>,
    /// 启动器正在关闭：这之后结束的任务都记成「已中断」
    closing: AtomicBool,
}

/// 任务注册表。克隆是廉价的（内部共享同一份状态）。
#[derive(Clone)]
pub struct JobRegistry {
    inner: Arc<Inner>,
}

impl Default for JobRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl JobRegistry {
    pub fn new() -> Self {
        Self::with_throttle(DEFAULT_THROTTLE)
    }

    /// 自定义进度节流间隔（测试里用 0 关闭节流）。
    pub fn with_throttle(throttle: Duration) -> Self {
        Self::build(throttle, None, Vec::new())
    }

    /// 带历史文件：读出以前的任务，以后的变化都写回去。
    pub fn with_history(path: PathBuf) -> Self {
        let (wake, rx) = mpsc::channel();
        let past = load_history(&path);
        let registry = Self::build(
            DEFAULT_THROTTLE,
            Some(History {
                path,
                write_lock: Mutex::new(()),
                wake: Some(wake),
            }),
            past,
        );
        let weak = Arc::downgrade(&registry.inner);
        // 线程没开起来时 `rx` 跟着丢掉，`persist` 发不出去就当场写
        if let Err(error) = std::thread::Builder::new()
            .name("job-history".to_owned())
            .spawn(move || write_loop(&weak, &rx))
        {
            tracing::warn!(%error, "下载历史的后台线程没开起来，改成当场写");
        }
        registry
    }

    /// 测试用：不开后台线程，每次当场写（不会有上一个注册表的线程晚写一步）
    #[cfg(test)]
    fn with_history_sync(path: PathBuf) -> Self {
        let past = load_history(&path);
        Self::build(
            Duration::ZERO,
            Some(History {
                path,
                write_lock: Mutex::new(()),
                wake: None,
            }),
            past,
        )
    }

    fn build(throttle: Duration, history: Option<History>, past: Vec<Stored>) -> Self {
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    past,
                    ..State::default()
                }),
                events,
                throttle,
                history,
                closing: AtomicBool::new(false),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // 某个线程持锁时崩溃会让锁「中毒」；任务表只是展示用状态，继续使用里面的数据即可。
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn emit(&self, snapshot: JobSnapshot) {
        // 没有订阅者时发送会失败，这是正常情况（比如还没打开界面）。
        let _ = self.inner.events.send(snapshot);
    }

    /// 叫后台线程把历史写一次（线程没开起来就当场写）
    fn persist(&self) {
        let Some(history) = &self.inner.history else {
            return;
        };
        let sent = history.wake.as_ref().is_some_and(|w| w.send(()).is_ok());
        if !sent {
            self.save_now();
        }
    }

    /// 马上把历史写进文件（后台线程用；退出前、测试里也可以直接调）
    pub fn save_now(&self) {
        let Some(history) = &self.inner.history else {
            return;
        };
        let _writing = history.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let file = HistoryFile {
            format: HISTORY_FORMAT,
            jobs: self.stored(),
        };
        if let Err(error) = write_json_atomic(&history.path, &file) {
            tracing::warn!(%error, "保存下载历史失败");
        }
    }

    /// 要记进历史的全部任务，新的在前
    fn stored(&self) -> Vec<Stored> {
        let state = self.lock();
        let mut jobs: Vec<Stored> = state
            .records
            .values()
            .filter(|r| !r.transient)
            .map(|r| Stored {
                job: r.snapshot.clone(),
                retry: r.retry.clone(),
            })
            .collect();
        jobs.sort_by(|a, b| b.job.started_at.total_cmp(&a.job.started_at));
        jobs.extend(state.past.iter().cloned());
        jobs
    }

    /// 开始一个任务。同一个 `key` 已有任务在跑时返回 `AlreadyRunning`。
    pub fn start(
        &self,
        key: impl Into<String>,
        title: impl Into<String>,
        unit: ProgressUnit,
    ) -> Result<JobHandle, JobError> {
        self.start_with(key, title, unit, JobMeta::default())
    }

    /// 开始一个任务，带上它属于哪个实例、从哪下载、怎么重试。
    pub fn start_with(
        &self,
        key: impl Into<String>,
        title: impl Into<String>,
        unit: ProgressUnit,
        meta: JobMeta,
    ) -> Result<JobHandle, JobError> {
        let key = key.into();
        let id = uuid::Uuid::new_v4().simple().to_string();
        let token = CancellationToken::new();
        let snapshot = JobSnapshot {
            id: id.clone(),
            key: key.clone(),
            title: title.into(),
            state: JobState::Running,
            progress: JobProgress {
                done: 0.0,
                total: None,
                unit,
                message: None,
            },
            error: None,
            started_at: now_millis() as f64,
            finished_at: None,
            source: meta.source,
            instance_id: meta.instance_id,
            icon_url: meta.icon_url,
            steps: Vec::new(),
            speed: None,
            eta: None,
            retryable: meta.retry.is_some(),
            fallbacks: 0,
            failed_count: 0,
            reused_bytes: 0.0,
            reused_files: 0,
            diagnosis: None,
        };
        let pause = PauseControl::new();

        {
            let mut state = self.lock();
            if let Some(existing) = state.running_keys.get(&key) {
                return Err(JobError::AlreadyRunning {
                    key,
                    id: existing.clone(),
                });
            }
            state.running_keys.insert(key, id.clone());
            state.records.insert(
                id.clone(),
                Record {
                    snapshot: snapshot.clone(),
                    token: token.clone(),
                    pause: pause.clone(),
                    last_emit: None,
                    retry: meta.retry,
                    transient: meta.transient,
                    rate: Rate::default(),
                    net: Rate::default(),
                    fallback_base: 0,
                    fallback_step: 0,
                },
            );
        }
        tracing::info!(job = %id, key = %snapshot.key, title = %snapshot.title, "任务开始");
        self.emit(snapshot);
        if !meta.transient {
            self.persist();
        }

        Ok(JobHandle {
            id,
            registry: self.clone(),
            token,
            pause,
            finished: false,
        })
    }

    /// 请求暂停。返回任务是否存在且当前正在运行。
    pub fn pause(&self, id: &str) -> bool {
        let snapshot = {
            let mut state = self.lock();
            let Some(record) = state.records.get_mut(id) else {
                return false;
            };
            if record.snapshot.state != JobState::Running {
                return false;
            }
            record.pause.pause();
            record.snapshot.state = JobState::Paused;
            record.snapshot.speed = None;
            record.snapshot.eta = None;
            Some(record.snapshot.clone())
        };
        if let Some(snap) = snapshot {
            tracing::info!(job = %id, "已请求暂停任务");
            self.emit(snap);
            true
        } else {
            false
        }
    }

    /// 恢复已暂停的任务。
    pub fn resume(&self, id: &str) -> bool {
        let snapshot = {
            let mut state = self.lock();
            let Some(record) = state.records.get_mut(id) else {
                return false;
            };
            if record.snapshot.state != JobState::Paused {
                return false;
            }
            record.rate.reset();
            record.net.reset();
            record.pause.resume();
            record.snapshot.state = JobState::Running;
            Some(record.snapshot.clone())
        };
        if let Some(snap) = snapshot {
            tracing::info!(job = %id, "已恢复任务");
            self.emit(snap);
            true
        } else {
            false
        }
    }

    /// 关闭启动器前收尾：取消所有进行中的任务，最多等 `timeout` 让它们自己结束，
    /// 还没结束的直接记成「已中断」（结束时间是现在），然后同步写一次历史文件。
    pub fn shutdown(&self, timeout: Duration) {
        self.inner.closing.store(true, Ordering::SeqCst);
        let active: Vec<String> = {
            let state = self.lock();
            state
                .records
                .iter()
                .filter(|(_, r)| !r.snapshot.state.is_finished())
                .map(|(id, r)| {
                    r.token.cancel();
                    r.pause.resume();
                    id.clone()
                })
                .collect()
        };
        if !active.is_empty() {
            tracing::info!(
                count = active.len(),
                "关闭启动器，取消 {} 个进行中的任务",
                active.len()
            );
        }
        let deadline = Instant::now() + timeout;
        while self.has_active_jobs() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        for id in &active {
            self.finish(id, JobState::Interrupted, None);
        }
        self.save_now();
    }

    /// 当前是否有尚未结束（运行中或已暂停）的任务。
    pub fn has_active_jobs(&self) -> bool {
        let state = self.lock();
        state
            .records
            .values()
            .any(|r| !r.snapshot.state.is_finished())
    }

    /// 请求取消。返回任务是否存在且仍在运行/暂停。
    pub fn cancel(&self, id: &str) -> bool {
        let state = self.lock();
        match state.records.get(id) {
            Some(record) if !record.snapshot.state.is_finished() => {
                record.token.cancel();
                record.pause.resume();
                tracing::info!(job = %id, "已请求取消任务");
                true
            }
            _ => false,
        }
    }

    /// 在没有进行中任务时执行一个短操作。执行期间不接受新任务登记。
    pub fn when_idle<T>(&self, action: impl FnOnce() -> T) -> Option<T> {
        let state = self.lock();
        if state
            .records
            .values()
            .any(|record| !record.snapshot.state.is_finished())
        {
            return None;
        }
        let result = action();
        drop(state);
        Some(result)
    }

    /// 这次打开后的任务快照：运行中的在前，然后是最近结束的。
    pub fn list(&self) -> Vec<JobSnapshot> {
        let state = self.lock();
        let mut list: Vec<JobSnapshot> =
            state.records.values().map(|r| r.snapshot.clone()).collect();
        sort_running_first(&mut list);
        list
    }

    /// 下载历史：这次打开后的（不含启动前的准备）+ 以前的，运行中的在前，然后新的在前。
    pub fn history(&self) -> Vec<JobSnapshot> {
        let mut list: Vec<JobSnapshot> = self.stored().into_iter().map(|s| s.job).collect();
        sort_running_first(&mut list);
        list
    }

    /// 找一个任务（这次的或以前的），带上它的重试配方。
    pub fn find(&self, id: &str) -> Option<(JobSnapshot, Option<serde_json::Value>)> {
        let state = self.lock();
        if let Some(record) = state.records.get(id) {
            return Some((record.snapshot.clone(), record.retry.clone()));
        }
        state
            .past
            .iter()
            .find(|s| s.job.id == id)
            .map(|s| (s.job.clone(), s.retry.clone()))
    }

    /// 从历史里删掉一个已结束的任务（重试时新任务接替它）。运行中的删不掉。
    pub fn remove(&self, id: &str) -> bool {
        let removed = {
            let mut state = self.lock();
            let finished = state
                .records
                .get(id)
                .is_some_and(|r| r.snapshot.state.is_finished());
            if finished {
                state.records.remove(id);
                state.finished_order.retain(|f| f != id);
                true
            } else {
                let before = state.past.len();
                state.past.retain(|s| s.job.id != id);
                state.past.len() != before
            }
        };
        if removed {
            self.persist();
        }
        removed
    }

    /// 订阅任务变化。
    pub fn subscribe(&self) -> broadcast::Receiver<JobSnapshot> {
        self.inner.events.subscribe()
    }

    /// 清掉所有已结束的任务记录（包括以前的历史）。
    pub fn clear_finished(&self) {
        {
            let mut state = self.lock();
            let finished = std::mem::take(&mut state.finished_order);
            for id in finished {
                state.records.remove(&id);
            }
            state.past.clear();
        }
        self.persist();
    }

    /// 改一条运行中的记录，按需推送和存盘
    fn modify(&self, id: &str, change: impl FnOnce(&mut Record) -> Change) {
        let (snapshot, persist) = {
            let mut state = self.lock();
            let Some(record) = state.records.get_mut(id) else {
                return;
            };
            if record.snapshot.state.is_finished() {
                return;
            }
            let change = change(record);
            if change == Change::None {
                return;
            }
            record.last_emit = Some(Instant::now());
            (
                record.snapshot.clone(),
                change == Change::Saved && !record.transient,
            )
        };
        self.emit(snapshot);
        if persist {
            self.persist();
        }
    }

    /// 改进度。`received`：真从网络收到的字节（下载时给，算速度只看它；不给就按完成量算）
    fn update_progress(
        &self,
        id: &str,
        update: impl FnOnce(&mut JobProgress),
        received: Option<f64>,
        force: bool,
    ) {
        let throttle = self.inner.throttle;
        self.modify(id, |record| {
            update(&mut record.snapshot.progress);
            let progress = &record.snapshot.progress;
            let now = Instant::now();
            let remaining = progress.total.map(|total| total - progress.done);
            // 剩余时间按完成量的快慢算（本地已有、直接跳过的文件也是进度，不然开头会报出「还剩 9 小时」）；
            // 显示的速度按网络真收到的字节算（不然会报出几百 MB/s）
            let (done_speed, eta) = record.rate.sample(now, progress.done, remaining);
            let speed = match received {
                Some(bytes) => record.net.sample(now, bytes, None).0,
                None => done_speed,
            };
            record.snapshot.speed = speed;
            record.snapshot.eta = eta;
            if record.snapshot.state == JobState::Paused {
                record.snapshot.speed = None;
                record.snapshot.eta = None;
            }
            let reached_total = progress.total.is_some_and(|t| progress.done >= t);
            let due = record.last_emit.is_none_or(|t| t.elapsed() >= throttle);
            if force || reached_total || due {
                Change::Shown
            } else {
                Change::None
            }
        });
    }

    fn finish_with_details(
        &self,
        id: &str,
        final_state: JobState,
        error: Option<String>,
        failed_count: u32,
        diagnosis: Option<FailureDiagnosis>,
    ) {
        let snapshot = {
            let mut state = self.lock();
            let Some(record) = state.records.get_mut(id) else {
                return;
            };
            if record.snapshot.state.is_finished() {
                return;
            }
            // 启动器正在关闭：没做完的都算「已中断」，下次打开能重试，不当成失败
            let closing =
                self.inner.closing.load(Ordering::SeqCst) && final_state != JobState::Succeeded;
            let (final_state, error) = if closing {
                (JobState::Interrupted, None)
            } else {
                (final_state, error)
            };
            record.snapshot.state = final_state;
            record.snapshot.error = error;
            record.snapshot.failed_count = failed_count;
            record.snapshot.diagnosis = diagnosis;
            record.snapshot.finished_at = Some(now_millis() as f64);
            record.snapshot.speed = None;
            record.snapshot.eta = None;
            let snapshot = record.snapshot.clone();

            state.running_keys.remove(&snapshot.key);
            state.finished_order.push(id.to_owned());
            // 历史满了：先丢以前的，再丢这次最早结束的
            while state.finished_order.len() + state.past.len() > MAX_HISTORY {
                if state.past.pop().is_none() {
                    let oldest = state.finished_order.remove(0);
                    state.records.remove(&oldest);
                }
            }
            snapshot
        };
        let final_state = snapshot.state;
        match final_state {
            JobState::Failed => tracing::warn!(
                job = %id,
                error = snapshot.error.as_deref().unwrap_or(""),
                "任务失败"
            ),
            _ => tracing::info!(job = %id, state = ?final_state, "任务结束"),
        }
        self.emit(snapshot);
        self.persist();
    }

    fn finish(&self, id: &str, final_state: JobState, error: Option<String>) {
        self.finish_with_details(id, final_state, error, 0, None);
    }
}

/// 改一条记录的结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// 没变 / 节流期内，不推送
    None,
    /// 推送给界面
    Shown,
    /// 推送并存进历史（换了步骤、知道了实例）
    Saved,
}

/// 记一步（和上一步一样就不记）。返回是不是新的一步
fn push_step(record: &mut Record, label: &str) -> bool {
    if record
        .snapshot
        .steps
        .last()
        .is_some_and(|s| s.label == label)
    {
        return false;
    }
    record.snapshot.steps.push(JobStep {
        label: label.to_owned(),
        at: now_millis() as f64,
    });
    let steps = &mut record.snapshot.steps;
    if steps.len() > MAX_STEPS {
        let extra = steps.len() - MAX_STEPS;
        steps.drain(..extra);
    }
    // 换步骤了，速度从头算；这一步的换源次数并进总数
    record.rate.reset();
    record.net.reset();
    record.fallback_base = record.fallback_base.saturating_add(record.fallback_step);
    record.fallback_step = 0;
    record.snapshot.speed = None;
    record.snapshot.eta = None;
    true
}

fn sort_running_first(list: &mut [JobSnapshot]) {
    list.sort_by(|a, b| {
        a.state
            .is_finished()
            .cmp(&b.state.is_finished())
            .then(b.started_at.total_cmp(&a.started_at))
    });
}

/// 读历史文件；那时还在进行中的记成「已中断」
fn load_history(path: &std::path::Path) -> Vec<Stored> {
    let file = match read_json::<RawHistory>(path) {
        Ok(Some(file)) => file,
        Ok(None) => return Vec::new(),
        Err(error) => {
            tracing::warn!(%error, "下载历史读不出来，从空的开始");
            return Vec::new();
        }
    };
    if file.format > HISTORY_FORMAT {
        tracing::warn!(format = file.format, "下载历史是更新版本的启动器写的，不读");
        return Vec::new();
    }
    let total = file.jobs.len();
    let mut jobs: Vec<Stored> = file
        .jobs
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect();
    if jobs.len() < total {
        tracing::warn!(
            skipped = total - jobs.len(),
            "下载历史里有几条读不出来，跳过了"
        );
    }
    jobs.truncate(MAX_HISTORY);
    for stored in &mut jobs {
        let job = &mut stored.job;
        job.speed = None;
        job.eta = None;
        if !job.state.is_finished() {
            job.state = JobState::Interrupted;
            job.error = None;
            job.finished_at = Some(job.steps.last().map_or(job.started_at, |s| s.at));
        }
    }
    jobs
}

/// 后台写历史：有人叫就写一次，连着叫好几次只写最后一次
fn write_loop(inner: &Weak<Inner>, rx: &mpsc::Receiver<()>) {
    while rx.recv().is_ok() {
        while rx.try_recv().is_ok() {}
        let Some(inner) = inner.upgrade() else {
            break;
        };
        JobRegistry { inner }.save_now();
    }
}

#[cfg(test)]
mod tests;
