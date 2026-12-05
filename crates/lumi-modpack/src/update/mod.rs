//! 整合包一键无损更新引擎（Modrinth `.mrpack` / CurseForge `.zip` / MultiMC `.zip`）。
//!
//! 核心机制：
//! 1. **基线清单（`Lumi/pack-origin.json`）**：导入或更新整合包时记录包内全部文件相对路径与 SHA-1；
//! 2. **三方比对（[`preview`]）**：对比「旧基线（Origin）」「当前磁盘（Disk）」「新包（Target）」：
//!    - `saves/` 玩家世界与 `Lumi/` 元数据目录无条件受保护，永不覆盖或删除；
//!    - 玩家自加的模组、资源包、光影包（不在 Origin 也不在 Target）100% 保留；
//!    - 玩家修改过的配置文件（Disk != Origin）默认保留，勾选「覆盖已修改配置」时才更新（且仍可一键回滚）；
//!    - 仅当文件属于旧基线且未被玩家修改时，才随新版自动升级或清理；
//! 3. **安全事务与一键无损回滚（[`execute`] / [`rollback`]）**：
//!    - 先装加载器、补全游戏文件、下载/补件/解压目标文件到暂存区——任意步骤失败或取消时，实例目录零改动；
//!    - 写入实例前先打「改动前快照」，并把所有将被覆盖或移除的旧文件按 SHA-1 存入 [`ContentStore`]，
//!      原子写入 `Lumi/pack-rollback.json`；
//!    - 执行 [`rollback`] 时完整还原全部旧文件、配置、`Lumi/pack-origin.json`、`Lumi/patches.json` 与 `instance.json`。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use sha1::{Digest, Sha1};

use super::ModpackError;
use super::check::open_archive;
use super::plan::PackPlan;
use lumi_content::InstanceContent;
use lumi_content::claim::{ActiveClaim, ManualFile};
use lumi_content::detail::BodyFormat;
use lumi_content::store::{ContentStore, STORE_DIR};
use lumi_foundation::fs::{
    read_json, safe_join, write_atomic_from, write_json_atomic, write_json_atomic_async,
};
use lumi_foundation::paths::GameDir;
use lumi_install::processors::LoaderContext;
use lumi_install::{install_files, load_or_fetch_version, loaders};
use lumi_instance::{self as instance, Instance, META_DIR, PackSource};
use lumi_meta::Environment;
use lumi_meta::patches::{self, LOCAL_LIBS_DIR, PATCHES_FILE};
use lumi_net::{DownloadItem, sha1_file, to_hex};

mod apply;
mod model;
use apply::rollback_with_record;
pub use apply::{execute, rollback};
pub(crate) use model::normalize_rel;
use model::{
    DiskProbe, MANIFEST_FORMAT, PlannedOp, TargetFile, TargetSource, categorize, category_rank,
    detect_has_worlds, diff_rank, is_mc_downgrade, is_protected_path, normalize_mod_stem,
    probe_disk_file, record_transfer_cost, scan_player_added_content, walk_rel_files_sync,
};
pub use model::{
    ORIGIN_FILE, PackDiffItem, PackDiffKind, PackFileCategory, PackOriginManifest,
    PackRollbackOutcome, PackRollbackRecord, PackRollbackSummary, PackUpdateOptions,
    PackUpdateOutcome, PackUpdatePlan, PackUpdatePreview, PackUpdateProgress, ROLLBACK_FILE,
    RollbackFile,
};

/// 读取实例的 `Lumi/pack-origin.json`；不存在返回 `Ok(None)`。
pub fn load_origin(instance_dir: &Path) -> Result<Option<PackOriginManifest>, ModpackError> {
    let path = instance_dir.join(META_DIR).join(ORIGIN_FILE);
    read_json(&path).map_err(|e| ModpackError::Invalid(format!("读取整合包清单失败：{e}")))
}

/// 原子写入实例的 `Lumi/pack-origin.json`。
pub fn save_origin(instance_dir: &Path, manifest: &PackOriginManifest) -> Result<(), ModpackError> {
    let path = instance_dir.join(META_DIR).join(ORIGIN_FILE);
    write_json_atomic(&path, manifest)?;
    Ok(())
}

/// 读取实例的 `Lumi/pack-rollback.json`；不存在返回 `Ok(None)`。
pub fn load_rollback(instance_dir: &Path) -> Result<Option<PackRollbackRecord>, ModpackError> {
    let path = instance_dir.join(META_DIR).join(ROLLBACK_FILE);
    read_json(&path).map_err(|e| ModpackError::Invalid(format!("读取回滚记录失败：{e}")))
}

/// 是否存在上次中断未完成的整合包更新事务（供启动自愈与启动前检查使用）。
pub fn has_pending_update(instance_dir: &Path) -> bool {
    load_rollback(instance_dir)
        .ok()
        .flatten()
        .is_some_and(|record| record.in_progress)
}

/// 若存在上次中断未完成的整合包更新，自动无损回滚并返回回滚结果；无待恢复事务返回 `Ok(None)`。
pub async fn recover_pending(
    game: &GameDir,
    instance_id: &str,
) -> Result<Option<PackRollbackOutcome>, ModpackError> {
    let Some(instance) = instance::load(game, instance_id)? else {
        return Ok(None);
    };
    if instance.config.link.is_some() {
        return Ok(None);
    }
    let inst_dir = instance.game_dir(game)?;
    let Some(record) = load_rollback(&inst_dir)? else {
        return Ok(None);
    };
    if !record.in_progress {
        return Ok(None);
    }
    let outcome = rollback_with_record(game, instance_id, &inst_dir, &record, true).await?;
    Ok(Some(outcome))
}

/// 实例是否存在可一键撤销的整合包更新记录（处于中断待恢复状态时不作为手动回滚项展示）。
pub fn rollback_summary(instance_dir: &Path) -> Option<PackRollbackSummary> {
    let record = load_rollback(instance_dir).ok()??;
    if record.in_progress {
        return None;
    }
    Some(PackRollbackSummary {
        from_version: record.from_pack_version,
        to_version: record.to_pack_version,
        created_at: record.created_at,
    })
}

/// 整合包首次导入完成后，基于导入计划与目标实例目录生成并写入 `Lumi/pack-origin.json`。
pub(super) async fn write_origin_after_import(
    target_dir: &Path,
    plan: &PackPlan,
) -> Result<(), ModpackError> {
    let mut files = BTreeMap::new();
    for file in &plan.downloads {
        let norm = normalize_rel(&file.path);
        if !is_protected_path(&norm) {
            let hash = file
                .sha1
                .as_deref()
                .or(file.sha512.as_deref())
                .unwrap_or_default()
                .to_ascii_lowercase();
            files.insert(norm, hash);
        }
    }
    for file in &plan.preview.manual_files {
        let norm = normalize_rel(&file.path);
        if !is_protected_path(&norm) {
            files.insert(norm, file.sha1.to_ascii_lowercase());
        }
    }
    // 覆盖层会覆盖同名下载文件，按最终磁盘内容计算 SHA-1
    for (_, relative) in &plan.overrides {
        let norm = normalize_rel(relative);
        if is_protected_path(&norm) {
            continue;
        }
        let abs = safe_join(target_dir, &norm)?;
        if abs.is_file()
            && let Ok(sha1) = sha1_file(&abs).await
        {
            files.insert(norm, sha1);
        }
    }
    let manifest = PackOriginManifest {
        format_version: MANIFEST_FORMAT,
        kind: plan.preview.format.source_kind().to_owned(),
        name: plan.preview.name.clone(),
        version: plan.preview.version.clone(),
        project_id: plan.origin.as_ref().map(|o| o.project_id.clone()),
        version_id: plan.origin.as_ref().map(|o| o.version_id.clone()),
        files,
    };
    save_origin(target_dir, &manifest)
}

/// 校验并对比当前实例与目标整合包，生成三方比对预览与可执行计划。
pub async fn preview(
    game: &GameDir,
    instance: &Instance,
    target_plan: PackPlan,
    changelog: Option<String>,
    changelog_format: BodyFormat,
    temp_pack_dir: Option<PathBuf>,
) -> Result<PackUpdatePlan, ModpackError> {
    if instance.config.link.is_some() {
        return Err(ModpackError::Invalid(
            "外部关联实例不能直接更新整合包，请先「复制成 Lumi 的实例」后再更新".to_owned(),
        ));
    }
    let inst_dir = instance.game_dir(game)?;
    let origin = load_origin(&inst_dir)?;
    let has_origin_baseline = origin.is_some();
    let has_worlds = detect_has_worlds(&inst_dir);

    // 1. 流式计算目标整合包中覆盖文件的 SHA-1，避免大文件占满内存
    let pack_path = target_plan.pack_path.clone();
    let overrides_list = target_plan.overrides.clone();
    let override_hashes = tokio::task::spawn_blocking(
        move || -> Result<Vec<(String, String, String, u64)>, ModpackError> {
            if overrides_list.is_empty() {
                return Ok(Vec::new());
            }
            let mut archive = open_archive(&pack_path)?;
            let index_map = crate::check::build_entry_index_map(&mut archive);
            let mut out = Vec::with_capacity(overrides_list.len());
            let mut buf = [0u8; 64 * 1024];
            for (entry_name, rel) in &overrides_list {
                let norm = normalize_rel(rel);
                if is_protected_path(&norm) {
                    continue;
                }
                let idx = index_map
                    .get(entry_name)
                    .copied()
                    .or_else(|| archive.index_for_name(entry_name))
                    .ok_or_else(|| {
                        ModpackError::Invalid(format!("读取 {entry_name} 失败：找不到条目"))
                    })?;
                let mut entry = archive
                    .by_index(idx)
                    .map_err(|e| ModpackError::Invalid(format!("读取 {entry_name} 失败：{e}")))?;
                let size = entry.size();
                let mut hasher = Sha1::new();
                loop {
                    let n = entry.read(&mut buf).map_err(|e| {
                        ModpackError::Invalid(format!("读取 {entry_name} 失败：{e}"))
                    })?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                }
                let sha1 = to_hex(&hasher.finalize());
                out.push((entry_name.clone(), norm, sha1, size));
            }
            Ok(out)
        },
    )
    .await
    .map_err(|e| ModpackError::Invalid(format!("计算整合包差异失败：{e}")))??;

    // 2. 组装目标清单（按 Windows 不区分大小写的规范键索引）
    let mut target_map: BTreeMap<String, TargetFile> = BTreeMap::new();
    for file in &target_plan.downloads {
        let norm = normalize_rel(&file.path);
        if is_protected_path(&norm) {
            continue;
        }
        let key = norm.to_lowercase();
        let hash = file
            .sha1
            .as_deref()
            .or(file.sha512.as_deref())
            .unwrap_or_default()
            .to_ascii_lowercase();
        target_map.insert(
            key,
            TargetFile {
                rel_path: norm,
                sha1: hash,
                source: TargetSource::Download(file.clone()),
                size: file.size,
                keep_disabled: false,
            },
        );
    }
    for file in &target_plan.preview.manual_files {
        let norm = normalize_rel(&file.path);
        if is_protected_path(&norm) {
            continue;
        }
        let key = norm.to_lowercase();
        target_map.insert(
            key,
            TargetFile {
                rel_path: norm,
                sha1: file.sha1.to_ascii_lowercase(),
                source: TargetSource::Manual(file.clone()),
                size: None,
                keep_disabled: false,
            },
        );
    }
    for (entry_name, norm, sha1, size) in override_hashes {
        let key = norm.to_lowercase();
        target_map.insert(
            key,
            TargetFile {
                rel_path: norm,
                sha1,
                source: TargetSource::Override { entry_name },
                size: Some(size),
                keep_disabled: false,
            },
        );
    }

    // 目标基线清单（更新完成后写入 Lumi/pack-origin.json）
    let mut target_origin_files = BTreeMap::new();
    for tf in target_map.values() {
        target_origin_files.insert(tf.rel_path.clone(), tf.sha1.clone());
    }
    let target_origin = PackOriginManifest {
        format_version: MANIFEST_FORMAT,
        kind: target_plan.preview.format.source_kind().to_owned(),
        name: target_plan.preview.name.clone(),
        version: target_plan.preview.version.clone(),
        project_id: target_plan
            .origin
            .as_ref()
            .map(|o| o.project_id.clone())
            .or_else(|| {
                instance
                    .config
                    .source
                    .as_ref()
                    .and_then(|s| s.project_id.clone())
            }),
        version_id: target_plan.origin.as_ref().map(|o| o.version_id.clone()),
        files: target_origin_files,
    };

    // 3. 组装旧基线映射
    let mut origin_map: HashMap<String, (String, String)> = HashMap::new();
    if let Some(manifest) = &origin {
        for (rel, sha1) in &manifest.files {
            let norm = normalize_rel(rel);
            if is_protected_path(&norm) {
                continue;
            }
            origin_map.insert(norm.to_lowercase(), (norm, sha1.to_ascii_lowercase()));
        }
    }

    // 4. 在后台线程里对 Origin ∪ Target 探测磁盘状态，并扫描玩家自加内容
    let all_keys: Vec<(String, String)> = {
        let mut seen = BTreeMap::new();
        for (k, tf) in &target_map {
            seen.insert(k.clone(), tf.rel_path.clone());
        }
        for (k, (rel, _)) in &origin_map {
            seen.entry(k.clone()).or_insert_with(|| rel.clone());
        }
        seen.into_iter().collect()
    };
    let inst_dir_scan = inst_dir.clone();
    let known_keys: HashSet<String> = all_keys.iter().map(|(k, _)| k.clone()).collect();
    let (disk_states, player_added_paths) = tokio::task::spawn_blocking(
        move || -> Result<(HashMap<String, DiskProbe>, Vec<String>), ModpackError> {
            let mut states = HashMap::with_capacity(all_keys.len());
            for (key, rel) in &all_keys {
                if let Some(probe) = probe_disk_file(&inst_dir_scan, rel)? {
                    states.insert(key.clone(), probe);
                }
            }
            let player_added = scan_player_added_content(&inst_dir_scan, &known_keys);
            Ok((states, player_added))
        },
    )
    .await
    .map_err(|e| ModpackError::Invalid(format!("扫描实例文件失败：{e}")))??;

    // 5. 三方比对决策
    let mut ops = Vec::new();
    let mut items = Vec::new();
    let mut manual_needed = Vec::new();
    let mut download_bytes = 0u64;
    let mut added_count = 0u32;
    let mut updated_count = 0u32;
    let mut removed_count = 0u32;
    let mut unchanged_count = 0u32;
    let mut player_modified_count = 0u32;

    let mut union_keys: Vec<String> = target_map
        .keys()
        .chain(origin_map.keys())
        .cloned()
        .collect();
    union_keys.sort();
    union_keys.dedup();

    for key in union_keys {
        let o = origin_map.get(&key);
        let t = target_map.get(&key);
        let d = disk_states.get(&key);

        match (o, t) {
            // 新版新增（不在旧基线）
            (None, Some(tf)) => match d {
                None => {
                    added_count += 1;
                    record_transfer_cost(tf, &mut download_bytes, &mut manual_needed);
                    items.push(PackDiffItem {
                        path: tf.rel_path.clone(),
                        kind: PackDiffKind::Added,
                        category: categorize(&tf.rel_path),
                        has_target: true,
                        manual: matches!(tf.source, TargetSource::Manual(_)),
                    });
                    ops.push(PlannedOp::Install(tf.clone()));
                }
                Some(probe) if !probe.via_disabled && probe.sha1 == tf.sha1 => {
                    unchanged_count += 1;
                }
                Some(probe) => {
                    // 磁盘已有不同内容（玩家手工放的同名文件或配置）：默认保留玩家版本
                    player_modified_count += 1;
                    items.push(PackDiffItem {
                        path: tf.rel_path.clone(),
                        kind: PackDiffKind::PlayerModified,
                        category: categorize(&tf.rel_path),
                        has_target: true,
                        manual: matches!(tf.source, TargetSource::Manual(_)),
                    });
                    ops.push(PlannedOp::ModifiedConflict {
                        disk_path: Some(probe.disk_rel.clone()),
                        target: Some(tf.clone()),
                    });
                }
            },
            // 旧版与新版都有该路径
            (Some((_, o_sha1)), Some(tf)) => {
                if &tf.sha1 == o_sha1 {
                    // 整合包作者没改这个文件
                    match d {
                        Some(probe) if !probe.via_disabled && &probe.sha1 == o_sha1 => {
                            unchanged_count += 1;
                        }
                        Some(probe) => {
                            // 玩家自己改过或停用了这个文件：保留玩家改动
                            player_modified_count += 1;
                            items.push(PackDiffItem {
                                path: tf.rel_path.clone(),
                                kind: PackDiffKind::PlayerModified,
                                category: categorize(&tf.rel_path),
                                has_target: true,
                                manual: matches!(tf.source, TargetSource::Manual(_)),
                            });
                            ops.push(PlannedOp::ModifiedConflict {
                                disk_path: Some(probe.disk_rel.clone()),
                                target: Some(tf.clone()),
                            });
                        }
                        None => {
                            // 玩家删掉了旧版文件：尊重玩家删除，默认不强行恢复
                            player_modified_count += 1;
                            items.push(PackDiffItem {
                                path: tf.rel_path.clone(),
                                kind: PackDiffKind::PlayerModified,
                                category: categorize(&tf.rel_path),
                                has_target: true,
                                manual: matches!(tf.source, TargetSource::Manual(_)),
                            });
                            ops.push(PlannedOp::ModifiedConflict {
                                disk_path: None,
                                target: Some(tf.clone()),
                            });
                        }
                    }
                } else {
                    // 整合包作者更新了这个文件
                    match d {
                        Some(probe) if !probe.via_disabled && &probe.sha1 == o_sha1 => {
                            // 玩家没动过 → 无损更新到新版
                            updated_count += 1;
                            record_transfer_cost(tf, &mut download_bytes, &mut manual_needed);
                            items.push(PackDiffItem {
                                path: tf.rel_path.clone(),
                                kind: PackDiffKind::Updated,
                                category: categorize(&tf.rel_path),
                                has_target: true,
                                manual: matches!(tf.source, TargetSource::Manual(_)),
                            });
                            ops.push(PlannedOp::Update {
                                disk_path: probe.disk_rel.clone(),
                                target: tf.clone(),
                            });
                        }
                        Some(probe) if !probe.via_disabled && probe.sha1 == tf.sha1 => {
                            unchanged_count += 1;
                        }
                        Some(probe) => {
                            // 玩家改过或停用了旧文件：默认保留玩家版本，勾选覆盖配置才更新
                            player_modified_count += 1;
                            items.push(PackDiffItem {
                                path: tf.rel_path.clone(),
                                kind: PackDiffKind::PlayerModified,
                                category: categorize(&tf.rel_path),
                                has_target: true,
                                manual: matches!(tf.source, TargetSource::Manual(_)),
                            });
                            ops.push(PlannedOp::ModifiedConflict {
                                disk_path: Some(probe.disk_rel.clone()),
                                target: Some(tf.clone()),
                            });
                        }
                        None => {
                            // 玩家删掉了旧文件：默认不强行写回
                            player_modified_count += 1;
                            items.push(PackDiffItem {
                                path: tf.rel_path.clone(),
                                kind: PackDiffKind::PlayerModified,
                                category: categorize(&tf.rel_path),
                                has_target: true,
                                manual: matches!(tf.source, TargetSource::Manual(_)),
                            });
                            ops.push(PlannedOp::ModifiedConflict {
                                disk_path: None,
                                target: Some(tf.clone()),
                            });
                        }
                    }
                }
            }
            // 旧基线有、新版已移除
            (Some((o_rel, o_sha1)), None) => match d {
                Some(probe) if &probe.sha1 == o_sha1 => {
                    // 未被玩家改过（包括仅被停用的原版模组）→ 安全移出（进 ContentStore 可回滚）
                    removed_count += 1;
                    items.push(PackDiffItem {
                        path: probe.disk_rel.clone(),
                        kind: PackDiffKind::Removed,
                        category: categorize(o_rel),
                        has_target: false,
                        manual: false,
                    });
                    ops.push(PlannedOp::Remove {
                        disk_path: probe.disk_rel.clone(),
                    });
                }
                Some(_) => {
                    // 玩家自己改过内容：默认保留
                    player_modified_count += 1;
                    items.push(PackDiffItem {
                        path: o_rel.clone(),
                        kind: PackDiffKind::PlayerModified,
                        category: categorize(o_rel),
                        has_target: false,
                        manual: false,
                    });
                    ops.push(PlannedOp::ModifiedConflict {
                        disk_path: None,
                        target: None,
                    });
                }
                None => {}
            },
            (None, None) => {}
        }
    }

    let mut removed_disabled_stems: HashMap<String, usize> = HashMap::new();
    for op in &ops {
        if let PlannedOp::Remove { disk_path } = op
            && disk_path.to_ascii_lowercase().ends_with(".jar.disabled")
            && let Some(stem) = normalize_mod_stem(disk_path)
        {
            *removed_disabled_stems.entry(stem).or_insert(0) += 1;
        }
    }

    // 若无基线（老版导入的实例），按模组名词干识别旧版同名模组并安全替换移除，防新旧 jar 并存崩溃
    let mut kept_player_added = Vec::with_capacity(player_added_paths.len());
    if !has_origin_baseline {
        let target_mod_stems: HashSet<String> = target_map
            .values()
            .filter(|tf| categorize(&tf.rel_path) == PackFileCategory::Mod)
            .filter_map(|tf| normalize_mod_stem(&tf.rel_path))
            .collect();
        for rel in player_added_paths {
            if categorize(&rel) == PackFileCategory::Mod
                && let Some(stem) = normalize_mod_stem(&rel)
                && target_mod_stems.contains(&stem)
            {
                if rel.to_ascii_lowercase().ends_with(".jar.disabled") {
                    *removed_disabled_stems.entry(stem).or_insert(0) += 1;
                }
                removed_count += 1;
                items.push(PackDiffItem {
                    path: rel.clone(),
                    kind: PackDiffKind::Removed,
                    category: PackFileCategory::Mod,
                    has_target: false,
                    manual: false,
                });
                ops.push(PlannedOp::Remove { disk_path: rel });
                continue;
            }
            kept_player_added.push(rel);
        }
    } else {
        kept_player_added = player_added_paths;
    }

    // 把玩家已停用的旧版模组 `.jar.disabled` 停用状态延续到新版改名后的模组（唯一 1-to-1 词干匹配）
    let mut added_mod_stem_counts: HashMap<String, usize> = HashMap::new();
    for op in &ops {
        if let PlannedOp::Install(tf) = op
            && categorize(&tf.rel_path) == PackFileCategory::Mod
            && let Some(stem) = normalize_mod_stem(&tf.rel_path)
        {
            *added_mod_stem_counts.entry(stem).or_insert(0) += 1;
        }
    }
    let unique_disabled_stems: HashSet<String> = removed_disabled_stems
        .into_iter()
        .filter(|(stem, cnt)| *cnt == 1 && added_mod_stem_counts.get(stem).copied() == Some(1))
        .map(|(stem, _)| stem)
        .collect();
    if !unique_disabled_stems.is_empty() {
        for op in &mut ops {
            if let PlannedOp::Install(tf) = op
                && categorize(&tf.rel_path) == PackFileCategory::Mod
                && normalize_mod_stem(&tf.rel_path)
                    .is_some_and(|stem| unique_disabled_stems.contains(&stem))
            {
                tf.keep_disabled = true;
            }
        }
    }

    let player_added_count = u32::try_from(kept_player_added.len()).unwrap_or(u32::MAX);
    for rel in kept_player_added {
        items.push(PackDiffItem {
            category: categorize(&rel),
            path: rel,
            kind: PackDiffKind::PlayerAdded,
            has_target: false,
            manual: false,
        });
    }

    // 按内容重要性（模组优先，其次光影/资源包，最后配置与其他）、变更类型和路径排序
    items.sort_by(|a, b| {
        category_rank(a.category)
            .cmp(&category_rank(b.category))
            .then_with(|| diff_rank(a.kind).cmp(&diff_rank(b.kind)))
            .then_with(|| a.path.cmp(&b.path))
    });

    let current_game_version = instance.config.game_version.clone();
    let target_game_version = target_plan.preview.game_version.clone();
    let mc_version_changed = current_game_version != target_game_version;
    let loader_changed = instance.config.loader != target_plan.preview.loader;
    let is_downgrade = is_mc_downgrade(&current_game_version, &target_game_version);

    let preview = PackUpdatePreview {
        instance_id: instance.id.clone(),
        instance_name: instance.config.name.clone(),
        pack_name: target_plan.preview.name.clone(),
        format: target_plan.preview.format,
        current_pack_version: instance.config.source.as_ref().map(|s| s.version.clone()),
        target_pack_version: target_plan.preview.version.clone(),
        current_game_version,
        target_game_version,
        current_loader: instance.config.loader.clone(),
        target_loader: target_plan.preview.loader.clone(),
        changelog,
        changelog_format,
        added_count,
        updated_count,
        removed_count,
        unchanged_count,
        player_added_count,
        player_modified_count,
        manual_files: manual_needed,
        download_bytes: download_bytes as f64,
        has_origin_baseline,
        mc_version_changed,
        loader_changed,
        is_downgrade,
        has_worlds,
        items,
    };

    Ok(PackUpdatePlan {
        preview,
        target_plan,
        temp_pack_dir,
        ops,
        target_origin,
    })
}

#[cfg(test)]
mod tests;
