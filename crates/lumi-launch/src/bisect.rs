//! 冲突外科 2.0：全加载器拓扑感知 Zeller `ddmin` 冲突排错状态机（`BisectSession`）。
//!
//! - 统一复用 `lumi_content::mod_scan` 与 `lumi_content::jar_probe`，覆盖 `mods/` 与 `mods/<game_version>/`
//!   及 Fabric / Quilt / Forge / NeoForge / LiteLoader (`.litemod`) 全加载器；
//! - 传递依赖闭包保护：每轮测试子集自动附带其强依赖树，避免拆散前置引发假崩溃；
//! - 单模组故障按 $\lceil \log_2 N \rceil$ 极速定位；若两边各自正常（说明存在跨组多模组交互冲突），
//!   自动回溯并切换 Zeller `ddmin` 补集最小化算法，精确定位最小冲突模组对（例如 A + B）。

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use lumi_content::jar_probe::probe_jar;
use lumi_content::mod_scan::{ModInventory, safe_mod_rel_path, strip_disabled_suffix};
use lumi_foundation::fs::{read_json, write_json_atomic};
use lumi_foundation::now_millis;
use lumi_foundation::paths::META_DIR;
use lumi_instance::InstanceConfig;

const SESSION_FILE: &str = "bisect-session.json";
const DISABLED_SUFFIX: &str = ".disabled";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum BisectOutcome {
    Crashed,
    Healthy,
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum BisectState {
    Running,
    Found,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct BisectGroup {
    pub id: String,
    pub label: String,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct BisectSessionView {
    pub state: BisectState,
    pub round: u32,
    pub estimated_rounds: u32,
    pub total_groups: u32,
    pub suspect_groups: u32,
    pub pinned_library_count: u32,
    pub active_test_files: Vec<String>,
    pub suspects: Vec<BisectGroup>,
    pub culprit: Option<BisectGroup>,
    pub started_at_ms: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum DdminMode {
    BinaryFastPath,
    ComplementMinimization,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DdminState {
    mode: DdminMode,
    rollback_suspects: Vec<BisectGroup>,
    granularity: usize,
    chunk_index: usize,
    some_complement_reduced: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedBisect {
    state: BisectState,
    round: u32,
    total_groups: u32,
    started_at_ms: f64,
    original_enabled: Vec<String>,
    pinned_libraries: Vec<String>,
    #[serde(default)]
    dep_closure: HashMap<String, Vec<String>>,
    suspects: Vec<BisectGroup>,
    split_idx: usize,
    #[serde(default)]
    ddmin: Option<DdminState>,
    culprit: Option<BisectGroup>,
}

impl PersistedBisect {
    fn current_active_groups(&self) -> Vec<usize> {
        if let Some(dd) = &self.ddmin
            && dd.mode == DdminMode::ComplementMinimization
        {
            let (start, end) = chunk_bounds(self.suspects.len(), dd.granularity, dd.chunk_index);
            return (0..self.suspects.len())
                .filter(|&idx| idx < start || idx >= end)
                .collect();
        }
        (0..self.split_idx.min(self.suspects.len())).collect()
    }

    fn active_test_file_set(&self) -> HashSet<String> {
        let mut enabled: HashSet<String> = self.pinned_libraries.iter().cloned().collect();
        if self.state == BisectState::Found {
            if let Some(culprit) = &self.culprit {
                for f in &culprit.files {
                    enabled.insert(f.clone());
                }
            }
            return enabled;
        }
        for idx in self.current_active_groups() {
            if let Some(group) = self.suspects.get(idx) {
                for f in &group.files {
                    enabled.insert(f.clone());
                }
                if let Some(deps) = self.dep_closure.get(&group.id) {
                    for dep_file in deps {
                        enabled.insert(dep_file.clone());
                    }
                }
            }
        }
        enabled
    }

    fn to_view(&self) -> BisectSessionView {
        let active_test_files: Vec<String> = if self.state == BisectState::Found {
            self.culprit
                .as_ref()
                .map(|c| c.files.clone())
                .unwrap_or_default()
        } else {
            let mut list = Vec::new();
            for idx in self.current_active_groups() {
                if let Some(g) = self.suspects.get(idx) {
                    list.extend(g.files.iter().cloned());
                }
            }
            list
        };

        let remaining_rounds = if self.state == BisectState::Found || self.suspects.len() <= 1 {
            0
        } else {
            ((self.suspects.len() as f64).log2().ceil() as u32).max(1)
        };

        BisectSessionView {
            state: self.state,
            round: self.round,
            estimated_rounds: self.round.saturating_add(remaining_rounds).max(1),
            total_groups: self.total_groups,
            suspect_groups: u32::try_from(self.suspects.len()).unwrap_or(u32::MAX),
            pinned_library_count: u32::try_from(self.pinned_libraries.len()).unwrap_or(u32::MAX),
            active_test_files,
            suspects: self.suspects.clone(),
            culprit: self.culprit.clone(),
            started_at_ms: self.started_at_ms,
        }
    }
}

fn chunk_bounds(len: usize, granularity: usize, chunk_index: usize) -> (usize, usize) {
    let g = granularity.max(1).min(len.max(1));
    let base = len / g;
    let rem = len % g;
    let mut start = 0;
    for i in 0..chunk_index.min(g) {
        start += base + usize::from(i < rem);
    }
    let size = base + usize::from(chunk_index < rem);
    (start, (start + size).min(len))
}

fn session_path(instance_dir: &Path) -> std::path::PathBuf {
    instance_dir.join(META_DIR).join(SESSION_FILE)
}

fn set_enabled_set(
    instance_dir: &Path,
    config: &InstanceConfig,
    enabled_targets: &HashSet<String>,
) -> Result<(), io::Error> {
    let mods_dir = instance_dir.join("mods");
    for item in ModInventory::scan(instance_dir, config).files {
        let (base_rel, is_enabled) = strip_disabled_suffix(&item.rel_path);
        let base = base_rel.to_owned();
        let want_enabled = enabled_targets.contains(&base);
        if want_enabled == is_enabled {
            continue;
        }
        let next_rel = if want_enabled {
            base
        } else {
            format!("{base}{DISABLED_SUFFIX}")
        };
        let next_path = safe_mod_rel_path(&mods_dir, &next_rel)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
        if !next_path.exists() {
            if let Some(parent) = next_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::rename(&item.path, &next_path)?;
        }
    }
    Ok(())
}

fn apply_current_round(
    instance_dir: &Path,
    config: &InstanceConfig,
    session: &PersistedBisect,
) -> Result<(), io::Error> {
    let enabled = session.active_test_file_set();
    set_enabled_set(instance_dir, config, &enabled)
}

pub fn get_session(instance_dir: &Path) -> Option<BisectSessionView> {
    read_json::<PersistedBisect>(&session_path(instance_dir))
        .ok()
        .flatten()
        .map(|s| s.to_view())
}

struct ModNodeMeta {
    rel_path: String,
    id: String,
    label: String,
    is_library: bool,
    provides_lower: Vec<String>,
    depends_lower: Vec<String>,
}

fn compute_transitive_closure(
    nodes: &[ModNodeMeta],
    id_to_idx: &HashMap<String, Vec<usize>>,
) -> HashMap<String, Vec<String>> {
    let mut closure = HashMap::new();
    for (start_idx, start) in nodes.iter().enumerate() {
        let mut visited = HashSet::new();
        visited.insert(start_idx);
        let mut queue = VecDeque::new();
        for dep in &start.depends_lower {
            if let Some(targets) = id_to_idx.get(dep) {
                for &t in targets {
                    if visited.insert(t) {
                        queue.push_back(t);
                    }
                }
            }
        }
        let mut dep_files = Vec::new();
        while let Some(cur) = queue.pop_front() {
            dep_files.push(nodes[cur].rel_path.clone());
            for dep in &nodes[cur].depends_lower {
                if let Some(targets) = id_to_idx.get(dep) {
                    for &t in targets {
                        if visited.insert(t) {
                            queue.push_back(t);
                        }
                    }
                }
            }
        }
        if !dep_files.is_empty() {
            closure.insert(start.id.clone(), dep_files);
        }
    }
    closure
}

/// 启动一轮全加载器拓扑感知 Zeller `ddmin` 排错，自动应用第 1 轮测试配置。
pub fn start_session(
    instance_dir: &Path,
    config: &InstanceConfig,
) -> Result<BisectSessionView, io::Error> {
    if let Some(existing) = get_session(instance_dir) {
        return Ok(existing);
    }

    let enabled_items: Vec<_> = ModInventory::scan(instance_dir, config)
        .files
        .into_iter()
        .filter(|m| m.enabled)
        .collect();

    if enabled_items.len() < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "至少需要 2 个已启用模组才能开始二分排错",
        ));
    }

    let mut original_enabled: Vec<String> =
        enabled_items.iter().map(|m| m.rel_path.clone()).collect();
    original_enabled.sort();

    let mut nodes: Vec<ModNodeMeta> = Vec::with_capacity(enabled_items.len());
    let mut required_ids: HashSet<String> = HashSet::new();

    for item in &enabled_items {
        let probe = probe_jar(&item.path).unwrap_or_default();
        let id = probe
            .mod_id
            .clone()
            .unwrap_or_else(|| item.rel_path.clone());
        let label = probe.name.clone().unwrap_or_else(|| id.clone());
        let mut provides_lower = vec![id.to_ascii_lowercase()];
        for p in &probe.provides {
            provides_lower.push(p.to_ascii_lowercase());
        }
        for e in &probe.embedded_ids {
            provides_lower.push(e.to_ascii_lowercase());
        }
        let mut depends_lower = Vec::new();
        for d in &probe.depends {
            let key = d.id.trim().to_ascii_lowercase();
            if !key.is_empty()
                && !matches!(
                    key.as_str(),
                    "minecraft" | "java" | "fabricloader" | "forge" | "neoforge" | "liteloader"
                )
            {
                required_ids.insert(key.clone());
                depends_lower.push(key);
            }
        }
        nodes.push(ModNodeMeta {
            rel_path: item.rel_path.clone(),
            id,
            label,
            is_library: probe.is_language_provider_or_library,
            provides_lower,
            depends_lower,
        });
    }

    let mut id_to_idx: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, node) in nodes.iter().enumerate() {
        for key in &node.provides_lower {
            id_to_idx.entry(key.clone()).or_default().push(idx);
        }
    }
    let dep_closure = compute_transitive_closure(&nodes, &id_to_idx);

    let mut pinned_libraries = Vec::new();
    let mut suspects = Vec::new();
    for node in &nodes {
        let is_shared_dep =
            node.is_library || node.provides_lower.iter().any(|k| required_ids.contains(k));
        if is_shared_dep {
            pinned_libraries.push(node.rel_path.clone());
        } else {
            suspects.push(BisectGroup {
                id: node.id.clone(),
                label: node.label.clone(),
                files: vec![node.rel_path.clone()],
            });
        }
    }

    if suspects.len() < 2 {
        pinned_libraries.clear();
        suspects = nodes
            .iter()
            .map(|n| BisectGroup {
                id: n.id.clone(),
                label: n.label.clone(),
                files: vec![n.rel_path.clone()],
            })
            .collect();
    }

    let rollback_suspects = suspects.clone();
    let split_idx = (suspects.len() / 2).max(1);
    let session = PersistedBisect {
        state: BisectState::Running,
        round: 1,
        total_groups: u32::try_from(suspects.len()).unwrap_or(u32::MAX),
        started_at_ms: now_millis() as f64,
        original_enabled,
        pinned_libraries,
        dep_closure,
        suspects,
        split_idx,
        ddmin: Some(DdminState {
            mode: DdminMode::BinaryFastPath,
            rollback_suspects,
            granularity: 2,
            chunk_index: 0,
            some_complement_reduced: false,
        }),
        culprit: None,
    };

    apply_current_round(instance_dir, config, &session)?;
    write_json_atomic(&session_path(instance_dir), &session)
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(session.to_view())
}

fn finalize_multi_culprit(session: &mut PersistedBisect) {
    let ids: Vec<&str> = session.suspects.iter().map(|g| g.id.as_str()).collect();
    let labels: Vec<&str> = session.suspects.iter().map(|g| g.label.as_str()).collect();
    let files: Vec<String> = session
        .suspects
        .iter()
        .flat_map(|g| g.files.iter().cloned())
        .collect();
    session.state = BisectState::Found;
    session.culprit = Some(BisectGroup {
        id: ids.join("+"),
        label: labels.join(" + "),
        files,
    });
    session.split_idx = session.suspects.len();
}

/// 上报本轮测试结果（崩溃 / 正常 / 跳过），推进二分或 Zeller `ddmin` 状态机并应用下一轮。
pub fn step_session(
    instance_dir: &Path,
    config: &InstanceConfig,
    outcome: BisectOutcome,
) -> Result<BisectSessionView, io::Error> {
    let mut session = read_json::<PersistedBisect>(&session_path(instance_dir))
        .map_err(|e| io::Error::other(e.to_string()))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "当前没有进行中的二分排错会话"))?;

    if session.state == BisectState::Found {
        return Ok(session.to_view());
    }

    let ddmin_mode = session
        .ddmin
        .as_ref()
        .map_or(DdminMode::BinaryFastPath, |d| d.mode);

    match ddmin_mode {
        DdminMode::BinaryFastPath => {
            let split = session.split_idx.min(session.suspects.len());
            match outcome {
                BisectOutcome::Crashed => {
                    session.suspects.truncate(split);
                    if let Some(dd) = &mut session.ddmin {
                        dd.rollback_suspects = session.suspects.clone();
                    }
                    if session.suspects.len() <= 1 {
                        finalize_multi_culprit(&mut session);
                    } else {
                        session.round = session.round.saturating_add(1);
                        session.split_idx = (session.suspects.len() / 2).max(1);
                        apply_current_round(instance_dir, config, &session)?;
                    }
                }
                BisectOutcome::Healthy => {
                    let rest = session.suspects.split_off(split);
                    if !rest.is_empty() && session.suspects.len() + rest.len() > 1 {
                        // 快速分支还能继续：先测试后半段（保持单故障 O(log2 N)）
                        session.suspects = rest;
                        session.round = session.round.saturating_add(1);
                        session.split_idx = (session.suspects.len() / 2).max(1);
                        if session.suspects.len() == 1 {
                            // 还只剩最后一个单体，须实测它是否自己能复现；若随后仍 Healthy 则回滚走 ddmin！
                            apply_current_round(instance_dir, config, &session)?;
                        } else {
                            apply_current_round(instance_dir, config, &session)?;
                        }
                    } else {
                        // 单体测试依然 Healthy：证明不存在单一罪魁，回滚至完整嫌疑集并启用 Zeller ddmin 补集最小化！
                        let rollback = session
                            .ddmin
                            .as_ref()
                            .map(|d| d.rollback_suspects.clone())
                            .filter(|r| !r.is_empty())
                            .unwrap_or_else(|| session.suspects.clone());
                        if rollback.len() <= 1 {
                            session.suspects = rollback;
                            finalize_multi_culprit(&mut session);
                        } else {
                            session.suspects = rollback.clone();
                            let n = 2.min(session.suspects.len());
                            session.ddmin = Some(DdminState {
                                mode: DdminMode::ComplementMinimization,
                                rollback_suspects: rollback,
                                granularity: n,
                                chunk_index: 0,
                                some_complement_reduced: false,
                            });
                            session.round = session.round.saturating_add(1);
                            apply_current_round(instance_dir, config, &session)?;
                        }
                    }
                }
                BisectOutcome::Skip => {
                    session.suspects.rotate_left(split);
                    session.round = session.round.saturating_add(1);
                    session.split_idx = (session.suspects.len() / 2).max(1);
                    apply_current_round(instance_dir, config, &session)?;
                }
            }
        }
        DdminMode::ComplementMinimization => {
            let dd = session.ddmin.get_or_insert_with(|| DdminState {
                mode: DdminMode::ComplementMinimization,
                rollback_suspects: session.suspects.clone(),
                granularity: 2.min(session.suspects.len().max(1)),
                chunk_index: 0,
                some_complement_reduced: false,
            });
            match outcome {
                BisectOutcome::Crashed => {
                    // 去掉当前 chunk 后仍然崩溃 -> 该 chunk 与故障无关，缩减到补集！
                    let (start, end) =
                        chunk_bounds(session.suspects.len(), dd.granularity, dd.chunk_index);
                    let mut next_suspects =
                        Vec::with_capacity(session.suspects.len() - (end - start));
                    for (idx, g) in session.suspects.iter().enumerate() {
                        if idx < start || idx >= end {
                            next_suspects.push(g.clone());
                        }
                    }
                    session.suspects = next_suspects;
                    if session.suspects.len() <= 1 {
                        finalize_multi_culprit(&mut session);
                    } else {
                        dd.granularity = dd
                            .granularity
                            .saturating_sub(1)
                            .max(2)
                            .min(session.suspects.len());
                        dd.chunk_index = 0;
                        dd.some_complement_reduced = false;
                        session.round = session.round.saturating_add(1);
                        apply_current_round(instance_dir, config, &session)?;
                    }
                }
                BisectOutcome::Healthy | BisectOutcome::Skip => {
                    // 当前 chunk 不可缺少，试下一块补集
                    dd.chunk_index += 1;
                    if dd.chunk_index >= dd.granularity {
                        if dd.granularity >= session.suspects.len() {
                            // 所有单元素补集均恢复正常 -> 当前集合即为 1-极小冲突交互组合！
                            finalize_multi_culprit(&mut session);
                        } else {
                            dd.granularity = (dd.granularity * 2).min(session.suspects.len());
                            dd.chunk_index = 0;
                            dd.some_complement_reduced = false;
                            session.round = session.round.saturating_add(1);
                            apply_current_round(instance_dir, config, &session)?;
                        }
                    } else {
                        session.round = session.round.saturating_add(1);
                        apply_current_round(instance_dir, config, &session)?;
                    }
                }
            }
        }
    }

    write_json_atomic(&session_path(instance_dir), &session)
        .map_err(|e| io::Error::other(e.to_string()))?;
    Ok(session.to_view())
}

/// 中止排错并 100% 还原所有模组到开始二分前的原始启停状态。
pub fn abort_session(instance_dir: &Path, config: &InstanceConfig) -> Result<(), io::Error> {
    if let Some(session) = read_json::<PersistedBisect>(&session_path(instance_dir))
        .map_err(|e| io::Error::other(e.to_string()))?
    {
        let original: HashSet<String> = session.original_enabled.into_iter().collect();
        set_enabled_set(instance_dir, config, &original)?;
    }
    let path = session_path(instance_dir);
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    Ok(())
}

/// 锁定元凶后一键收尾：恢复全部无辜模组，仅禁用元凶模组并结束排错会话。
pub fn finish_disable_culprit(
    instance_dir: &Path,
    config: &InstanceConfig,
) -> Result<Vec<String>, io::Error> {
    let session = read_json::<PersistedBisect>(&session_path(instance_dir))
        .map_err(|e| io::Error::other(e.to_string()))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "当前没有二分排错会话"))?;

    let culprit_files: HashSet<String> = session
        .culprit
        .as_ref()
        .map(|c| c.files.iter().cloned().collect())
        .unwrap_or_default();

    let mut restored: HashSet<String> = session.original_enabled.into_iter().collect();
    for bad in &culprit_files {
        restored.remove(bad);
    }
    set_enabled_set(instance_dir, config, &restored)?;

    let path = session_path(instance_dir);
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    let mut disabled: Vec<String> = culprit_files.into_iter().collect();
    disabled.sort();
    Ok(disabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    fn fabric_cfg() -> InstanceConfig {
        InstanceConfig::new(
            "t",
            "1.20.1",
            Some(lumi_instance::LoaderRef {
                kind: lumi_instance::LoaderKind::Fabric,
                version: "0.16.0".into(),
            }),
        )
    }

    fn write_fabric_jar(path: &Path, id: &str, dep: Option<&str>) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let f = std::fs::File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        z.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        let json = match dep {
            Some(d) => format!(r#"{{"id":"{id}","name":"{id}","depends":{{"{d}":"*"}}}}"#),
            None => format!(r#"{{"id":"{id}","name":"{id}"}}"#),
        };
        z.write_all(json.as_bytes()).unwrap();
        z.finish().unwrap();
    }

    #[test]
    fn bisect_pins_shared_library_and_pinpoints_culprit_in_log2_rounds() {
        let dir = TempDir::new().unwrap();
        let mods = dir.path().join("mods");
        fs::create_dir_all(&mods).unwrap();

        write_fabric_jar(&mods.join("fabric-api.jar"), "fabric-api", None);
        for name in ["mod-a", "mod-b", "mod-c", "mod-d"] {
            write_fabric_jar(&mods.join(format!("{name}.jar")), name, Some("fabric-api"));
        }

        let s1 = start_session(dir.path(), &fabric_cfg()).unwrap();
        assert_eq!(s1.pinned_library_count, 1);
        assert_eq!(s1.suspect_groups, 4);
        assert!(mods.join("fabric-api.jar").is_file(), "前置库必须保持启用");

        // 假设 mod-c 是元凶：第 1 轮测 [mod-a, mod-b] 正常 -> 缩到 [mod-c, mod-d]
        let s2 = step_session(dir.path(), &fabric_cfg(), BisectOutcome::Healthy).unwrap();
        assert_eq!(s2.state, BisectState::Running);
        assert_eq!(s2.suspect_groups, 2);

        // 第 2 轮测 [mod-c] 崩溃 -> 精准锁定 mod-c
        let s3 = step_session(dir.path(), &fabric_cfg(), BisectOutcome::Crashed).unwrap();
        assert_eq!(s3.state, BisectState::Found);
        assert_eq!(s3.culprit.as_ref().map(|c| c.id.as_str()), Some("mod-c"));

        let disabled = finish_disable_culprit(dir.path(), &fabric_cfg()).unwrap();
        assert_eq!(disabled, vec!["mod-c.jar"]);
        assert!(mods.join("mod-c.jar.disabled").is_file());
        assert!(mods.join("mod-a.jar").is_file());
        assert!(mods.join("mod-d.jar").is_file());
        assert!(mods.join("fabric-api.jar").is_file());
    }

    #[test]
    fn ddmin_isolates_two_mod_interaction_conflict_across_halves() {
        let dir = TempDir::new().unwrap();
        let mods = dir.path().join("mods");
        fs::create_dir_all(&mods).unwrap();

        for name in ["mod-a", "mod-b", "mod-c", "mod-d"] {
            write_fabric_jar(&mods.join(format!("{name}.jar")), name, None);
        }

        // 真实故障规则：只有当 mod-a 与 mod-c 同时启用时才崩溃！
        let is_crash = || mods.join("mod-a.jar").is_file() && mods.join("mod-c.jar").is_file();

        let mut view = start_session(dir.path(), &fabric_cfg()).unwrap();
        for _ in 0..20 {
            if view.state == BisectState::Found {
                break;
            }
            let outcome = if is_crash() {
                BisectOutcome::Crashed
            } else {
                BisectOutcome::Healthy
            };
            view = step_session(dir.path(), &fabric_cfg(), outcome).unwrap();
        }
        assert_eq!(view.state, BisectState::Found);
        let culprit = view.culprit.expect("应定位交互冲突对");
        let mut files = culprit.files.clone();
        files.sort();
        assert_eq!(files, vec!["mod-a.jar", "mod-c.jar"]);
    }

    /// Fabric 实例只加载 `mods/` 根目录，子目录里的 jar 游戏不会加载，二分不该碰它们
    /// （以前读不到实例配置时会退回「什么版本号子目录都扫」）。
    #[test]
    fn a_fabric_instance_never_bisects_version_subdir_mods() {
        let dir = TempDir::new().unwrap();
        let mods = dir.path().join("mods");
        for name in ["mod-a", "mod-b"] {
            write_fabric_jar(&mods.join(format!("{name}.jar")), name, None);
        }
        write_fabric_jar(&mods.join("1.20.1").join("mod-c.jar"), "mod-c", None);
        let view = start_session(dir.path(), &fabric_cfg()).unwrap();
        let mut all: Vec<String> = view.suspects.iter().flat_map(|g| g.files.clone()).collect();
        all.extend(view.active_test_files.clone());
        assert!(
            all.iter().all(|f| !f.contains("mod-c")),
            "子目录里的 mod-c 不该出现：{all:?}"
        );
    }
}
