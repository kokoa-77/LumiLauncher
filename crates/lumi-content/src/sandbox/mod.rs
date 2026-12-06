//! 穿越沙盒（Migration Sandbox）：零写盘、零污染的跨版本/跨加载器迁徙推演引擎。
//!
//! 绝不向目标目录写入或修改任何模组文件、锁文件或配置；通过只读扫描本地 `.jar` 清单、
//! 结合 Modrinth / CurseForge 批量版本探测、CC0 生态平替对照表（[`replacements`]）与
//! 纯 Rust 版本区间求解器（[`solver`]），在毫秒内输出逐模组分类结果与因果冲突解释树。

pub mod replacements;
pub mod solver;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::Read;
use std::path::Path;

use reqwest::Client;
use serde::Serialize;
use sha1::{Digest, Sha1};

use crate::curseforge::{self, CurseForge};
use crate::identify::{IdentityCache, file_key};
use crate::modrinth;
use crate::{
    ContentError, ContentKind, ContentSource, RECORDS_FILE, Record, display_name, fingerprint,
    record_key,
};
use lumi_foundation::fs::read_json;
use lumi_foundation::paths::META_DIR;

use self::replacements::{ReplacementSuggestion, find_replacement};
use self::solver::{
    ConflictExplanation, DepConstraint, SolverNode, evaluate_dependencies, version_satisfies,
};

/// 单个模组在目标版本/加载器下的推演状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum SandboxModStatus {
    /// 当前文件即已声明兼容目标版本与加载器，可直接沿用
    Compatible,
    /// 平台存在适配目标版本的新版本，克隆升级时可自动更新
    DirectUpdate,
    /// 命中生态平替或已原版内置（如 OptiFine -> Sodium + Iris）
    Replacement,
    /// 目标生态暂无可用版本且无已知平替
    Missing,
    /// 存在必需前置缺失或版本区间冲突
    Conflict,
    /// 原实例中原本已停用
    Disabled,
}

/// 推演结果分类计数（全部采用 `u32` 跨越 IPC 边界）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SandboxCounts {
    pub total: u32,
    pub compatible: u32,
    pub direct_update: u32,
    pub replacement: u32,
    pub missing: u32,
    pub conflict: u32,
    pub disabled: u32,
}

/// 单条模组的沙盒推演明细。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SandboxModEntry {
    pub file_name: String,
    pub title: String,
    pub mod_ids: Vec<String>,
    pub current_version: Option<String>,
    pub target_version: Option<String>,
    pub source: Option<ContentSource>,
    pub project_id: Option<String>,
    pub status: SandboxModStatus,
    pub replacement: Option<ReplacementSuggestion>,
    pub reason: String,
    pub file_size: f64,
}

/// 穿越沙盒完整推演报告。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct MigrationSimulationReport {
    pub current_game_version: String,
    pub target_game_version: String,
    pub current_loader: Option<String>,
    pub target_loader: String,
    pub counts: SandboxCounts,
    pub entries: Vec<SandboxModEntry>,
    pub conflict_trees: Vec<ConflictExplanation>,
    pub lookup_warnings: Vec<String>,
    /// 无未解决前置/版本冲突且至少有一项可迁移模组时为 `true`
    pub ready_to_clone: bool,
}

#[derive(Debug, Clone, Default)]
struct LocalSandboxMeta {
    title: Option<String>,
    version: Option<String>,
    provided_ids: Vec<String>,
    dependencies: Vec<DepConstraint>,
}

#[derive(Debug, Clone)]
struct ScannedJar {
    file_name: String,
    disk_name: String,
    disabled: bool,
    size: u64,
    sha1: String,
    meta: LocalSandboxMeta,
}

#[derive(Debug, Clone)]
struct RemoteResolution {
    compatible: bool,
    target_version: Option<String>,
    source: Option<ContentSource>,
    project_id: Option<String>,
    /// 平台声明且要求的目标前置项目 ID / 提示
    extra_note: Option<String>,
}

fn normalize_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// 离线解析 `.jar` / `.litemod` 内部清单（统一委托 `jar_probe`）。
fn inspect_jar_manifest(path: &Path) -> LocalSandboxMeta {
    let Ok(probe) = crate::jar_probe::probe_jar(path) else {
        return LocalSandboxMeta::default();
    };

    let mut meta = LocalSandboxMeta {
        title: probe.name.clone().or_else(|| probe.mod_id.clone()),
        version: probe.version.clone(),
        ..Default::default()
    };

    let mut provided = BTreeSet::new();
    if let Some(id) = probe.mod_id.as_deref().and_then(normalize_id) {
        provided.insert(id);
    }
    for alias in &probe.provides {
        if let Some(id) = normalize_id(alias) {
            provided.insert(id);
        }
    }
    for emb in &probe.embedded_ids {
        if let Some(id) = normalize_id(emb) {
            provided.insert(id);
        }
    }
    meta.provided_ids = provided.into_iter().collect();

    for dep in &probe.depends {
        if dep
            .side
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("server"))
        {
            continue;
        }
        if let Some(id) = normalize_id(&dep.id) {
            meta.dependencies.push(DepConstraint {
                target_id: id,
                range_raw: dep.range.clone().unwrap_or_else(|| "*".to_owned()),
                mandatory: !dep.optional,
            });
        }
    }
    meta
}

fn sha1_hex_sync(path: &Path) -> Result<String, ContentError> {
    let mut file = File::open(path).map_err(|e| crate::io_error(path, e))?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| crate::io_error(path, e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    use std::fmt::Write as _;
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn scan_mods_readonly(
    instance_dir: &Path,
    config: &lumi_instance::InstanceConfig,
    store_root: &Path,
) -> Result<Vec<ScannedJar>, ContentError> {
    let cache = IdentityCache::load(store_root);
    let mut scanned = Vec::new();
    for item in crate::mod_scan::ModInventory::scan(instance_dir, config).files {
        let Ok(metadata) = std::fs::metadata(&item.path) else {
            continue;
        };
        let disabled = !item.enabled;
        let (base_rel, _) = crate::mod_scan::strip_disabled_suffix(&item.rel_path);
        let key = file_key(ContentKind::Mod.folder(), &item.rel_path, &metadata);
        let sha1 = match cache.hash_of(&key) {
            Some(cached) => cached.clone(),
            None => sha1_hex_sync(&item.path)?,
        };
        let meta = inspect_jar_manifest(&item.path);
        scanned.push(ScannedJar {
            file_name: base_rel.to_owned(),
            disk_name: item.rel_path,
            disabled,
            size: metadata.len(),
            sha1,
            meta,
        });
    }
    scanned.sort_by_key(|j| j.file_name.to_lowercase());
    Ok(scanned)
}

fn is_env_pseudo_dep(id: &str) -> bool {
    matches!(
        id,
        "minecraft"
            | "java"
            | "fabricloader"
            | "fabric-loader"
            | "fabric"
            | "quilt_loader"
            | "neoforge"
            | "forge"
    )
}

/// 零写盘跨版本/跨加载器迁徙推演主入口。
#[allow(clippy::too_many_arguments)]
pub async fn simulate_migration(
    instance_dir: &Path,
    config: &lumi_instance::InstanceConfig,
    store_root: &Path,
    client: &Client,
    curseforge: &CurseForge,
    current_game_version: &str,
    current_loader: Option<&str>,
    target_game_version: &str,
    target_loader: &str,
) -> Result<MigrationSimulationReport, ContentError> {
    let inst_buf = instance_dir.to_path_buf();
    let store_buf = store_root.to_path_buf();
    let config_owned = config.clone();
    let scanned = tokio::task::spawn_blocking(move || {
        scan_mods_readonly(&inst_buf, &config_owned, &store_buf)
    })
    .await
    .map_err(|e| ContentError::Message(e.to_string()))??;

    let records: BTreeMap<String, Record> =
        read_json(&instance_dir.join(META_DIR).join(RECORDS_FILE))
            .ok()
            .flatten()
            .unwrap_or_default();
    let cache = IdentityCache::load(store_root);

    let mut remote_map: HashMap<usize, RemoteResolution> = HashMap::new();
    let mut lookup_warnings: Vec<String> = Vec::new();

    let enabled_indices: Vec<usize> = scanned
        .iter()
        .enumerate()
        .filter_map(|(i, s)| (!s.disabled).then_some(i))
        .collect();

    let loaders = modrinth::loaders_for(ContentKind::Mod, Some(target_loader));
    let cf_loader = curseforge::loader_id(target_loader);

    // 1. Modrinth 批量探测（优先针对哈希在 Modrinth 可查的文件）
    if !enabled_indices.is_empty() {
        let mut mr_targets: Vec<(usize, String)> = Vec::new();
        let mut cf_known: Vec<(usize, u32)> = Vec::new();
        let mut cf_unknown: Vec<usize> = Vec::new();

        for &idx in &enabled_indices {
            let jar = &scanned[idx];
            let rec = records.get(&record_key(ContentKind::Mod, &jar.file_name));
            let is_cf_rec = rec.is_some_and(|r| r.source == ContentSource::CurseForge);
            if is_cf_rec && curseforge.usable() {
                if let Some(mod_id) = rec
                    .and_then(|r| r.project_id.parse::<u32>().ok())
                    .or_else(|| cache.curseforge_project(&jar.sha1))
                {
                    cf_known.push((idx, mod_id));
                } else {
                    cf_unknown.push(idx);
                }
            } else {
                mr_targets.push((idx, jar.sha1.clone()));
            }
        }

        if !mr_targets.is_empty() {
            let hashes: Vec<String> = mr_targets.iter().map(|(_, h)| h.clone()).collect();
            match modrinth::latest_versions(client, &hashes, &loaders, target_game_version).await {
                Ok(latest) => {
                    for (idx, sha1) in mr_targets {
                        if let Some(ver) = latest.get(&sha1) {
                            let is_current = ver
                                .files
                                .iter()
                                .filter_map(|f| f.hashes.get("sha1"))
                                .any(|h| h.eq_ignore_ascii_case(&sha1));
                            remote_map.insert(
                                idx,
                                RemoteResolution {
                                    compatible: is_current,
                                    target_version: (!is_current)
                                        .then(|| ver.version_number.clone()),
                                    source: Some(ContentSource::Modrinth),
                                    project_id: Some(ver.project_id.clone()),
                                    extra_note: None,
                                },
                            );
                        } else if curseforge.usable() {
                            if let Some(mod_id) = cache.curseforge_project(&sha1) {
                                cf_known.push((idx, mod_id));
                            } else {
                                cf_unknown.push(idx);
                            }
                        }
                    }
                }
                Err(err) => {
                    lookup_warnings.push(format!(
                        "Modrinth 查询暂不可用（已切换本地离线分析）：{err}"
                    ));
                }
            }
        }

        // 2. CurseForge 批量指纹与兼容文件探测（只读，绝不回写缓存）
        if curseforge.usable() && (!cf_known.is_empty() || !cf_unknown.is_empty()) {
            let mut cf_pairs = cf_known;
            if !cf_unknown.is_empty() {
                let mods_dir = instance_dir.join("mods");
                let mut fps = Vec::new();
                for idx in cf_unknown {
                    let abs = mods_dir.join(&scanned[idx].disk_name);
                    if let Ok(fp) = fingerprint::fingerprint_file_async(&abs).await {
                        fps.push((fp, idx));
                    }
                }
                if !fps.is_empty() {
                    let wanted: Vec<u32> = fps.iter().map(|(fp, _)| *fp).collect();
                    match curseforge.identify(&wanted).await {
                        Ok(found) => {
                            for (fp, idx) in fps {
                                if let Some(file) = found.get(&fp) {
                                    cf_pairs.push((idx, file.mod_id));
                                }
                            }
                        }
                        Err(err) => {
                            lookup_warnings.push(format!("CurseForge 指纹识别失败：{err}"));
                        }
                    }
                }
            }
            if !cf_pairs.is_empty() {
                let mut mod_ids: Vec<u32> = cf_pairs.iter().map(|(_, id)| *id).collect();
                mod_ids.sort_unstable();
                mod_ids.dedup();
                match curseforge
                    .latest_compatible_files(
                        &mod_ids,
                        target_game_version,
                        cf_loader,
                        ContentKind::Mod,
                    )
                    .await
                {
                    Ok(latest_cf) => {
                        for (idx, mod_id) in cf_pairs {
                            if let Some((file, _)) = latest_cf.get(&mod_id) {
                                let is_current = file
                                    .sha1()
                                    .is_some_and(|h| h.eq_ignore_ascii_case(&scanned[idx].sha1));
                                remote_map.insert(
                                    idx,
                                    RemoteResolution {
                                        compatible: is_current,
                                        target_version: (!is_current).then(|| {
                                            if file.display_name.trim().is_empty() {
                                                file.file_name.clone()
                                            } else {
                                                file.display_name.clone()
                                            }
                                        }),
                                        source: Some(ContentSource::CurseForge),
                                        project_id: Some(mod_id.to_string()),
                                        extra_note: file.usable_download_url().is_none().then(
                                            || "CurseForge 作者要求浏览器补件下载".to_owned(),
                                        ),
                                    },
                                );
                            }
                        }
                    }
                    Err(err) => {
                        lookup_warnings.push(format!("CurseForge 兼容版本查询失败：{err}"));
                    }
                }
            }
        }
    }

    Ok(build_simulation_report(
        &scanned,
        &records,
        &cache,
        &remote_map,
        current_game_version,
        current_loader,
        target_game_version,
        target_loader,
        lookup_warnings,
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_simulation_report(
    scanned: &[ScannedJar],
    records: &BTreeMap<String, Record>,
    cache: &IdentityCache,
    remote_map: &HashMap<usize, RemoteResolution>,
    current_game_version: &str,
    current_loader: Option<&str>,
    target_game_version: &str,
    target_loader: &str,
    lookup_warnings: Vec<String>,
) -> MigrationSimulationReport {
    let mut entries = Vec::with_capacity(scanned.len());
    let mut solver_nodes = Vec::new();
    let loader_changed = current_loader
        .map(str::to_ascii_lowercase)
        .is_some_and(|cur| !cur.eq_ignore_ascii_case(target_loader));
    let mc_changed = !current_game_version.eq_ignore_ascii_case(target_game_version);

    for (idx, jar) in scanned.iter().enumerate() {
        let rec = records.get(&record_key(ContentKind::Mod, &jar.file_name));
        let cached_id = cache.identity(&jar.sha1);
        let title = rec
            .map(|r| r.title.clone())
            .or_else(|| jar.meta.title.clone())
            .or_else(|| cached_id.map(|c| c.title.clone()))
            .unwrap_or_else(|| display_name(&jar.file_name));

        let current_version = rec
            .map(|r| r.version_number.clone())
            .or_else(|| jar.meta.version.clone())
            .or_else(|| cached_id.and_then(|c| c.version.clone()));

        if jar.disabled {
            entries.push(SandboxModEntry {
                file_name: jar.file_name.clone(),
                title,
                mod_ids: jar.meta.provided_ids.clone(),
                current_version,
                target_version: None,
                source: rec.map(|r| r.source),
                project_id: rec.map(|r| r.project_id.clone()),
                status: SandboxModStatus::Disabled,
                replacement: None,
                reason: "原实例中已停用，迁移克隆后保持停用".to_owned(),
                file_size: jar.size as f64,
            });
            continue;
        }

        // 先检查是否命中平台远端适配
        if let Some(remote) = remote_map.get(&idx) {
            if remote.compatible {
                let reason = remote.extra_note.clone().unwrap_or_else(|| {
                    format!("当前文件已适配 {target_game_version} ({target_loader})")
                });
                solver_nodes.push(SolverNode {
                    file_name: jar.file_name.clone(),
                    title: title.clone(),
                    provided_ids: jar.meta.provided_ids.clone(),
                    version: current_version.clone(),
                    dependencies: jar.meta.dependencies.clone(),
                });
                entries.push(SandboxModEntry {
                    file_name: jar.file_name.clone(),
                    title,
                    mod_ids: jar.meta.provided_ids.clone(),
                    current_version,
                    target_version: None,
                    source: remote.source,
                    project_id: remote.project_id.clone(),
                    status: SandboxModStatus::Compatible,
                    replacement: None,
                    reason,
                    file_size: jar.size as f64,
                });
                continue;
            }
            let reason = match (&remote.target_version, &remote.extra_note) {
                (Some(tv), Some(note)) => format!("可自动升级到 {tv}（{note}）"),
                (Some(tv), None) => format!("平台存在兼容新版 {tv}，克隆升级时自动更新"),
                _ => "平台存在兼容目标版本".to_owned(),
            };
            // 已找到新版时移除旧 JAR 自带的 minecraft/loader 静态约束，保留非环境前置
            let deps_for_target = jar
                .meta
                .dependencies
                .iter()
                .filter(|d| !is_env_pseudo_dep(&d.target_id))
                .cloned()
                .collect();
            solver_nodes.push(SolverNode {
                file_name: jar.file_name.clone(),
                title: title.clone(),
                provided_ids: jar.meta.provided_ids.clone(),
                version: remote
                    .target_version
                    .clone()
                    .or_else(|| current_version.clone()),
                dependencies: deps_for_target,
            });
            entries.push(SandboxModEntry {
                file_name: jar.file_name.clone(),
                title,
                mod_ids: jar.meta.provided_ids.clone(),
                current_version,
                target_version: remote.target_version.clone(),
                source: remote.source,
                project_id: remote.project_id.clone(),
                status: SandboxModStatus::DirectUpdate,
                replacement: None,
                reason,
                file_size: jar.size as f64,
            });
            continue;
        }

        // 未命中官方适配时，检查生态平替映射（如 OptiFine -> Sodium+Iris，Rubidium -> Embeddium）
        if let Some(repl) = find_replacement(
            &jar.meta.provided_ids,
            &jar.file_name,
            &title,
            target_loader,
            target_game_version,
        ) {
            // 将推荐替代的 mod_id 也登记到求解器节点（免误报缺少替代件的下游依赖）
            let mut virtual_ids = jar.meta.provided_ids.clone();
            for slug in &repl.target_slugs {
                virtual_ids.push(slug.clone());
            }
            solver_nodes.push(SolverNode {
                file_name: jar.file_name.clone(),
                title: title.clone(),
                provided_ids: virtual_ids,
                version: None,
                dependencies: Vec::new(),
            });
            let reason = if repl.target_slugs.is_empty() {
                repl.note_zh.clone()
            } else {
                format!(
                    "推荐平替：{} —— {}",
                    repl.target_slugs.join(" + "),
                    repl.note_zh
                )
            };
            entries.push(SandboxModEntry {
                file_name: jar.file_name.clone(),
                title,
                mod_ids: jar.meta.provided_ids.clone(),
                current_version,
                target_version: None,
                source: rec.map(|r| r.source),
                project_id: rec.map(|r| r.project_id.clone()),
                status: SandboxModStatus::Replacement,
                replacement: Some(repl),
                reason,
                file_size: jar.size as f64,
            });
            continue;
        }

        // 无远端记录且无平替时的静态本地清单判定（离线或跨大版本/跨加载器）
        let mc_bound_ok = jar
            .meta
            .dependencies
            .iter()
            .filter(|d| d.target_id == "minecraft")
            .all(|d| version_satisfies(target_game_version, &d.range_raw));
        let loader_compatible = !loader_changed && (mc_bound_ok || !mc_changed);

        if loader_compatible && !mc_changed {
            solver_nodes.push(SolverNode {
                file_name: jar.file_name.clone(),
                title: title.clone(),
                provided_ids: jar.meta.provided_ids.clone(),
                version: current_version.clone(),
                dependencies: jar.meta.dependencies.clone(),
            });
            entries.push(SandboxModEntry {
                file_name: jar.file_name.clone(),
                title,
                mod_ids: jar.meta.provided_ids.clone(),
                current_version,
                target_version: None,
                source: rec.map(|r| r.source),
                project_id: rec.map(|r| r.project_id.clone()),
                status: SandboxModStatus::Compatible,
                replacement: None,
                reason: "静态清单满足目标加载器与游戏版本约束".to_owned(),
                file_size: jar.size as f64,
            });
        } else {
            entries.push(SandboxModEntry {
                file_name: jar.file_name.clone(),
                title,
                mod_ids: jar.meta.provided_ids.clone(),
                current_version,
                target_version: None,
                source: rec.map(|r| r.source),
                project_id: rec.map(|r| r.project_id.clone()),
                status: SandboxModStatus::Missing,
                replacement: None,
                reason: if !mc_bound_ok {
                    format!("本地模组声明的 Minecraft 版本范围不兼容 {target_game_version}")
                } else {
                    format!("未在平台找到适配 {target_game_version} ({target_loader}) 的官方构建")
                },
                file_size: jar.size as f64,
            });
        }
    }

    // 运行依赖求解器，找出活跃迁移集内部的缺失前置与版本冲突
    let conflict_trees = evaluate_dependencies(&solver_nodes, target_game_version, target_loader);
    let conflicted_files: BTreeSet<String> = conflict_trees
        .iter()
        .map(|c| c.file_name.to_lowercase())
        .collect();

    for entry in &mut entries {
        if matches!(
            entry.status,
            SandboxModStatus::Compatible | SandboxModStatus::DirectUpdate
        ) && conflicted_files.contains(&entry.file_name.to_lowercase())
        {
            entry.status = SandboxModStatus::Conflict;
            if let Some(first) = conflict_trees
                .iter()
                .find(|c| c.file_name.eq_ignore_ascii_case(&entry.file_name))
            {
                entry.reason = first.summary.clone();
            }
        }
    }

    let mut counts = SandboxCounts {
        total: entries.len() as u32,
        ..Default::default()
    };
    for e in &entries {
        match e.status {
            SandboxModStatus::Compatible => counts.compatible += 1,
            SandboxModStatus::DirectUpdate => counts.direct_update += 1,
            SandboxModStatus::Replacement => counts.replacement += 1,
            SandboxModStatus::Missing => counts.missing += 1,
            SandboxModStatus::Conflict => counts.conflict += 1,
            SandboxModStatus::Disabled => counts.disabled += 1,
        }
    }

    let ready_to_clone = counts.conflict == 0;

    MigrationSimulationReport {
        current_game_version: current_game_version.to_owned(),
        target_game_version: target_game_version.to_owned(),
        current_loader: current_loader.map(str::to_owned),
        target_loader: target_loader.to_owned(),
        counts,
        entries,
        conflict_trees,
        lookup_warnings,
        ready_to_clone,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::io::Write;
    use std::path::Path;

    use tempfile::TempDir;

    use super::{RemoteResolution, SandboxModStatus, build_simulation_report, scan_mods_readonly};
    use crate::ContentSource;
    use crate::identify::IdentityCache;

    fn write_test_jar(dir: &Path, name: &str, manifest_path: &str, content: &str) {
        let file = std::fs::File::create(dir.join(name)).expect("create jar");
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file(manifest_path, opts).expect("start entry");
        zip.write_all(content.as_bytes()).expect("write manifest");
        zip.finish().expect("finish zip");
    }

    #[test]
    fn simulation_is_zero_write_and_detects_replacements_updates_and_conflicts() {
        let tmp = TempDir::new().expect("tempdir");
        let inst_dir = tmp.path().join("instance");
        let store_dir = tmp.path().join("store");
        let mods_dir = inst_dir.join("mods");
        std::fs::create_dir_all(&mods_dir).expect("mkdir mods");
        std::fs::create_dir_all(&store_dir).expect("mkdir store");

        write_test_jar(
            &mods_dir,
            "OptiFine_1.20.1.jar",
            "mcmod.info",
            r#"[{"modid":"optifine","name":"OptiFine","version":"HD_U_I6"}]"#,
        );
        write_test_jar(
            &mods_dir,
            "sodium-0.5.8.jar",
            "fabric.mod.json",
            r#"{"schemaVersion":1,"id":"sodium","version":"0.5.8","name":"Sodium","depends":{"minecraft":"~1.20.1"}}"#,
        );
        write_test_jar(
            &mods_dir,
            "iris-1.7.0.jar",
            "fabric.mod.json",
            r#"{"schemaVersion":1,"id":"iris","version":"1.7.0","name":"Iris","depends":{"sodium":">=0.6.0","fabric-api":"*"}}"#,
        );
        write_test_jar(
            &mods_dir,
            "old_unused.jar.disabled",
            "fabric.mod.json",
            r#"{"schemaVersion":1,"id":"unused","version":"1.0.0","name":"Unused"}"#,
        );

        let before_entries: Vec<_> = std::fs::read_dir(&mods_dir)
            .expect("readdir")
            .map(|e| e.expect("entry").file_name())
            .collect();

        let scanned = scan_mods_readonly(
            &inst_dir,
            &lumi_instance::InstanceConfig::new("t", "1.20.1", None),
            &store_dir,
        )
        .expect("scan readonly");
        assert_eq!(scanned.len(), 4);
        // 严格零写盘检查：未创建 Lumi/content.json 与 cache 文件
        assert!(!inst_dir.join("Lumi").exists());
        assert!(!store_dir.join("identities.json").exists());

        let sodium_idx = scanned
            .iter()
            .position(|j| j.file_name == "sodium-0.5.8.jar")
            .expect("sodium");
        let iris_idx = scanned
            .iter()
            .position(|j| j.file_name == "iris-1.7.0.jar")
            .expect("iris");

        let mut remote = HashMap::new();
        remote.insert(
            sodium_idx,
            RemoteResolution {
                compatible: false,
                target_version: Some("0.5.9".to_owned()),
                source: Some(ContentSource::Modrinth),
                project_id: Some("AANobbMI".to_owned()),
                extra_note: None,
            },
        );
        remote.insert(
            iris_idx,
            RemoteResolution {
                compatible: false,
                target_version: Some("1.8.0".to_owned()),
                source: Some(ContentSource::Modrinth),
                project_id: Some("YL57xq9U".to_owned()),
                extra_note: None,
            },
        );

        let report = build_simulation_report(
            &scanned,
            &BTreeMap::new(),
            &IdentityCache::default(),
            &remote,
            "1.20.1",
            Some("fabric"),
            "1.21.1",
            "fabric",
            Vec::new(),
        );

        assert_eq!(report.counts.total, 4);
        assert_eq!(report.counts.replacement, 1);
        assert_eq!(report.counts.disabled, 1);
        assert_eq!(report.counts.direct_update, 1);
        assert_eq!(report.counts.conflict, 1);
        assert!(!report.ready_to_clone);
        assert!(!report.conflict_trees.is_empty());

        let opti = report
            .entries
            .iter()
            .find(|e| e.file_name == "OptiFine_1.20.1.jar")
            .expect("optifine entry");
        assert_eq!(opti.status, SandboxModStatus::Replacement);
        assert!(
            opti.replacement
                .as_ref()
                .is_some_and(|r| r.target_slugs.contains(&"sodium".to_owned()))
        );

        let after_entries: Vec<_> = std::fs::read_dir(&mods_dir)
            .expect("readdir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(before_entries, after_entries);
    }
}
