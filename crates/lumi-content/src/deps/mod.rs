//! 模组离线反向依赖图与孤儿前置识别引擎（V1.1-B2）。
//!
//! 结合两路信号零联网构建实例模组依赖图：
//! 1. **离线解析 `.jar` 清单**：支持 Fabric（`fabric.mod.json` 含 `provides` 与嵌套 `jars` 子模块）、
//!    Quilt（`quilt.mod.json`）、NeoForge（`META-INF/neoforge.mods.toml`）与 Forge（`META-INF/mods.toml`），
//!    结果按 `file_key` 缓存在 `.mcl-store/mod-deps.json`，二次扫描毫秒级完成；
//! 2. **启动器安装记录（`Lumi/content.json`）**：利用 `auto_dependency` 标记与安装时记录的 `dep_projects`，
//!    精准区分「自动拉入的前置库」与「玩家主动安装的模组」。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::identify::{IdentityCache, file_key};
use super::{ContentError, ContentKind, InstanceContent, display_name, record_key};
use lumi_foundation::fs::{read_json, write_json_atomic};

const DEPS_CACHE_FILE: &str = "mod-deps.json";
/// 解析规则升级时递增，自动失效旧缓存并重扫 JAR。
const DEPS_CACHE_VERSION: u32 = 4;
const MAX_CACHE_ENTRIES: usize = 2000;

mod relations;
pub use relations::{ConstraintStatus, EmbeddedModInfo, ModDepConstraint, ModRelationsView};

/// 依赖关系引用的一个本地模组。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct DepRef {
    pub file_name: String,
    pub title: String,
    pub enabled: bool,
}

/// 单个模组在实例中的正/反向依赖信息。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ModDepInfo {
    /// 哪些本地模组依赖它
    pub required_by: Vec<DepRef>,
    /// 它依赖哪些本地模组
    pub requires: Vec<DepRef>,
    /// 是否由启动器作为依赖自动安装
    pub auto_dependency: bool,
    /// 内嵌 Jar-in-Jar 子模组/库数量（0 表示无内嵌，复用已有缓存零额外读盘）
    pub embedded_count: u32,
}

/// 整个实例的模组反向依赖图（键为启用态文件名 `file_name`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ModDepsGraph {
    pub items: BTreeMap<String, ModDepInfo>,
}

/// 即将对模组执行的变更类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ImpactAction {
    Disable,
    Remove,
}

/// 停用或卸载某个模组时，仍被其他已启用模组依赖的告警项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct DependentWarning {
    pub target_file: String,
    pub target_title: String,
    pub dependents: Vec<DepRef>,
}

/// 卸载目标模组后失去全部依赖方的孤儿前置候选。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct OrphanDep {
    pub file_name: String,
    pub title: String,
    pub version: Option<String>,
    pub size: f64,
    /// 为 true 表示当初由启动器作为前置自动安装，弹窗默认勾选清理
    pub auto_dependency: bool,
    /// 原本依赖它的被删模组名列表（便于向用户说明为什么它变成孤儿）
    pub freed_by: Vec<String>,
}

/// 停用或卸载模组前的依赖影响分析报告。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ModImpactReport {
    pub dependent_warnings: Vec<DependentWarning>,
    pub orphans: Vec<OrphanDep>,
}

/// 单个 `.jar` 解析出的规范化模组 ID、必选依赖 ID 与官方库声明（全小写、去重、已滤除内置运行时）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JarDepMeta {
    pub provided_ids: Vec<String>,
    pub required_ids: Vec<String>,
    /// 模组清单明确声明为库（Fabric `modmenu.badges: ["library"]` 或 Forge/NeoForge `FMLModType: LIBRARY/GAMELIBRARY`）
    #[serde(default)]
    pub is_library: bool,
    /// 内嵌 Jar-in-Jar 子模组/库数量（与 `ModRelationsView.embedded.len()` 保持同一事实源）
    #[serde(default)]
    pub embedded_count: u32,
}

#[derive(Debug, Serialize, Deserialize)]
struct DepsCache {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    entries: BTreeMap<String, JarDepMeta>,
}

impl Default for DepsCache {
    fn default() -> Self {
        Self {
            version: DEPS_CACHE_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

impl DepsCache {
    fn load(store_root: &Path) -> Self {
        match read_json::<Self>(&store_root.join(DEPS_CACHE_FILE)) {
            Ok(Some(cache)) if cache.version == DEPS_CACHE_VERSION => cache,
            Ok(Some(_)) => Self::default(),
            Ok(None) => Self::default(),
            Err(error) => {
                tracing::warn!(%error, "读取模组依赖缓存失败，重新扫描");
                Self::default()
            }
        }
    }

    fn save(&mut self, store_root: &Path) {
        self.version = DEPS_CACHE_VERSION;
        if self.entries.len() > MAX_CACHE_ENTRIES {
            let excess = self.entries.len() - MAX_CACHE_ENTRIES;
            let keys: Vec<String> = self.entries.keys().take(excess).cloned().collect();
            for k in keys {
                self.entries.remove(&k);
            }
        }
        if let Err(error) = write_json_atomic(&store_root.join(DEPS_CACHE_FILE), self) {
            tracing::warn!(%error, "保存模组依赖缓存失败");
        }
    }
}

fn normalize_mod_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "*" || is_builtin_mod_id(&trimmed) {
        return None;
    }
    Some(trimmed)
}

/// 过滤 Minecraft / 加载器 / Java 运行时内置 ID，避免把它们当成外部模组依赖。
pub(super) fn is_builtin_mod_id(id: &str) -> bool {
    matches!(
        id,
        "minecraft"
            | "java"
            | "forge"
            | "neoforge"
            | "fml"
            | "javafml"
            | "lowcodefml"
            | "fabricloader"
            | "fabric-loader"
            | "quilt_loader"
            | "quilt_base"
            | "mixinextras"
    )
}

/// 离线解析单个 `.jar` / `.litemod` 文件提供的模组 ID、必选依赖 ID 与官方库标记（统一委托 `jar_probe`）。
pub(crate) fn read_jar_deps(file: &Path) -> JarDepMeta {
    let Ok(probe) = crate::jar_probe::probe_jar(file) else {
        return JarDepMeta::default();
    };

    let mut provided = BTreeSet::new();
    let mut required = BTreeSet::new();

    let mut collect = |p: &crate::jar_probe::JarProbe, include_requires: bool| {
        if let Some(id) = p.mod_id.as_deref().and_then(normalize_mod_id) {
            provided.insert(id);
        }
        for alias in &p.provides {
            if let Some(id) = normalize_mod_id(alias) {
                provided.insert(id);
            }
        }
        for emb in &p.embedded_ids {
            if let Some(id) = normalize_mod_id(emb) {
                provided.insert(id);
            }
        }
        if include_requires {
            for dep in &p.depends {
                if dep
                    .side
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("server"))
                {
                    continue;
                }
                if let Some(id) = normalize_mod_id(&dep.id) {
                    required.insert(id);
                }
            }
        }
    };

    collect(&probe, true);
    for sub in &probe.embedded_probes {
        collect(sub, false);
    }

    // 移除自依赖（例如同一个多模块 JAR 内部声明的相互依赖）
    for own in &provided {
        required.remove(own);
    }

    let embedded_count =
        u32::try_from(relations::extract_embedded(&probe).len()).unwrap_or(u32::MAX);

    JarDepMeta {
        provided_ids: provided.into_iter().collect(),
        required_ids: required.into_iter().collect(),
        is_library: probe.is_language_provider_or_library,
        embedded_count,
    }
}

pub(super) struct ModNode {
    pub(super) file_name: String,
    pub(super) title: String,
    pub(super) version: Option<String>,
    pub(super) size: u64,
    pub(super) enabled: bool,
    pub(super) locked: bool,
    pub(super) project_id: Option<String>,
    pub(super) auto_dependency: bool,
    pub(super) dep_projects: Vec<String>,
    pub(super) jar_meta: JarDepMeta,
}

pub(super) struct ResolvedGraph {
    pub(super) nodes: Vec<ModNode>,
    /// `by_file[lowercase(file_name)] -> index`
    pub(super) by_file: HashMap<String, usize>,
    /// `requires[i]` = 模组 `i` 直接依赖的本地模组下标集合
    pub(super) requires: Vec<BTreeSet<usize>>,
    /// `required_by[i]` = 直接依赖模组 `i` 的本地模组下标集合
    pub(super) required_by: Vec<BTreeSet<usize>>,
}

impl InstanceContent {
    /// 扫描实例 `mods/` 构建离线反向依赖图（带持久化缓存，毫秒级返回）。
    pub(super) fn build_mod_graph(&self) -> Result<ResolvedGraph, ContentError> {
        let records = self.load_records();
        let locks = self.load_locks();
        let id_cache = IdentityCache::load(self.store.root());
        let mut deps_cache = DepsCache::load(self.store.root());
        let mut cache_dirty = false;

        let scanned = self.scan(ContentKind::Mod)?;
        let mut nodes = Vec::with_capacity(scanned.len());

        for s in scanned {
            if !s.metadata.is_file() {
                continue;
            }
            let rkey = record_key(ContentKind::Mod, &s.file_name);
            let record = records.get(&rkey);
            let id_fkey = file_key(ContentKind::Mod.folder(), &s.disk_name, &s.metadata);
            let dep_fkey = file_key(ContentKind::Mod.folder(), &s.file_name, &s.metadata);
            let sha1 = id_cache.hash_of(&id_fkey);
            let identity = sha1.and_then(|h| id_cache.identity(h));

            let jar_meta = if let Some(cached) = deps_cache.entries.get(&dep_fkey) {
                cached.clone()
            } else {
                let parsed = read_jar_deps(&self.folder(ContentKind::Mod).join(&s.disk_name));
                deps_cache.entries.insert(dep_fkey, parsed.clone());
                cache_dirty = true;
                parsed
            };

            let title = record
                .map(|r| r.title.clone())
                .or_else(|| identity.map(|i| i.title.clone()))
                .unwrap_or_else(|| display_name(&s.file_name));
            let version = record
                .map(|r| r.version_number.clone())
                .or_else(|| identity.and_then(|i| i.version.clone()));
            let project_id = record
                .map(|r| r.project_id.clone())
                .or_else(|| identity.and_then(|i| i.project_id.clone()));

            nodes.push(ModNode {
                file_name: s.file_name,
                title,
                version,
                size: s.metadata.len(),
                enabled: !s.disabled,
                locked: locks.contains(&rkey),
                project_id,
                auto_dependency: record.is_some_and(|r| r.auto_dependency),
                dep_projects: record.map_or_else(Vec::new, |r| r.dep_projects.clone()),
                jar_meta,
            });
        }

        if cache_dirty {
            deps_cache.save(self.store.root());
        }

        let mut by_file = HashMap::with_capacity(nodes.len());
        let mut by_mod_id: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_project_id: HashMap<String, Vec<usize>> = HashMap::new();

        for (idx, node) in nodes.iter().enumerate() {
            by_file.insert(node.file_name.to_ascii_lowercase(), idx);
            for mid in &node.jar_meta.provided_ids {
                by_mod_id.entry(mid.clone()).or_default().push(idx);
            }
            if let Some(pid) = &node.project_id {
                by_project_id
                    .entry(pid.to_ascii_lowercase())
                    .or_default()
                    .push(idx);
            }
        }

        let mut requires = vec![BTreeSet::new(); nodes.len()];
        let mut required_by = vec![BTreeSet::new(); nodes.len()];

        for (idx, node) in nodes.iter().enumerate() {
            // 信号 1：JAR 清单声明的必选 modId
            for req_id in &node.jar_meta.required_ids {
                if let Some(providers) = by_mod_id.get(req_id) {
                    for &dep_idx in providers {
                        if dep_idx != idx {
                            requires[idx].insert(dep_idx);
                            required_by[dep_idx].insert(idx);
                        }
                    }
                }
            }
            // 信号 2：通过启动器安装时记录的依赖项目 ID
            for dep_pid in &node.dep_projects {
                if let Some(providers) = by_project_id.get(&dep_pid.to_ascii_lowercase()) {
                    for &dep_idx in providers {
                        if dep_idx != idx {
                            requires[idx].insert(dep_idx);
                            required_by[dep_idx].insert(idx);
                        }
                    }
                }
            }
        }

        Ok(ResolvedGraph {
            nodes,
            by_file,
            requires,
            required_by,
        })
    }

    /// 返回实例全部模组的反向依赖图（供内容列表展示「被 XX 依赖」与「孤儿前置」标记）。
    pub fn mod_deps(&self) -> Result<ModDepsGraph, ContentError> {
        let graph = self.build_mod_graph()?;
        let mut items = BTreeMap::new();
        for (idx, node) in graph.nodes.iter().enumerate() {
            let mut req_by: Vec<DepRef> = graph.required_by[idx]
                .iter()
                .map(|&i| DepRef {
                    file_name: graph.nodes[i].file_name.clone(),
                    title: graph.nodes[i].title.clone(),
                    enabled: graph.nodes[i].enabled,
                })
                .collect();
            req_by.sort_by_key(|d| (!d.enabled, d.title.to_lowercase()));

            let mut reqs: Vec<DepRef> = graph.requires[idx]
                .iter()
                .map(|&i| DepRef {
                    file_name: graph.nodes[i].file_name.clone(),
                    title: graph.nodes[i].title.clone(),
                    enabled: graph.nodes[i].enabled,
                })
                .collect();
            reqs.sort_by_key(|d| d.title.to_lowercase());

            items.insert(
                node.file_name.clone(),
                ModDepInfo {
                    required_by: req_by,
                    requires: reqs,
                    auto_dependency: node.auto_dependency,
                    embedded_count: node.jar_meta.embedded_count,
                },
            );
        }
        Ok(ModDepsGraph { items })
    }

    /// 分析停用或卸载指定模组集合的影响：
    /// 1. 仍被其他已启用模组依赖时产出 `dependent_warnings`；
    /// 2. 卸载时采用不动点传播找出失去全部依赖方的孤儿前置 `orphans`（锁定版本的模组绝不判为孤儿）。
    pub fn analyze_mod_impact(
        &self,
        file_names: &[String],
        action: ImpactAction,
    ) -> Result<ModImpactReport, ContentError> {
        let graph = self.build_mod_graph()?;
        let target_indices: BTreeSet<usize> = file_names
            .iter()
            .filter_map(|name| graph.by_file.get(&name.to_ascii_lowercase()).copied())
            .collect();
        if target_indices.is_empty() {
            return Ok(ModImpactReport::default());
        }

        // 1. 被依赖预警：检查是否仍有处于启用状态、且不在本次目标集合里的模组依赖它
        let mut dependent_warnings = Vec::new();
        for &idx in &target_indices {
            let mut dependents: Vec<DepRef> = graph.required_by[idx]
                .iter()
                .filter(|&&dep_of| !target_indices.contains(&dep_of) && graph.nodes[dep_of].enabled)
                .map(|&dep_of| DepRef {
                    file_name: graph.nodes[dep_of].file_name.clone(),
                    title: graph.nodes[dep_of].title.clone(),
                    enabled: graph.nodes[dep_of].enabled,
                })
                .collect();
            if !dependents.is_empty() {
                dependents.sort_by_key(|d| d.title.to_lowercase());
                dependent_warnings.push(DependentWarning {
                    target_file: graph.nodes[idx].file_name.clone(),
                    target_title: graph.nodes[idx].title.clone(),
                    dependents,
                });
            }
        }
        dependent_warnings.sort_by_key(|w| w.target_title.to_lowercase());

        // 2. 孤儿前置识别（仅卸载时计算，支持 A → B → C 传递孤儿）
        let mut orphans = Vec::new();
        if action == ImpactAction::Remove {
            let mut gone = target_indices.clone();
            let mut orphan_indices = BTreeSet::new();
            loop {
                let mut added_any = false;
                for idx in 0..graph.nodes.len() {
                    let candidate = &graph.nodes[idx];
                    if gone.contains(&idx) || candidate.locked {
                        continue;
                    }
                    // 仅对「启动器自动拉入的前置」或「清单明确声明为库」的模组做孤儿判定，
                    // 避免卸载附属模组（如 Iris / Create 附属）时误把主模组（Sodium / Create）判成孤儿。
                    if !candidate.auto_dependency && !candidate.jar_meta.is_library {
                        continue;
                    }
                    let deps = &graph.required_by[idx];
                    if deps.is_empty() {
                        continue;
                    }
                    // 至少被一个将要移除的模组依赖，且没有任何留存模组再依赖它
                    let lost_all = deps.iter().all(|d| gone.contains(d));
                    if lost_all {
                        gone.insert(idx);
                        orphan_indices.insert(idx);
                        added_any = true;
                    }
                }
                if !added_any {
                    break;
                }
            }

            for idx in orphan_indices {
                let node = &graph.nodes[idx];
                let mut freed_by: Vec<String> = graph.required_by[idx]
                    .iter()
                    .map(|&i| graph.nodes[i].title.clone())
                    .collect();
                freed_by.sort_by_key(|t| t.to_lowercase());
                freed_by.dedup();
                orphans.push(OrphanDep {
                    file_name: node.file_name.clone(),
                    title: node.title.clone(),
                    version: node.version.clone(),
                    size: node.size as f64,
                    auto_dependency: node.auto_dependency,
                    freed_by,
                });
            }
            // 自动前置排在前面，方便一眼确认
            orphans.sort_by_key(|o| (!o.auto_dependency, o.title.to_lowercase()));
        }

        Ok(ModImpactReport {
            dependent_warnings,
            orphans,
        })
    }
}

#[cfg(test)]
mod tests;
