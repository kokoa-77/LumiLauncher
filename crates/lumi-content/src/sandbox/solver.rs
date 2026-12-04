//! 纯 Rust 零外部依赖版本区间求解器与因果冲突解释树生成器。
//!
//! 兼容两套生态语法：
//! - Fabric / Quilt SemVer 谓词：`*`、`1.2.x`、`^1.2.0`、`~1.2.3`、`>=1.20.1 <1.21.0`、`||`；
//! - Forge / NeoForge Maven 区间：`[1.0,2.0)`、`(,1.5]`、`[1.2.3]`、逗号分隔并集。

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

/// 一个参与依赖求解的模组依赖约束。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepConstraint {
    pub target_id: String,
    pub range_raw: String,
    pub mandatory: bool,
}

/// 沙盒推演里的一个候选活跃节点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolverNode {
    pub file_name: String,
    pub title: String,
    pub provided_ids: Vec<String>,
    pub version: Option<String>,
    pub dependencies: Vec<DepConstraint>,
}

/// 因果冲突解释树节点（面向前端直观排障展示）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ConflictExplanation {
    pub file_name: String,
    pub title: String,
    pub target_mod_id: String,
    pub required_range: String,
    pub found_version: Option<String>,
    pub summary: String,
    pub steps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedVersion {
    nums: Vec<u64>,
    pre: Vec<PrePart>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PrePart {
    Num(u64),
    Text(String),
}

fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let no_build = raw.split('+').next()?.trim();
    let stripped = no_build
        .strip_prefix('v')
        .or_else(|| no_build.strip_prefix('V'))
        .unwrap_or(no_build);
    if stripped.is_empty() {
        return None;
    }
    let (core, pre_str) = match stripped.split_once('-') {
        Some((a, b)) => (a, Some(b)),
        None => (stripped, None),
    };
    let mut nums = Vec::new();
    for seg in core.split('.') {
        if let Ok(n) = seg.parse::<u64>() {
            nums.push(n);
        } else {
            return None;
        }
    }
    if nums.is_empty() {
        return None;
    }
    let pre = match pre_str {
        Some(p) if !p.is_empty() => p
            .split('.')
            .map(|part| match part.parse::<u64>() {
                Ok(n) => PrePart::Num(n),
                Err(_) => PrePart::Text(part.to_ascii_lowercase()),
            })
            .collect(),
        _ => Vec::new(),
    };
    Some(ParsedVersion { nums, pre })
}

impl Ord for PrePart {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (PrePart::Num(a), PrePart::Num(b)) => a.cmp(b),
            (PrePart::Num(_), PrePart::Text(_)) => Ordering::Less,
            (PrePart::Text(_), PrePart::Num(_)) => Ordering::Greater,
            (PrePart::Text(a), PrePart::Text(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PrePart {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ParsedVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        let len = self.nums.len().max(other.nums.len());
        for i in 0..len {
            let a = self.nums.get(i).copied().unwrap_or(0);
            let b = other.nums.get(i).copied().unwrap_or(0);
            match a.cmp(&b) {
                Ordering::Equal => {}
                ord => return ord,
            }
        }
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => self.pre.cmp(&other.pre),
        }
    }
}

impl PartialOrd for ParsedVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// 判断给定版本号是否满足单个 Maven 区间片段（如 `[1.0,2.0)` 或 `(,1.5]`）。
fn match_maven_segment(version: &ParsedVersion, seg: &str) -> Option<bool> {
    let trimmed = seg.trim();
    if !(trimmed.starts_with('[') || trimmed.starts_with('('))
        || !(trimmed.ends_with(']') || trimmed.ends_with(')'))
    {
        return None;
    }
    let inc_low = trimmed.starts_with('[');
    let inc_high = trimmed.ends_with(']');
    let inner = &trimmed[1..trimmed.len() - 1];
    if !inner.contains(',') {
        // 精确版本 `[1.2.3]`
        let exact = parse_version(inner)?;
        return Some(inc_low && inc_high && version == &exact);
    }
    let (low_raw, high_raw) = inner.split_once(',')?;
    let low_ok = if low_raw.trim().is_empty() {
        true
    } else {
        let low = parse_version(low_raw)?;
        if inc_low {
            version >= &low
        } else {
            version > &low
        }
    };
    let high_ok = if high_raw.trim().is_empty() {
        true
    } else {
        let high = parse_version(high_raw)?;
        if inc_high {
            version <= &high
        } else {
            version < &high
        }
    };
    Some(low_ok && high_ok)
}

/// 拆分 Maven 逗号分隔的并集区间 `[a,b),[c,)`（保留括号内的逗号）。
fn split_maven_union(raw: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (idx, ch) in raw.char_indices() {
        match ch {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = (depth - 1).max(0),
            ',' if depth == 0 => {
                let slice = raw[start..idx].trim();
                if !slice.is_empty() {
                    parts.push(slice);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = raw[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn match_single_predicate(version: &ParsedVersion, token: &str) -> bool {
    let tok = token.trim();
    if tok.is_empty() || tok == "*" || tok.eq_ignore_ascii_case("x") {
        return true;
    }
    if let Some(rest) = tok.strip_prefix(">=") {
        return parse_version(rest).is_none_or(|v| version >= &v);
    }
    if let Some(rest) = tok.strip_prefix("<=") {
        return parse_version(rest).is_none_or(|v| version <= &v);
    }
    if let Some(rest) = tok.strip_prefix('>') {
        return parse_version(rest).is_none_or(|v| version > &v);
    }
    if let Some(rest) = tok.strip_prefix('<') {
        return parse_version(rest).is_none_or(|v| version < &v);
    }
    if let Some(rest) = tok.strip_prefix('=') {
        return parse_version(rest).is_none_or(|v| version == &v);
    }
    if let Some(rest) = tok.strip_prefix('^') {
        let Some(base) = parse_version(rest) else {
            return true;
        };
        if version < &base {
            return false;
        }
        let major = base.nums.first().copied().unwrap_or(0);
        let minor = base.nums.get(1).copied().unwrap_or(0);
        let upper_nums = if major > 0 {
            vec![major + 1, 0, 0]
        } else if minor > 0 {
            vec![0, minor + 1, 0]
        } else {
            vec![0, 0, base.nums.get(2).copied().unwrap_or(0) + 1]
        };
        let upper = ParsedVersion {
            nums: upper_nums,
            pre: Vec::new(),
        };
        return version < &upper;
    }
    if let Some(rest) = tok.strip_prefix('~') {
        let Some(base) = parse_version(rest) else {
            return true;
        };
        if version < &base {
            return false;
        }
        let major = base.nums.first().copied().unwrap_or(0);
        let upper_nums = if base.nums.len() >= 2 {
            vec![major, base.nums[1] + 1, 0]
        } else {
            vec![major + 1, 0, 0]
        };
        let upper = ParsedVersion {
            nums: upper_nums,
            pre: Vec::new(),
        };
        return version < &upper;
    }
    // 通配符如 `1.20.x` 或 `1.x`
    if tok.contains(".x") || tok.contains(".X") || tok.contains(".*") {
        let prefix: Vec<&str> = tok
            .split('.')
            .take_while(|p| !p.eq_ignore_ascii_case("x") && *p != "*")
            .collect();
        for (idx, seg) in prefix.iter().enumerate() {
            if let Ok(expected) = seg.parse::<u64>()
                && version.nums.get(idx).copied().unwrap_or(0) != expected
            {
                return false;
            }
        }
        return true;
    }
    // 裸版本号按精确匹配或 Fabric 兼容前缀处理
    parse_version(tok).is_none_or(|v| version == &v)
}

/// 判断给定版本号字符串是否满足 Fabric SemVer 或 Maven/Forge 版本范围表达式。
/// 无法解析的占位符（如 `${version}` 或空串）保守返回 `true`，避免误报正常模组。
pub fn version_satisfies(candidate_version: &str, range_expr: &str) -> bool {
    let expr = range_expr.trim();
    if expr.is_empty() || expr == "*" || expr.contains("${") {
        return true;
    }
    let Some(ver) = parse_version(candidate_version) else {
        return true;
    };

    // Maven 风格 `[1.0,2.0),[2.5,)`
    if expr.contains('[') || expr.contains('(') {
        let union = split_maven_union(expr);
        if union.is_empty() {
            return true;
        }
        let mut any_parsed = false;
        for seg in union {
            if let Some(matched) = match_maven_segment(&ver, seg) {
                any_parsed = true;
                if matched {
                    return true;
                }
            }
        }
        if any_parsed {
            return false;
        }
    }

    // Fabric / SemVer `||` 并集，内部空格为交集
    for or_branch in expr.split("||") {
        let branch = or_branch.trim();
        if branch.is_empty() {
            continue;
        }
        let all_ok = branch
            .split_whitespace()
            .all(|pred| match_single_predicate(&ver, pred));
        if all_ok {
            return true;
        }
    }
    false
}

/// 评估目标沙盒集合内的所有强依赖与版本区间约束，返回带因果路径的冲突解释列表。
pub fn evaluate_dependencies(
    nodes: &[SolverNode],
    target_game_version: &str,
    target_loader: &str,
) -> Vec<ConflictExplanation> {
    // 收集目标环境提供的伪节点版本（minecraft / loader / java）
    let mut provided: BTreeMap<String, Vec<(String, Option<String>)>> = BTreeMap::new();
    provided.insert(
        "minecraft".to_owned(),
        vec![("Minecraft".to_owned(), Some(target_game_version.to_owned()))],
    );

    let loader_norm = target_loader.trim().to_ascii_lowercase();
    let loader_keys: &[&str] = match loader_norm.as_str() {
        "fabric" => &["fabricloader", "fabric-loader", "fabric"],
        "quilt" => &["quilt_loader", "fabricloader"],
        "neoforge" => &["neoforge"],
        "forge" => &["forge"],
        _ => &[],
    };
    for key in loader_keys {
        provided.insert((*key).to_owned(), vec![(target_loader.to_owned(), None)]);
    }
    provided.insert("java".to_owned(), vec![("Java".to_owned(), None)]);

    for node in nodes {
        for id in &node.provided_ids {
            provided
                .entry(id.to_ascii_lowercase())
                .or_default()
                .push((node.title.clone(), node.version.clone()));
        }
    }

    let mut conflicts = Vec::new();
    let mut seen_pairs: BTreeSet<(String, String)> = BTreeSet::new();

    for node in nodes {
        for dep in &node.dependencies {
            if !dep.mandatory {
                continue;
            }
            let target_id = dep.target_id.to_ascii_lowercase();
            // 本模组自己提供的模块跳过自检
            if node
                .provided_ids
                .iter()
                .any(|own| own.eq_ignore_ascii_case(&target_id))
            {
                continue;
            }
            if !seen_pairs.insert((node.file_name.to_lowercase(), target_id.clone())) {
                continue;
            }

            let Some(providers) = provided.get(&target_id) else {
                conflicts.push(ConflictExplanation {
                    file_name: node.file_name.clone(),
                    title: node.title.clone(),
                    target_mod_id: target_id.clone(),
                    required_range: dep.range_raw.clone(),
                    found_version: None,
                    summary: format!("{} 缺少必需前置 `{}`", node.title, target_id),
                    steps: vec![
                        format!(
                            "模组 {} ({}) 声明强依赖 `{}`",
                            node.title, node.file_name, target_id
                        ),
                        if dep.range_raw.is_empty() || dep.range_raw == "*" {
                            "目标版本迁移列表未包含提供该 ID 的活跃模组".to_owned()
                        } else {
                            format!(
                                "要求版本范围 `{}`，但目标环境中未找到对应模组",
                                dep.range_raw
                            )
                        },
                    ],
                });
                continue;
            };

            // 若有任意提供方版本满足约束则通过（若提供方版本未知如加载器占位 `None` 则放行）
            let satisfied = providers.iter().any(|(_, ver_opt)| match ver_opt {
                Some(ver) => version_satisfies(ver, &dep.range_raw),
                None => true,
            });
            if !satisfied {
                let (prov_title, prov_ver) = &providers[0];
                let found_str = prov_ver.clone().unwrap_or_else(|| "unknown".to_owned());
                conflicts.push(ConflictExplanation {
                    file_name: node.file_name.clone(),
                    title: node.title.clone(),
                    target_mod_id: target_id.clone(),
                    required_range: dep.range_raw.clone(),
                    found_version: prov_ver.clone(),
                    summary: format!(
                        "{} 与 {} 版本不匹配（需要 `{}`，目标为 `{}`）",
                        node.title, prov_title, dep.range_raw, found_str
                    ),
                    steps: vec![
                        format!(
                            "模组 {} 要求 `{}` 满足 `{}`",
                            node.title, target_id, dep.range_raw
                        ),
                        format!(
                            "沙盒推演中 `{}` 的实际版本为 `{}`（冲突）",
                            prov_title, found_str
                        ),
                    ],
                });
            }
        }
    }

    conflicts
}

#[cfg(test)]
mod tests {
    use super::{DepConstraint, SolverNode, evaluate_dependencies, version_satisfies};

    #[test]
    fn evaluates_semver_and_maven_ranges() {
        assert!(version_satisfies("1.21.1", ">=1.21 <1.22"));
        assert!(!version_satisfies("1.20.6", ">=1.21 <1.22"));
        assert!(version_satisfies("1.4.2", "^1.2.0"));
        assert!(!version_satisfies("2.0.0", "^1.2.0"));
        assert!(version_satisfies("1.2.8", "~1.2.3"));
        assert!(!version_satisfies("1.3.0", "~1.2.3"));
        assert!(version_satisfies("1.20.4", "1.20.x"));
        assert!(version_satisfies("2.1.0", "[2.0,3.0)"));
        assert!(!version_satisfies("3.0.0", "[2.0,3.0)"));
        assert!(version_satisfies("0.9.5", "(,1.0]"));
        assert!(version_satisfies("1.5.0", "1.2.0 || >=1.5.0"));
    }

    #[test]
    fn builds_causal_conflict_explanation_tree() {
        let nodes = vec![
            SolverNode {
                file_name: "iris-1.7.jar".to_owned(),
                title: "Iris".to_owned(),
                provided_ids: vec!["iris".to_owned()],
                version: Some("1.7.0".to_owned()),
                dependencies: vec![
                    DepConstraint {
                        target_id: "sodium".to_owned(),
                        range_raw: ">=0.6.0".to_owned(),
                        mandatory: true,
                    },
                    DepConstraint {
                        target_id: "fabric-api".to_owned(),
                        range_raw: "*".to_owned(),
                        mandatory: true,
                    },
                ],
            },
            SolverNode {
                file_name: "sodium-0.5.8.jar".to_owned(),
                title: "Sodium".to_owned(),
                provided_ids: vec!["sodium".to_owned()],
                version: Some("0.5.8".to_owned()),
                dependencies: vec![],
            },
        ];

        let conflicts = evaluate_dependencies(&nodes, "1.21.1", "fabric");
        assert_eq!(conflicts.len(), 2);
        assert!(
            conflicts
                .iter()
                .any(|c| c.target_mod_id == "sodium" && c.steps.len() == 2)
        );
        assert!(
            conflicts
                .iter()
                .any(|c| c.target_mod_id == "fabric-api" && c.found_version.is_none())
        );
    }
}
