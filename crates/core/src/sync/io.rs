use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::OptionsSyncCategories;
use crate::fs::write_atomic;
use crate::instance::META_DIR;

use super::{FIRST_BACKUP_DIR, MAX_COMMAND_HISTORY_LINES, SyncError, io_err};

/// 绝不能跨版本强行同步的 `options.txt` 危险键（覆盖会导致旧版/新版实例崩或包顺序错乱）。
pub(super) fn is_forbidden_option_key(key: &str) -> bool {
    matches!(
        key,
        "version"
            | "resourcePacks"
            | "incompatibleResourcePacks"
            | "lastServer"
            | "overrideWidth"
            | "overrideHeight"
            | "tutorialStep"
            | "onboardAccessibility"
            | "fullscreenResolution"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OptionCategory {
    Keybinds,
    Audio,
    Video,
    Accessibility,
}

/// 用于空库首次自动种子采集的默认分类判断。
pub(super) fn classify_option_key(key: &str) -> Option<OptionCategory> {
    if is_forbidden_option_key(key) {
        return None;
    }
    if key.starts_with("key_") {
        return Some(OptionCategory::Keybinds);
    }
    if key.starts_with("soundCategory_")
        || matches!(key, "soundDevice" | "directionalAudio" | "showSubtitles")
    {
        return Some(OptionCategory::Audio);
    }
    if matches!(
        key,
        "fov"
            | "renderDistance"
            | "simulationDistance"
            | "entityDistanceScaling"
            | "maxFps"
            | "fullscreen"
            | "graphicsMode"
            | "guiScale"
            | "gamma"
            | "enableVsync"
            | "ao"
            | "biomeBlendRadius"
            | "mipmapLevels"
            | "particles"
            | "renderClouds"
            | "bobView"
            | "entityShadows"
            | "attackIndicator"
            | "fovEffectScale"
            | "screenEffectScale"
            | "darknessEffectScale"
            | "glintSpeed"
            | "glintStrength"
            | "prioritizeChunkUpdates"
    ) {
        return Some(OptionCategory::Video);
    }
    if key.starts_with("modelPart_")
        || matches!(
            key,
            "mainHand"
                | "lang"
                | "narrator"
                | "autoJump"
                | "toggleCrouch"
                | "toggleSprint"
                | "chatVisibility"
                | "chatColors"
                | "chatLinks"
                | "chatLinksPrompt"
                | "chatOpacity"
                | "chatLineSpacing"
                | "chatScale"
                | "chatWidth"
                | "chatHeightFocused"
                | "chatHeightUnfocused"
                | "textBackgroundOpacity"
                | "backgroundForChatOnly"
                | "highContrast"
                | "hideSplashTexts"
                | "damageTiltStrength"
                | "darkMojangStudiosBackground"
                | "forceUnicodeFont"
                | "mouseSensitivity"
                | "mouseWheelSensitivity"
                | "invertYMouse"
                | "rawMouseInput"
                | "operatorItemsTab"
        )
    {
        return Some(OptionCategory::Accessibility);
    }
    None
}

fn category_enabled(cat: OptionCategory, flags: OptionsSyncCategories) -> bool {
    match cat {
        OptionCategory::Keybinds => flags.keybinds,
        OptionCategory::Audio => flags.audio,
        OptionCategory::Video => flags.video,
        OptionCategory::Accessibility => flags.accessibility,
    }
}

pub(super) fn key_in_seed_categories(key: &str, flags: OptionsSyncCategories) -> bool {
    classify_option_key(key).is_some_and(|cat| category_enabled(cat, flags))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SyncPackManifest {
    #[serde(default)]
    pub(super) resource_packs: Vec<String>,
    #[serde(default)]
    pub(super) shader_packs: Vec<String>,
}

/// 读取 `options.txt` 中的所有 `key:value` 对（忽略空行和非法行）。
pub(super) fn read_options_map(path: &Path) -> BTreeMap<String, String> {
    let Ok(content) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let mut map = BTreeMap::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            if !key.is_empty() {
                map.insert(key.to_owned(), v.to_owned());
            }
        }
    }
    map
}

/// 将 `updates` 中满足 `predicate` 的键写入 `target` 的 `options.txt`（保留原有顺序与所有未同步键）。
pub(super) fn write_options_filtered<F>(
    target: &Path,
    updates: &BTreeMap<String, String>,
    predicate: F,
    overwrite_existing: bool,
) -> Result<usize, SyncError>
where
    F: Fn(&str) -> bool,
{
    let filtered: BTreeMap<&str, &str> = updates
        .iter()
        .filter(|(k, _)| !is_forbidden_option_key(k) && predicate(k))
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    if filtered.is_empty() {
        return Ok(0);
    }

    let existing_text = match std::fs::read_to_string(target) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(source) => {
            return Err(SyncError::Io {
                path: target.to_path_buf(),
                source,
            });
        }
    };

    let mut lines: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut changed = 0usize;

    for raw_line in existing_text.lines() {
        if let Some((k, old_val)) = raw_line.split_once(':') {
            let key = k.trim();
            if let Some(&new_val) = filtered.get(key) {
                seen.insert(key.to_owned());
                if overwrite_existing && old_val != new_val {
                    lines.push(format!("{key}:{new_val}"));
                    changed += 1;
                    continue;
                }
            }
        }
        lines.push(raw_line.to_owned());
    }

    for (key, new_val) in filtered {
        if !seen.contains(key) {
            lines.push(format!("{key}:{new_val}"));
            changed += 1;
        }
    }

    if changed == 0 {
        return Ok(0);
    }
    let mut output = lines.join("\n");
    output.push('\n');
    write_atomic(target, output.as_bytes())?;
    Ok(changed)
}

/// 读取 `command_history.txt`（保留非空行并保序去重，越新越靠后）。
pub(super) fn read_command_lines(path: &Path) -> Vec<String> {
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    dedupe_commands(content.lines().map(str::to_owned))
}

pub(super) fn dedupe_commands(lines: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in lines {
        let cleaned = raw.trim().replace(['\r', '\n'], "");
        if cleaned.is_empty() {
            continue;
        }
        out.retain(|existing| existing != &cleaned);
        out.push(cleaned);
    }
    if out.len() > MAX_COMMAND_HISTORY_LINES {
        let excess = out.len() - MAX_COMMAND_HISTORY_LINES;
        out.drain(0..excess);
    }
    out
}

pub(super) fn write_command_lines(path: &Path, lines: &[String]) -> Result<(), SyncError> {
    let cleaned = dedupe_commands(lines.iter().cloned());
    if cleaned.is_empty() {
        let _ = std::fs::remove_file(path);
        return Ok(());
    }
    let mut out = cleaned.join("\n");
    out.push('\n');
    write_atomic(path, out.as_bytes())?;
    Ok(())
}

/// 合并 `src` 的命令历史到 `dst`（保留最新顺序并去重）；返回新增条数。
pub(super) fn merge_command_files(src: &Path, dst: &Path) -> Result<usize, SyncError> {
    let src_lines = read_command_lines(src);
    if src_lines.is_empty() {
        return Ok(0);
    }
    let dst_lines = read_command_lines(dst);
    let dst_set: BTreeSet<&str> = dst_lines.iter().map(String::as_str).collect();
    let added = src_lines
        .iter()
        .filter(|line| !dst_set.contains(line.as_str()))
        .count();
    if added == 0 {
        return Ok(0);
    }
    let merged = dedupe_commands(dst_lines.into_iter().chain(src_lines));
    write_command_lines(dst, &merged)?;
    Ok(added)
}

pub(super) fn files_identical(a: &Path, b: &Path) -> bool {
    let (Ok(bytes_a), Ok(bytes_b)) = (std::fs::read(a), std::fs::read(b)) else {
        return false;
    };
    bytes_a == bytes_b
}

/// 首次修改实例的 `options.txt` / `servers.dat` / `hotbar.nbt` 前自动备份原始文件。
pub(super) fn ensure_first_backup(instance_dir: &Path, file_name: &str) -> Result<bool, SyncError> {
    let source = instance_dir.join(file_name);
    if !source.is_file() {
        return Ok(false);
    }
    let backup_path = instance_dir
        .join(META_DIR)
        .join(FIRST_BACKUP_DIR)
        .join(file_name);
    if backup_path.exists() {
        return Ok(false);
    }
    if let Some(parent) = backup_path.parent() {
        std::fs::create_dir_all(parent).map_err(io_err(parent))?;
    }
    std::fs::copy(&source, &backup_path).map_err(io_err(&backup_path))?;
    Ok(true)
}

pub(super) fn list_pack_entries(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                return None;
            }
            let meta = entry.metadata().ok()?;
            if meta.is_file() || meta.is_dir() {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    names.sort();
    names
}

pub(super) fn sync_pack_dir(
    shared_dir: &Path,
    instance_dir: &Path,
    subdir: &str,
    tracked: &mut Vec<String>,
) -> Result<usize, SyncError> {
    let shared_entries = list_pack_entries(shared_dir);
    let shared_set: BTreeSet<&str> = shared_entries.iter().map(String::as_str).collect();
    let dst_dir = instance_dir.join(subdir);
    let mut synced = 0usize;

    // 1. 仅移除之前由 Lumi 同步过、现在已从共享文件夹删掉的条目（绝不删玩家私有包）
    for old in tracked.iter() {
        if !shared_set.contains(old.as_str()) {
            let target = dst_dir.join(old);
            if target.is_dir() {
                let _ = std::fs::remove_dir_all(&target);
            } else if target.is_file() {
                let _ = std::fs::remove_file(&target);
            }
        }
    }

    let mut next_tracked = Vec::new();
    if !shared_entries.is_empty() {
        std::fs::create_dir_all(&dst_dir).map_err(io_err(&dst_dir))?;
    }
    for name in shared_entries {
        let src = shared_dir.join(&name);
        let dst = dst_dir.join(&name);
        let already_tracked = tracked.iter().any(|item| item == &name);
        // 如果实例里已经存在同名文件/目录但并非由同步放进去的，不强制覆写，保护玩家自定义版本
        if dst.exists() && !already_tracked {
            continue;
        }
        if needs_pack_refresh(&src, &dst) {
            if dst.is_dir() {
                let _ = std::fs::remove_dir_all(&dst);
            } else if dst.is_file() {
                let _ = std::fs::remove_file(&dst);
            }
            link_or_copy_entry(&src, &dst)?;
            synced += 1;
        }
        next_tracked.push(name);
    }

    *tracked = next_tracked;
    Ok(synced)
}

pub(super) fn needs_pack_refresh(src: &Path, dst: &Path) -> bool {
    let Ok(src_meta) = std::fs::metadata(src) else {
        return false;
    };
    let Ok(dst_meta) = std::fs::metadata(dst) else {
        return true;
    };
    if src_meta.is_dir() != dst_meta.is_dir() {
        return true;
    }
    if src_meta.is_file() {
        if src_meta.len() != dst_meta.len() {
            return true;
        }
        if let (Ok(sm), Ok(dm)) = (src_meta.modified(), dst_meta.modified()) {
            return sm != dm;
        }
    }
    false
}

pub(super) fn link_or_copy_entry(src: &Path, dst: &Path) -> Result<(), SyncError> {
    let meta = std::fs::metadata(src).map_err(io_err(src))?;
    if meta.is_file() {
        if std::fs::hard_link(src, dst).is_ok() {
            return Ok(());
        }
        std::fs::copy(src, dst).map_err(io_err(dst))?;
        return Ok(());
    }
    if meta.is_dir() {
        copy_dir_recursive(src, dst)?;
    }
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), SyncError> {
    std::fs::create_dir_all(dst).map_err(io_err(dst))?;
    for entry in std::fs::read_dir(src).map_err(io_err(src))?.flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if meta.is_file() && std::fs::hard_link(&from, &to).is_err() {
            std::fs::copy(&from, &to).map_err(io_err(&to))?;
        }
    }
    Ok(())
}
