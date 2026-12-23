//! 导出整合包（四格式全支持 + 语义隐私过滤 + 完整文件树 + 原子写盘）。
//!
//! 支持 4 种导出格式（[`ExportFormat`]）：
//! 1. **Modrinth（`.mrpack`）**：SHA-1 / SHA-512 精确外链 + `env` 客户端/服务端标注 + `overrides/`；
//! 2. **CurseForge（`.zip`）**：MurmurHash2 指纹外链写 `manifest.json` + 自动生成 `modlist.html` + `recommendedRam` + `overrides/`；
//! 3. **MultiMC / Prism（`.zip`）**：与 `V1.1-A1` 双向闭环，还原 `mmc-pack.json`、`instance.cfg`、`patches/*.json`、`libraries/` 与 `.minecraft/`；
//! 4. **完整离线包（`.zip`）**：无外链全量内嵌（`modrinth.index.json` + `overrides/`），离线直接导入。
//!
//! 流程拆为两段：
//! 1. [`scan_plan`]：纯本地快速扫描实例文件（跳过全部符号链接与硬黑名单，应用语义隐私分类），界面毫秒级打开；
//! 2. [`match_platforms`]：后台异步匹配 Modrinth SHA-1 与 CurseForge MurmurHash2 外链，不阻塞用户先勾选；
//! 3. [`ExportPlan::write`]：按选定格式与勾选节点流式打包到 `<目标>.part` 后原子改名，取消或失败零残留。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use tokio_util::sync::CancellationToken;

use super::ModpackError;
use lumi_content::curseforge::CurseForge;
use lumi_content::fingerprint::fingerprint_file;
use lumi_content::identify::{
    CachedCurseForgeExportLink, CachedModrinthExportLink, IdentityCache, file_key,
};
use lumi_content::modrinth;
use lumi_content::store::STORE_DIR;
use lumi_foundation::paths::GameDir;
use lumi_instance::{Instance, InstanceOverrides, LoaderKind, LoaderRef, META_DIR};
use lumi_meta::patches::{self, InstancePatches, LOCAL_LIBS_DIR};

const INDEX_FILE: &str = super::mrpack::INDEX_FILE;
const MANIFEST_FILE: &str = super::curseforge::MANIFEST_FILE;
const MODLIST_FILE: &str = "modlist.html";
const MMC_PACK_FILE: &str = super::multimc::PACK_FILE;
const OVERRIDES: &str = "overrides";
const DISABLED_SUFFIX: &str = ".disabled";

/// 顶层强制黑名单（永不扫描、永不导出）：日志、崩溃、启动器元数据、凭据与游戏本体目录
const HARD_EXCLUDE_TOP: &[&str] = &[
    META_DIR,
    "UnnamedLauncher",
    "logs",
    "crash-reports",
    "debug",
    "downloads",
    "backups",
    ".mixin.out",
    ".fabric",
    ".quilt",
    ".cache",
    ".git",
    "__macosx",
    "essential",
    "usercache.json",
    "usernamecache.json",
    "realms_persistence.json",
    "versions",
    "libraries",
    "assets",
    "runtime",
    "instances",
    "PCL",
    "BHL",
    "hmclversion.cfg",
    "launcher_profiles.json",
    "launcher_accounts.json",
    "launcher_settings.json",
    "axolotl_config.json",
];

fn is_hard_excluded_top(name: &str) -> bool {
    if HARD_EXCLUDE_TOP
        .iter()
        .any(|n| n.eq_ignore_ascii_case(name))
    {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    (lower.starts_with("hs_err_pid") && lower.ends_with(".log"))
        || (lower.starts_with("replay_pid") && lower.ends_with(".log"))
        || lower.ends_with(".mdmp")
        || lower.ends_with(".dmp")
        || lower.ends_with(".hprof")
}

/// 顶层折叠为单个隐私/缓存节点（默认不勾选，防止上万张小地图瓦片或截图撑爆文件树）
const COLLAPSED_PRIVACY_DIRS: &[&str] = &[
    "screenshots",
    "cache",
    "dynamic-data-pack-cache",
    "dynamic-resource-pack-cache",
    "journeymap",
    "xaero",
    "xaerominimap",
    "xaeroworldmap",
    "xaerowaypoints",
    "voxelmap",
    ".bobby",
    "distant_horizons_server_data",
];

/// 顶层单文件隐私/个人记录（默认不勾选）
const PRIVACY_TOP_FILES: &[&str] = &[
    "command_history.txt",
    "hotbar.nbt",
    "servers.dat",
    "servers.dat_old",
    "patchouli_data.json",
    "emi.json",
];

/// 游戏本体设置文件（归入 GameOptions 语义组）
const GAME_OPTION_FILES: &[&str] = &["options.txt", "optionsof.txt", "optionsshaders.txt"];

/// 模组配置顶层目录（归入 ModConfigs 语义组）
const CONFIG_TOP_DIRS: &[&str] = &[
    "config",
    "defaultconfigs",
    "kubejs",
    "scripts",
    "openloader",
];

/// 单个文件的上限：超过 4 GB 要用 ZIP64，部分启动器不兼容
const MAX_FILE_BYTES: u64 = u32::MAX as u64;

/// 导出整合包的目标格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ExportFormat {
    /// Modrinth `.mrpack`（SHA-1/SHA-512 外链 + `overrides/`）
    Modrinth,
    /// CurseForge `.zip`（`manifest.json` + `modlist.html` + `overrides/`）
    CurseForge,
    /// MultiMC / Prism `.zip`（`mmc-pack.json` + `instance.cfg` + `patches/` + `.minecraft/`）
    MultiMc,
    /// 完整离线包 `.zip`（无外链全量内嵌）
    FullOffline,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Modrinth => "mrpack",
            ExportFormat::CurseForge | ExportFormat::MultiMc | ExportFormat::FullOffline => "zip",
        }
    }

    pub fn filter_label(self) -> &'static str {
        match self {
            ExportFormat::Modrinth => "Modrinth 整合包（.mrpack）",
            ExportFormat::CurseForge => "CurseForge 整合包（.zip）",
            ExportFormat::MultiMc => "MultiMC / Prism 实例包（.zip）",
            ExportFormat::FullOffline => "完整离线整合包（.zip）",
        }
    }
}

/// 语义分类组（驱动默认层开关与隐私隔离）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ExportGroup {
    Mods,
    DisabledMods,
    ResourcePacks,
    ShaderPacks,
    ModConfigs,
    GameOptions,
    Worlds,
    Privacy,
    Other,
}

/// 一个实际要写入压缩包的物理文件。
#[derive(Debug, Clone)]
struct PackedFile {
    /// 实例内相对路径（`/` 分隔）
    rel: String,
    path: PathBuf,
    size: u64,
}

#[derive(Debug, Clone)]
struct ModrinthLink {
    url: String,
    sha512: String,
}

#[derive(Debug, Clone)]
struct CurseForgeLink {
    project_id: u32,
    file_id: u32,
    project_name: String,
    author: String,
    website_url: Option<String>,
}

/// 一个可被用户勾选/取消勾选的逻辑导出节点（单文件或折叠目录如世界/小地图缓存）。
#[derive(Debug, Clone)]
struct ExportNode {
    key: String,
    label: String,
    group: ExportGroup,
    folder: bool,
    default_on: bool,
    disabled: bool,
    /// 是否为 `mods/resourcepacks/shaderpacks` 内的单个内容包（可参与双平台外链匹配）
    is_content_file: bool,
    sha1: Option<String>,
    modrinth: Option<ModrinthLink>,
    curseforge: Option<CurseForgeLink>,
    files: Vec<PackedFile>,
}

impl ExportNode {
    fn size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

/// 完整的导出计划（缓存在后端，避免导出时重复扫描与重复联网匹配）。
#[derive(Debug, Clone)]
pub struct ExportPlan {
    store_root: PathBuf,
    name: String,
    game_version: String,
    loader: Option<LoaderRef>,
    recommended_memory_mb: Option<u32>,
    overrides_config: InstanceOverrides,
    patches: Option<InstancePatches>,
    local_libraries: Vec<PackedFile>,
    notes: Option<String>,
    nodes: Vec<ExportNode>,
}

/// 供界面渲染的单条导出项（同时支撑「语义勾选」与「文件树微调」两层视图）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ExportItemView {
    pub key: String,
    pub label: String,
    pub group: ExportGroup,
    pub folder: bool,
    pub size: f64,
    pub default_on: bool,
    pub disabled: bool,
    pub is_content_file: bool,
    pub modrinth_linked: bool,
    pub curseforge_linked: bool,
}

/// 本地快速扫描后立即返回给界面的预览数据。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ExportPreview {
    pub name: String,
    pub game_version: String,
    /// 例如「NeoForge 21.1.265」；原版为空
    pub loader: Option<String>,
    pub recommended_memory_mb: Option<u32>,
    pub patch_count: u32,
    pub has_notes: bool,
    pub curseforge_available: bool,
    pub items: Vec<ExportItemView>,
}

/// 后台异步双平台外链匹配结果。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ExportMatchReport {
    pub modrinth_linked: Vec<String>,
    pub curseforge_linked: Vec<String>,
    pub modrinth_error: Option<String>,
    pub curseforge_error: Option<String>,
    pub content_total: u32,
    pub modrinth_from_cache: u32,
    pub curseforge_from_cache: u32,
    pub modrinth_unmatched_on_error: u32,
    pub curseforge_unmatched_on_error: u32,
}

/// 用户确认导出的完整参数。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ExportOptions {
    pub format: ExportFormat,
    pub name: String,
    pub version: String,
    pub author: Option<String>,
    pub summary: Option<String>,
    pub recommended_memory_mb: Option<u32>,
    /// 勾选要包含的节点键列表（对应 [`ExportItemView::key`]）
    pub selected_keys: Vec<String>,
}

/// 导出结果摘要。
#[derive(Debug, Clone, PartialEq)]
pub struct ExportSummary {
    pub path: PathBuf,
    pub bytes: u64,
    pub linked: usize,
    pub bundled: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportProgress {
    pub done_bytes: u64,
    pub total_bytes: u64,
}

// ---------- Modrinth 清单 ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MrIndex<'a> {
    format_version: u32,
    game: &'static str,
    version_id: &'a str,
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<&'a str>,
    files: Vec<MrIndexFile<'a>>,
    dependencies: BTreeMap<&'static str, &'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MrIndexFile<'a> {
    path: &'a str,
    hashes: BTreeMap<&'static str, &'a str>,
    env: MrFileEnv,
    downloads: [&'a str; 1],
    file_size: u64,
}

#[derive(Serialize)]
struct MrFileEnv {
    client: &'static str,
    server: &'static str,
}

// ---------- CurseForge 清单 ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CfManifest<'a> {
    minecraft: CfMinecraft<'a>,
    manifest_type: &'static str,
    manifest_version: u32,
    name: &'a str,
    version: &'a str,
    author: &'a str,
    files: Vec<CfManifestFile>,
    overrides: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CfMinecraft<'a> {
    version: &'a str,
    mod_loaders: Vec<CfModLoader>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recommended_ram: Option<u32>,
}

#[derive(Serialize)]
struct CfModLoader {
    id: String,
    primary: bool,
}

#[derive(Serialize)]
struct CfManifestFile {
    #[serde(rename = "projectID")]
    project_id: u32,
    #[serde(rename = "fileID")]
    file_id: u32,
    required: bool,
}

// ---------- MultiMC / Prism 清单 ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MmcPackOut {
    format_version: u32,
    components: Vec<MmcComponentOut>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MmcComponentOut {
    uid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cached_name: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    important: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> ModpackError + '_ {
    move |source| ModpackError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// 递归收集文件夹下所有普通文件，严格跳过全部符号链接。
fn walk(
    root: &Path,
    prefix: &str,
    skip: &dyn Fn(&str) -> bool,
) -> Result<Vec<PackedFile>, ModpackError> {
    let mut files = Vec::new();
    let mut stack = vec![(root.to_path_buf(), prefix.to_owned())];
    while let Some((dir, rel)) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(io_error(&dir))?;
        for entry in entries {
            let entry = entry.map_err(io_error(&dir))?;
            let Ok(name) = entry.file_name().into_string() else {
                tracing::warn!(path = %entry.path().display(), "文件名不是有效 UTF-8，跳过导出");
                continue;
            };
            let child = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if skip(&child) {
                continue;
            }
            let file_type = entry.file_type().map_err(io_error(&entry.path()))?;
            if file_type.is_symlink() {
                tracing::warn!(path = %entry.path().display(), "符号链接不导出");
            } else if file_type.is_dir() {
                stack.push((entry.path(), child));
            } else {
                let size = entry.metadata().map_err(io_error(&entry.path()))?.len();
                files.push(PackedFile {
                    rel: child,
                    path: entry.path(),
                    size,
                });
            }
        }
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(files)
}

fn no_skip(_: &str) -> bool {
    false
}

fn is_session_lock(rel: &str) -> bool {
    rel.rsplit('/')
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("session.lock"))
}

/// 判断 `config/`、`local/` 等子路径是否属于玩家个人隐私/收藏/地图缓存（默认不导出）。
fn is_nested_privacy_path(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    // JEI / REI / EMI 个人收藏与世界历史
    if lower == "config/jei/bookmarks.ini"
        || lower.starts_with("config/jei/world/")
        || lower == "config/jei/world"
        || lower == "config/rei/favorites.json5"
        || lower == "config/emi.json"
        || lower.starts_with("config/journeymap/data/")
        || lower == "config/journeymap/data"
        || lower.starts_with("local/ftbchunks/")
        || lower == "local/ftbchunks"
        || lower.starts_with("local/ftbquests/")
        || lower == "local/ftbquests"
    {
        return true;
    }
    let file_name = lower.rsplit('/').next().unwrap_or(&lower);
    matches!(
        file_name,
        "patchouli_data.json" | "bookmarks.ini" | "favorites.json5"
    )
}

fn sha1_of(path: &Path) -> Result<String, ModpackError> {
    let mut file = std::fs::File::open(path).map_err(io_error(path))?;
    let mut hasher = Sha1::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer).map_err(io_error(path))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(lumi_net::to_hex(&hasher.finalize()))
}

/// 内容文件夹里的一项算不算内容包：模组认 `.jar`（含 `.jar.disabled`），资源包/光影包认 `.zip`。
fn content_name(folder: &str, name: &str) -> Option<bool> {
    let lower = name.to_ascii_lowercase();
    let (base, disabled) = match lower.strip_suffix(DISABLED_SUFFIX) {
        Some(base) if folder == "mods" => (base.to_owned(), true),
        _ => (lower, false),
    };
    let wanted = if folder == "mods" { ".jar" } else { ".zip" };
    base.ends_with(wanted).then_some(disabled)
}

fn display_name(rel: &str) -> String {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    name.strip_suffix(DISABLED_SUFFIX)
        .unwrap_or(name)
        .to_owned()
}

/// 纯本地扫描实例，毫秒级产出导出计划（尚未联网匹配外链）。
fn scan_sync(game: &GameDir, instance: &Instance) -> Result<ExportPlan, ModpackError> {
    let dir = instance.game_dir(game)?;
    let store_root = game.root().join(STORE_DIR);
    let mut cache = IdentityCache::load(&store_root);
    let mut cache_dirty = false;
    let version_name = instance
        .config
        .link
        .as_ref()
        .map_or(instance.id.as_str(), |l| l.version.as_str());
    let own_json = format!("{version_name}.json").to_lowercase();
    let own_jar = format!("{version_name}.jar").to_lowercase();
    let own_natives = format!("{version_name}-natives").to_lowercase();

    let mut nodes: Vec<ExportNode> = Vec::new();

    // 1. 扫描 mods / resourcepacks / shaderpacks
    for folder in ["mods", "resourcepacks", "shaderpacks"] {
        let root = dir.join(folder);
        let entries = match std::fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => return Err(ModpackError::Io { path: root, source }),
        };
        for entry in entries {
            let entry = entry.map_err(io_error(&root))?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let file_type = entry.file_type().map_err(io_error(&entry.path()))?;
            if file_type.is_symlink() {
                tracing::warn!(path = %entry.path().display(), "符号链接不导出");
                continue;
            }
            let rel = format!("{folder}/{name}");
            if file_type.is_dir() {
                // 模组目录里的子目录通常是运行缓存（如 .connector），不导出；解压态资源包/光影包作为一个节点
                if folder != "mods" {
                    let files = walk(&entry.path(), &rel, &no_skip)?;
                    if !files.is_empty() {
                        let group = if folder == "resourcepacks" {
                            ExportGroup::ResourcePacks
                        } else {
                            ExportGroup::ShaderPacks
                        };
                        nodes.push(ExportNode {
                            key: rel.clone(),
                            label: name,
                            group,
                            folder: true,
                            default_on: true,
                            disabled: false,
                            is_content_file: false,
                            sha1: None,
                            modrinth: None,
                            curseforge: None,
                            files,
                        });
                    }
                }
                continue;
            }
            let metadata = entry.metadata().map_err(io_error(&entry.path()))?;
            let file = PackedFile {
                rel: rel.clone(),
                path: entry.path(),
                size: metadata.len(),
            };
            match content_name(folder, &name) {
                Some(disabled) => {
                    let fkey = file_key(folder, &name, &metadata);
                    let sha1 = match cache.hash_of(&fkey) {
                        Some(hash) => hash.clone(),
                        None => {
                            let hash = sha1_of(&file.path)?;
                            cache.remember_hash(fkey, hash.clone());
                            cache_dirty = true;
                            hash
                        }
                    };
                    let (modrinth, curseforge) = if disabled {
                        (None, None)
                    } else {
                        (
                            cache
                                .modrinth_export_link(&sha1, file.size)
                                .map(|c| ModrinthLink {
                                    url: c.url.clone(),
                                    sha512: c.sha512.clone(),
                                }),
                            cache.curseforge_export_link(&sha1, file.size).map(|c| {
                                CurseForgeLink {
                                    project_id: c.project_id,
                                    file_id: c.file_id,
                                    project_name: c.project_name.clone(),
                                    author: c.author.clone(),
                                    website_url: c.website_url.clone(),
                                }
                            }),
                        )
                    };
                    let (group, default_on) = match folder {
                        "mods" if disabled => (ExportGroup::DisabledMods, false),
                        "mods" => (ExportGroup::Mods, true),
                        "resourcepacks" => (ExportGroup::ResourcePacks, true),
                        _ => (ExportGroup::ShaderPacks, true),
                    };
                    nodes.push(ExportNode {
                        key: rel.clone(),
                        label: display_name(&rel),
                        group,
                        folder: false,
                        default_on,
                        disabled,
                        is_content_file: true,
                        sha1: Some(sha1),
                        modrinth,
                        curseforge,
                        files: vec![file],
                    });
                }
                // 光影设置（如 `Complementary.zip.txt`）归入光影包组，随光影导出
                None if folder == "shaderpacks" && name.to_ascii_lowercase().ends_with(".txt") => {
                    nodes.push(ExportNode {
                        key: rel,
                        label: name,
                        group: ExportGroup::ShaderPacks,
                        folder: false,
                        default_on: true,
                        disabled: false,
                        is_content_file: false,
                        sha1: None,
                        modrinth: None,
                        curseforge: None,
                        files: vec![file],
                    });
                }
                None if folder == "resourcepacks" => {
                    nodes.push(ExportNode {
                        key: rel,
                        label: name,
                        group: ExportGroup::ResourcePacks,
                        folder: false,
                        default_on: true,
                        disabled: false,
                        is_content_file: false,
                        sha1: None,
                        modrinth: None,
                        curseforge: None,
                        files: vec![file],
                    });
                }
                None => {}
            }
        }
    }

    // 2. 扫描顶层文件与文件夹（严格排除硬黑名单与符号链接）
    let top = std::fs::read_dir(&dir).map_err(io_error(&dir))?;
    for entry in top {
        let entry = entry.map_err(io_error(&dir))?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let lower = name.to_lowercase();
        let file_type = entry.file_type().map_err(io_error(&entry.path()))?;
        let skipped = is_hard_excluded_top(&name)
            || lower.starts_with("natives")
            || lower == own_json
            || lower == own_jar
            || lower == own_natives
            || ["mods", "resourcepacks", "shaderpacks"].contains(&lower.as_str())
            || file_type.is_symlink();
        if skipped {
            continue;
        }

        // 单人世界存档：每个世界作为一个独立节点（默认不勾选，自动剔除 session.lock）
        if lower == "saves" && file_type.is_dir() {
            scan_worlds(&entry.path(), &mut nodes)?;
            continue;
        }

        // 顶层折叠型隐私/缓存文件夹（小地图/截图/缓存）→ 单个折叠节点，默认关闭
        if file_type.is_dir()
            && COLLAPSED_PRIVACY_DIRS
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&name))
        {
            let files = walk(&entry.path(), &name, &no_skip)?;
            if !files.is_empty() {
                nodes.push(ExportNode {
                    key: name.clone(),
                    label: format!("{name}/"),
                    group: ExportGroup::Privacy,
                    folder: true,
                    default_on: false,
                    disabled: false,
                    is_content_file: false,
                    sha1: None,
                    modrinth: None,
                    curseforge: None,
                    files,
                });
            }
            continue;
        }

        if file_type.is_dir() {
            let is_config_dir = CONFIG_TOP_DIRS
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&name));
            let files = walk(&entry.path(), &name, &no_skip)?;
            for f in files {
                let is_privacy = is_nested_privacy_path(&f.rel);
                let (group, default_on) = if is_privacy {
                    (ExportGroup::Privacy, false)
                } else if is_config_dir {
                    (ExportGroup::ModConfigs, true)
                } else {
                    (ExportGroup::Other, true)
                };
                nodes.push(ExportNode {
                    key: f.rel.clone(),
                    label: f.rel.clone(),
                    group,
                    folder: false,
                    default_on,
                    disabled: false,
                    is_content_file: false,
                    sha1: None,
                    modrinth: None,
                    curseforge: None,
                    files: vec![f],
                });
            }
        } else {
            let size = entry.metadata().map_err(io_error(&entry.path()))?.len();
            let file = PackedFile {
                rel: name.clone(),
                path: entry.path(),
                size,
            };
            let (group, default_on) = if PRIVACY_TOP_FILES
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&name))
            {
                (ExportGroup::Privacy, false)
            } else if GAME_OPTION_FILES
                .iter()
                .any(|n| n.eq_ignore_ascii_case(&name))
            {
                (ExportGroup::GameOptions, true)
            } else {
                (ExportGroup::Other, true)
            };
            nodes.push(ExportNode {
                key: name.clone(),
                label: name,
                group,
                folder: false,
                default_on,
                disabled: false,
                is_content_file: false,
                sha1: None,
                modrinth: None,
                curseforge: None,
                files: vec![file],
            });
        }
    }

    // 3. 读取 MultiMC/Prism 双向闭环所需的实例补丁、本地补丁库与实例笔记
    let meta_root = game
        .instance_dir(&instance.id)
        .unwrap_or_else(|_| dir.clone());
    let patches = patches::load_for_instance(&meta_root).ok().flatten();
    let local_libs_dir = meta_root.join(META_DIR).join(LOCAL_LIBS_DIR);
    let local_libraries = if local_libs_dir.is_dir() {
        walk(&local_libs_dir, "", &no_skip).unwrap_or_default()
    } else {
        Vec::new()
    };
    let notes = std::fs::read_to_string(meta_root.join(META_DIR).join("notes.md"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    nodes.sort_by_key(|a| a.key.to_lowercase());

    if cache_dirty && let Err(error) = cache.save(&store_root) {
        tracing::warn!(%error, "保存导出扫描哈希缓存失败");
    }

    Ok(ExportPlan {
        store_root,
        name: instance.config.name.clone(),
        game_version: instance.config.game_version.clone(),
        loader: instance.config.loader.clone(),
        recommended_memory_mb: instance.config.recommended_memory_mb,
        overrides_config: instance.config.overrides.clone(),
        patches,
        local_libraries,
        notes,
        nodes,
    })
}

fn scan_worlds(saves: &Path, nodes: &mut Vec<ExportNode>) -> Result<(), ModpackError> {
    let instance_dir = saves.parent().unwrap_or(saves);
    let names: BTreeMap<String, String> = lumi_saves::list(instance_dir, "")
        .into_iter()
        .map(|w| (w.folder, w.name))
        .collect();
    for entry in std::fs::read_dir(saves).map_err(io_error(saves))? {
        let entry = entry.map_err(io_error(saves))?;
        let Ok(folder) = entry.file_name().into_string() else {
            continue;
        };
        let file_type = entry.file_type().map_err(io_error(&entry.path()))?;
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let key = format!("saves/{folder}");
        let files = walk(&entry.path(), &key, &is_session_lock)?;
        if files.is_empty() {
            continue;
        }
        let world_name = names
            .get(&folder)
            .cloned()
            .unwrap_or_else(|| folder.clone());
        let label = if world_name == folder {
            world_name
        } else {
            format!("{world_name}（{folder}）")
        };
        nodes.push(ExportNode {
            key,
            label,
            group: ExportGroup::Worlds,
            folder: true,
            default_on: false,
            disabled: false,
            is_content_file: false,
            sha1: None,
            modrinth: None,
            curseforge: None,
            files,
        });
    }
    Ok(())
}

mod pack;
pub use pack::*;

#[cfg(test)]
mod tests;
