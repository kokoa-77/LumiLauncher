//! 子进程 Job Object 生命周期绑定：主进程崩溃或被强制结束时由操作系统自动清理附属子进程。
//!
//! - Windows：创建匿名 Job Object 并设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`，将子进程纳入其中；
//! - macOS / Linux：空实现（由应用启动时的 PID 文件定点清理兜底）。

use std::fmt;
use std::io;

#[derive(Debug)]
pub enum JobObjectError {
    /// 目标进程 PID 无效（如 `0`）。
    InvalidPid,
    /// 调用操作系统接口失败。
    Os { op: &'static str, source: io::Error },
}

impl fmt::Display for JobObjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPid => f.write_str("进程 PID 不能为 0"),
            Self::Os { op, source } => write!(f, "{op} 失败：{source}"),
        }
    }
}

impl std::error::Error for JobObjectError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidPid => None,
            Self::Os { source, .. } => Some(source),
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::ptr::null;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    use super::JobObjectError;

    struct WinHandle(HANDLE);

    // SAFETY: Windows 内核对象句柄（Job Object）没有线程亲和性，由 Drop 保证唯一释放一次。
    unsafe impl Send for WinHandle {}
    // SAFETY: 仅通过只读句柄调用线程安全的 Win32 内核对象接口 AssignProcessToJobObject。
    unsafe impl Sync for WinHandle {}

    impl Drop for WinHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: 句柄由 Win32 API 返回且有效，在 Drop 中仅关闭一次。
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    /// 绑定 `KILL_ON_JOB_CLOSE` 的进程作业对象；被释放（或宿主进程退出）时系统自动关闭其内全部子进程。
    #[derive(Debug)]
    pub struct ProcessJob {
        handle: WinHandle,
    }

    impl std::fmt::Debug for WinHandle {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_tuple("WinHandle").field(&self.0).finish()
        }
    }

    impl ProcessJob {
        pub fn new_kill_on_close() -> Result<Self, JobObjectError> {
            // SAFETY: 两个参数均为空指针，按 Win32 文档创建默认安全属性的匿名作业对象。
            let raw_job = unsafe { CreateJobObjectW(null(), null()) };
            if raw_job.is_null() || raw_job == INVALID_HANDLE_VALUE {
                return Err(JobObjectError::Os {
                    op: "CreateJobObjectW",
                    source: io::Error::last_os_error(),
                });
            }
            let handle = WinHandle(raw_job);

            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let info_len =
                u32::try_from(std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
                    .map_err(|_| JobObjectError::Os {
                        op: "SetInformationJobObject",
                        source: io::Error::new(io::ErrorKind::InvalidInput, "结构体大小超出 u32"),
                    })?;

            // SAFETY: handle 为刚创建的有效作业对象；info 位于当前栈帧且长度 info_len 严格等于其字节大小，接口只读该结构体。
            let configured = unsafe {
                SetInformationJobObject(
                    handle.0,
                    JobObjectExtendedLimitInformation,
                    (&raw const info).cast(),
                    info_len,
                )
            };
            if configured == 0 {
                return Err(JobObjectError::Os {
                    op: "SetInformationJobObject",
                    source: io::Error::last_os_error(),
                });
            }
            Ok(Self { handle })
        }

        pub fn assign_pid(&self, pid: u32) -> Result<(), JobObjectError> {
            if pid == 0 {
                return Err(JobObjectError::InvalidPid);
            }

            // SAFETY: pid 非零；不继承句柄；仅请求纳入作业对象与随作业终止所需的最小访问权限。
            let raw_proc = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
            if raw_proc.is_null() || raw_proc == INVALID_HANDLE_VALUE {
                return Err(JobObjectError::Os {
                    op: "OpenProcess",
                    source: io::Error::last_os_error(),
                });
            }
            let proc_handle = WinHandle(raw_proc);

            // SAFETY: self.handle.0 与 proc_handle.0 均为仍处于存活期内的有效内核句柄。
            let assigned = unsafe { AssignProcessToJobObject(self.handle.0, proc_handle.0) };
            if assigned == 0 {
                return Err(JobObjectError::Os {
                    op: "AssignProcessToJobObject",
                    source: io::Error::last_os_error(),
                });
            }
            Ok(())
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::JobObjectError;

    /// 非 Windows 平台占位实现：不绑定内核作业对象，由启动清理机制接管。
    #[derive(Debug, Default)]
    pub struct ProcessJob;

    impl ProcessJob {
        pub fn new_kill_on_close() -> Result<Self, JobObjectError> {
            Ok(Self)
        }

        pub fn assign_pid(&self, pid: u32) -> Result<(), JobObjectError> {
            if pid == 0 {
                return Err(JobObjectError::InvalidPid);
            }
            Ok(())
        }
    }
}

pub use imp::ProcessJob;

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD_ENV: &str = "LUMI_PLATFORM_JOB_TEST_CHILD";

    #[test]
    fn process_job_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ProcessJob>();
    }

    #[test]
    fn rejects_zero_pid() -> Result<(), JobObjectError> {
        let job = ProcessJob::new_kill_on_close()?;
        assert!(matches!(job.assign_pid(0), Err(JobObjectError::InvalidPid)));
        Ok(())
    }

    #[test]
    fn job_test_child_sleeper() {
        if std::env::var_os(CHILD_ENV).is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_secs(30));
    }

    #[cfg(windows)]
    #[test]
    fn dropping_job_terminates_assigned_child_process() -> Result<(), Box<dyn std::error::Error>> {
        use std::process::Stdio;
        use std::time::{Duration, Instant};

        let exe = std::env::current_exe()?;
        let mut cmd = crate::process::hidden_std_command(&exe);
        cmd.arg("--exact")
            .arg("job::tests::job_test_child_sleeper")
            .arg("--nocapture")
            .env(CHILD_ENV, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let mut child = cmd.spawn()?;
        let pid = child.id();

        let job = ProcessJob::new_kill_on_close()?;
        if let Err(err) = job.assign_pid(pid) {
            if child.try_wait()?.is_none() {
                drop(child.kill());
            }
            return Err(Box::new(err));
        }

        // 先确认子进程仍在运行，排除进程刚起就自己退出的假阳性
        std::thread::sleep(Duration::from_millis(80));
        if let Some(status) = child.try_wait()? {
            return Err(format!("子进程未等到释放 Job 就提前退出：{status}").into());
        }

        drop(job);

        let deadline = Instant::now() + Duration::from_secs(2);
        let exited = loop {
            if let Some(status) = child.try_wait()? {
                break Some(status);
            }
            if Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(25));
        };

        if exited.is_none() {
            if child.try_wait()?.is_none() {
                drop(child.kill());
            }
            return Err("释放 ProcessJob 后子进程在 2 秒内未自动退出".into());
        }
        Ok(())
    }
}
