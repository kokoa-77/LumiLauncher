//! 按需单文件 Jar-in-Jar 模组嵌套与依赖/冲突关系详情探测（W1-6）。
//!
//! 设计约束：
//! - 仅在用户主动查看某个模组详情时按需打开单个 `.jar`/`.litemod`（含 `.disabled`），绝不拖慢 `content_list`；
//! - 同实例已装模组的匹配状态直接复用 `build_mod_graph()` 的持久化缓存，避免重扫其余 JAR。

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Serialize;

use crate::jar_probe::{JarDependency, JarProbe, probe_jar};
use crate::mod_scan::{is_mod_archive_name, strip_disabled_suffix};
use crate::{ContentError, ContentKind, InstanceContent, safe_content_name};

use super::{DepRef, is_builtin_mod_id};

/// 单个内嵌 Jar-in-Jar 子模组或库信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct EmbeddedModInfo {
    pub mod_id: Option<String>,
    pub name: String,
    pub version: Option<String>,
    pub loader: Option<String>,
    /// 在外层 JAR 中的相对路径（例如 `META-INF/jars/mixinextras.jar`）；多模块同包声明时为 `None`
    pub jar_path: Option<String>,
}

/// 依赖或冲突条目在当前实例中的匹配状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ConstraintStatus {
    /// 当前实例中有已启用的本地模组匹配该 ID（`depends` 表示已满足，`breaks` 表示存在冲突）
    MatchedEnabled,
    /// 当前实例中仅存在已停用的本地模组匹配该 ID
    MatchedDisabled,
    /// 内置运行时或加载器标识（`minecraft` / `java` / `fabricloader` / `forge` / `neoforge` 等）
    Builtin,
    /// 当前实例中未找到匹配的本地模组
    Missing,
}

/// 模组清单中声明的一条依赖或冲突约束，附带同实例匹配到的本地模组。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ModDepConstraint {
    pub id: String,
    pub version_range: Option<String>,
    pub side: Option<String>,
    pub optional: bool,
    pub status: ConstraintStatus,
    /// 当前实例中匹配到该 ID 的本地模组（按启用优先、标题升序排好）
    pub matched_mods: Vec<DepRef>,
}

/// 单个模组按需探测得到的 Jar-in-Jar 嵌套与依赖/冲突关系详情。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ModRelationsView {
    pub file_name: String,
    pub enabled: bool,
    pub mod_id: Option<String>,
    pub name: Option<String>,
    pub version: Option<String>,
    pub loader: Option<String>,
    /// 本模组额外声明提供的别名 ID（如 Fabric `provides`）
    pub provides: Vec<String>,
    /// 内嵌的 Jar-in-Jar 子模组与库列表
    pub embedded: Vec<EmbeddedModInfo>,
    /// 清单声明的依赖约束（必选在前、可选在后；附带实例内满足状态）
    pub depends: Vec<ModDepConstraint>,
    /// 清单声明的不兼容/冲突约束（附带实例内匹配到的冲突模组）
    pub breaks: Vec<ModDepConstraint>,
    /// 当前实例中反向依赖本模组的其他本地模组
    pub required_by: Vec<DepRef>,
}

/// 从 `JarProbe` 抽取去重后的内嵌子模组/库清单（`ModDepInfo.embedded_count` 与 `ModRelationsView.embedded` 共用此单一事实源）。
pub(crate) fn extract_embedded(probe: &JarProbe) -> Vec<EmbeddedModInfo> {
    let mut items = Vec::new();
    let mut covered_ids: HashSet<String> = HashSet::new();
    let mut covered_jar_stems: Vec<String> = Vec::new();

    if let Some(own) = probe.mod_id.as_deref() {
        covered_ids.insert(own.trim().to_ascii_lowercase());
    }

    for sub in &probe.embedded_probes {
        let mod_id = sub
            .mod_id
            .clone()
            .or_else(|| sub.automatic_module_name.clone());
        let file_stem = sub
            .archive_entry
            .as_deref()
            .and_then(|p| p.rsplit('/').next())
            .map(str::to_owned);
        let name = sub
            .name
            .clone()
            .or_else(|| mod_id.clone())
            .or_else(|| file_stem.clone())
            .unwrap_or_else(|| "embedded.jar".to_owned());

        if let Some(id) = mod_id.as_deref() {
            covered_ids.insert(id.trim().to_ascii_lowercase());
        }
        for alias in &sub.provides {
            covered_ids.insert(alias.trim().to_ascii_lowercase());
        }
        if let Some(stem) = file_stem.as_deref() {
            let lower = stem
                .trim_end_matches(".jar")
                .trim_end_matches(".JAR")
                .to_ascii_lowercase();
            if !lower.is_empty() {
                covered_jar_stems.push(lower);
            }
        }

        items.push(EmbeddedModInfo {
            mod_id,
            name,
            version: sub.version.clone(),
            loader: sub.loader.clone(),
            jar_path: sub.archive_entry.clone(),
        });
    }

    // 补充没有独立嵌套 JAR 探针的同包多模块（例如 `mods.toml` 的多个 `[[mods]]`）
    for raw_id in &probe.embedded_ids {
        let trimmed = raw_id.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let already_covered = covered_ids.contains(&lower)
            || covered_jar_stems.iter().any(|stem| {
                stem == &lower
                    || stem.starts_with(&format!("{lower}-"))
                    || stem.starts_with(&format!("{lower}_"))
            });
        if already_covered {
            continue;
        }
        covered_ids.insert(lower);
        items.push(EmbeddedModInfo {
            mod_id: Some(trimmed.to_owned()),
            name: trimmed.to_owned(),
            version: None,
            loader: probe.loader.clone(),
            jar_path: None,
        });
    }

    items.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.mod_id.cmp(&b.mod_id))
            .then_with(|| a.jar_path.cmp(&b.jar_path))
    });
    items
}

fn own_provided_ids(probe: &JarProbe) -> HashSet<String> {
    let mut ids = HashSet::new();
    let mut insert = |raw: &str| {
        let lower = raw.trim().to_ascii_lowercase();
        if !lower.is_empty() {
            ids.insert(lower);
        }
    };
    if let Some(id) = probe.mod_id.as_deref() {
        insert(id);
    }
    for alias in &probe.provides {
        insert(alias);
    }
    for emb in &probe.embedded_ids {
        insert(emb);
    }
    for sub in &probe.embedded_probes {
        if let Some(id) = sub.mod_id.as_deref() {
            insert(id);
        }
        for alias in &sub.provides {
            insert(alias);
        }
    }
    ids
}

fn build_constraints(
    raw_items: impl Iterator<Item = (JarDependency, bool)>,
    skip_self_ids: &HashSet<String>,
    by_mod_id: &HashMap<String, Vec<usize>>,
    self_idx: Option<usize>,
    nodes: &[super::ModNode],
    preferred_loader: Option<&str>,
) -> Vec<ModDepConstraint> {
    // 按 (lowercase_id, optional) 去重，优先保留与主 loader 匹配的约束或带版本范围的条目
    let mut deduped: BTreeMap<(String, bool), JarDependency> = BTreeMap::new();
    for (mut dep, optional) in raw_items {
        let trimmed = dep.id.trim().to_owned();
        if trimmed.is_empty() || trimmed == "*" {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if skip_self_ids.contains(&lower) {
            continue;
        }
        dep.id = trimmed;
        dep.optional = optional;
        let key = (lower, optional);
        match deduped.get(&key) {
            None => {
                deduped.insert(key, dep);
            }
            Some(existing) => {
                let new_matches_loader =
                    preferred_loader.is_some() && dep.source_loader.as_deref() == preferred_loader;
                let old_matches_loader = preferred_loader.is_some()
                    && existing.source_loader.as_deref() == preferred_loader;
                let better_range = existing.range.is_none() && dep.range.is_some();
                if (new_matches_loader && !old_matches_loader)
                    || (new_matches_loader == old_matches_loader && better_range)
                {
                    deduped.insert(key, dep);
                }
            }
        }
    }

    let mut out: Vec<ModDepConstraint> = deduped
        .into_values()
        .map(|dep| {
            let lower = dep.id.to_ascii_lowercase();
            let mut matched_mods: Vec<DepRef> = by_mod_id
                .get(&lower)
                .into_iter()
                .flatten()
                .copied()
                .filter(|&idx| Some(idx) != self_idx)
                .map(|idx| DepRef {
                    file_name: nodes[idx].file_name.clone(),
                    title: nodes[idx].title.clone(),
                    enabled: nodes[idx].enabled,
                })
                .collect();
            matched_mods.sort_by_key(|d| (!d.enabled, d.title.to_lowercase()));
            matched_mods.dedup_by(|a, b| a.file_name.eq_ignore_ascii_case(&b.file_name));

            let status = if is_builtin_mod_id(&lower) {
                ConstraintStatus::Builtin
            } else if matched_mods.iter().any(|m| m.enabled) {
                ConstraintStatus::MatchedEnabled
            } else if !matched_mods.is_empty() {
                ConstraintStatus::MatchedDisabled
            } else {
                ConstraintStatus::Missing
            };

            ModDepConstraint {
                id: dep.id,
                version_range: dep.range,
                side: dep.side,
                optional: dep.optional,
                status,
                matched_mods,
            }
        })
        .collect();

    out.sort_by_key(|c| {
        let builtin_rank = u8::from(c.status == ConstraintStatus::Builtin);
        (c.optional, builtin_rank, c.id.to_ascii_lowercase())
    });
    out
}

impl InstanceContent {
    /// 按需探测单个模组（`.jar`/`.litemod` 或 `.disabled`）的 Jar-in-Jar 嵌套与依赖/冲突详情，
    /// 并与当前实例已安装模组交叉比对满足/冲突状态。
    pub fn mod_relations(&self, file_name: &str) -> Result<ModRelationsView, ContentError> {
        let (base_name, _) = strip_disabled_suffix(file_name.trim());
        safe_content_name(ContentKind::Mod, base_name)?;
        if !is_mod_archive_name(base_name) {
            return Err(ContentError::Message(format!(
                "文件 {base_name} 不是支持的模组归档（.jar / .litemod）"
            )));
        }
        let (path, disabled) = self.existing(ContentKind::Mod, base_name)?;
        if !path.is_file() {
            return Err(ContentError::NotFound(base_name.to_owned()));
        }

        let probe = probe_jar(&path)
            .map_err(|err| ContentError::Message(format!("无法解析模组 {base_name}：{err}")))?;
        let graph = self.build_mod_graph()?;

        let self_idx = graph.by_file.get(&base_name.to_ascii_lowercase()).copied();
        let mut by_mod_id: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, node) in graph.nodes.iter().enumerate() {
            for mid in &node.jar_meta.provided_ids {
                by_mod_id.entry(mid.clone()).or_default().push(idx);
            }
        }

        let embedded = extract_embedded(&probe);
        let self_ids = own_provided_ids(&probe);
        let preferred_loader = probe.loader.as_deref();

        // 必选与可选依赖分开去重（同时过滤自依赖）；若同一个 ID 已出现在必选依赖中，不再重复列为可选
        let required_id_set: HashSet<String> = probe
            .depends
            .iter()
            .map(|d| d.id.trim().to_ascii_lowercase())
            .collect();
        let dep_iter = probe.depends.iter().cloned().map(|d| (d, false)).chain(
            probe
                .optional_depends
                .iter()
                .filter(|d| !required_id_set.contains(&d.id.trim().to_ascii_lowercase()))
                .cloned()
                .map(|d| (d, true)),
        );

        let depends = build_constraints(
            dep_iter,
            &self_ids,
            &by_mod_id,
            self_idx,
            &graph.nodes,
            preferred_loader,
        );
        let breaks = build_constraints(
            probe.breaks.iter().cloned().map(|d| (d, false)),
            &self_ids,
            &by_mod_id,
            self_idx,
            &graph.nodes,
            preferred_loader,
        );

        let mut required_by: Vec<DepRef> = self_idx
            .map(|idx| {
                graph.required_by[idx]
                    .iter()
                    .map(|&dep_idx| DepRef {
                        file_name: graph.nodes[dep_idx].file_name.clone(),
                        title: graph.nodes[dep_idx].title.clone(),
                        enabled: graph.nodes[dep_idx].enabled,
                    })
                    .collect()
            })
            .unwrap_or_default();
        required_by.sort_by_key(|d| (!d.enabled, d.title.to_lowercase()));

        let mut provides = probe.provides.clone();
        provides.sort_by_key(|p| p.to_ascii_lowercase());
        provides.dedup_by(|a, b| a.eq_ignore_ascii_case(b));

        Ok(ModRelationsView {
            file_name: base_name.to_owned(),
            enabled: !disabled,
            mod_id: probe.mod_id,
            name: probe.name,
            version: probe.version,
            loader: probe.loader,
            provides,
            embedded,
            depends,
            breaks,
            required_by,
        })
    }
}
