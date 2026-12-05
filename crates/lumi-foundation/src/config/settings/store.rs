use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use crate::fs::{AtomicWriteError, ReadJsonError, read_json, write_json_atomic};
use crate::now_millis;

use serde::{Deserialize, Serialize};

use super::{DEFAULT_CONCURRENCY, Settings, patch};

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("读取设置失败")]
    Read(#[from] ReadJsonError),
    #[error("保存设置失败")]
    Write(#[from] AtomicWriteError),
    /// 补丁里带了只能由专门的命令改的字段（见 [`patch::PROTECTED`]）
    #[error("「{field}」只能用它旁边的「更改」按钮改")]
    Protected { field: &'static str },
    /// 补丁里有设置里没有的字段，或者值的类型不对
    #[error("设置格式不对：{0}")]
    InvalidPatch(String),
}

/// 设置和它的版本号。版本号每成功改一次加 1，只在这次运行里有效；
/// 界面收到比手里旧的就丢掉，免得后到的旧消息盖掉新的。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SettingsSnapshot {
    pub revision: u32,
    pub settings: Settings,
}

/// 一次修改的结果
#[derive(Debug, Clone)]
pub struct SettingsUpdate<T> {
    /// 改之前的设置（调用方据此判断要不要重建代理、撤回显卡设置这类副作用）
    pub previous: Settings,
    /// 改之后的设置和版本号；没变时就是原来那份
    pub current: SettingsSnapshot,
    /// 真的变了（没变时不写文件、版本号不加）
    pub changed: bool,
    /// 修改函数自己的返回值
    pub output: T,
}

/// 旧格式 → 新格式：
/// - 如果旧文件只写了 `game.releaseWebviewWhilePlaying: true` 而没有 `game.afterLaunch`，
///   平滑迁移为 `game.afterLaunch = "release"`；
/// - 如果旧文件未写 `download.concurrencyMode`：曾改过 `maxConcurrency != 32` 则保留为 `manual`，
///   否则迁为 `auto`；移除已废弃的 `download.source`。
pub(super) fn migrate(mut value: serde_json::Value) -> serde_json::Value {
    if let Some(game) = value.get_mut("game").and_then(|v| v.as_object_mut())
        && !game.contains_key("afterLaunch")
        && game
            .get("releaseWebviewWhilePlaying")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    {
        game.insert(
            "afterLaunch".to_owned(),
            serde_json::Value::String("release".to_owned()),
        );
    }
    if let Some(download) = value.get_mut("download").and_then(|v| v.as_object_mut()) {
        download.remove("source");
        if !download.contains_key("concurrencyMode") {
            let max_conc = download
                .get("maxConcurrency")
                .and_then(serde_json::Value::as_u64);
            let mode = match max_conc {
                Some(n) if n != u64::from(DEFAULT_CONCURRENCY) => "manual",
                _ => "auto",
            };
            download.insert(
                "concurrencyMode".to_owned(),
                serde_json::Value::String(mode.to_owned()),
            );
        }
    }
    value
}

/// 把文件里的值叠到默认设置上：文件里缺的字段用默认值补齐（老版本的设置文件不会因为新增字段而失效）。
/// 在这里补默认值，而不是给结构体加 `#[serde(default)]`，这样前端类型里的字段都是必填的。
pub(super) fn with_defaults(value: serde_json::Value) -> Result<Settings, serde_json::Error> {
    let mut merged = serde_json::to_value(Settings::default())?;
    merge_json(&mut merged, value);
    serde_json::from_value(merged)
}

fn merge_json(base: &mut serde_json::Value, overlay: serde_json::Value) {
    match (base, overlay) {
        (serde_json::Value::Object(base), serde_json::Value::Object(overlay)) => {
            for (key, value) in overlay {
                match base.get_mut(&key) {
                    Some(existing) => merge_json(existing, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (base, overlay) => *base = overlay,
    }
}

/// 设置的读写入口，内存里缓存一份，写入时同时落盘。
///
/// 改设置只有两条路，都在同一把锁里「读最新 → 改 → 存」，不会互相冲掉：
/// - [`Self::update`]：后端自己改（换目录、一键修复……）；
/// - [`Self::patch`]：界面交来的「改了哪几项」。
pub struct SettingsStore {
    path: PathBuf,
    cached: Mutex<Cached>,
}

struct Cached {
    settings: Settings,
    revision: u32,
}

impl Cached {
    fn snapshot(&self) -> SettingsSnapshot {
        SettingsSnapshot {
            revision: self.revision,
            settings: self.settings.clone(),
        }
    }
}

impl SettingsStore {
    /// 打开（或初始化）设置文件。损坏的文件会被备份并重置为默认值。
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let settings = load_or_recover(&path);
        Self {
            path,
            cached: Mutex::new(Cached {
                settings,
                revision: 0,
            }),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock(&self) -> MutexGuard<'_, Cached> {
        self.cached.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self) -> Settings {
        self.lock().settings.clone()
    }

    /// 设置和它的版本号
    pub fn snapshot(&self) -> SettingsSnapshot {
        self.lock().snapshot()
    }

    /// 在最新的设置上改：一把锁里「读 → 改 → 规范化 → 存」。`change` 返回错误时什么都不改；
    /// 改完和原来一样时不写文件、版本号不加；保存失败时内存里的值和版本号保持不变。
    pub fn update<T, E>(
        &self,
        change: impl FnOnce(&mut Settings) -> Result<T, E>,
    ) -> Result<SettingsUpdate<T>, E>
    where
        E: From<SettingsError>,
    {
        let mut cached = self.lock();
        let previous = cached.settings.clone();
        let mut next = previous.clone();
        let output = change(&mut next)?;
        let next = next.normalized();
        if next == previous {
            return Ok(SettingsUpdate {
                previous,
                current: cached.snapshot(),
                changed: false,
                output,
            });
        }
        write_json_atomic(&self.path, &next).map_err(SettingsError::from)?;
        cached.settings = next;
        cached.revision = cached.revision.saturating_add(1);
        tracing::info!(path = %self.path.display(), revision = cached.revision, "设置已保存");
        Ok(SettingsUpdate {
            previous,
            current: cached.snapshot(),
            changed: true,
            output,
        })
    }

    /// 合并界面交来的补丁（只含改了的那几项，见 [`patch`]）。带了专管字段、有不认识的字段时整个不收。
    pub fn patch(&self, patch: &serde_json::Value) -> Result<SettingsUpdate<()>, SettingsError> {
        self.update(|current| {
            *current = patch::apply(current, patch)?;
            Ok(())
        })
    }

    /// 整体替换并保存，返回规范化后的设置。保存失败时内存里的值保持不变。
    pub fn set(&self, settings: Settings) -> Result<Settings, SettingsError> {
        self.update(|current| {
            *current = settings;
            Ok::<_, SettingsError>(())
        })
        .map(|done| done.current.settings)
    }
}

fn load_or_recover(path: &Path) -> Settings {
    match read_json::<serde_json::Value>(path) {
        Ok(None) => Settings::default(),
        Ok(Some(value)) => match with_defaults(migrate(value)) {
            Ok(settings) => settings.normalized(),
            Err(error) => {
                backup_corrupt(path, &error.to_string());
                Settings::default()
            }
        },
        Err(ReadJsonError::Parse { source, .. }) => {
            backup_corrupt(path, &source.to_string());
            Settings::default()
        }
        Err(error @ ReadJsonError::Io { .. }) => {
            tracing::error!(path = %path.display(), error = %error, "读取设置失败，本次使用默认设置");
            Settings::default()
        }
    }
}

fn backup_corrupt(path: &Path, reason: &str) {
    let backup = path.with_file_name(format!(
        "{}.corrupt-{}",
        path.file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default(),
        now_millis()
    ));
    match std::fs::rename(path, &backup) {
        Ok(()) => tracing::warn!(
            path = %path.display(),
            backup = %backup.display(),
            reason,
            "设置文件已损坏，已备份并恢复默认设置"
        ),
        Err(error) => tracing::error!(
            path = %path.display(),
            error = %error,
            reason,
            "设置文件已损坏，备份失败，本次使用默认设置"
        ),
    }
}
