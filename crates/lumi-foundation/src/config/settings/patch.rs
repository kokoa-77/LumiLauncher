//! 设置补丁：界面只交「改了哪几项」，在后端手里最新的那份上合并。
//!
//! 补丁是设置 JSON 的一部分（字段名和 [`Settings`] 序列化出来的一样，驼峰）：
//! - 对象逐层合并；别的值（字符串、数字、数组、`null`）整个换掉，`null` 就是清空这一项；
//! - 设置里没有的字段、类型不对的值，整个补丁不收；
//! - [`PROTECTED`] 里的几项只能由后端专门的命令改（它们要弹系统窗口选文件夹、搬文件），补丁里带了就整个不收。

use serde_json::{Map, Value};

use super::Settings;
use super::store::SettingsError;

/// 只能由专门的命令改的字段：（补丁里的路径，给人看的名字）
pub const PROTECTED: &[(&str, &str)] = &[
    ("game.directory", "游戏目录"),
    ("download.claimFolder", "补件文件夹"),
    ("worlds.backupDir", "世界备份目录"),
];

impl Settings {
    /// 把界面交来的补丁合并到这份设置上，返回合并后的设置（还没规范化，存的时候统一规范化）。
    /// 要在设置的锁里用：见 [`super::SettingsStore::update`]。
    pub fn patched(&self, patch: &Value) -> Result<Settings, SettingsError> {
        apply(self, patch)
    }
}

/// 把补丁合并到 `current` 上，返回合并后的设置（还没规范化）。
fn apply(current: &Settings, patch: &Value) -> Result<Settings, SettingsError> {
    let Value::Object(patch) = patch else {
        return Err(SettingsError::InvalidPatch("补丁不是一个对象".to_owned()));
    };
    let mut merged = serde_json::to_value(current)
        .map_err(|e| SettingsError::InvalidPatch(format!("读不了现在的设置：{e}")))?;
    let Value::Object(base) = &mut merged else {
        return Err(SettingsError::InvalidPatch(
            "现在的设置不是一个对象".to_owned(),
        ));
    };
    merge(base, patch, "")?;
    serde_json::from_value(merged).map_err(|e| SettingsError::InvalidPatch(e.to_string()))
}

fn merge(
    base: &mut Map<String, Value>,
    patch: &Map<String, Value>,
    at: &str,
) -> Result<(), SettingsError> {
    for (key, value) in patch {
        let path = if at.is_empty() {
            key.clone()
        } else {
            format!("{at}.{key}")
        };
        if let Some(field) = protected_under(&path) {
            return Err(SettingsError::Protected { field });
        }
        let Some(slot) = base.get_mut(key) else {
            return Err(SettingsError::InvalidPatch(format!(
                "设置里没有「{path}」这一项"
            )));
        };
        match (slot, value) {
            (Value::Object(inner), Value::Object(sub)) => merge(inner, sub, &path)?,
            (slot, value) => {
                // 整个换掉一层对象时，里面的专管字段也跟着被换了
                let prefix = format!("{path}.");
                if let Some((_, field)) = PROTECTED.iter().find(|(p, _)| p.starts_with(&prefix)) {
                    return Err(SettingsError::Protected { field });
                }
                *slot = value.clone();
            }
        }
    }
    Ok(())
}

/// `path` 本身是专管字段时返回它的名字
fn protected_under(path: &str) -> Option<&'static str> {
    PROTECTED
        .iter()
        .find(|(p, _)| *p == path)
        .map(|(_, field)| *field)
}
