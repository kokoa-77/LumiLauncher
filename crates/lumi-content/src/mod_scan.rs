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
#[derive(Debug)]
pub struct ModInventory {
    pub files: Vec<ScannedModFile>,
    /// 第一次有人要元数据时才打开 jar，每个只开一次；和 `files` 一一对应，停用的是 `None`
    probes: std::sync::OnceLock<Vec<Option<crate::jar_probe::JarProbe>>>,
    /// 每个文件的相对路径、大小、修改时间：拿上一份清单的探针来复用时，靠它确认文件没变
    fingerprint: Vec<FileStamp>,
    /// 这份清单自己打开了多少个 jar（复用来的不算）
    opened: std::sync::atomic::AtomicUsize,
}

impl Clone for ModInventory {
    fn clone(&self) -> Self {
        Self {
            files: self.files.clone(),
            probes: self.probes.clone(),
            fingerprint: self.fingerprint.clone(),
            opened: std::sync::atomic::AtomicUsize::new(self.opened_jars()),
        }
    }
}

type FileStamp = (String, u64, Option<std::time::SystemTime>);

fn stamp_of(file: &ScannedModFile) -> FileStamp {
    let meta = std::fs::metadata(&file.path).ok();
    (
        file.rel_path.clone(),
        meta.as_ref().map_or(0, std::fs::Metadata::len),
        meta.and_then(|m| m.modified().ok()),
    )
}

impl ModInventory {
    /// 唯一入口：Fabric 系只扫 `mods/` 根目录，其余加载器再扫 `mods/<游戏版本>/`。
    pub fn scan(instance_dir: &Path, config: &lumi_instance::InstanceConfig) -> Self {
        let scope = ModScanScope::for_loader(
            Some(config.game_version.as_str()),
            config.loader.as_ref().map(|l| l.kind),
        );
        Self::from_files(scan_mod_files_scoped(instance_dir, scope))
    }

    /// 拿不到实例配置时（调用方没有实例，只有一个目录）：只扫 `mods/` 根目录，
    /// 不再猜「什么版本号子目录都扫」。
    pub fn scan_root_only(instance_dir: &Path) -> Self {
        tracing::debug!("没有实例配置，只扫 mods 根目录");
        let scope = ModScanScope {
            game_version: None,
            include_version_subdir: false,
        };
        Self::from_files(scan_mod_files_scoped(instance_dir, scope))
    }

    /// 有配置按配置扫，没有就只扫根目录。
    pub fn scan_or_root(
        instance_dir: &Path,
        config: Option<&lumi_instance::InstanceConfig>,
    ) -> Self {
        match config {
            Some(config) => Self::scan(instance_dir, config),
            None => Self::scan_root_only(instance_dir),
        }
    }

    /// 按显式范围扫实例目录（`mods/` 在它下面）。
    pub fn scan_scoped(instance_dir: &Path, scope: ModScanScope<'_>) -> Self {
        Self::from_files(scan_mod_files_scoped(instance_dir, scope))
    }

    /// 直接扫一个 `mods/` 目录。
    pub fn scan_mods_dir(mods_dir: &Path, scope: ModScanScope<'_>) -> Self {
        Self::from_files(scan_mods_dir_scoped(mods_dir, scope))
    }

    /// 和 [`ModInventory::scan_or_root`] 一样，但如果上一份清单里的文件一个都没变（路径、大小、
    /// 修改时间都一样），直接拿它已经打开过的探针，不再打开 jar。
    pub fn scan_reusing(
        instance_dir: &Path,
        config: Option<&lumi_instance::InstanceConfig>,
        prior: Option<&ModInventory>,
    ) -> Self {
        let fresh = Self::scan_or_root(instance_dir, config);
        if let Some(prior) = prior
            && prior.fingerprint == fresh.fingerprint
            && let Some(probes) = prior.probes.get()
        {
            let _ = fresh.probes.set(probes.clone());
        }
        fresh
    }

    fn from_files(files: Vec<ScannedModFile>) -> Self {
        let fingerprint = files.iter().map(stamp_of).collect();
        Self {
            files,
            probes: std::sync::OnceLock::new(),
            fingerprint,
            opened: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// 这份清单自己打开过多少个 jar。
    pub fn opened_jars(&self) -> usize {
        self.opened.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 每个已启用文件的 jar 元数据（探针），和 `files` 一一对应；停用的、打不开的是 `None`。
    /// 第一次调用时才打开 jar，之后复用。
    pub fn probes(&self) -> &[Option<crate::jar_probe::JarProbe>] {
        self.probes.get_or_init(|| {
            self.files
                .iter()
                .map(|f| {
                    if !f.enabled {
                        return None;
                    }
                    self.opened
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    crate::jar_probe::probe_jar(&f.path).ok()
                })
                .collect()
        })
    }

    /// 实例里的附加加载器（OptiFine、LiteLoader）：看 jar 里的 `TweakClass` 和 `.litemod`，不看文件名。
    pub fn auxiliary_loaders(&self) -> Vec<String> {
        let mut has_optifine = false;
        let mut has_liteloader = false;
        for (file, probe) in self.files.iter().zip(self.probes()) {
            if !file.enabled {
                continue;
            }
            if probe.as_ref().is_some_and(|p| p.is_optifine) {
                has_optifine = true;
            }
            if file.is_litemod
                || probe
                    .as_ref()
                    .is_some_and(|p| p.loader.as_deref() == Some("liteloader"))
            {
                has_liteloader = true;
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

    /// 不打开 jar、只看文件名和扩展名的快速版本，给实例列表这种每次刷新都要跑一遍的地方用
    /// （只影响列表上的小标签，不影响启动判断）。
    pub fn quick_auxiliary_loaders(&self) -> Vec<String> {
        let enabled = || self.files.iter().filter(|f| f.enabled);
        let mut out = Vec::new();
        if enabled().any(|f| f.file_name.to_ascii_lowercase().contains("optifine")) {
            out.push("OptiFine".to_owned());
        }
        if enabled().any(|f| f.is_litemod) {
            out.push("LiteLoader".to_owned());
        }
        out
    }

    /// 已启用的模组文件（没有 `.disabled` 后缀的）。
    pub fn enabled(&self) -> impl Iterator<Item = &ScannedModFile> {
        self.files.iter().filter(|f| f.enabled)
    }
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

        let inventory = ModInventory::scan(dir.path(), &config_with_version(LoaderKind::Forge));
        assert_eq!(
            inventory.quick_auxiliary_loaders(),
            vec!["OptiFine", "LiteLoader"]
        );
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

    fn write_jar(path: &Path, manifest: &str) {
        use std::io::Write;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        zip.start_file(
            "META-INF/MANIFEST.MF",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.finish().unwrap();
    }

    const OPTIFINE_MANIFEST: &str =
        "Manifest-Version: 1.0\r\nTweakClass: optifine.OptiFineForgeTweaker\r\n\r\n";

    /// issue #15、#16：OptiFine 放在 `mods/` 根目录或 `mods/1.8.9/` 里，都认得出来。
    #[test]
    fn optifine_is_found_by_its_tweak_class_in_root_and_version_subdir() {
        for rel in [
            "OptiFine_1.8.9_HD_U_M5.jar",
            "1.8.9/OptiFine_1.8.9_HD_U_M5.jar",
        ] {
            let dir = tempdir().unwrap();
            write_jar(&dir.path().join("mods").join(rel), OPTIFINE_MANIFEST);
            let inventory = ModInventory::scan(dir.path(), &config_with_version(LoaderKind::Forge));
            assert_eq!(inventory.auxiliary_loaders(), vec!["OptiFine"], "{rel}");
        }
    }

    /// 按 jar 里的 `TweakClass` 认，不看文件名：改过名的 OptiFine 照样认出来，
    /// 名字里带 optifine 的别的模组不会被误认。
    #[test]
    fn auxiliary_loaders_follow_the_jar_not_the_file_name() {
        let dir = tempdir().unwrap();
        let mods = dir.path().join("mods");
        write_jar(&mods.join("renamed.jar"), OPTIFINE_MANIFEST);
        let cfg = config_with_version(LoaderKind::Forge);
        assert_eq!(
            ModInventory::scan(dir.path(), &cfg).auxiliary_loaders(),
            vec!["OptiFine"]
        );

        let other = tempdir().unwrap();
        write_jar(
            &other.path().join("mods/optifine-compat-addon.jar"),
            "Manifest-Version: 1.0\r\n\r\n",
        );
        let inventory = ModInventory::scan(other.path(), &cfg);
        assert!(inventory.auxiliary_loaders().is_empty());
    }

    #[test]
    fn litemod_and_disabled_files_are_handled() {
        let dir = tempdir().unwrap();
        let mods = dir.path().join("mods");
        fs::create_dir_all(&mods).unwrap();
        fs::write(mods.join("voxelmap.litemod"), b"lite").unwrap();
        write_jar(&mods.join("OptiFine.jar.disabled"), OPTIFINE_MANIFEST);
        let inventory = ModInventory::scan(dir.path(), &config_with_version(LoaderKind::Forge));
        assert_eq!(inventory.auxiliary_loaders(), vec!["LiteLoader"]);
    }

    fn config_with_version(loader: LoaderKind) -> lumi_instance::InstanceConfig {
        lumi_instance::InstanceConfig::new(
            "t",
            "1.8.9",
            Some(lumi_instance::LoaderRef {
                kind: loader,
                version: "1".into(),
            }),
        )
    }
}
