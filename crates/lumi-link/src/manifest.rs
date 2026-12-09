//! 联机模组清单生成、差异比对与最佳实例自动挑选（仅传元数据，绝不传输文件本体）。

use std::cmp::Ordering;
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::Path;

use lumi_content::ContentSource;
use lumi_content::diff::normalize_mod_stem;
use lumi_content::mod_scan::ModInventory;
use lumi_foundation::hex::to_hex;
use lumi_instance::{InstanceConfig, LoaderRef};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

const HASH_BUF_BYTES: usize = 64 * 1024;
/// 远端清单允许携带的最大模组条目数。
pub const MAX_MANIFEST_MODS: usize = 2000;
/// 远端清单单个字符串字段允许的最大字节数。
pub const MAX_MANIFEST_FIELD_BYTES: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("读取模组文件失败：{path}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// 校验远端传来的不可信清单时发现的异常。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestValidationError {
    #[error("清单中的游戏版本号无效或超过 {MAX_MANIFEST_FIELD_BYTES} 字节上限")]
    InvalidGameVersion,
    #[error("清单中的加载器版本号无效或超过 {MAX_MANIFEST_FIELD_BYTES} 字节上限")]
    InvalidLoaderVersion,
    #[error("清单模组数量（{count}）超过允许上限（{limit}）")]
    TooManyMods { count: usize, limit: usize },
    #[error("清单第 {index} 条模组的 {field} 字段无效或超过 {limit} 字节上限")]
    InvalidModField {
        index: usize,
        field: &'static str,
        limit: usize,
    },
}

/// 联机清单里的单个已启用模组元数据（不含文件内容）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ModEntry {
    pub file_name: String,
    pub sha1: String,
    pub size: f64,
    pub modrinth_project_id: Option<String>,
    pub curseforge_project_id: Option<String>,
    pub version_number: Option<String>,
}

/// 房主通过 `Welcome` 帧发送给访客的实例只读清单。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PackManifest {
    pub game_version: String,
    pub protocol_version: Option<i32>,
    pub loader: Option<LoaderRef>,
    pub mods: Vec<ModEntry>,
}

/// 双方都存在但文件哈希不同的模组版本差异项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ModVersionDiff {
    pub key: String,
    pub host_file: String,
    pub guest_file: String,
    pub host_version: Option<String>,
    pub guest_version: Option<String>,
}

/// 访客端将本地实例清单与房主清单比对后的完整结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ManifestDiff {
    pub game_version_match: bool,
    pub loader_kind_match: bool,
    pub loader_version_match: bool,
    pub compatible: bool,
    pub matched_count: u32,
    pub missing_count: u32,
    pub extra_count: u32,
    pub version_diff_count: u32,
    pub missing: Vec<ModEntry>,
    pub extra: Vec<ModEntry>,
    pub version_diff: Vec<ModVersionDiff>,
}

/// 为访客自动选出的最佳本地实例与比对摘要。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct InstanceMatch {
    pub instance_id: String,
    pub diff: ManifestDiff,
}

/// 基于 `ModInventory::scan` 与 `Lumi/content.json` 生成只读模组清单（自动排除 `.disabled` 并按加载器处理版本子目录）。
pub fn build_pack_manifest(
    instance_dir: &Path,
    config: &InstanceConfig,
    protocol_version: Option<i32>,
) -> Result<PackManifest, ManifestError> {
    let inventory = ModInventory::scan(instance_dir, config);
    let platform_refs = lumi_content::read_mod_platform_refs(instance_dir);

    let mut mods = Vec::new();
    for scanned in inventory.enabled() {
        let (sha1, size) = hash_and_size(&scanned.path)?;
        let plat = platform_refs.get(&scanned.rel_path);
        let (modrinth_project_id, curseforge_project_id, version_number) = match plat {
            Some(info) => match info.source {
                ContentSource::Modrinth => (
                    Some(info.project_id.clone()),
                    None,
                    Some(info.version_number.clone()),
                ),
                ContentSource::CurseForge => (
                    None,
                    Some(info.project_id.clone()),
                    Some(info.version_number.clone()),
                ),
            },
            None => (None, None, None),
        };
        mods.push(ModEntry {
            file_name: scanned.rel_path.clone(),
            sha1,
            size,
            modrinth_project_id,
            curseforge_project_id,
            version_number,
        });
    }
    mods.sort_by(|a, b| a.file_name.cmp(&b.file_name));

    Ok(PackManifest {
        game_version: config.game_version.clone(),
        protocol_version,
        loader: config.loader.clone(),
        mods,
    })
}

fn hash_and_size(path: &Path) -> Result<(String, f64), ManifestError> {
    let mut file = File::open(path).map_err(|source| ManifestError::Io {
        path: path.to_string_lossy().into_owned(),
        source,
    })?;
    let meta = file.metadata().map_err(|source| ManifestError::Io {
        path: path.to_string_lossy().into_owned(),
        source,
    })?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; HASH_BUF_BYTES];
    loop {
        let read = file.read(&mut buf).map_err(|source| ManifestError::Io {
            path: path.to_string_lossy().into_owned(),
            source,
        })?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok((to_hex(&hasher.finalize()), meta.len() as f64))
}

/// 校验来自对端的不可信清单（条数上限、单字段字节上限、非负有限大小与路径字符安全）。
pub fn validate_untrusted_manifest(manifest: &PackManifest) -> Result<(), ManifestValidationError> {
    if !is_valid_required_text(&manifest.game_version) {
        return Err(ManifestValidationError::InvalidGameVersion);
    }
    if let Some(loader) = &manifest.loader
        && !is_valid_required_text(&loader.version)
    {
        return Err(ManifestValidationError::InvalidLoaderVersion);
    }
    if manifest.mods.len() > MAX_MANIFEST_MODS {
        return Err(ManifestValidationError::TooManyMods {
            count: manifest.mods.len(),
            limit: MAX_MANIFEST_MODS,
        });
    }

    for (index, entry) in manifest.mods.iter().enumerate() {
        if !is_valid_mod_file_name(&entry.file_name) {
            return Err(ManifestValidationError::InvalidModField {
                index,
                field: "fileName",
                limit: MAX_MANIFEST_FIELD_BYTES,
            });
        }
        if !is_valid_bounded_text(&entry.sha1) {
            return Err(ManifestValidationError::InvalidModField {
                index,
                field: "sha1",
                limit: MAX_MANIFEST_FIELD_BYTES,
            });
        }
        if !entry.size.is_finite() || entry.size < 0.0 {
            return Err(ManifestValidationError::InvalidModField {
                index,
                field: "size",
                limit: MAX_MANIFEST_FIELD_BYTES,
            });
        }
        for (field, value) in [
            ("modrinthProjectId", entry.modrinth_project_id.as_deref()),
            (
                "curseforgeProjectId",
                entry.curseforge_project_id.as_deref(),
            ),
            ("versionNumber", entry.version_number.as_deref()),
        ] {
            if let Some(v) = value
                && !is_valid_bounded_text(v)
            {
                return Err(ManifestValidationError::InvalidModField {
                    index,
                    field,
                    limit: MAX_MANIFEST_FIELD_BYTES,
                });
            }
        }
    }

    Ok(())
}

fn is_valid_required_text(value: &str) -> bool {
    !value.is_empty() && is_valid_bounded_text(value)
}

fn is_valid_bounded_text(value: &str) -> bool {
    value.len() <= MAX_MANIFEST_FIELD_BYTES && !value.chars().any(char::is_control)
}

fn is_valid_mod_file_name(name: &str) -> bool {
    is_valid_required_text(name)
        && !name.contains('\\')
        && !name.starts_with('/')
        && name
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// 比对房主与访客的模组清单，区分完全一致、版本不同、缺失与多余。
pub fn diff_manifests(host: &PackManifest, guest: &PackManifest) -> ManifestDiff {
    let game_version_match = host.game_version == guest.game_version;
    let loader_kind_match =
        host.loader.as_ref().map(|l| l.kind) == guest.loader.as_ref().map(|l| l.kind);
    let loader_version_match = host.loader == guest.loader;
    let compatible = game_version_match && loader_kind_match;

    let mut host_used = vec![false; host.mods.len()];
    let mut guest_used = vec![false; guest.mods.len()];

    // 第一轮：按 SHA-1 精确 1:1 匹配（同文件即使改过中文前缀也算完全一致）
    let matched_count = match_by_sha1(&host.mods, &guest.mods, &mut host_used, &mut guest_used);

    // 第二轮：按 Modrinth ID -> CurseForge ID -> 规范化文件主干 依次线性配对版本差异
    let mut version_diff = Vec::new();
    pair_by_key(
        &host.mods,
        &guest.mods,
        &mut host_used,
        &mut guest_used,
        &mut version_diff,
        |entry| {
            entry
                .modrinth_project_id
                .as_ref()
                .map(|id| format!("modrinth:{id}"))
        },
    );
    pair_by_key(
        &host.mods,
        &guest.mods,
        &mut host_used,
        &mut guest_used,
        &mut version_diff,
        |entry| {
            entry
                .curseforge_project_id
                .as_ref()
                .map(|id| format!("curseforge:{id}"))
        },
    );
    pair_by_key(
        &host.mods,
        &guest.mods,
        &mut host_used,
        &mut guest_used,
        &mut version_diff,
        |entry| {
            let base = entry
                .file_name
                .rsplit('/')
                .next()
                .unwrap_or(&entry.file_name);
            let stem = normalize_mod_stem(base);
            (!stem.is_empty()).then_some(stem)
        },
    );

    let mut missing: Vec<ModEntry> = host
        .mods
        .iter()
        .enumerate()
        .filter(|(hi, _)| !host_used[*hi])
        .map(|(_, entry)| entry.clone())
        .collect();
    let mut extra: Vec<ModEntry> = guest
        .mods
        .iter()
        .enumerate()
        .filter(|(gi, _)| !guest_used[*gi])
        .map(|(_, entry)| entry.clone())
        .collect();

    missing.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    extra.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    version_diff.sort_by(|a, b| {
        a.key
            .cmp(&b.key)
            .then_with(|| a.host_file.cmp(&b.host_file))
    });

    ManifestDiff {
        game_version_match,
        loader_kind_match,
        loader_version_match,
        compatible,
        matched_count,
        missing_count: u32::try_from(missing.len()).unwrap_or(u32::MAX),
        extra_count: u32::try_from(extra.len()).unwrap_or(u32::MAX),
        version_diff_count: u32::try_from(version_diff.len()).unwrap_or(u32::MAX),
        missing,
        extra,
        version_diff,
    }
}

fn match_by_sha1(
    host_mods: &[ModEntry],
    guest_mods: &[ModEntry],
    host_used: &mut [bool],
    guest_used: &mut [bool],
) -> u32 {
    let mut guest_by_sha1: HashMap<&str, VecDeque<usize>> = HashMap::new();
    for (gi, g) in guest_mods.iter().enumerate() {
        if !g.sha1.is_empty() {
            guest_by_sha1
                .entry(g.sha1.as_str())
                .or_default()
                .push_back(gi);
        }
    }

    let mut matched_count: u32 = 0;
    for (hi, h) in host_mods.iter().enumerate() {
        if h.sha1.is_empty() {
            continue;
        }
        if let Some(queue) = guest_by_sha1.get_mut(h.sha1.as_str()) {
            while let Some(gi) = queue.pop_front() {
                if !guest_used[gi] {
                    host_used[hi] = true;
                    guest_used[gi] = true;
                    matched_count = matched_count.saturating_add(1);
                    break;
                }
            }
        }
    }
    matched_count
}

fn pair_by_key<F>(
    host_mods: &[ModEntry],
    guest_mods: &[ModEntry],
    host_used: &mut [bool],
    guest_used: &mut [bool],
    out: &mut Vec<ModVersionDiff>,
    mut key_fn: F,
) where
    F: FnMut(&ModEntry) -> Option<String>,
{
    let mut guest_by_key: HashMap<String, VecDeque<usize>> = HashMap::new();
    for (gi, g) in guest_mods.iter().enumerate() {
        if guest_used[gi] {
            continue;
        }
        if let Some(key) = key_fn(g) {
            guest_by_key.entry(key).or_default().push_back(gi);
        }
    }

    for (hi, h) in host_mods.iter().enumerate() {
        if host_used[hi] {
            continue;
        }
        let Some(key) = key_fn(h) else {
            continue;
        };
        if let Some(queue) = guest_by_key.get_mut(&key) {
            while let Some(gi) = queue.pop_front() {
                if !guest_used[gi] {
                    let g = &guest_mods[gi];
                    host_used[hi] = true;
                    guest_used[gi] = true;
                    out.push(ModVersionDiff {
                        key,
                        host_file: h.file_name.clone(),
                        guest_file: g.file_name.clone(),
                        host_version: h.version_number.clone(),
                        guest_version: g.version_number.clone(),
                    });
                    break;
                }
            }
        }
    }
}

/// 从访客现有实例中挑出游戏版本与加载器种类一致且模组重合度最高的实例。
pub fn select_best_instance(
    host: &PackManifest,
    candidates: &[(String, PackManifest)],
) -> Option<InstanceMatch> {
    let mut best: Option<InstanceMatch> = None;
    for (instance_id, candidate) in candidates {
        let diff = diff_manifests(host, candidate);
        if !diff.compatible {
            continue;
        }
        let current = InstanceMatch {
            instance_id: instance_id.clone(),
            diff,
        };
        let replace = match &best {
            None => true,
            Some(prev) => compare_match(&current, prev) == Ordering::Less,
        };
        if replace {
            best = Some(current);
        }
    }
    best
}

fn total_diff_count(diff: &ManifestDiff) -> u64 {
    u64::from(diff.missing_count) + u64::from(diff.extra_count) + u64::from(diff.version_diff_count)
}

fn compare_match(lhs: &InstanceMatch, rhs: &InstanceMatch) -> Ordering {
    rhs.diff
        .matched_count
        .cmp(&lhs.diff.matched_count)
        .then_with(|| total_diff_count(&lhs.diff).cmp(&total_diff_count(&rhs.diff)))
        .then_with(|| {
            rhs.diff
                .loader_version_match
                .cmp(&lhs.diff.loader_version_match)
        })
        .then_with(|| lhs.instance_id.cmp(&rhs.instance_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumi_instance::LoaderKind;
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn corpus_layout_path() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("lumi-launch")
            .join("tests")
            .join("corpus")
            .join("issue-16-mods-subdir")
            .join("layout.txt")
    }

    fn mod_entry(
        file_name: &str,
        sha1: &str,
        modrinth_id: Option<&str>,
        curseforge_id: Option<&str>,
        version: Option<&str>,
    ) -> ModEntry {
        ModEntry {
            file_name: file_name.to_owned(),
            sha1: sha1.to_owned(),
            size: 1024.0,
            modrinth_project_id: modrinth_id.map(str::to_owned),
            curseforge_project_id: curseforge_id.map(str::to_owned),
            version_number: version.map(str::to_owned),
        }
    }

    #[test]
    fn builds_manifest_using_mod_inventory_with_disabled_and_version_subdir() {
        let layout = std::fs::read_to_string(corpus_layout_path()).unwrap();
        let dir = tempdir().unwrap();

        for rel in layout.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let target = dir.path().join(rel);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            let bytes = if rel.starts_with("mods/1.8.9/") {
                b"subdir-optifine-jar-content".as_slice()
            } else {
                b"root-optifine-jar-content".as_slice()
            };
            std::fs::write(&target, bytes).unwrap();
        }
        // 增加停用模组与非当前游戏版本子目录模组
        std::fs::write(dir.path().join("mods/sodium.jar.disabled"), b"disabled-mod").unwrap();
        std::fs::write(
            dir.path().join("mods/1.8.9/old.litemod.disabled"),
            b"disabled-lite",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("mods/1.12.2")).unwrap();
        std::fs::write(dir.path().join("mods/1.12.2/other.jar"), b"other-ver").unwrap();

        // 写入真实格式的 Lumi/content.json（含 Modrinth 与 CurseForge 记录）
        std::fs::create_dir_all(dir.path().join("Lumi")).unwrap();
        let content_json = serde_json::json!({
            "mods/optifine_1.8.9_hd_u_m5.jar": {
                "projectId": "mr-optifine",
                "versionId": "ver-1",
                "title": "OptiFine",
                "versionNumber": "HD_U_M5",
                "iconUrl": null,
                "source": "modrinth"
            },
            "mods/1.8.9/optifine_1.8.9_hd_u_m5.jar": {
                "projectId": "123456",
                "versionId": "654321",
                "title": "OptiFine Subdir",
                "versionNumber": "M5-cf",
                "iconUrl": null,
                "source": "curseForge"
            }
        });
        std::fs::write(
            dir.path().join("Lumi/content.json"),
            serde_json::to_vec_pretty(&content_json).unwrap(),
        )
        .unwrap();

        let forge_cfg = InstanceConfig::new(
            "Forge 1.8.9",
            "1.8.9",
            Some(LoaderRef {
                kind: LoaderKind::Forge,
                version: "11.15.1.2318".to_owned(),
            }),
        );
        let manifest = build_pack_manifest(dir.path(), &forge_cfg, Some(47)).unwrap();
        assert_eq!(manifest.game_version, "1.8.9");
        assert_eq!(manifest.protocol_version, Some(47));

        let files: Vec<&str> = manifest.mods.iter().map(|m| m.file_name.as_str()).collect();
        assert_eq!(
            files,
            vec![
                "1.8.9/optifine_1.8.9_hd_u_m5.jar",
                "optifine_1.8.9_hd_u_m5.jar",
            ]
        );
        assert_eq!(
            manifest.mods[0].curseforge_project_id.as_deref(),
            Some("123456")
        );
        assert_eq!(manifest.mods[0].modrinth_project_id, None);
        assert_eq!(manifest.mods[0].version_number.as_deref(), Some("M5-cf"));
        assert_eq!(
            manifest.mods[1].modrinth_project_id.as_deref(),
            Some("mr-optifine")
        );
        assert_eq!(manifest.mods[1].curseforge_project_id, None);
        assert_eq!(manifest.mods[1].sha1.len(), 40);

        // Fabric 加载器严格不扫描 mods/<版本>/ 子目录
        let fabric_cfg = InstanceConfig::new(
            "Fabric Test",
            "1.8.9",
            Some(LoaderRef {
                kind: LoaderKind::Fabric,
                version: "0.15.0".to_owned(),
            }),
        );
        let fabric_manifest = build_pack_manifest(dir.path(), &fabric_cfg, None).unwrap();
        let fabric_files: Vec<&str> = fabric_manifest
            .mods
            .iter()
            .map(|m| m.file_name.as_str())
            .collect();
        assert_eq!(fabric_files, vec!["optifine_1.8.9_hd_u_m5.jar"]);
    }

    #[test]
    fn diffs_manifests_by_sha1_platform_ids_and_normalized_stem() {
        let host = PackManifest {
            game_version: "1.20.1".to_owned(),
            protocol_version: Some(763),
            loader: Some(LoaderRef {
                kind: LoaderKind::Fabric,
                version: "0.15.11".to_owned(),
            }),
            mods: vec![
                mod_entry(
                    "sodium-fabric-0.5.8.jar",
                    "sha_sodium",
                    Some("AANobbMI"),
                    None,
                    Some("0.5.8"),
                ),
                mod_entry(
                    "iris-1.7.0.jar",
                    "sha_iris_170",
                    Some("YL57xq9U"),
                    None,
                    Some("1.7.0"),
                ),
                mod_entry(
                    "jei-1.20.1-15.2.0.jar",
                    "sha_jei_new",
                    None,
                    Some("238222"),
                    Some("15.2.0"),
                ),
                mod_entry(
                    "custom-helper-1.2.0.jar",
                    "sha_helper_v1",
                    Some("mrHelper"),
                    None,
                    Some("1.2.0"),
                ),
                mod_entry(
                    "only-host-1.0.jar",
                    "sha_only_host",
                    Some("hostMod"),
                    None,
                    Some("1.0"),
                ),
            ],
        };

        let guest = PackManifest {
            game_version: "1.20.1".to_owned(),
            protocol_version: None,
            loader: Some(LoaderRef {
                kind: LoaderKind::Fabric,
                version: "0.16.0".to_owned(),
            }),
            mods: vec![
                // 中文前缀改名但哈希相同，算完全一致
                mod_entry(
                    "[钠] sodium-fabric-0.5.8.jar",
                    "sha_sodium",
                    Some("AANobbMI"),
                    None,
                    Some("0.5.8"),
                ),
                // Modrinth ID 相同但版本/哈希不同
                mod_entry(
                    "iris-mc1.20.1-1.6.17.jar",
                    "sha_iris_1617",
                    Some("YL57xq9U"),
                    None,
                    Some("1.6.17"),
                ),
                // CurseForge ID 相同但版本不同
                mod_entry(
                    "jei-1.20.1-15.0.0.jar",
                    "sha_jei_old",
                    None,
                    Some("238222"),
                    Some("15.0.0"),
                ),
                // 房主有 Modrinth ID 而访客是手动放的 jar（无 ID），仍可按主干文件名配对版本不同
                mod_entry(
                    "[助手] custom-helper-1.1.0.jar",
                    "sha_helper_v0",
                    None,
                    None,
                    Some("1.1.0"),
                ),
                mod_entry(
                    "only-guest-1.0.jar",
                    "sha_only_guest",
                    Some("guestMod"),
                    None,
                    Some("1.0"),
                ),
            ],
        };

        let diff = diff_manifests(&host, &guest);
        assert!(diff.game_version_match);
        assert!(diff.loader_kind_match);
        assert!(!diff.loader_version_match);
        assert!(diff.compatible);
        assert_eq!(diff.matched_count, 1);
        assert_eq!(diff.version_diff_count, 3);
        assert_eq!(diff.missing_count, 1);
        assert_eq!(diff.extra_count, 1);
        assert_eq!(diff.missing[0].file_name, "only-host-1.0.jar");
        assert_eq!(diff.extra[0].file_name, "only-guest-1.0.jar");

        // 游戏版本或加载器种类不一致时标为不兼容
        let mut wrong_ver = guest.clone();
        wrong_ver.game_version = "1.21.1".to_owned();
        assert!(!diff_manifests(&host, &wrong_ver).compatible);

        let mut wrong_loader = guest;
        wrong_loader.loader = Some(LoaderRef {
            kind: LoaderKind::Forge,
            version: "47.2.0".to_owned(),
        });
        assert!(!diff_manifests(&host, &wrong_loader).compatible);
    }

    #[test]
    fn selects_best_compatible_instance_and_serializes_metadata_only() {
        let host = PackManifest {
            game_version: "1.20.1".to_owned(),
            protocol_version: Some(763),
            loader: Some(LoaderRef {
                kind: LoaderKind::Fabric,
                version: "0.15.11".to_owned(),
            }),
            mods: vec![
                mod_entry("a.jar", "sha_a", Some("a"), None, None),
                mod_entry("b.jar", "sha_b", Some("b"), None, None),
            ],
        };

        let incompatible_forge = PackManifest {
            game_version: "1.20.1".to_owned(),
            protocol_version: None,
            loader: Some(LoaderRef {
                kind: LoaderKind::Forge,
                version: "47.2.0".to_owned(),
            }),
            mods: host.mods.clone(),
        };
        let partial_fabric = PackManifest {
            game_version: "1.20.1".to_owned(),
            protocol_version: None,
            loader: Some(LoaderRef {
                kind: LoaderKind::Fabric,
                version: "0.15.11".to_owned(),
            }),
            mods: vec![mod_entry("a.jar", "sha_a", Some("a"), None, None)],
        };
        let exact_fabric = PackManifest {
            game_version: "1.20.1".to_owned(),
            protocol_version: None,
            loader: Some(LoaderRef {
                kind: LoaderKind::Fabric,
                version: "0.15.10".to_owned(),
            }),
            mods: host.mods.clone(),
        };

        let chosen = select_best_instance(
            &host,
            &[
                ("forge-all".to_owned(), incompatible_forge.clone()),
                ("fabric-one".to_owned(), partial_fabric),
                ("fabric-all".to_owned(), exact_fabric),
            ],
        )
        .unwrap();
        assert_eq!(chosen.instance_id, "fabric-all");
        assert_eq!(chosen.diff.matched_count, 2);

        assert!(
            select_best_instance(&host, &[("forge-all".to_owned(), incompatible_forge)]).is_none()
        );

        // 清单序列化绝不包含文件内容字段
        let json = serde_json::to_value(&host).unwrap();
        let mod_obj = json["mods"][0].as_object().unwrap();
        for key in mod_obj.keys() {
            assert!(
                matches!(
                    key.as_str(),
                    "fileName"
                        | "sha1"
                        | "size"
                        | "modrinthProjectId"
                        | "curseforgeProjectId"
                        | "versionNumber"
                ),
                "unexpected manifest mod key {key}"
            );
        }
    }

    #[test]
    fn validates_untrusted_manifest_limits_and_rejects_malicious_fields() {
        let valid_mod = mod_entry(
            "1.20.1/sodium-fabric.jar",
            "0123456789abcdef0123456789abcdef01234567",
            Some("AANobbMI"),
            Some("394468"),
            Some("0.5.8"),
        );

        let exact_limit = PackManifest {
            game_version: "1".repeat(MAX_MANIFEST_FIELD_BYTES),
            protocol_version: Some(763),
            loader: Some(LoaderRef {
                kind: LoaderKind::Fabric,
                version: "v".repeat(MAX_MANIFEST_FIELD_BYTES),
            }),
            mods: (0..MAX_MANIFEST_MODS)
                .map(|i| {
                    let prefix = format!("m{i:04}-");
                    let pad = "a".repeat(MAX_MANIFEST_FIELD_BYTES - prefix.len() - 4);
                    mod_entry(
                        &format!("{prefix}{pad}.jar"),
                        &"f".repeat(MAX_MANIFEST_FIELD_BYTES),
                        Some(&"m".repeat(MAX_MANIFEST_FIELD_BYTES)),
                        Some(&"c".repeat(MAX_MANIFEST_FIELD_BYTES)),
                        Some(&"v".repeat(MAX_MANIFEST_FIELD_BYTES)),
                    )
                })
                .collect(),
        };
        validate_untrusted_manifest(&exact_limit).unwrap();

        let mut too_many = exact_limit.clone();
        too_many.mods.push(valid_mod.clone());
        assert_eq!(
            validate_untrusted_manifest(&too_many).unwrap_err(),
            ManifestValidationError::TooManyMods {
                count: MAX_MANIFEST_MODS + 1,
                limit: MAX_MANIFEST_MODS,
            }
        );

        let mut empty_game_ver = PackManifest {
            game_version: String::new(),
            protocol_version: None,
            loader: None,
            mods: vec![],
        };
        assert_eq!(
            validate_untrusted_manifest(&empty_game_ver).unwrap_err(),
            ManifestValidationError::InvalidGameVersion
        );
        empty_game_ver.game_version = "a".repeat(MAX_MANIFEST_FIELD_BYTES + 1);
        assert_eq!(
            validate_untrusted_manifest(&empty_game_ver).unwrap_err(),
            ManifestValidationError::InvalidGameVersion
        );

        let bad_loader_ver = PackManifest {
            game_version: "1.20.1".to_owned(),
            protocol_version: None,
            loader: Some(LoaderRef {
                kind: LoaderKind::Fabric,
                version: "0.15\n.0".to_owned(),
            }),
            mods: vec![],
        };
        assert_eq!(
            validate_untrusted_manifest(&bad_loader_ver).unwrap_err(),
            ManifestValidationError::InvalidLoaderVersion
        );

        for (field_name, bad_entry) in [
            (
                "fileName",
                mod_entry("../evil.jar", "abc", None, None, None),
            ),
            (
                "fileName",
                mod_entry("mods\\evil.jar", "abc", None, None, None),
            ),
            ("fileName", mod_entry("/abs.jar", "abc", None, None, None)),
            (
                "fileName",
                mod_entry(
                    &"x".repeat(MAX_MANIFEST_FIELD_BYTES + 1),
                    "abc",
                    None,
                    None,
                    None,
                ),
            ),
            (
                "sha1",
                mod_entry(
                    "a.jar",
                    &"a".repeat(MAX_MANIFEST_FIELD_BYTES + 1),
                    None,
                    None,
                    None,
                ),
            ),
            (
                "modrinthProjectId",
                mod_entry(
                    "a.jar",
                    "abc",
                    Some(&"m".repeat(MAX_MANIFEST_FIELD_BYTES + 1)),
                    None,
                    None,
                ),
            ),
            (
                "curseforgeProjectId",
                mod_entry(
                    "a.jar",
                    "abc",
                    None,
                    Some(&"c".repeat(MAX_MANIFEST_FIELD_BYTES + 1)),
                    None,
                ),
            ),
            (
                "versionNumber",
                mod_entry("a.jar", "abc", None, None, Some("1.0\0")),
            ),
        ] {
            let m = PackManifest {
                game_version: "1.20.1".to_owned(),
                protocol_version: None,
                loader: None,
                mods: vec![bad_entry],
            };
            assert_eq!(
                validate_untrusted_manifest(&m).unwrap_err(),
                ManifestValidationError::InvalidModField {
                    index: 0,
                    field: field_name,
                    limit: MAX_MANIFEST_FIELD_BYTES,
                }
            );
        }

        for bad_size in [-1.0_f64, f64::NAN, f64::INFINITY] {
            let mut e = valid_mod.clone();
            e.size = bad_size;
            let m = PackManifest {
                game_version: "1.20.1".to_owned(),
                protocol_version: None,
                loader: None,
                mods: vec![e],
            };
            assert_eq!(
                validate_untrusted_manifest(&m).unwrap_err(),
                ManifestValidationError::InvalidModField {
                    index: 0,
                    field: "size",
                    limit: MAX_MANIFEST_FIELD_BYTES,
                }
            );
        }
    }

    #[test]
    fn diffs_2000_mods_in_linear_time_accurately() {
        let mut host_mods = Vec::with_capacity(MAX_MANIFEST_MODS);
        let mut guest_mods = Vec::with_capacity(MAX_MANIFEST_MODS);
        for i in 0..500 {
            host_mods.push(mod_entry(
                &format!("same-{i}.jar"),
                &format!("sha_same_{i}"),
                None,
                None,
                None,
            ));
            guest_mods.push(mod_entry(
                &format!("renamed-same-{i}.jar"),
                &format!("sha_same_{i}"),
                None,
                None,
                None,
            ));
        }
        for i in 0..500 {
            host_mods.push(mod_entry(
                &format!("mr-{i}-new.jar"),
                &format!("sha_mr_new_{i}"),
                Some(&format!("mr_{i}")),
                None,
                Some("2.0"),
            ));
            guest_mods.push(mod_entry(
                &format!("mr-{i}-old.jar"),
                &format!("sha_mr_old_{i}"),
                Some(&format!("mr_{i}")),
                None,
                Some("1.0"),
            ));
        }
        for i in 0..500 {
            host_mods.push(mod_entry(
                &format!("stemmod{i}-mc1.20.1-2.0.jar"),
                &format!("sha_stem_new_{i}"),
                None,
                None,
                None,
            ));
            guest_mods.push(mod_entry(
                &format!("stemmod{i}-mc1.20.1-1.0.jar"),
                &format!("sha_stem_old_{i}"),
                None,
                None,
                None,
            ));
        }
        for i in 0..500 {
            host_mods.push(mod_entry(
                &format!("only-host-{i}.jar"),
                &format!("sha_only_h_{i}"),
                None,
                None,
                None,
            ));
            guest_mods.push(mod_entry(
                &format!("only-guest-{i}.jar"),
                &format!("sha_only_g_{i}"),
                None,
                None,
                None,
            ));
        }

        let host = PackManifest {
            game_version: "1.20.1".to_owned(),
            protocol_version: Some(763),
            loader: None,
            mods: host_mods,
        };
        let guest = PackManifest {
            game_version: "1.20.1".to_owned(),
            protocol_version: None,
            loader: None,
            mods: guest_mods,
        };

        let diff = diff_manifests(&host, &guest);
        assert_eq!(diff.matched_count, 500);
        assert_eq!(diff.version_diff_count, 1000);
        assert_eq!(diff.missing_count, 500);
        assert_eq!(diff.extra_count, 500);
    }
}
