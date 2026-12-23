//! 启动前极速本地预检：拉起 JVM 前只读本地元数据，拦截高确定性必崩问题。
//!
//! 统一复用 `lumi_content::jar_probe`、`lumi_content::mod_scan` 与 `lumi_meta::range`：
//! 1. Java 版本下界与上界检查（`JavaTooOld` / `JavaIncompatible`，含 LaunchWrapper `[8, 8]` 约束）
//! 2. 加载器错配（含 OptiFine、LiteLoader、KotlinForForge 语言提供器、Sinytra Connector）
//! 3. `mods/` 与 `mods/<game_version>/` 中重复的 `modId`（`DuplicateModId`）
//! 4. 缺失前置与版本区间不匹配（`MissingDependency` / `IncompatibleDependencyVersion`）
//! 5. Mixin 与渲染链已知冲突（`MixinConflict`，如 OptiFine + Sodium/Iris 或 `breaks`）

mod rules;

use std::path::Path;
use std::time::Instant;

use serde::Serialize;

use lumi_content::mod_scan::{ModInventory, ModScanScope};
use lumi_foundation::paths::GameDir;
use lumi_instance::{Instance, LoaderKind};
use lumi_meta::MetaError;
#[cfg(test)]
use lumi_meta::range::JavaVersionSet;
use lumi_meta::version::{self, VersionJson};

use rules::{
    FabricDepOverrides, evaluate_mods, highest_mod_java, load_fabric_dep_overrides,
    scan_enabled_mods,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum PreflightIssueKind {
    JavaTooOld,
    JavaIncompatible,
    WrongLoader,
    DuplicateModId,
    MissingDependency,
    IncompatibleDependencyVersion,
    MixinConflict,
    VulnerableNativeLibrary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PreflightIssue {
    pub kind: PreflightIssueKind,
    /// 出问题的模组名称（版本整体 Java 检查时为空）
    pub mod_name: Option<String>,
    /// 缺失的前置 ID、重复的 modId、所需 Java 区间、版本范围或冲突目标
    pub target: String,
    /// 补充说明（涉及的文件名、实际版本或原因）
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PreflightReport {
    pub issues: Vec<PreflightIssue>,
    pub checked_mods: u32,
    pub elapsed_ms: u32,
}

/// 扫描实例 `mods/` 在指定版本与加载器口径下声明的最高最低 Java 主版本要求。
pub fn mods_required_java_for(
    instance_dir: &Path,
    game_version: Option<&str>,
    loader: Option<LoaderKind>,
) -> Option<u32> {
    let scope = ModScanScope::for_loader(game_version, loader);
    let inventory = ModInventory::scan_scoped(instance_dir, scope);
    mods_required_java_in(instance_dir, &inventory, loader)
}

/// 同上，但用现成的模组清单（jar 只打开一遍）。
pub fn mods_required_java_in(
    instance_dir: &Path,
    inventory: &ModInventory,
    loader: Option<LoaderKind>,
) -> Option<u32> {
    let overrides = load_fabric_dep_overrides(instance_dir);
    let (_, parsed) = scan_enabled_mods(inventory, loader);
    highest_mod_java(&parsed, &overrides).map(|(major, _)| major)
}

/// 对一个实例做本地快速启动预检（自己扫一份模组清单）。
pub fn check(
    game: &GameDir,
    instance: &Instance,
    selected_java_major: Option<u32>,
) -> PreflightReport {
    let inventory = instance.game_dir(game).ok().map_or_else(
        || ModInventory::scan_root_only(Path::new("")),
        |dir| ModInventory::scan(&dir, &instance.config),
    );
    check_with(game, instance, selected_java_major, &inventory)
}

/// 用现成的模组清单做预检；之后启动流程可以接着用同一份清单里已经打开过的 jar 元数据。
pub fn check_with(
    game: &GameDir,
    instance: &Instance,
    selected_java_major: Option<u32>,
    inventory: &ModInventory,
) -> PreflightReport {
    let started = Instant::now();
    let mut issues = Vec::new();

    let instance_dir = instance.game_dir(game).ok();
    let loader_kind = instance.config.loader.as_ref().map(|l| l.kind);
    let fabric_overrides = instance_dir
        .as_deref()
        .map(load_fabric_dep_overrides)
        .unwrap_or_default();
    let (checked_mods, parsed) = if instance_dir.is_some() {
        scan_enabled_mods(inventory, loader_kind)
    } else {
        (0, Vec::new())
    };

    let version_info = resolve_local_version(
        &instance.files(game),
        &instance.version_id(),
        instance_dir.as_deref(),
    )
    .or_else(|| {
        resolve_local_version(
            &instance.files(game),
            &instance.config.game_version,
            instance_dir.as_deref(),
        )
    });
    let mut aux_loaders = version_info
        .as_ref()
        .map(VersionJson::detect_auxiliary_loaders)
        .unwrap_or_default();
    for m in &parsed {
        if m.probe.is_optifine && !aux_loaders.iter().any(|l| l == "OptiFine") {
            aux_loaders.push("OptiFine".to_owned());
        }
        if (m.file.is_litemod || m.probe.loader.as_deref() == Some("liteloader"))
            && !aux_loaders.iter().any(|l| l == "LiteLoader")
        {
            aux_loaders.push("LiteLoader".to_owned());
        }
    }

    // 1. Java 上下界区间检查（版本 JSON effective_java_range × 现代 ASM 兼容上界 × 模组声明 java_range）
    if let Some(actual_major) = selected_java_major {
        check_java_compatibility(
            actual_major,
            version_info.as_ref(),
            &aux_loaders,
            &parsed,
            &fabric_overrides,
            &mut issues,
        );
    }

    // 2. 加载器、前置依赖、版本区间与 Mixin 冲突检查
    let mod_issues = evaluate_mods(
        &parsed,
        loader_kind,
        Some(&instance.config.game_version),
        &aux_loaders,
        &fabric_overrides,
    );
    issues.extend(mod_issues);

    // 3. 外部只读关联实例存在旧版 lwjgl-freetype（Minecraft2Shell）时给出风险警告
    if instance.is_linked()
        && let Some(ver) = version_info
            .as_ref()
            .and_then(lumi_install::vulnerable_lwjgl_freetype_version)
    {
        issues.push(PreflightIssue {
            kind: PreflightIssueKind::VulnerableNativeLibrary,
            mod_name: None,
            target: format!("org.lwjgl:lwjgl-freetype:{ver}"),
            detail: format!("lwjgl-freetype {ver}"),
        });
    }

    let elapsed_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    PreflightReport {
        issues,
        checked_mods,
        elapsed_ms,
    }
}

fn check_java_compatibility(
    actual_major: u32,
    version: Option<&VersionJson>,
    aux_loaders: &[String],
    parsed: &[rules::ScannedMod],
    overrides: &FabricDepOverrides,
    issues: &mut Vec<PreflightIssue>,
) {
    let version_range = version.map(VersionJson::effective_java_range);
    let mod_major = highest_mod_java(parsed, overrides);

    let mut version_upper_flagged = false;
    if let Some(ref vr) = version_range
        && !vr.contains(actual_major)
    {
        let min_m = vr.min_major().unwrap_or(8);
        if actual_major < min_m {
            issues.push(PreflightIssue {
                kind: PreflightIssueKind::JavaTooOld,
                mod_name: None,
                target: format!("Java {min_m}"),
                detail: format!("Java {actual_major}"),
            });
        } else {
            version_upper_flagged = true;
            let detail = if vr.max_major() == Some(8) {
                format!("Java {actual_major}（老版本 LaunchWrapper 仅支持 Java 8）")
            } else {
                format!("Java {actual_major}")
            };
            issues.push(PreflightIssue {
                kind: PreflightIssueKind::JavaIncompatible,
                mod_name: None,
                target: vr.format_human(),
                detail,
            });
        }
    }

    // 针对未设 max_major 的现代版本（MC 1.18–1.20.x 推荐 Java 17，1.20.5–1.21.x 推荐 Java 21）
    // 检查过高 Java 版本引发的加载器 ASM / 模组字节码崩溃风险（若模组自身声明要求更高 Java 则跳过）。
    let has_modern_bridge = aux_loaders
        .iter()
        .any(|l| l == "Cleanroom" || l == "lwjgl3ify");
    if !version_upper_flagged
        && !has_modern_bridge
        && let Some(ver) = version
    {
        let base_java = ver.required_java();
        let max_mod_req = mod_major.as_ref().map(|(m, _)| *m).unwrap_or(0);
        let recommended_cap = if base_java == 17 {
            (actual_major >= 22 && max_mod_req < actual_major).then(|| "Java 17–21".to_owned())
        } else if base_java >= 21 && lumi_meta::range::is_java_lts(base_java) {
            let next_lts = lumi_meta::range::next_java_lts(base_java);
            (actual_major >= next_lts && max_mod_req < actual_major)
                .then(|| format!("Java {base_java}–{}", next_lts - 1))
        } else {
            None
        };
        if let Some(target_range) = recommended_cap {
            issues.push(PreflightIssue {
                kind: PreflightIssueKind::JavaIncompatible,
                mod_name: None,
                target: target_range,
                detail: format!(
                    "Java {actual_major}（当前版本推荐 Java {base_java}，过高版本可能导致加载器 ASM 或模组字节码不兼容）"
                ),
            });
        }
    }

    for m in parsed {
        let Some(ref mr) = m.java_range else {
            continue;
        };
        if overrides.is_ignored(&m.mod_ids, "java") || mr.contains(actual_major) {
            continue;
        }
        let min_m = mr.min_major();
        if let Some(min) = min_m
            && actual_major < min
        {
            // 若上面已经报出相同版本主版本号的错误则避免重复，但保留更高模组要求（如版本需 21，模组需 25）
            let already_covered = version_range
                .as_ref()
                .and_then(|vr| vr.min_major())
                .is_some_and(|vm| vm >= min && actual_major < vm);
            if !already_covered && mod_major.as_ref().is_none_or(|(best, _)| min >= *best) {
                issues.push(PreflightIssue {
                    kind: PreflightIssueKind::JavaTooOld,
                    mod_name: Some(m.display_name.clone()),
                    target: format!("Java {min}"),
                    detail: format!("Java {actual_major}"),
                });
            }
        } else {
            issues.push(PreflightIssue {
                kind: PreflightIssueKind::JavaIncompatible,
                mod_name: Some(m.display_name.clone()),
                target: mr.format_human(),
                detail: format!("Java {actual_major}"),
            });
        }
    }
}

fn resolve_local_version(
    files: &GameDir,
    version_id: &str,
    instance_dir: Option<&Path>,
) -> Option<VersionJson> {
    let mut merged = version::resolve(version_id, |id| {
        let path = files
            .version_json(id)
            .map_err(|_| MetaError::InvalidId(id.to_owned()))?;
        let bytes = std::fs::read(&path).map_err(|_| MetaError::InvalidId(id.to_owned()))?;
        VersionJson::parse(id, &bytes)
    })
    .ok()?;
    if let Some(dir) = instance_dir
        && let Ok(Some(bundle)) = lumi_meta::patches::load_for_instance(dir)
        && let Ok(patched) = lumi_meta::patches::apply(merged.clone(), &bundle, dir)
    {
        merged = patched;
    }
    Some(merged)
}

/// 纯目录级检查（兼容传入 `mods/` 目录，自动识别其父实例目录结构与版本子目录）
pub fn check_mods_dir(
    mods_dir: &Path,
    instance_loader: Option<LoaderKind>,
) -> (u32, Vec<PreflightIssue>) {
    check_mods_dir_with_overrides(mods_dir, instance_loader, &FabricDepOverrides::default())
}

pub(crate) fn check_mods_dir_with_overrides(
    mods_dir: &Path,
    instance_loader: Option<LoaderKind>,
    overrides: &FabricDepOverrides,
) -> (u32, Vec<PreflightIssue>) {
    let scope = ModScanScope::for_loader(None, instance_loader);
    let inventory = ModInventory::scan_mods_dir(mods_dir, scope);
    let (checked, parsed) = scan_enabled_mods(&inventory, instance_loader);
    let issues = evaluate_mods(&parsed, instance_loader, None, &[], overrides);
    (checked, issues)
}

#[cfg(test)]
pub(crate) fn parse_java_version_range(spec: &str) -> Option<u32> {
    JavaVersionSet::parse_spec(spec).and_then(|s| s.min_major())
}

#[cfg(test)]
pub(crate) fn parse_fabric_java_requirement(val: &serde_json::Value) -> Option<u32> {
    JavaVersionSet::parse_fabric_json(val).and_then(|s| s.min_major())
}

#[cfg(test)]
mod tests;
