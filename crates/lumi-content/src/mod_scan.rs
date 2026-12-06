//! 统一 `mods/` 与 `mods/<game_version>/` 模组扫描器。
//!
//! 统一支持：
//! - `mods/*.jar`、`mods/*.jar.disabled`
//! - `mods/*.litemod`、`mods/*.litemod.disabled`
//! - `mods/<game_version>/*.jar(.disabled)` 与 `mods/<game_version>/*.litemod(.disabled)`（1.7.10–1.12.2 Forge / LiteLoader 规范）
//! - 带子目录相对路径的安全校验（必须走 `safe_join`，不可使用拒绝 `/` 的 `safe_file_name`）

use std::path::{Path, PathBuf};

use lumi_foundation::fs::{UnsafePath, safe_join};
use lumi_instance::LoaderKind;

/// 模组扫描作用域：严格区分支持 `mods/<游戏版本>/` 子目录的加载器与单目录加载器。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModScanScope<'a> {
    pub game_version: Option<&'a str>,
    pub include_version_subdir: bool,
}

impl<'a> ModScanScope<'a> {
    pub fn for_loader(game_version: Option<&'a str>, loader: Option<LoaderKind>) -> Self {
        let include_version_subdir = !matches!(
            loader,
            Some(
                LoaderKind::Fabric
                    | LoaderKind::Quilt
                    | LoaderKind::LegacyFabric
                    | LoaderKind::Babric
            )
        );
        Self {
            game_version,
            include_version_subdir,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedModFile {
    pub file_name: String,
    /// 相对于 `mods/` 根目录的路径（使用正斜杠，例如 `"sodium.jar"` 或 `"1.8.9/voxelmap.litemod"`）
    pub rel_path: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub is_litemod: bool,
    pub game_version_subdir: Option<String>,
}

fn strip_ascii_suffix_ignore_case<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    debug_assert!(suffix.is_ascii());
    let n = suffix.len();
    if s.len() > n && s.as_bytes()[s.len() - n..].eq_ignore_ascii_case(suffix.as_bytes()) {
        s.get(..s.len() - n)
    } else {
        None
    }
}

/// 剥离末尾的 `.disabled` 开关后缀（大小写不敏感）。
pub fn strip_disabled_suffix(name: &str) -> (&str, bool) {
    match strip_ascii_suffix_ignore_case(name, ".disabled") {
        Some(base) => (base, false),
        None => (name, true),
    }
}

/// 判断文件名是否为可识别的模组归档（`.jar` 或 `.litemod`，含 `.disabled`）。
pub fn is_mod_archive_name(file_name: &str) -> bool {
    let (base, _) = strip_disabled_suffix(file_name);
    let lower = base.to_ascii_lowercase();
    lower.ends_with(".jar") || lower.ends_with(".litemod")
}

/// 判断目录名是否像 Minecraft 版本子目录（例如 `1.7.10`、`1.8.9`、`1.12.2`、`1.20.1`、`26.1`）。
pub fn is_version_subdir_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_digit() && name.contains('.') && !name.starts_with('.')
}

/// 安全校验模组相对路径（允许 `mods/<game_version>/<file>` 子目录路径，仍拦截越界与保留名）。
pub fn safe_mod_rel_path(mods_dir: &Path, rel_path: &str) -> Result<PathBuf, UnsafePath> {
    safe_join(mods_dir, rel_path)
}

/// 归一化模组文件名主干：去掉 `.disabled`、`.jar`/`.litemod` 以及 Lumi/PCL 中文译名前缀（如 `[机械动力] create-1.20.1`）。
pub fn normalize_mod_stem(file_name: &str) -> String {
    let (base, _) = strip_disabled_suffix(file_name);
    let trimmed = strip_ascii_suffix_ignore_case(base, ".jar")
        .or_else(|| strip_ascii_suffix_ignore_case(base, ".litemod"))
        .unwrap_or(base);

    let without_zh = if let Some(rest) = trimmed.strip_prefix('[')
        && let Some(end) = rest.find(']')
        && end > 0
        && end < 24
    {
        rest[end + 1..].trim_start()
    } else {
        trimmed
    };

    without_zh.trim().to_ascii_lowercase()
}

/// 按显式加载器作用域扫描实例模组文件（Fabric/Quilt 严格不扫子目录）。
pub fn scan_mod_files_scoped(instance_dir: &Path, scope: ModScanScope<'_>) -> Vec<ScannedModFile> {
    scan_mods_dir_scoped(&instance_dir.join("mods"), scope)
}

/// 按作用域扫描指定 `mods/` 目录。
pub fn scan_mods_dir_scoped(mods_dir: &Path, scope: ModScanScope<'_>) -> Vec<ScannedModFile> {
    let Ok(entries) = std::fs::read_dir(mods_dir) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut subdirs: Vec<String> = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if path.is_file() {
            if let Some(item) = classify_mod_entry(&file_name, None, path) {
                out.push(item);
            }
        } else if scope.include_version_subdir && path.is_dir() {
            let match_sub = scope
                .game_version
                .map(|gv| file_name == gv)
                .unwrap_or_else(|| is_version_subdir_name(&file_name));
            if match_sub {
                subdirs.push(file_name);
            }
        }
    }

    subdirs.sort();
    for sub in subdirs {
        let Ok(sub_dir) = safe_join(mods_dir, &sub) else {
            continue;
        };
        let Ok(sub_entries) = std::fs::read_dir(&sub_dir) else {
            continue;
        };
        for entry in sub_entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if let Some(item) = classify_mod_entry(&file_name, Some(sub.as_str()), path) {
                out.push(item);
            }
        }
    }

    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    out
}

/// 一次启动里「这个实例有哪些模组文件」的清单：范围由实例配置（游戏版本 + 加载器）定，
/// 只活在内存里，不写缓存文件。各处扫模组都从这里取，范围只有这一种算法。
#[derive(Debug, Clone)]
pub struct ModInventory {
    pub files: Vec<ScannedModFile>,
}

impl ModInventory {
    /// 唯一入口：Fabric 系只扫 `mods/` 根目录，其余加载器再扫 `mods/<游戏版本>/`。
    pub fn scan(instance_dir: &Path, config: &lumi_instance::InstanceConfig) -> Self {
        let scope = ModScanScope::for_loader(
            Some(config.game_version.as_str()),
            config.loader.as_ref().map(|l| l.kind),
        );
        Self {
            files: scan_mod_files_scoped(instance_dir, scope),
        }
    }

    /// 已启用的模组文件（没有 `.disabled` 后缀的）。
    pub fn enabled(&self) -> impl Iterator<Item = &ScannedModFile> {
        self.files.iter().filter(|f| f.enabled)
    }
}

/// 从实例目录的 `.lumi/instance.json` 自动识别游戏版本与加载器口径扫描模组（如缺失配置则回退通用口径）。
pub fn scan_instance_mods_auto(
    instance_dir: &Path,
    fallback_game_version: Option<&str>,
) -> Vec<ScannedModFile> {
    let meta_path = instance_dir
        .join(lumi_foundation::paths::META_DIR)
        .join("instance.json");
    if let Ok(Some(cfg)) =
        lumi_foundation::fs::read_json::<lumi_instance::InstanceConfig>(&meta_path)
    {
        let scope = ModScanScope::for_loader(
            Some(cfg.game_version.as_str()),
            cfg.loader.as_ref().map(|l| l.kind),
        );
        return scan_mod_files_scoped(instance_dir, scope);
    }
    scan_mod_files_scoped(
        instance_dir,
        ModScanScope {
            game_version: fallback_game_version,
            include_version_subdir: true,
        },
    )
}

/// 从已启用的模组目录中轻量探测辅助加载器（如 `mods/` 里的 OptiFine `.jar` 与 `.litemod`）。
/// 不解压归档，适合列表与启动前快速汇总。
pub fn detect_mod_auxiliary_loaders(mods_dir: &Path, scope: ModScanScope<'_>) -> Vec<String> {
    let mut has_optifine = false;
    let mut has_liteloader = false;
    for item in scan_mods_dir_scoped(mods_dir, scope) {
        if !item.enabled {
            continue;
        }
        if item.is_litemod {
            has_liteloader = true;
        }
        let lower = item.file_name.to_ascii_lowercase();
        if lower.contains("optifine") {
            has_optifine = true;
        }
    }
    let mut out = Vec::new();
    if has_optifine {
        out.push("OptiFine".to_owned());
    }
    if has_liteloader {
        out.push("LiteLoader".to_owned());
    }
    out
}

fn classify_mod_entry(
    file_name: &str,
    subdir: Option<&str>,
    path: PathBuf,
) -> Option<ScannedModFile> {
    let (base, enabled) = strip_disabled_suffix(file_name);
    let lower = base.to_ascii_lowercase();
    let is_litemod = lower.ends_with(".litemod");
    if !is_litemod && !lower.ends_with(".jar") {
        return None;
    }
    let rel_path = match subdir {
        Some(sub) => format!("{sub}/{file_name}"),
        None => file_name.to_owned(),
    };
    Some(ScannedModFile {
        file_name: file_name.to_owned(),
        rel_path,
        path,
        enabled,
        is_litemod,
        game_version_subdir: subdir.map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn scans_root_and_version_subdir_with_litemod_and_disabled() {
        let dir = tempdir().unwrap();
        let mods = dir.path().join("mods");
        fs::create_dir_all(mods.join("1.8.9")).unwrap();
        fs::create_dir_all(mods.join("1.12.2")).unwrap();

        fs::write(mods.join("optifine.jar"), b"jar").unwrap();
        fs::write(mods.join("1.8.9/voxelmap.litemod"), b"lite").unwrap();
        fs::write(mods.join("1.8.9/old.jar.disabled"), b"dis").unwrap();
        fs::write(mods.join("1.12.2/other.jar"), b"other").unwrap();

        let scoped = scan_mod_files_scoped(
            dir.path(),
            ModScanScope {
                game_version: Some("1.8.9"),
                include_version_subdir: true,
            },
        );
        let rels: Vec<&str> = scoped.iter().map(|m| m.rel_path.as_str()).collect();
        assert_eq!(
            rels,
            vec![
                "1.8.9/old.jar.disabled",
                "1.8.9/voxelmap.litemod",
                "optifine.jar"
            ]
        );
        assert!(scoped[1].is_litemod);
        assert!(!scoped[0].enabled);

        let all = scan_mod_files_scoped(
            dir.path(),
            ModScanScope {
                game_version: None,
                include_version_subdir: true,
            },
        );
        assert_eq!(all.len(), 4);

        let fabric_scope = ModScanScope::for_loader(Some("1.8.9"), Some(LoaderKind::Fabric));
        let fabric_only = scan_mod_files_scoped(dir.path(), fabric_scope);
        let fabric_rels: Vec<&str> = fabric_only.iter().map(|m| m.rel_path.as_str()).collect();
        assert_eq!(fabric_rels, vec!["optifine.jar"], "Fabric 严格只扫根目录");

        let forge_scope = ModScanScope::for_loader(Some("1.8.9"), Some(LoaderKind::Forge));
        let aux = detect_mod_auxiliary_loaders(&mods, forge_scope);
        assert_eq!(aux, vec!["OptiFine", "LiteLoader"]);
    }

    #[test]
    fn safe_mod_rel_path_allows_version_subdir_and_blocks_traversal() {
        let base = Path::new("mods");
        assert!(safe_mod_rel_path(base, "1.8.9/voxelmap.litemod").is_ok());
        assert!(safe_mod_rel_path(base, "../secret.jar").is_err());
        assert!(safe_mod_rel_path(base, "1.8.9/../../secret.jar").is_err());
    }

    #[test]
    fn normalizes_chinese_prefixed_mod_stem() {
        assert_eq!(
            normalize_mod_stem("[机械动力] create-1.20.1-0.5.1.jar.disabled"),
            "create-1.20.1-0.5.1"
        );
        assert_eq!(normalize_mod_stem("VoxelMap.litemod"), "voxelmap");
    }

    #[test]
    fn handles_cjk_and_short_filenames_without_utf8_boundary_panic() {
        for name in [
            "汉化包.zip",
            "全息投影信息.zip",
            "中文材质.ZIP",
            "猫薄荷.jar",
            "材质.litemod",
            "中.zip",
            ".disabled",
            "",
        ] {
            assert_eq!(strip_disabled_suffix(name), (name, true));
            let _ = is_mod_archive_name(name);
            let _ = normalize_mod_stem(name);
        }

        assert_eq!(
            strip_disabled_suffix("猫薄荷.JAR.DISABLED"),
            ("猫薄荷.JAR", false)
        );
        assert_eq!(normalize_mod_stem("猫薄荷.JAR.DISABLED"), "猫薄荷");
        assert_eq!(normalize_mod_stem("材质.LITEMOD"), "材质");
    }

    #[test]
    fn auto_scan_reads_instance_loader_scope() {
        let dir = tempdir().unwrap();
        let mods = dir.path().join("mods");
        fs::create_dir_all(mods.join("1.8.9")).unwrap();
        fs::write(mods.join("root.jar"), b"root").unwrap();
        fs::write(mods.join("1.8.9/voxel.litemod"), b"lite").unwrap();

        let meta_dir = dir.path().join(lumi_foundation::paths::META_DIR);
        fs::create_dir_all(&meta_dir).unwrap();
        let fabric_cfg = lumi_instance::InstanceConfig::new(
            "Fabric",
            "1.8.9",
            Some(lumi_instance::LoaderRef {
                kind: LoaderKind::Fabric,
                version: "0.16.0".into(),
            }),
        );
        lumi_foundation::fs::write_json_atomic(&meta_dir.join("instance.json"), &fabric_cfg)
            .unwrap();
        let fabric_rels: Vec<String> = scan_instance_mods_auto(dir.path(), None)
            .into_iter()
            .map(|m| m.rel_path)
            .collect();
        assert_eq!(fabric_rels, vec!["root.jar"]);

        let forge_cfg = lumi_instance::InstanceConfig::new(
            "Forge",
            "1.8.9",
            Some(lumi_instance::LoaderRef {
                kind: LoaderKind::Forge,
                version: "11.15.1".into(),
            }),
        );
        lumi_foundation::fs::write_json_atomic(&meta_dir.join("instance.json"), &forge_cfg)
            .unwrap();
        let forge_rels: Vec<String> = scan_instance_mods_auto(dir.path(), None)
            .into_iter()
            .map(|m| m.rel_path)
            .collect();
        assert_eq!(forge_rels, vec!["1.8.9/voxel.litemod", "root.jar"]);
    }

    fn config_with(loader: LoaderKind) -> lumi_instance::InstanceConfig {
        lumi_instance::InstanceConfig::new(
            "t",
            "1.20.1",
            Some(lumi_instance::LoaderRef {
                kind: loader,
                version: "1".into(),
            }),
        )
    }

    fn mods_layout(root: &Path) {
        let mods = root.join("mods");
        fs::create_dir_all(mods.join("1.20.1")).unwrap();
        fs::create_dir_all(mods.join("1.12.2")).unwrap();
        fs::write(mods.join("a.jar"), b"a").unwrap();
        fs::write(mods.join("b.jar.disabled"), b"b").unwrap();
        fs::write(mods.join("1.20.1/c.jar"), b"c").unwrap();
        fs::write(mods.join("1.12.2/other-version.jar"), b"d").unwrap();
    }

    #[test]
    fn inventory_for_forge_scans_the_matching_version_subdir_only() {
        let dir = tempdir().unwrap();
        mods_layout(dir.path());
        let inv = ModInventory::scan(dir.path(), &config_with(LoaderKind::Forge));
        let rels: Vec<&str> = inv.files.iter().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(rels, vec!["1.20.1/c.jar", "a.jar", "b.jar.disabled"]);
    }

    #[test]
    fn inventory_for_fabric_never_scans_subdirs() {
        let dir = tempdir().unwrap();
        mods_layout(dir.path());
        let inv = ModInventory::scan(dir.path(), &config_with(LoaderKind::Fabric));
        let rels: Vec<&str> = inv.files.iter().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(rels, vec!["a.jar", "b.jar.disabled"]);
    }

    #[test]
    fn inventory_enabled_skips_disabled_files() {
        let dir = tempdir().unwrap();
        mods_layout(dir.path());
        let inv = ModInventory::scan(dir.path(), &config_with(LoaderKind::Forge));
        let enabled: Vec<&str> = inv.enabled().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(enabled, vec!["1.20.1/c.jar", "a.jar"]);
    }
}
