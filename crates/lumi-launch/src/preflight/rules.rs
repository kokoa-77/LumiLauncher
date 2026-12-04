//! 启动前本地预检规则引擎（复用 `lumi_content::jar_probe`、`mod_scan` 与 `lumi_meta::range`）。

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;

use lumi_content::jar_probe::{JarProbe, probe_jar};
use lumi_content::mod_scan::{ModScanScope, ScannedModFile, scan_mods_dir_scoped};
use lumi_foundation::jsonc::parse_lenient_json;
use lumi_instance::LoaderKind;
use lumi_meta::range::{JavaVersionSet, VersionSet};

use super::{PreflightIssue, PreflightIssueKind};

const MAX_META_BYTES: u64 = 2 * 1024 * 1024;
const FABRIC_BRIDGE_ID: &str = "sinytra-connector";

#[derive(Debug, Clone)]
pub(super) struct ScannedMod {
    pub(super) file: ScannedModFile,
    pub(super) probe: JarProbe,
    pub(super) display_name: String,
    pub(super) mod_ids: Vec<String>,
    pub(super) java_range: Option<JavaVersionSet>,
}

#[derive(Debug, Default)]
pub(crate) struct FabricDepOverrides {
    global_ignored: HashSet<String>,
    per_mod_ignored: HashMap<String, HashSet<String>>,
}

impl FabricDepOverrides {
    pub(crate) fn is_ignored(&self, mod_ids: &[String], dep_lower: &str) -> bool {
        if self.global_ignored.contains(dep_lower) {
            return true;
        }
        mod_ids.iter().any(|id| {
            self.per_mod_ignored
                .get(&id.to_ascii_lowercase())
                .is_some_and(|deps| deps.contains(dep_lower))
        })
    }
}

/// 读取 Fabric 官方依赖覆写文件 `config/fabric_loader_dependencies.json` 中的 `-depends`。
pub(crate) fn load_fabric_dep_overrides(instance_dir: &Path) -> FabricDepOverrides {
    let path = instance_dir
        .join("config")
        .join("fabric_loader_dependencies.json");
    let Ok(file) = File::open(&path) else {
        return FabricDepOverrides::default();
    };
    let mut bytes = Vec::new();
    if file.take(MAX_META_BYTES).read_to_end(&mut bytes).is_err() {
        return FabricDepOverrides::default();
    }
    let Some(json) = parse_lenient_json(&bytes) else {
        return FabricDepOverrides::default();
    };
    let Some(overrides) = json.get("overrides").and_then(|v| v.as_object()) else {
        return FabricDepOverrides::default();
    };
    let mut out = FabricDepOverrides::default();
    for (mod_id, rule) in overrides {
        let Some(removed) = rule.get("-depends").and_then(|v| v.as_object()) else {
            continue;
        };
        let keys: Vec<String> = removed
            .keys()
            .map(|k| k.trim().to_ascii_lowercase())
            .filter(|k| !k.is_empty())
            .collect();
        if mod_id == "*" {
            out.global_ignored.extend(keys);
        } else {
            out.per_mod_ignored
                .entry(mod_id.trim().to_ascii_lowercase())
                .or_default()
                .extend(keys);
        }
    }
    out
}

pub(super) fn scan_enabled_mods(
    mods_dir: &Path,
    scope: ModScanScope<'_>,
) -> (u32, Vec<ScannedMod>) {
    let files: Vec<ScannedModFile> = scan_mods_dir_scoped(mods_dir, scope)
        .into_iter()
        .filter(|m| m.enabled)
        .collect();
    let checked = u32::try_from(files.len()).unwrap_or(u32::MAX);
    let mut parsed = Vec::with_capacity(files.len());
    for file in files {
        let Ok(probe) = probe_jar(&file.path) else {
            continue;
        };
        if !probe.has_recognized_identity() {
            continue;
        }
        let mod_ids = collect_top_ids(&probe);
        let display_name = probe
            .name
            .clone()
            .or_else(|| probe.mod_id.clone())
            .unwrap_or_else(|| file.file_name.clone());
        let java_range = effective_mod_java_range(&probe);
        parsed.push(ScannedMod {
            file,
            probe,
            display_name,
            mod_ids,
            java_range,
        });
    }
    (checked, parsed)
}

fn collect_top_ids(probe: &JarProbe) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(id) = &probe.mod_id {
        ids.push(id.clone());
    }
    if probe.is_optifine && !ids.iter().any(|x| x.eq_ignore_ascii_case("optifine")) {
        ids.push("optifine".to_owned());
    }
    ids
}

fn effective_mod_java_range(probe: &JarProbe) -> Option<JavaVersionSet> {
    let mut combined: Option<JavaVersionSet> = probe.java_range.clone();
    for sub in &probe.embedded_probes {
        if let Some(sub_range) = &sub.java_range {
            combined = Some(match combined {
                Some(cur) => cur.intersect(sub_range),
                None => sub_range.clone(),
            });
        }
    }
    combined
}

pub(super) fn highest_mod_java(
    parsed: &[ScannedMod],
    overrides: &FabricDepOverrides,
) -> Option<(u32, String)> {
    let mut best: Option<(u32, String)> = None;
    for m in parsed {
        let Some(range) = &m.java_range else {
            continue;
        };
        if overrides.is_ignored(&m.mod_ids, "java") {
            continue;
        }
        if let Some(major) = range.min_major()
            && best.as_ref().is_none_or(|(cur, _)| major > *cur)
        {
            best = Some((major, m.display_name.clone()));
        }
    }
    best
}

pub(super) fn evaluate_mods(
    mods: &[ScannedMod],
    instance_loader: Option<LoaderKind>,
    game_version: Option<&str>,
    aux_loaders: &[String],
    overrides: &FabricDepOverrides,
) -> Vec<PreflightIssue> {
    let mut issues = Vec::new();
    let mut seen_ids: HashMap<String, Vec<String>> = HashMap::new();
    let mut installed_versions: HashMap<String, Vec<(String, Option<String>)>> = HashMap::new();
    let mut all_present: HashSet<String> = HashSet::new();

    for m in mods {
        for id in &m.mod_ids {
            let key = id.to_ascii_lowercase();
            seen_ids
                .entry(key.clone())
                .or_default()
                .push(m.file.rel_path.clone());
            installed_versions
                .entry(key.clone())
                .or_default()
                .push((m.display_name.clone(), m.probe.version.clone()));
            all_present.insert(key);
        }
        for alias in &m.probe.provides {
            let key = alias.to_ascii_lowercase();
            installed_versions
                .entry(key.clone())
                .or_default()
                .push((m.display_name.clone(), m.probe.version.clone()));
            all_present.insert(key);
        }
        for emb in &m.probe.embedded_ids {
            let key = emb.to_ascii_lowercase();
            all_present.insert(key);
        }
        for sub in &m.probe.embedded_probes {
            if let Some(id) = &sub.mod_id {
                let key = id.to_ascii_lowercase();
                installed_versions
                    .entry(key.clone())
                    .or_default()
                    .push((m.display_name.clone(), sub.version.clone()));
                all_present.insert(key);
            }
            for alias in &sub.provides {
                all_present.insert(alias.to_ascii_lowercase());
            }
        }
    }

    // 1. 重复 modId
    for (id, files) in &seen_ids {
        if files.len() > 1 {
            issues.push(PreflightIssue {
                kind: PreflightIssueKind::DuplicateModId,
                mod_name: Some(id.clone()),
                target: id.clone(),
                detail: files.join(" / "),
            });
        }
    }

    let has_connector = all_present.contains(FABRIC_BRIDGE_ID)
        || all_present.contains("connector")
        || all_present.contains("connectormod");
    let has_optifabric = all_present.contains("optifabric");
    let has_liteloader_aux = aux_loaders.iter().any(|l| l == "LiteLoader");

    // 2. 加载器错配检查
    if let Some(loader) = instance_loader {
        check_wrong_loaders(
            mods,
            loader,
            game_version,
            has_connector,
            has_optifabric,
            has_liteloader_aux,
            &mut issues,
        );
    }

    // 3. 缺失前置 & 版本区间校验 & breaks 冲突
    check_dependencies_and_breaks(
        mods,
        instance_loader,
        has_connector,
        &all_present,
        &installed_versions,
        game_version,
        overrides,
        &mut issues,
    );

    // 4. OptiFine / LiteLoader / Mixin 已知渲染链与运行时冲突
    let legacy_mc = is_legacy_mc(game_version);
    check_mixin_and_renderer_conflicts(
        mods,
        &all_present,
        has_optifabric,
        aux_loaders,
        legacy_mc,
        &mut issues,
    );

    issues
}

fn is_legacy_mc(game_version: Option<&str>) -> bool {
    game_version.is_some_and(|gv| {
        gv.starts_with("1.7.")
            || gv.starts_with("1.8.")
            || gv.starts_with("1.9.")
            || gv.starts_with("1.10.")
            || gv.starts_with("1.11.")
            || gv.starts_with("1.12.")
    })
}

fn check_wrong_loaders(
    mods: &[ScannedMod],
    loader: LoaderKind,
    game_version: Option<&str>,
    has_connector: bool,
    has_optifabric: bool,
    has_liteloader_aux: bool,
    issues: &mut Vec<PreflightIssue>,
) {
    let legacy_mc = is_legacy_mc(game_version);

    for m in mods {
        // 语言提供器 / 公共库（如 KotlinForForge）与内嵌 Forge+NeoForge 双端包不误报
        if m.probe.is_optifine {
            let incompatible = match loader {
                LoaderKind::Fabric
                | LoaderKind::Quilt
                | LoaderKind::LegacyFabric
                | LoaderKind::Babric => !has_optifabric,
                LoaderKind::NeoForge => !has_connector,
                LoaderKind::Forge => false,
            };
            if incompatible {
                issues.push(PreflightIssue {
                    kind: PreflightIssueKind::WrongLoader,
                    mod_name: Some(m.display_name.clone()),
                    target: "OptiFine (Forge)".to_owned(),
                    detail: m.file.rel_path.clone(),
                });
            }
            continue;
        }

        if m.file.is_litemod || m.probe.loader.as_deref() == Some("liteloader") {
            let allowed = has_liteloader_aux || (legacy_mc && matches!(loader, LoaderKind::Forge));
            if !allowed {
                issues.push(PreflightIssue {
                    kind: PreflightIssueKind::WrongLoader,
                    mod_name: Some(m.display_name.clone()),
                    target: "LiteLoader".to_owned(),
                    detail: m.file.rel_path.clone(),
                });
            }
            continue;
        }

        if m.probe.loader_ids.is_empty() || m.probe.is_language_provider_or_library {
            continue;
        }

        let compatible = match loader {
            LoaderKind::Fabric | LoaderKind::LegacyFabric | LoaderKind::Babric => {
                m.probe.loader_ids.iter().any(|l| l == "fabric")
            }
            LoaderKind::Quilt => m
                .probe
                .loader_ids
                .iter()
                .any(|l| l == "quilt" || l == "fabric"),
            LoaderKind::NeoForge => {
                m.probe.loader_ids.iter().any(|l| l == "neoforge")
                    || (has_connector && m.probe.loader_ids.iter().any(|l| l == "fabric"))
            }
            LoaderKind::Forge => m.probe.loader_ids.iter().any(|l| l == "forge"),
        };

        if !compatible {
            let label = m
                .probe
                .loader_ids
                .first()
                .map(|l| format_loader_label(l))
                .unwrap_or("Unknown");
            issues.push(PreflightIssue {
                kind: PreflightIssueKind::WrongLoader,
                mod_name: Some(m.display_name.clone()),
                target: label.to_owned(),
                detail: m.file.rel_path.clone(),
            });
        }
    }
}

fn format_loader_label(raw: &str) -> &'static str {
    match raw {
        "fabric" => "Fabric",
        "quilt" => "Quilt",
        "neoforge" => "NeoForge",
        "forge" => "Forge",
        "liteloader" => "LiteLoader",
        "optifine" => "OptiFine",
        _ => "Mod",
    }
}

fn instance_loader_key(loader: Option<LoaderKind>) -> Option<&'static str> {
    match loader? {
        LoaderKind::Fabric => Some("fabric"),
        LoaderKind::Quilt => Some("quilt"),
        LoaderKind::Forge => Some("forge"),
        LoaderKind::NeoForge => Some("neoforge"),
        LoaderKind::LegacyFabric => Some("legacyfabric"),
        LoaderKind::Babric => Some("babric"),
    }
}

fn dep_applies_to_instance(
    source_loader: Option<&str>,
    instance_loader: Option<LoaderKind>,
    legacy_mc: bool,
    has_connector: bool,
) -> bool {
    let Some(src) = source_loader else {
        return true;
    };
    let Some(loader) = instance_loader else {
        return true;
    };
    match loader {
        LoaderKind::Forge if legacy_mc => matches!(src, "forge_legacy" | "liteloader"),
        LoaderKind::Forge => matches!(src, "forge" | "forge_legacy"),
        LoaderKind::NeoForge => {
            matches!(src, "neoforge" | "forge") || (has_connector && src == "fabric")
        }
        LoaderKind::Fabric | LoaderKind::LegacyFabric | LoaderKind::Babric => src == "fabric",
        LoaderKind::Quilt => matches!(src, "quilt" | "fabric"),
    }
}

fn parse_mc_version_set(mc_range: &str, is_maven: bool) -> Option<VersionSet> {
    if is_maven {
        return VersionSet::parse_maven(mc_range);
    }
    let trimmed = mc_range.trim();
    let is_plain_two_part = !trimmed.is_empty()
        && !trimmed.contains(['[', '(', '>', '<', '~', '^', '=', 'x', 'X', '*'])
        && trimmed.split('.').count() == 2
        && trimmed
            .split('.')
            .all(|p| p.chars().all(|c| c.is_ascii_digit()));
    if is_plain_two_part {
        VersionSet::parse_fabric(&format!("{trimmed}.x"))
    } else {
        VersionSet::parse_fabric(trimmed)
    }
}

#[allow(clippy::too_many_arguments)]
fn check_dependencies_and_breaks(
    mods: &[ScannedMod],
    instance_loader: Option<LoaderKind>,
    has_connector: bool,
    all_present: &HashSet<String>,
    installed_versions: &HashMap<String, Vec<(String, Option<String>)>>,
    game_version: Option<&str>,
    overrides: &FabricDepOverrides,
    issues: &mut Vec<PreflightIssue>,
) {
    let has_fabric_api =
        all_present.contains("fabric-api") || all_present.contains("quilted_fabric_api");
    let legacy_mc = is_legacy_mc(game_version);
    let loader_key = instance_loader_key(instance_loader);
    let mut missing_seen: HashSet<(String, String)> = HashSet::new();
    let mut mismatch_seen: HashSet<(String, String)> = HashSet::new();

    for m in mods {
        // 3a. 检查模组声明的 minecraft 版本范围（按当前实例加载器与世代精确隔离匹配）
        if let Some(gv) = game_version
            && let Some((mc_range, is_maven)) =
                m.probe
                    .minecraft_range_for(loader_key, legacy_mc, has_connector)
            && !overrides.is_ignored(&m.mod_ids, "minecraft")
            && let Some(set) = parse_mc_version_set(mc_range, is_maven)
            && !set.is_any()
            && !set.is_empty()
            && !set.contains(gv)
            && mismatch_seen.insert((m.file.rel_path.clone(), "minecraft".to_owned()))
        {
            issues.push(PreflightIssue {
                kind: PreflightIssueKind::IncompatibleDependencyVersion,
                mod_name: Some(m.display_name.clone()),
                target: format!("minecraft {}", set.format_human()),
                detail: format!("当前游戏版本 {gv} 不满足 {mc_range}"),
            });
        }

        // 3b. 必选依赖缺失 / 版本区间不匹配
        for dep in &m.probe.depends {
            if !dep_applies_to_instance(
                dep.source_loader.as_deref(),
                instance_loader,
                legacy_mc,
                has_connector,
            ) {
                continue;
            }
            if dep
                .side
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("server"))
            {
                continue;
            }
            if m.probe
                .environment
                .as_deref()
                .is_some_and(|e| e.eq_ignore_ascii_case("server"))
            {
                continue;
            }
            let dep_key = dep.id.trim().to_ascii_lowercase();
            if dep_key.is_empty() || is_builtin_id(&dep_key) {
                continue;
            }
            if has_fabric_api && is_fabric_api_submodule(&dep_key) {
                continue;
            }
            if overrides.is_ignored(&m.mod_ids, &dep_key) {
                continue;
            }
            if m.mod_ids
                .iter()
                .any(|self_id| self_id.eq_ignore_ascii_case(&dep_key))
            {
                continue;
            }

            if !all_present.contains(&dep_key) {
                if missing_seen.insert((m.file.rel_path.clone(), dep_key.clone())) {
                    issues.push(PreflightIssue {
                        kind: PreflightIssueKind::MissingDependency,
                        mod_name: Some(m.display_name.clone()),
                        target: dep.id.clone(),
                        detail: m.file.rel_path.clone(),
                    });
                }
                continue;
            }

            if let Some(range_raw) = dep.range.as_deref()
                && let Some(providers) = installed_versions.get(&dep_key)
            {
                let is_maven = matches!(
                    dep.source_loader.as_deref().or(m.probe.loader.as_deref()),
                    Some("forge" | "neoforge")
                );
                let parsed = if is_maven {
                    VersionSet::parse_maven(range_raw)
                } else {
                    VersionSet::parse_fabric(range_raw)
                };
                if let Some(set) = parsed
                    && !set.is_any()
                    && !set.is_empty()
                {
                    let concrete_versions: Vec<&str> = providers
                        .iter()
                        .filter_map(|(_, v)| v.as_deref())
                        .filter(|v| !v.is_empty() && !v.contains("${"))
                        .collect();
                    if !concrete_versions.is_empty()
                        && !concrete_versions.iter().any(|v| set.contains(v))
                        && mismatch_seen.insert((m.file.rel_path.clone(), dep_key.clone()))
                    {
                        issues.push(PreflightIssue {
                            kind: PreflightIssueKind::IncompatibleDependencyVersion,
                            mod_name: Some(m.display_name.clone()),
                            target: format!("{} {}", dep.id, set.format_human()),
                            detail: format!(
                                "已安装 {}，要求 {}",
                                concrete_versions.join(" / "),
                                range_raw
                            ),
                        });
                    }
                }
            }
        }

        // 3c. breaks / conflicts / incompatible 冲突声明
        for brk in &m.probe.breaks {
            if !dep_applies_to_instance(
                brk.source_loader.as_deref(),
                instance_loader,
                legacy_mc,
                has_connector,
            ) {
                continue;
            }
            let target_key = brk.id.trim().to_ascii_lowercase();
            if target_key.is_empty() || !all_present.contains(&target_key) {
                continue;
            }
            let Some(providers) = installed_versions.get(&target_key) else {
                continue;
            };
            let matches_range = match brk.range.as_deref() {
                None | Some("*") => true,
                Some(raw) => {
                    let is_maven = matches!(
                        brk.source_loader.as_deref().or(m.probe.loader.as_deref()),
                        Some("forge" | "neoforge")
                    );
                    let parsed = if is_maven {
                        VersionSet::parse_maven(raw)
                    } else {
                        VersionSet::parse_fabric(raw)
                    };
                    match parsed {
                        Some(set) => providers
                            .iter()
                            .filter_map(|(_, v)| v.as_deref())
                            .filter(|v| !v.contains("${"))
                            .any(|v| set.contains(v)),
                        None => true,
                    }
                }
            };
            if matches_range
                && mismatch_seen.insert((m.file.rel_path.clone(), format!("breaks:{target_key}")))
            {
                issues.push(PreflightIssue {
                    kind: PreflightIssueKind::MixinConflict,
                    mod_name: Some(m.display_name.clone()),
                    target: brk.id.clone(),
                    detail: format!("{} 声明与 {} 不兼容", m.display_name, brk.id),
                });
            }
        }
    }
}

fn check_mixin_and_renderer_conflicts(
    mods: &[ScannedMod],
    all_present: &HashSet<String>,
    has_optifabric: bool,
    aux_loaders: &[String],
    legacy_mc: bool,
    issues: &mut Vec<PreflightIssue>,
) {
    let optifine_files: Vec<&str> = mods
        .iter()
        .filter(|m| {
            m.probe.is_optifine
                || m.mod_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case("optifine"))
        })
        .map(|m| m.file.rel_path.as_str())
        .collect();
    let has_optifine =
        !optifine_files.is_empty() || has_optifabric || aux_loaders.iter().any(|l| l == "OptiFine");
    let has_liteloader = aux_loaders.iter().any(|l| l == "LiteLoader")
        || mods
            .iter()
            .any(|m| m.file.is_litemod || m.probe.loader.as_deref() == Some("liteloader"));

    let sodium_like = ["sodium", "embeddium", "rubidium", "iris", "oculus"]
        .iter()
        .any(|id| all_present.contains(*id));

    if has_optifine && sodium_like {
        let target = if has_optifabric {
            "OptiFabric + Sodium / Iris".to_owned()
        } else {
            "OptiFine + Sodium / Iris".to_owned()
        };
        let detail = if optifine_files.is_empty() {
            "OptiFine 与 Sodium/Embeddium/Iris 无法共存，会导致 Mixin 注入崩溃".to_owned()
        } else {
            format!(
                "OptiFine（{}）与 Sodium/Embeddium/Iris 渲染链冲突，请保留其一",
                optifine_files.join(", ")
            )
        };
        issues.push(PreflightIssue {
            kind: PreflightIssueKind::MixinConflict,
            mod_name: Some("OptiFine".to_owned()),
            target,
            detail,
        });
    } else if has_optifine {
        // OptiFine 与其他高发渲染 Mixin 模组的潜在冲突提示
        let renderer_suspects: Vec<String> = mods
            .iter()
            .filter(|m| !m.probe.is_optifine && is_optifine_render_suspect(m))
            .map(|m| m.display_name.clone())
            .take(5)
            .collect();
        if !renderer_suspects.is_empty() {
            issues.push(PreflightIssue {
                kind: PreflightIssueKind::MixinConflict,
                mod_name: Some("OptiFine".to_owned()),
                target: "OptiFine + Mixin 渲染模组".to_owned(),
                detail: format!(
                    "OptiFine 会深度修改原版渲染管线，与以下模组的 Mixin 存在潜在兼容风险（如遇画面异常或崩溃可尝试停用其一）：{}",
                    renderer_suspects.join("、")
                ),
            });
        }
    }

    // #13：LiteLoader 自带较旧 Mixin 运行时（如 0.5.3），与老版本下其他带 Mixin 的模组共存时可能抢占并失效
    if has_liteloader && legacy_mc {
        let mixin_mods: Vec<String> = mods
            .iter()
            .filter(|m| !m.file.is_litemod && m.probe.has_mixin_config && !m.probe.is_optifine)
            .map(|m| m.display_name.clone())
            .collect();
        if !mixin_mods.is_empty() {
            let shown: Vec<String> = mixin_mods.iter().take(5).cloned().collect();
            let suffix = if mixin_mods.len() > 5 {
                format!(" 等 {} 个模组", mixin_mods.len())
            } else {
                String::new()
            };
            issues.push(PreflightIssue {
                kind: PreflightIssueKind::MixinConflict,
                mod_name: Some("LiteLoader".to_owned()),
                target: "LiteLoader + Mixin".to_owned(),
                detail: format!(
                    "LiteLoader 自带较旧的 Mixin 运行时，可能与以下 Mixin 模组冲突导致部分注入失效：{}{}（建议关注控制台报错或调整加载器）",
                    shown.join("、"),
                    suffix
                ),
            });
        }
    }
}

fn is_optifine_render_suspect(m: &ScannedMod) -> bool {
    const KNOWN_RENDER_CONFLICT_IDS: &[&str] = &[
        "entityculling",
        "immediatelyfast",
        "modernfix",
        "betterfps",
        "notenoughcrashes",
        "vintagefix",
        "cullparticles",
        "farplane2",
        "dashloader",
    ];
    let id_match = m.mod_ids.iter().any(|id| {
        let lower = id.to_ascii_lowercase();
        KNOWN_RENDER_CONFLICT_IDS.contains(&lower.as_str())
    });
    if id_match {
        return true;
    }
    if !m.probe.has_mixin_config {
        return false;
    }
    let name_lower = m.display_name.to_ascii_lowercase();
    let cfg_render = m.probe.mixin_configs.iter().any(|cfg| {
        let c = cfg.to_ascii_lowercase();
        c.contains("render") || c.contains("shader") || c.contains("cull")
    });
    cfg_render || name_lower.contains("entityculling") || name_lower.contains("immediatelyfast")
}

fn is_fabric_api_submodule(id: &str) -> bool {
    id.starts_with("fabric-")
        && !matches!(
            id,
            "fabric-language-kotlin"
                | "fabric-language-scala"
                | "fabric-permissions-api"
                | "fabric-permissions-api-v0"
        )
}

fn is_builtin_id(id: &str) -> bool {
    matches!(
        id,
        "minecraft"
            | "java"
            | "fabric"
            | "fabricloader"
            | "fabric-loader"
            | "quilt_loader"
            | "quilt-loader"
            | "quilted_fabric_api"
            | "forge"
            | "neoforge"
            | "fml"
            | "javafml"
            | "lowcodefml"
            | "liteloader"
            | "mixinextras"
    )
}
