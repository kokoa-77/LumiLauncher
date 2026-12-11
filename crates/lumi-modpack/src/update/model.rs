use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use super::super::ModpackError;
use super::super::plan::{PackFormat, PackPlan, PlannedFile};
use lumi_content::claim::ManualFile;
use lumi_content::detail::BodyFormat;
use lumi_foundation::fs::safe_join;
use lumi_install::{InstallPhase, LoaderProgress};
use lumi_instance::{self as instance, LoaderRef, PackSource};
use lumi_meta::patches::InstancePatches;
use lumi_net::{DownloadProgress, to_hex};

/// 整合包基线清单文件名（`instances/<id>/Lumi/pack-origin.json`）。
pub const ORIGIN_FILE: &str = "pack-origin.json";
/// 整合包更新回滚记录文件名（`instances/<id>/Lumi/pack-rollback.json`）。
pub const ROLLBACK_FILE: &str = "pack-rollback.json";
pub(super) const MANIFEST_FORMAT: u32 = 1;
pub(super) const CONTENT_DIRS: &[&str] = &["mods", "resourcepacks", "shaderpacks"];

/// 整合包基线清单：记录某个版本整合包放入实例的全部文件与 SHA-1，供下次三方比对。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackOriginManifest {
    pub format_version: u32,
    pub kind: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<String>,
    /// 规范化相对路径（`/` 分隔）→ 小写 40 位 SHA-1
    pub files: BTreeMap<String, String>,
}

/// 单个文件的回滚记录（对应 [`ContentStore`] 中的对象）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackFile {
    pub path: String,
    pub sha1: String,
}

/// 一次整合包更新的完整回滚记录（`Lumi/pack-rollback.json`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackRollbackRecord {
    pub format_version: u32,
    pub created_at: f64,
    pub from_pack_name: String,
    pub from_pack_version: String,
    pub to_pack_version: String,
    pub prev_game_version: String,
    pub prev_loader: Option<LoaderRef>,
    pub prev_version_id: String,
    pub prev_source: Option<PackSource>,
    pub prev_recommended_memory_mb: Option<u32>,
    pub prev_origin: Option<PackOriginManifest>,
    pub prev_patches: Option<InstancePatches>,
    /// 更新前已存在、被覆盖或移除的文件（回滚时从 ContentStore 恢复）
    pub restored_files: Vec<RollbackFile>,
    /// 本次更新新写入的文件（回滚时从实例移入 ContentStore 以清除且不丢数据）
    pub added_files: Vec<RollbackFile>,
    /// 事务进行中标记：写盘开始前置为 `true`，全部元数据落盘后置为 `false`。
    /// 若中途失败或进程异常退出，下次启动或启动游戏前将自动按本记录无损回滚。
    #[serde(default)]
    pub in_progress: bool,
}

/// 供界面展示的回滚摘要信息。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PackRollbackSummary {
    pub from_version: String,
    pub to_version: String,
    pub created_at: f64,
}

/// 文件在三方比对中的分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum PackDiffKind {
    /// 新版整合包新增的文件
    Added,
    /// 旧基线文件未改过且新版已更新
    Updated,
    /// 旧基线文件未改过且新版已移除
    Removed,
    /// 玩家自加的模组/材质/光影（原样保留）
    PlayerAdded,
    /// 玩家修改过的配置或文件（默认保留，可选覆盖）
    PlayerModified,
}

/// 文件所属内容类别，便于前端分组与图标展示。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum PackFileCategory {
    Mod,
    ResourcePack,
    Shader,
    Config,
    Other,
}

/// 单条三方比对差异项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PackDiffItem {
    pub path: String,
    pub kind: PackDiffKind,
    pub category: PackFileCategory,
    /// 该项在新版中存在更新版本（用于 `PlayerModified` 勾选覆盖时判断是否会被覆盖）
    pub has_target: bool,
    /// CurseForge 作者禁止第三方下载、需手动补件
    pub manual: bool,
}

/// 更新预览（展示给玩家确认）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PackUpdatePreview {
    pub instance_id: String,
    pub instance_name: String,
    pub pack_name: String,
    pub format: PackFormat,
    pub current_pack_version: Option<String>,
    pub target_pack_version: String,
    pub current_game_version: String,
    pub target_game_version: String,
    pub current_loader: Option<LoaderRef>,
    pub target_loader: Option<LoaderRef>,
    pub changelog: Option<String>,
    pub changelog_format: BodyFormat,
    pub added_count: u32,
    pub updated_count: u32,
    pub removed_count: u32,
    pub unchanged_count: u32,
    pub player_added_count: u32,
    pub player_modified_count: u32,
    pub manual_files: Vec<ManualFile>,
    pub download_bytes: f64,
    pub has_origin_baseline: bool,
    pub mc_version_changed: bool,
    pub loader_changed: bool,
    pub is_downgrade: bool,
    pub has_worlds: bool,
    pub items: Vec<PackDiffItem>,
}

/// 更新执行选项。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PackUpdateOptions {
    /// 是否覆盖玩家改过的配置文件（默认 false，保留玩家修改）
    #[serde(default)]
    pub overwrite_modified_configs: bool,
}

/// 更新执行进度。
#[derive(Debug, Clone)]
pub enum PackUpdateProgress {
    Loader(LoaderProgress),
    Game(InstallPhase, DownloadProgress),
    Files(DownloadProgress),
    WaitingManual(u32),
    Overrides,
    Applying,
}

/// 更新执行结果摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PackUpdateOutcome {
    pub instance_id: String,
    pub from_version: String,
    pub to_version: String,
    pub added: u32,
    pub updated: u32,
    pub removed: u32,
    pub preserved_player_added: u32,
    pub preserved_player_modified: u32,
    pub overwritten_modified: u32,
    pub skipped_manual: u32,
}

/// 回滚结果摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PackRollbackOutcome {
    pub instance_id: String,
    pub restored_version: String,
    pub reverted_from: String,
    pub restored_files: u32,
    pub removed_files: u32,
}

#[derive(Debug, Clone)]
pub(super) enum TargetSource {
    Download(PlannedFile),
    Manual(ManualFile),
    Override { entry_name: String },
}

#[derive(Debug, Clone)]
pub(super) struct TargetFile {
    pub(super) rel_path: String,
    pub(super) sha1: String,
    pub(super) source: TargetSource,
    pub(super) size: Option<u64>,
    pub(super) keep_disabled: bool,
}

#[derive(Debug, Clone)]
pub(super) enum PlannedOp {
    Install(TargetFile),
    Update {
        disk_path: String,
        target: TargetFile,
    },
    Remove {
        disk_path: String,
    },
    /// 玩家修改过的条目：仅当用户勾选 `overwrite_modified_configs` 且存在目标文件时才覆盖
    ModifiedConflict {
        disk_path: Option<String>,
        target: Option<TargetFile>,
    },
}

/// 已完成三方比对的整合包更新计划（缓存在后端等待用户确认执行）。
#[derive(Debug, Clone)]
pub struct PackUpdatePlan {
    pub preview: PackUpdatePreview,
    pub target_plan: PackPlan,
    /// 若整合包是从在线平台下载到临时目录的，记录该目录以便完成或放弃时清理
    pub temp_pack_dir: Option<PathBuf>,
    pub(super) ops: Vec<PlannedOp>,
    pub(super) target_origin: PackOriginManifest,
}

/// 规范化实例内相对路径（统一 `/`、去除 `.` 与多余分隔符）。
pub(crate) fn normalize_rel(path: &str) -> String {
    path.split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .collect::<Vec<_>>()
        .join("/")
}

pub(super) fn walk_rel_files_sync(root: &Path) -> Vec<String> {
    fn visit(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                visit(base, &path, out);
            } else if ft.is_file()
                && let Ok(rel) = path.strip_prefix(base)
            {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    if root.is_dir() {
        visit(root, root, &mut out);
    }
    out.sort();
    out
}

/// `saves/`（玩家存档）与 `Lumi/`（启动器元数据）在整合包更新中无条件受保护。
pub(super) fn is_protected_path(norm: &str) -> bool {
    let Some(first) = norm.split('/').next() else {
        return true;
    };
    first.eq_ignore_ascii_case("saves") || instance::is_meta_dir(first)
}

pub(super) fn categorize(norm: &str) -> PackFileCategory {
    let first = norm.split('/').next().unwrap_or("");
    if first.eq_ignore_ascii_case("mods") {
        PackFileCategory::Mod
    } else if first.eq_ignore_ascii_case("resourcepacks") {
        PackFileCategory::ResourcePack
    } else if first.eq_ignore_ascii_case("shaderpacks") {
        PackFileCategory::Shader
    } else if first.eq_ignore_ascii_case("config")
        || first.eq_ignore_ascii_case("defaultconfigs")
        || first.eq_ignore_ascii_case("kubejs")
        || norm.eq_ignore_ascii_case("options.txt")
        || norm.eq_ignore_ascii_case("servers.dat")
    {
        PackFileCategory::Config
    } else {
        PackFileCategory::Other
    }
}

pub(super) fn normalize_mod_stem(rel_path: &str) -> Option<String> {
    let fname = rel_path.rsplit('/').next()?;
    let without_disabled = fname
        .strip_suffix(".disabled")
        .or_else(|| fname.strip_suffix(".DISABLED"))
        .unwrap_or(fname);
    let stem = without_disabled
        .strip_suffix(".jar")
        .or_else(|| without_disabled.strip_suffix(".JAR"))?;
    let bytes = stem.as_bytes();
    let mut cut = stem.len();
    for i in 1..bytes.len().saturating_sub(1) {
        if matches!(bytes[i], b'-' | b'_' | b'+') {
            let next = bytes[i + 1];
            let next2 = bytes.get(i + 2).copied();
            let rest = &bytes[i + 1..];
            let looks_like_mc = rest.len() >= 3
                && rest[..2].eq_ignore_ascii_case(b"mc")
                && rest[2].is_ascii_digit();
            let looks_like_ver = next.is_ascii_digit()
                || (matches!(next, b'v' | b'V') && next2.is_some_and(|b| b.is_ascii_digit()))
                || looks_like_mc;
            if looks_like_ver {
                cut = i;
                break;
            }
        }
    }
    let normalized = stem[..cut]
        .trim_end_matches(['-', '_', '+'])
        .to_ascii_lowercase();
    (!normalized.is_empty()).then_some(normalized)
}

pub(super) fn category_rank(category: PackFileCategory) -> u8 {
    match category {
        PackFileCategory::Mod => 0,
        PackFileCategory::Shader => 1,
        PackFileCategory::ResourcePack => 2,
        PackFileCategory::Config => 3,
        PackFileCategory::Other => 4,
    }
}

pub(super) fn diff_rank(kind: PackDiffKind) -> u8 {
    match kind {
        PackDiffKind::Updated => 0,
        PackDiffKind::Added => 1,
        PackDiffKind::Removed => 2,
        PackDiffKind::PlayerModified => 3,
        PackDiffKind::PlayerAdded => 4,
    }
}

pub(super) fn record_transfer_cost(
    tf: &TargetFile,
    download_bytes: &mut u64,
    manual_needed: &mut Vec<ManualFile>,
) {
    match &tf.source {
        TargetSource::Download(_) => {
            *download_bytes = download_bytes.saturating_add(tf.size.unwrap_or(0));
        }
        TargetSource::Manual(m) => {
            manual_needed.push(m.clone());
        }
        TargetSource::Override { .. } => {}
    }
}

pub(super) struct DiskProbe {
    pub(super) disk_rel: String,
    pub(super) sha1: String,
    pub(super) via_disabled: bool,
}

pub(super) fn probe_disk_file(
    inst_dir: &Path,
    rel: &str,
) -> Result<Option<DiskProbe>, ModpackError> {
    let abs = safe_join(inst_dir, rel)?;
    if abs.is_file() {
        let sha1 = sha1_file_sync(&abs)?;
        return Ok(Some(DiskProbe {
            disk_rel: rel.to_owned(),
            sha1,
            via_disabled: false,
        }));
    }
    // 若是 mods/ 下的文件，再检查是否被玩家停用成 `.disabled`
    if categorize(rel) == PackFileCategory::Mod && !rel.ends_with(".disabled") {
        let disabled_rel = format!("{rel}.disabled");
        let disabled_abs = safe_join(inst_dir, &disabled_rel)?;
        if disabled_abs.is_file() {
            let sha1 = sha1_file_sync(&disabled_abs)?;
            return Ok(Some(DiskProbe {
                disk_rel: disabled_rel,
                sha1,
                via_disabled: true,
            }));
        }
    }
    Ok(None)
}

pub(super) fn sha1_file_sync(path: &Path) -> Result<String, ModpackError> {
    let mut file = std::fs::File::open(path).map_err(|source| ModpackError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|source| ModpackError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(to_hex(&hasher.finalize()))
}

pub(super) fn scan_player_added_content(
    inst_dir: &Path,
    known_keys: &HashSet<String>,
) -> Vec<String> {
    let mut found = Vec::new();
    for dir_name in CONTENT_DIRS {
        let folder = inst_dir.join(dir_name);
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_file() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let rel = format!("{dir_name}/{name}");
            let lower = rel.to_lowercase();
            let base_lower = lower.strip_suffix(".disabled").unwrap_or(&lower);
            if !known_keys.contains(&lower) && !known_keys.contains(base_lower) {
                found.push(rel);
            }
        }
    }
    found.sort();
    found
}

pub(super) fn detect_has_worlds(inst_dir: &Path) -> bool {
    let saves = inst_dir.join("saves");
    let Ok(entries) = std::fs::read_dir(saves) else {
        return false;
    };
    entries
        .flatten()
        .any(|e| e.path().is_dir() && e.path().join("level.dat").is_file())
}

fn parse_mc_tuple(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch_str = parts.next().unwrap_or("0");
    let patch_digits: String = patch_str
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let patch = if patch_digits.is_empty() {
        0
    } else {
        patch_digits.parse::<u32>().ok()?
    };
    Some((major, minor, patch))
}

pub(super) fn is_mc_downgrade(from: &str, to: &str) -> bool {
    match (parse_mc_tuple(from), parse_mc_tuple(to)) {
        (Some(a), Some(b)) => b < a,
        _ => false,
    }
}
