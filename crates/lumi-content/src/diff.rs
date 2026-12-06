//! 联机同步台：双实例模组差异比对与「场景模组预设」（单人实验室 ↔ 多人生存服一键合规切换）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use lumi_foundation::fs::{read_json, safe_join, write_json_atomic};
use lumi_foundation::now_millis;
use lumi_foundation::paths::META_DIR;
use lumi_instance::InstanceConfig;

const DISABLED_SUFFIX: &str = ".disabled";
const PRESETS_FILE: &str = "mod-presets.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ModDiffKind {
    Matched,
    VersionDiff,
    OnlyLeft,
    OnlyRight,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ModDiffEntry {
    pub key: String,
    pub kind: ModDiffKind,
    pub left_file: Option<String>,
    pub right_file: Option<String>,
    pub left_enabled: Option<bool>,
    pub right_enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ModDiffReport {
    pub left_count: u32,
    pub right_count: u32,
    pub matched: u32,
    pub version_diff: u32,
    pub only_left: u32,
    pub only_right: u32,
    pub entries: Vec<ModDiffEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ModPreset {
    pub id: String,
    pub name: String,
    pub description: String,
    /// 记录处于启用状态的模组基础文件名（不含 `.disabled` 后缀）。
    pub enabled_files: Vec<String>,
    pub updated_at_ms: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PresetApplyReport {
    pub enabled_count: u32,
    pub disabled_count: u32,
    pub missing_files: Vec<String>,
}

/// 从模组文件名提取用于跨版本对齐的规范化模组键（去掉 `.disabled`/`.jar` 及尾部版本号）。
pub fn normalize_mod_stem(file_name: &str) -> String {
    let lower = crate::mod_scan::normalize_mod_stem(file_name);

    // 截断首个 `-<数字>` / `+<数字>` / `_<数字>` 版本段，保留模组主名
    let bytes = lower.as_bytes();
    for i in 1..bytes.len().saturating_sub(1) {
        if matches!(bytes[i], b'-' | b'_' | b'+') && bytes[i + 1].is_ascii_digit() {
            let prefix = &lower[..i];
            if !prefix.is_empty() {
                return prefix.trim_end_matches(['-', '_', '+']).to_owned();
            }
        }
    }
    lower
}

fn scan_mods(instance_dir: &Path, config: &InstanceConfig) -> Vec<(String, String, bool)> {
    let mut out: Vec<(String, String, bool)> =
        crate::mod_scan::ModInventory::scan(instance_dir, config)
            .files
            .into_iter()
            .map(|item| {
                let (base_rel, enabled) = crate::mod_scan::strip_disabled_suffix(&item.rel_path);
                let base = base_rel.to_owned();
                let key = normalize_mod_stem(&base);
                (key, base, enabled)
            })
            .collect();
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

/// 比对两个实例的 `mods/` 差异：标出完全一致、版本差异、仅左侧拥有与仅右侧拥有。
pub fn compare_instance_mods(
    left_dir: &Path,
    left_config: &InstanceConfig,
    right_dir: &Path,
    right_config: &InstanceConfig,
) -> Result<ModDiffReport, io::Error> {
    let left_list = scan_mods(left_dir, left_config);
    let right_list = scan_mods(right_dir, right_config);

    let mut left_map: BTreeMap<String, (String, bool)> = BTreeMap::new();
    for (k, f, en) in &left_list {
        left_map.insert(k.clone(), (f.clone(), *en));
    }
    let mut right_map: BTreeMap<String, (String, bool)> = BTreeMap::new();
    for (k, f, en) in &right_list {
        right_map.insert(k.clone(), (f.clone(), *en));
    }

    let mut all_keys: Vec<String> = left_map
        .keys()
        .chain(right_map.keys())
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    all_keys.sort();

    let mut entries = Vec::with_capacity(all_keys.len());
    let (mut matched, mut version_diff, mut only_left, mut only_right) = (0u32, 0u32, 0u32, 0u32);

    for key in all_keys {
        match (left_map.get(&key), right_map.get(&key)) {
            (Some((lf, le)), Some((rf, re))) => {
                let kind = if lf.eq_ignore_ascii_case(rf) {
                    matched += 1;
                    ModDiffKind::Matched
                } else {
                    version_diff += 1;
                    ModDiffKind::VersionDiff
                };
                entries.push(ModDiffEntry {
                    key,
                    kind,
                    left_file: Some(lf.clone()),
                    right_file: Some(rf.clone()),
                    left_enabled: Some(*le),
                    right_enabled: Some(*re),
                });
            }
            (Some((lf, le)), None) => {
                only_left += 1;
                entries.push(ModDiffEntry {
                    key,
                    kind: ModDiffKind::OnlyLeft,
                    left_file: Some(lf.clone()),
                    right_file: None,
                    left_enabled: Some(*le),
                    right_enabled: None,
                });
            }
            (None, Some((rf, re))) => {
                only_right += 1;
                entries.push(ModDiffEntry {
                    key,
                    kind: ModDiffKind::OnlyRight,
                    left_file: None,
                    right_file: Some(rf.clone()),
                    left_enabled: None,
                    right_enabled: Some(*re),
                });
            }
            (None, None) => {}
        }
    }

    // 差异项排在最前面，方便一眼排查进服问题
    let rank = |k: ModDiffKind| match k {
        ModDiffKind::VersionDiff => 0u8,
        ModDiffKind::OnlyRight => 1,
        ModDiffKind::OnlyLeft => 2,
        ModDiffKind::Matched => 3,
    };
    entries.sort_by(|a, b| {
        rank(a.kind)
            .cmp(&rank(b.kind))
            .then_with(|| a.key.cmp(&b.key))
    });

    Ok(ModDiffReport {
        left_count: u32::try_from(left_list.len()).unwrap_or(u32::MAX),
        right_count: u32::try_from(right_list.len()).unwrap_or(u32::MAX),
        matched,
        version_diff,
        only_left,
        only_right,
        entries,
    })
}

fn presets_path(instance_dir: &Path) -> std::path::PathBuf {
    instance_dir.join(META_DIR).join(PRESETS_FILE)
}

pub fn list_presets(instance_dir: &Path) -> Vec<ModPreset> {
    read_json::<Vec<ModPreset>>(&presets_path(instance_dir))
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// 将实例当前处于启用状态的模组列表保存为一个命名场景预设（如「单人实验室」/「纯净生存服」）。
pub fn save_preset(
    instance_dir: &Path,
    config: &InstanceConfig,
    name: &str,
    description: &str,
) -> Result<ModPreset, io::Error> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 48 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "预设名称不能为空且不超过 48 个字符",
        ));
    }

    let enabled_files: Vec<String> = scan_mods(instance_dir, config)
        .into_iter()
        .filter(|(_, _, enabled)| *enabled)
        .map(|(_, base, _)| base)
        .collect();

    let mut presets = list_presets(instance_dir);
    let preset = ModPreset {
        id: Uuid::new_v4().simple().to_string(),
        name: trimmed.to_owned(),
        description: description.trim().to_owned(),
        enabled_files,
        updated_at_ms: now_millis() as f64,
    };
    presets.push(preset.clone());
    write_json_atomic(&presets_path(instance_dir), &presets)
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(preset)
}

/// 一键应用指定场景预设：只启用预设清单内的模组，其余 `.jar` 自动安全停用为 `.jar.disabled`。
pub fn apply_preset(
    instance_dir: &Path,
    config: &InstanceConfig,
    preset_id: &str,
) -> Result<PresetApplyReport, io::Error> {
    let presets = list_presets(instance_dir);
    let preset = presets
        .into_iter()
        .find(|p| p.id == preset_id)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "找不到指定的模组场景预设"))?;

    let want: HashSet<String> = preset
        .enabled_files
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let mods_dir = instance_dir.join("mods");

    let current = scan_mods(instance_dir, config);
    let mut present_lower: HashMap<String, (String, bool)> = HashMap::new();
    for (_, base, enabled) in current {
        present_lower.insert(base.to_ascii_lowercase(), (base, enabled));
    }

    let mut enabled_count = 0u32;
    let mut disabled_count = 0u32;

    for (lower, (base, is_enabled)) in &present_lower {
        let should_enable = want.contains(lower);
        if should_enable == *is_enabled {
            continue;
        }
        let from_name = if *is_enabled {
            base.clone()
        } else {
            format!("{base}{DISABLED_SUFFIX}")
        };
        let to_name = if should_enable {
            base.clone()
        } else {
            format!("{base}{DISABLED_SUFFIX}")
        };
        let from_path = safe_join(&mods_dir, &from_name)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        let to_path = safe_join(&mods_dir, &to_name)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        if !to_path.exists() {
            fs::rename(&from_path, &to_path)?;
            if should_enable {
                enabled_count += 1;
            } else {
                disabled_count += 1;
            }
        }
    }

    let missing_files: Vec<String> = preset
        .enabled_files
        .into_iter()
        .filter(|f| !present_lower.contains_key(&f.to_ascii_lowercase()))
        .collect();

    Ok(PresetApplyReport {
        enabled_count,
        disabled_count,
        missing_files,
    })
}

pub fn delete_preset(instance_dir: &Path, preset_id: &str) -> Result<bool, io::Error> {
    let mut presets = list_presets(instance_dir);
    let before = presets.len();
    presets.retain(|p| p.id != preset_id);
    if presets.len() == before {
        return Ok(false);
    }
    write_json_atomic(&presets_path(instance_dir), &presets)
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn cfg() -> InstanceConfig {
        InstanceConfig::new("t", "1.20.1", None)
    }

    #[test]
    fn compares_mods_across_two_instances_and_switches_presets() {
        let dir = TempDir::new().unwrap();
        let left = dir.path().join("left");
        let right = dir.path().join("right");
        fs::create_dir_all(left.join("mods")).unwrap();
        fs::create_dir_all(right.join("mods")).unwrap();

        fs::write(left.join("mods/sodium-0.6.0.jar"), b"a").unwrap();
        fs::write(left.join("mods/litematica-printer-1.0.jar"), b"b").unwrap();
        fs::write(right.join("mods/sodium-0.6.1.jar"), b"a2").unwrap();
        fs::write(right.join("mods/carpet-1.4.jar"), b"c").unwrap();

        let diff = compare_instance_mods(&left, &cfg(), &right, &cfg()).unwrap();
        assert_eq!(diff.version_diff, 1);
        assert_eq!(diff.only_left, 1);
        assert_eq!(diff.only_right, 1);

        // 保存单人全开预设，再关掉 printer 后保存多人合规预设，验证一键切换
        let solo = save_preset(&left, &cfg(), "单人实验室", "全开").unwrap();
        fs::rename(
            left.join("mods/litematica-printer-1.0.jar"),
            left.join("mods/litematica-printer-1.0.jar.disabled"),
        )
        .unwrap();
        let smp = save_preset(&left, &cfg(), "纯净生存服", "禁用打印机").unwrap();

        let rep1 = apply_preset(&left, &cfg(), &solo.id).unwrap();
        assert_eq!(rep1.enabled_count, 1);
        assert!(left.join("mods/litematica-printer-1.0.jar").is_file());

        let rep2 = apply_preset(&left, &cfg(), &smp.id).unwrap();
        assert_eq!(rep2.disabled_count, 1);
        assert!(
            left.join("mods/litematica-printer-1.0.jar.disabled")
                .is_file()
        );
    }
}
