//! 六层根因网络与磁盘自愈诊断基础模型（纯数据结构与本地 I/O 分类，无 HTTP 依赖）。

use std::io;

use serde::{Deserialize, Serialize};

use crate::fs::is_win_lock_error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum RootCauseKind {
    ProxyUnreachable,
    FakeIpStale,
    DnsPoisoned,
    SniBlocked,
    ClockSkewCert,
    RateLimited429,
    IntegrityMismatch,
    DiskLockedOrFull,
    AuthDenied,
    TimeoutOrReset,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum QuickFixAction {
    EnableDohAndRetry,
    SwitchOfficialCdnAndRetry,
    SwitchDirectAndRetry,
    LowerDiskPressureAndRetry,
    LowerConcurrencyAndRetry,
    OpenDateTimeSettings,
    OpenStorageClean,
    OpenProxySettings,
    OpenDiagnostics,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct FailureDiagnosis {
    pub cause: RootCauseKind,
    pub host: Option<String>,
    pub summary: String,
    pub explanation: String,
    pub primary_fix: QuickFixAction,
    pub secondary_fix: Option<QuickFixAction>,
}

impl FailureDiagnosis {
    pub fn rate_limited_429(host: &str) -> Self {
        Self {
            cause: RootCauseKind::RateLimited429,
            host: (!host.is_empty()).then(|| host.to_owned()),
            summary: format!("{host} 限流（HTTP 429），已自动退避"),
            explanation: "并发连接过高触发下载源限流，可降低最大并发数与分段数后重试。".to_owned(),
            primary_fix: QuickFixAction::LowerConcurrencyAndRetry,
            secondary_fix: Some(QuickFixAction::SwitchOfficialCdnAndRetry),
        }
    }

    pub fn integrity_mismatch(host: Option<String>, detail: String) -> Self {
        Self {
            cause: RootCauseKind::IntegrityMismatch,
            host,
            summary: "文件校验未通过（内容被截断或非目标文件）".to_owned(),
            explanation: detail,
            primary_fix: QuickFixAction::SwitchOfficialCdnAndRetry,
            secondary_fix: Some(QuickFixAction::EnableDohAndRetry),
        }
    }

    pub fn auth_denied(host: Option<String>, detail: String) -> Self {
        Self {
            cause: RootCauseKind::AuthDenied,
            host,
            summary: "下载源拒绝了请求（HTTP 401/403 或禁止分发）".to_owned(),
            explanation: detail,
            primary_fix: QuickFixAction::OpenProxySettings,
            secondary_fix: Some(QuickFixAction::OpenDiagnostics),
        }
    }
}

pub fn classify_io_error(err: &io::Error) -> FailureDiagnosis {
    // Windows ERROR_DISK_FULL (112) / ERROR_HANDLE_DISK_FULL (39) 或 ENOSPC (28)
    let is_disk_full = err.kind() == io::ErrorKind::StorageFull
        || matches!(err.raw_os_error(), Some(39 | 112 | 28));
    if is_disk_full {
        return FailureDiagnosis {
            cause: RootCauseKind::DiskLockedOrFull,
            host: None,
            summary: "目标磁盘可用空间不足".to_owned(),
            explanation: format!("写入失败：{err}。建议清理缓存或释放磁盘空间后重试。"),
            primary_fix: QuickFixAction::OpenStorageClean,
            secondary_fix: None,
        };
    }
    if is_win_lock_error(err) {
        return FailureDiagnosis {
            cause: RootCauseKind::DiskLockedOrFull,
            host: None,
            summary: "文件正被杀毒软件或其它程序占用".to_owned(),
            explanation: format!(
                "文件改名/删除被锁定（{err}），可降低并发写入压力或在杀毒扫描完成后重试。"
            ),
            primary_fix: QuickFixAction::LowerDiskPressureAndRetry,
            secondary_fix: None,
        };
    }
    FailureDiagnosis {
        cause: RootCauseKind::DiskLockedOrFull,
        host: None,
        summary: "本地磁盘读写出错".to_owned(),
        explanation: err.to_string(),
        primary_fix: QuickFixAction::LowerDiskPressureAndRetry,
        secondary_fix: None,
    }
}
