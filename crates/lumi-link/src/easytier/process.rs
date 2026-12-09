//! EasyTier 进程托管、脱敏 200 行环形日志缓冲、`running.json` 记录与启动残留清理。

use std::collections::VecDeque;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lumi_foundation::fs::{read_json, remove_with_win_retry_sync, write_json_atomic_async};
use lumi_foundation::now_millis;
use lumi_foundation::redact::{SanitizeOptions, Secret, sanitize_diagnostic_text};
use lumi_platform::job::{JobObjectError, ProcessJob};
use lumi_platform::process::hidden_command;
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Child;
use tokio::task::JoinHandle;

use super::args::EasyTierCommandSpec;

/// 进程输出环形日志保留上限（仅存脱敏后最近 200 行）
pub const LOG_RING_CAPACITY: usize = 200;
/// 运行中进程状态记录文件名
pub const RUNNING_RECORD_FILE: &str = "running.json";

/// 进程管理与残留清理错误
#[derive(Debug, Error)]
pub enum ProcessError {
    #[error("启动 EasyTier 进程失败：{0}")]
    Spawn(#[source] std::io::Error),
    #[error("无法获取子进程 PID")]
    MissingPid,
    #[error("绑定进程作业对象失败：{0}")]
    JobObject(#[from] JobObjectError),
    #[error("保存或读取进程运行记录失败：{0}")]
    StateFile(String),
    #[error("等待或终止 EasyTier 进程失败：{0}")]
    Wait(#[source] std::io::Error),
}

/// 进程启动与运行状态记录（原子写入 `running.json`）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunningRecord {
    pub pid: u32,
    pub started_at_ms: u64,
    #[serde(default)]
    pub process_start_time_secs: Option<u64>,
    pub program_path: PathBuf,
}

/// 启动时残留进程定点清理结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupOutcome {
    /// 未发现 `running.json` 记录
    NoRecord,
    /// 记录已失效或进程早已退出，已清理状态文件
    RemovedStaleRecord,
    /// 记录指向当前进程自身，跳过终止并清理记录
    SkippedSelf { pid: u32 },
    /// 无法核实目标进程真实可执行文件路径，未终止并清理记录
    SkippedUnverified { pid: u32 },
    /// 进程真实路径不在指定组件目录内，未终止并清理记录
    SkippedOutsideComponentDir { pid: u32, actual_exe: PathBuf },
    /// 进程启动时间与记录不一致（疑似 PID 复用），未终止并清理记录
    SkippedStartTimeMismatch {
        pid: u32,
        recorded_secs: Option<u64>,
        actual_secs: u64,
    },
    /// 经路径与时间双重核实属于组件目录内的残留进程，已终止并清理记录
    Killed { pid: u32 },
    /// 经核实属于组件目录内的残留进程，但结束信号失败或等待退出超时仍在运行（保留 `running.json`）
    KillFailed { pid: u32 },
}

/// 线程安全的脱敏环形日志缓冲（最多保留最近 [`LOG_RING_CAPACITY`] 行）
#[derive(Debug, Clone)]
pub struct RedactedLogRing {
    capacity: usize,
    extra_secrets: Arc<Vec<String>>,
    lines: Arc<Mutex<VecDeque<String>>>,
}

impl RedactedLogRing {
    /// 创建指定容量并附带进程敏感环境变量脱敏集合的日志缓冲
    pub fn new(capacity: usize, extra_secrets: Vec<String>) -> Self {
        let mut filtered: Vec<String> = extra_secrets
            .into_iter()
            .filter(|secret| secret.len() >= 4)
            .collect();
        filtered.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        filtered.dedup();

        Self {
            capacity: capacity.max(1),
            extra_secrets: Arc::new(filtered),
            lines: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    /// 返回单行日志脱敏后的文本
    pub fn redact_line(&self, raw_line: &str) -> String {
        let mut out = sanitize_diagnostic_text(raw_line, &SanitizeOptions::default());
        for secret in self.extra_secrets.iter() {
            if out.contains(secret.as_str()) {
                out = out.replace(secret.as_str(), "<redacted>");
            }
        }
        out
    }

    /// 对单行输出做脱敏并压入环形缓冲，同时仅将脱敏文本写入 tracing 日志
    pub fn push_line(&self, raw_line: &str, is_stderr: bool) {
        let sanitized = self.redact_line(raw_line);
        let stream = if is_stderr { "stderr" } else { "stdout" };
        tracing::debug!(stream, line = %sanitized, "EasyTier 进程日志");

        let mut guard = match self.lines.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                tracing::warn!("EasyTier 日志缓冲互斥锁被污染，恢复内部状态");
                poisoned.into_inner()
            }
        };
        while guard.len() >= self.capacity {
            guard.pop_front();
        }
        guard.push_back(sanitized);
    }

    /// 导出当前环形缓冲中的所有已脱敏日志行（按旧到新顺序）
    pub fn snapshot(&self) -> Vec<String> {
        let guard = match self.lines.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                tracing::warn!("EasyTier 日志缓冲互斥锁被污染，恢复读取状态");
                poisoned.into_inner()
            }
        };
        guard.iter().cloned().collect()
    }
}

/// 托管中的 EasyTier 子进程
pub struct EasyTierProcess {
    child: Child,
    pid: u32,
    _job: Option<ProcessJob>,
    logs: RedactedLogRing,
    log_tasks: Vec<JoinHandle<()>>,
    state_dir: PathBuf,
    program_path: PathBuf,
}

impl EasyTierProcess {
    /// 启动受托管的 `easytier-core` 子进程
    pub async fn spawn_easytier(
        core_path: &Path,
        spec: &EasyTierCommandSpec,
        state_dir: &Path,
    ) -> Result<Self, ProcessError> {
        Self::spawn_managed(core_path, &spec.args, &spec.env, state_dir).await
    }

    /// 使用统一安全边界启动子进程（`hidden_command`、`kill_on_drop`、`ProcessJob`、环境变量传密、异步读取日志、`running.json`）
    pub async fn spawn_managed(
        program: &Path,
        args: &[String],
        envs: &[(String, Secret<String>)],
        state_dir: &Path,
    ) -> Result<Self, ProcessError> {
        tokio::fs::create_dir_all(state_dir)
            .await
            .map_err(|err| ProcessError::StateFile(format!("创建进程状态目录失败：{err}")))?;

        let extra_secrets: Vec<String> = envs
            .iter()
            .map(|(_, value)| value.expose().to_owned())
            .collect();

        let mut command = hidden_command(program);
        command
            .args(args)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in envs {
            command.env(key, value.expose());
        }

        let mut child = command.spawn().map_err(ProcessError::Spawn)?;
        let Some(pid) = child.id() else {
            terminate_child_best_effort(&mut child, "子进程缺少 PID").await;
            return Err(ProcessError::MissingPid);
        };

        let job = match ProcessJob::new_kill_on_close() {
            Ok(job) => {
                if let Err(err) = job.assign_pid(pid) {
                    terminate_child_best_effort(&mut child, "绑定 Job Object 失败").await;
                    return Err(ProcessError::JobObject(err));
                }
                Some(job)
            }
            Err(err) => {
                terminate_child_best_effort(&mut child, "创建 Job Object 失败").await;
                return Err(ProcessError::JobObject(err));
            }
        };

        let record = RunningRecord {
            pid,
            started_at_ms: now_millis(),
            process_start_time_secs: query_process_start_time_secs(pid),
            program_path: program.to_path_buf(),
        };
        let record_path = running_record_path(state_dir);
        if let Err(err) = write_json_atomic_async(&record_path, &record).await {
            terminate_child_best_effort(&mut child, "写入 running.json 失败").await;
            return Err(ProcessError::StateFile(format!(
                "写入 running.json 失败：{err}"
            )));
        }

        let logs = RedactedLogRing::new(LOG_RING_CAPACITY, extra_secrets);
        let mut log_tasks = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            log_tasks.push(spawn_log_reader(stdout, false, logs.clone()));
        }
        if let Some(stderr) = child.stderr.take() {
            log_tasks.push(spawn_log_reader(stderr, true, logs.clone()));
        }

        tracing::info!(pid, program = %program.display(), "EasyTier 进程已启动");

        Ok(Self {
            child,
            pid,
            _job: job,
            logs,
            log_tasks,
            state_dir: state_dir.to_path_buf(),
            program_path: program.to_path_buf(),
        })
    }

    /// 返回受托管子进程 PID
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// 返回当前缓冲的脱敏日志行（最多 200 行）
    pub fn recent_logs(&self) -> Vec<String> {
        self.logs.snapshot()
    }

    /// 返回进程状态记录文件路径
    pub fn running_record_path(&self) -> PathBuf {
        running_record_path(&self.state_dir)
    }

    /// 返回被拉起程序的路径
    pub fn program_path(&self) -> &Path {
        &self.program_path
    }

    /// 非阻塞检查子进程是否已退出
    pub fn try_wait(&mut self) -> Result<Option<std::process::ExitStatus>, ProcessError> {
        self.child.try_wait().map_err(ProcessError::Wait)
    }

    /// 优雅停止或强杀受托管子进程，等待日志协程收敛并移除 `running.json`
    pub async fn stop(mut self) -> Result<(), ProcessError> {
        let kill_result = terminate_child(&mut self.child).await;
        drain_log_tasks(&mut self.log_tasks).await;
        remove_running_record(&self.state_dir);
        kill_result
    }
}

impl Drop for EasyTierProcess {
    fn drop(&mut self) {
        for task in self.log_tasks.drain(..) {
            task.abort();
        }
    }
}

/// 返回状态目录下的 `running.json` 完整路径
pub fn running_record_path(state_dir: &Path) -> PathBuf {
    state_dir.join(RUNNING_RECORD_FILE)
}

/// 启动时按 `running.json` 定点清理组件目录内残留进程（绝不按进程名结束，也不误杀目录外进程）
pub async fn cleanup_stale_process(
    state_dir: &Path,
    component_dir: &Path,
) -> Result<CleanupOutcome, ProcessError> {
    cleanup_stale_process_inner(
        state_dir,
        component_dir,
        40,
        Duration::from_millis(25),
        sysinfo::Process::kill,
    )
    .await
}

async fn cleanup_stale_process_inner<F>(
    state_dir: &Path,
    component_dir: &Path,
    poll_attempts: usize,
    poll_interval: Duration,
    mut kill_fn: F,
) -> Result<CleanupOutcome, ProcessError>
where
    F: FnMut(&sysinfo::Process) -> bool,
{
    let record_path = running_record_path(state_dir);
    let record = match read_json::<RunningRecord>(&record_path) {
        Ok(Some(record)) => record,
        Ok(None) => return Ok(CleanupOutcome::NoRecord),
        Err(err) => {
            tracing::warn!(path = %record_path.display(), error = %err, "读取 running.json 失败，删除无效记录");
            remove_running_record(state_dir);
            return Ok(CleanupOutcome::RemovedStaleRecord);
        }
    };

    if record.pid == 0 || record.pid == std::process::id() {
        remove_running_record(state_dir);
        return Ok(CleanupOutcome::SkippedSelf { pid: record.pid });
    }

    let Ok(mut system) = System::new() else {
        tracing::warn!(pid = record.pid, "初始化系统进程信息失败，跳过残留进程清理");
        remove_running_record(state_dir);
        return Ok(CleanupOutcome::SkippedUnverified { pid: record.pid });
    };

    let target_pid = Pid::from_u32(record.pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[target_pid]),
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    let Some(proc_info) = system.process(target_pid) else {
        remove_running_record(state_dir);
        return Ok(CleanupOutcome::RemovedStaleRecord);
    };

    let Some(actual_exe) = proc_info.exe().map(Path::to_path_buf) else {
        tracing::warn!(
            pid = record.pid,
            "无法获取残留进程真实可执行文件路径，拒绝结束"
        );
        remove_running_record(state_dir);
        return Ok(CleanupOutcome::SkippedUnverified { pid: record.pid });
    };

    if !is_path_inside_dir(&actual_exe, component_dir) {
        tracing::warn!(
            pid = record.pid,
            actual_exe = %actual_exe.display(),
            component_dir = %component_dir.display(),
            "目标进程真实路径不在 EasyTier 组件目录内，拒绝结束"
        );
        remove_running_record(state_dir);
        return Ok(CleanupOutcome::SkippedOutsideComponentDir {
            pid: record.pid,
            actual_exe,
        });
    }

    let actual_start = proc_info.start_time();
    let time_matches = match record.process_start_time_secs {
        Some(recorded) => actual_start.abs_diff(recorded) <= 5,
        None => actual_start.abs_diff(record.started_at_ms / 1000) <= 15,
    };
    if !time_matches {
        tracing::warn!(
            pid = record.pid,
            recorded_secs = ?record.process_start_time_secs,
            actual_secs = actual_start,
            "目标进程启动时间戳与记录不符，疑似 PID 复用，拒绝结束"
        );
        remove_running_record(state_dir);
        return Ok(CleanupOutcome::SkippedStartTimeMismatch {
            pid: record.pid,
            recorded_secs: record.process_start_time_secs,
            actual_secs: actual_start,
        });
    }

    terminate_verified_stale_process(
        &mut system,
        target_pid,
        record.pid,
        state_dir,
        poll_attempts,
        poll_interval,
        &mut kill_fn,
    )
    .await
}

async fn terminate_verified_stale_process<F>(
    system: &mut System,
    target_pid: Pid,
    pid: u32,
    state_dir: &Path,
    poll_attempts: usize,
    poll_interval: Duration,
    kill_fn: &mut F,
) -> Result<CleanupOutcome, ProcessError>
where
    F: FnMut(&sysinfo::Process) -> bool,
{
    let Some(proc_info) = system.process(target_pid) else {
        remove_running_record(state_dir);
        return Ok(CleanupOutcome::RemovedStaleRecord);
    };

    let signal_sent = kill_fn(proc_info);
    if !signal_sent {
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[target_pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        if system.process(target_pid).is_none() {
            remove_running_record(state_dir);
            return Ok(CleanupOutcome::Killed { pid });
        }
        tracing::warn!(
            pid,
            "向组件目录内残留 EasyTier 进程发送结束信号失败，保留 running.json 待下次重试"
        );
        return Ok(CleanupOutcome::KillFailed { pid });
    }

    let mut exited = false;
    for _ in 0..poll_attempts {
        tokio::time::sleep(poll_interval).await;
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[target_pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        if system.process(target_pid).is_none() {
            exited = true;
            break;
        }
    }

    if !exited {
        tracing::warn!(
            pid,
            "组件目录内残留 EasyTier 进程在等待窗口内未退出，保留 running.json 待下次重试"
        );
        return Ok(CleanupOutcome::KillFailed { pid });
    }

    remove_running_record(state_dir);
    tracing::info!(pid, "已定点清理组件目录内的残留 EasyTier 进程");
    Ok(CleanupOutcome::Killed { pid })
}

fn spawn_log_reader<R: AsyncRead + Unpin + Send + 'static>(
    reader: R,
    is_stderr: bool,
    logs: RedactedLogRing,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => logs.push_line(&line, is_stderr),
                Ok(None) => break,
                Err(err) => {
                    tracing::warn!(is_stderr, error = %err, "读取 EasyTier 进程输出流失败");
                    break;
                }
            }
        }
    })
}

async fn terminate_child_best_effort(child: &mut Child, reason: &'static str) {
    if let Err(err) = terminate_child(child).await {
        tracing::warn!(reason, error = %err, "启动失败回滚清理子进程失败");
    }
}

async fn terminate_child(child: &mut Child) -> Result<(), ProcessError> {
    if let Err(err) = child.start_kill() {
        tracing::debug!(error = %err, "发送子进程结束信号完成或进程已先行退出");
    }

    match tokio::time::timeout(Duration::from_secs(3), child.wait()).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(err)) => Err(ProcessError::Wait(err)),
        Err(_) => {
            tracing::warn!("等待 EasyTier 子进程退出超时，再次尝试强制结束");
            child.kill().await.map_err(ProcessError::Wait)
        }
    }
}

async fn drain_log_tasks(tasks: &mut Vec<JoinHandle<()>>) {
    for task in tasks.drain(..) {
        let mut handle = task;
        let finished = tokio::time::timeout(Duration::from_millis(250), &mut handle).await;
        match finished {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::debug!(error = %err, "EasyTier 日志读取协程异常结束");
            }
            Err(_) => {
                handle.abort();
            }
        }
    }
}

fn query_process_start_time_secs(pid: u32) -> Option<u64> {
    let mut system = System::new().ok()?;
    let target = Pid::from_u32(pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[target]),
        true,
        ProcessRefreshKind::nothing(),
    );
    system
        .process(target)
        .map(|proc_info| proc_info.start_time())
}

fn remove_running_record(state_dir: &Path) {
    let path = running_record_path(state_dir);
    if let Err(err) = remove_with_win_retry_sync(&path)
        && err.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), error = %err, "删除 running.json 失败");
    }
}

fn is_path_inside_dir(candidate: &Path, dir: &Path) -> bool {
    let norm_candidate = normalize_for_prefix(candidate);
    let norm_dir = normalize_for_prefix(dir);

    let exe_comps: Vec<Component<'_>> = norm_candidate.components().collect();
    let dir_comps: Vec<Component<'_>> = norm_dir.components().collect();

    if dir_comps.is_empty() || exe_comps.len() <= dir_comps.len() {
        return false;
    }

    dir_comps
        .iter()
        .zip(exe_comps.iter())
        .all(|(lhs, rhs)| components_equal(*lhs, *rhs))
}

fn normalize_for_prefix(path: &Path) -> PathBuf {
    let base = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_win_verbatim_prefix(&base)
}

#[cfg(windows)]
fn strip_win_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

#[cfg(not(windows))]
fn strip_win_verbatim_prefix(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn components_equal(lhs: Component<'_>, rhs: Component<'_>) -> bool {
    #[cfg(windows)]
    {
        lhs.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&rhs.as_os_str().to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        lhs == rhs
    }
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
