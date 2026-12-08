//! 实例内容：模组、光影、材质包。
//!
//! - 列出实例里装了什么（按文件夹扫描，配合本启动器记的来源信息）
//! - 从 Modrinth 解析并安装（自动带前置，装光影自动补 Iris）
//! - 启用 / 停用：模组改名为 `.disabled`；光影写 Iris 设置；材质包写 `options.txt`
//! - 识别（`identify`）：手动放进来的文件也能认出名字、版本、图标（Modrinth 哈希 → CurseForge 指纹 → 文件自带说明）
//! - 检查更新、一键更新、删除；每次改动记一条历史，**被换掉或删掉的文件先进内容仓库**（`store`），
//!   所以都能撤销
//! - 一次改好几个文件的操作都先写改动日志（`journal`）：中途出错或者启动器被关掉，退回改之前

pub mod bundle;
pub mod cache;
pub mod claim;
pub mod curseforge;
pub mod deps;
pub mod detail;
pub mod diff;
pub mod dropped;
pub mod favorites;
pub mod filename;
pub mod fingerprint;
pub mod identify;
pub mod jar_probe;
pub mod journal;
pub mod keybinds;
pub mod maps;
pub mod mod_scan;
pub mod modrinth;
pub mod names;
pub mod pack_audit;
pub mod sandbox;
pub mod snapshot;
pub mod store;
pub mod timeline;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

pub use claim::{ClaimSession, ManualFile};
pub use deps::{
    DepRef, DependentWarning, ImpactAction, ModDepInfo, ModDepsGraph, ModImpactReport, OrphanDep,
};
pub use filename::FileNamingOptions;
pub use identify::IdentitySource;
use identify::{Identity, IdentityCache, file_key, icon_data_url, read_local_meta, save_icon};
pub use journal::Recovered;
use journal::{Plan, read_text};
use lumi_foundation::fs::{
    UnsafePath, read_json, safe_file_name, safe_join, write_atomic, write_json_atomic,
};
use lumi_foundation::paths::GameDir;
use lumi_instance::META_DIR;
use lumi_net::{DownloadItem, DownloadProgress, Downloader, sha1_file};
pub use snapshot::{ChangeType, OfferChange, RollbackOffer};
use store::{ContentStore, STORE_DIR};
pub use timeline::{TimelineEntry, TimelineTrigger, TimelineView};

/// 本启动器记录「这个文件是从哪个项目装的」
const RECORDS_FILE: &str = "content.json";
/// 锁定版本的文件键集合（`<文件夹>/<文件名>`），锁定的项跳过检查与批量更新
const LOCKS_FILE: &str = "content-locks.json";
const DISABLED_SUFFIX: &str = ".disabled";

#[derive(Debug, thiserror::Error)]
pub enum ContentError {
    #[error("网络请求失败")]
    Http(#[from] lumi_net::HttpError),
    #[error("Modrinth 返回的数据有问题：{0}")]
    Api(String),
    #[error(
        "这个启动器没有配置 CurseForge 的 API Key，用不了 CurseForge 的内容（Modrinth 不受影响）"
    )]
    NoCurseForgeKey,
    #[error("CurseForge 拒绝了启动器的请求（{what}）：API Key 可能无效、被撤销，或者没有这项权限")]
    CurseForgeDenied { what: String },
    #[error("CurseForge 返回的数据有问题：{0}")]
    CurseForge(String),
    #[error("{project} 没有适用于 Minecraft {game_version} 的版本")]
    NoCompatibleVersion {
        project: String,
        game_version: String,
    },
    #[error("原版实例不能装模组或光影，请新建一个 NeoForge 实例")]
    NeedsLoader,
    #[error(transparent)]
    UnsafePath(#[from] UnsafePath),
    #[error(transparent)]
    Download(#[from] lumi_net::DownloadError),
    #[error("保存文件失败")]
    Write(#[from] lumi_foundation::fs::AtomicWriteError),
    #[error("读取内容记录失败")]
    Read(#[from] lumi_foundation::fs::ReadJsonError),
    #[error("找不到文件 {0}")]
    NotFound(String),
    #[error("{0}")]
    Message(String),
    #[error("文件操作失败：{path}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// 改到一半出错，已经退回改之前
    #[error("{reason}。「{summary}」没做成，实例保持原样")]
    Reverted { summary: String, reason: String },
    /// 改到一半出错，退回也没成功：改动日志留着，下次打开启动器或者下次改这个实例之前再退
    #[error("{reason}。没改完，退回改之前时也出了问题，下次打开启动器会再试")]
    NotReverted { reason: String },
    /// 上次没做完的改动退不回去
    #[error(
        "这个实例上次「{summary}」没做完，退回时出了问题：{reason}。关掉可能占着文件的程序（游戏、杀毒软件）后再试"
    )]
    Pending { summary: String, reason: String },
}

fn io_error(path: &Path, source: std::io::Error) -> ContentError {
    ContentError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ContentKind {
    Mod,
    Shader,
    ResourcePack,
}

impl ContentKind {
    pub const ALL: [ContentKind; 3] = [
        ContentKind::Mod,
        ContentKind::Shader,
        ContentKind::ResourcePack,
    ];

    /// 实例里的文件夹
    pub fn folder(self) -> &'static str {
        match self {
            ContentKind::Mod => "mods",
            ContentKind::Shader => "shaderpacks",
            ContentKind::ResourcePack => "resourcepacks",
        }
    }

    /// Modrinth 的项目类型
    pub fn project_type(self) -> &'static str {
        match self {
            ContentKind::Mod => "mod",
            ContentKind::Shader => "shader",
            ContentKind::ResourcePack => "resourcepack",
        }
    }

    pub fn from_project_type(value: &str) -> Option<Self> {
        match value {
            "mod" => Some(ContentKind::Mod),
            "shader" => Some(ContentKind::Shader),
            "resourcepack" => Some(ContentKind::ResourcePack),
            _ => None,
        }
    }

    fn accepts(self, file_name: &str) -> bool {
        let lower = file_name.to_ascii_lowercase();
        let lower = lower.strip_suffix(DISABLED_SUFFIX).unwrap_or(&lower);
        match self {
            ContentKind::Mod => mod_scan::is_mod_archive_name(file_name),
            ContentKind::Shader | ContentKind::ResourcePack => lower.ends_with(".zip"),
        }
    }
}

/// 内容来自哪个平台。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ContentSource {
    #[default]
    Modrinth,
    CurseForge,
}

/// 资源中心的排序。两个平台各自换成自己的排序参数，结果顺序和平台官网一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum SearchSort {
    /// 有关键词时按相关度；没有关键词时按下载量（和以前一样）
    #[default]
    Relevance,
    /// 总下载量
    Downloads,
    /// 最近更新
    Updated,
    /// 最新发布（项目创建时间）
    Newest,
}

impl SearchSort {
    /// Modrinth 搜索接口的 `index`
    pub fn modrinth_index(self, text: &str) -> &'static str {
        match self {
            SearchSort::Relevance if text.trim().is_empty() => "downloads",
            SearchSort::Relevance => "relevance",
            SearchSort::Downloads => "downloads",
            SearchSort::Updated => "updated",
            SearchSort::Newest => "newest",
        }
    }

    /// CurseForge 搜索接口的 `sortField`：1 推荐、3 最近更新、6 总下载量、11 发布时间。
    /// 2026-11-12 实测：11 按 `dateCreated` 排；3 按 CurseForge 自己索引里的时间排，
    /// 和返回的 `dateModified`、`dateReleased` 都对不齐，所以界面不能按日期重排 CurseForge 的结果。
    pub fn curseforge_field(self, text: &str) -> u32 {
        match self {
            SearchSort::Relevance if text.trim().is_empty() => 6,
            // 「推荐」实测最接近按相关度：搜 create 时 Create 本体排第一，按热度排会被 Xaero's Minimap 挤到第二
            SearchSort::Relevance => 1,
            SearchSort::Downloads => 6,
            SearchSort::Updated => 3,
            SearchSort::Newest => 11,
        }
    }

    /// 搜索缓存的键里用的名字
    pub fn key(self) -> &'static str {
        match self {
            SearchSort::Relevance => "relevance",
            SearchSort::Downloads => "downloads",
            SearchSort::Updated => "updated",
            SearchSort::Newest => "newest",
        }
    }
}

/// Modrinth 的分类名（`technology`、`8x-`、`512x+`）只认小写字母、数字和 `-+_`；不像的不拿去搜
pub fn modrinth_category(name: &str) -> Option<&str> {
    let ok = !name.is_empty()
        && name.len() <= 40
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-+_".contains(&b));
    ok.then_some(name)
}

/// 安装时怎么拿到这个文件。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum Delivery {
    /// 从平台直接下载
    #[default]
    Direct,
    /// CurseForge 作者禁止第三方下载，但 Modrinth 上有一模一样的文件，从 Modrinth 下载
    Modrinth,
    /// 只能由用户在浏览器里下载（补件）
    Manual,
}

/// 一条来源记录（本启动器装的）。`project_id` / `version_id` 是 `source` 那个平台的编号。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    project_id: String,
    version_id: String,
    title: String,
    version_number: String,
    icon_url: Option<String>,
    #[serde(default)]
    source: ContentSource,
    /// 是否由启动器在安装其他模组时作为必选前置自动拉入
    #[serde(default)]
    auto_dependency: bool,
    /// 安装本模组时一并解析出的前置项目 ID 列表（辅助离线依赖图匹配）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dep_projects: Vec<String>,
    /// 安装或更新时平台返回的原工件文件名（不含中文前缀或玩家本地前后缀）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    upstream_file_name: Option<String>,
}

/// `Lumi/content.json` 中单个已安装模组的平台编号只读摘要（供联机清单复用，保持单一事实源）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPlatformRef {
    pub source: ContentSource,
    pub project_id: String,
    pub version_id: String,
    pub version_number: String,
}

/// 只读加载实例 `Lumi/content.json` 中记录的模组平台编号（返回键已剥离 `"mods/"` 前缀）。
pub fn read_mod_platform_refs(instance_dir: &Path) -> BTreeMap<String, InstalledPlatformRef> {
    let path = instance_dir.join(META_DIR).join(RECORDS_FILE);
    let records: Records = match read_json(&path) {
        Ok(Some(records)) => records,
        Ok(None) => return BTreeMap::new(),
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "读取实例内容记录失败，按无平台编号处理");
            return BTreeMap::new();
        }
    };
    records
        .into_iter()
        .filter_map(|(key, record)| {
            let rel = key.strip_prefix("mods/")?;
            Some((
                rel.to_owned(),
                InstalledPlatformRef {
                    source: record.source,
                    project_id: record.project_id,
                    version_id: record.version_id,
                    version_number: record.version_number,
                },
            ))
        })
        .collect()
}

/// 要装进实例的一个本地文件（[`InstanceContent::add_local`]）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalAdd {
    pub kind: ContentKind,
    pub source: PathBuf,
    /// 顺带换掉的旧版本（实例里的文件名，启用时的名字）
    pub replace: Option<String>,
}

/// 装本地文件的结果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalOutcome {
    Added,
    /// 实例里已经有一模一样的文件
    Same,
}

/// 下载到一半的安装放在内容仓库下面的这个文件夹里，每个任务一个（启动器启动时整个清掉）
pub const STAGING_DIR: &str = ".staging";

/// 下载好、还没放进实例的安装（[`InstanceContent::download_install`] 的结果）。
/// 几个安装可以同时下载（各下各的文件夹），放进实例（[`InstanceContent::finish_install`]）要一个一个来。
/// 丢掉（取消、失败）时下载的文件一起删掉。
pub struct StagedInstall {
    prepared: PreparedInstall,
    dir: PathBuf,
}

impl StagedInstall {
    fn path_of(&self, entry: &Prepared) -> Result<PathBuf, ContentError> {
        Ok(safe_join(
            &self.dir.join(entry.kind.folder()),
            &entry.file_name,
        )?)
    }
}

impl Drop for StagedInstall {
    fn drop(&mut self) {
        remove_staging(&self.dir);
    }
}

fn remove_staging(dir: &Path) {
    if let Err(error) = std::fs::remove_dir_all(dir)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, dir = %dir.display(), "清理下载临时文件夹失败");
    }
}

fn new_staging_dir(store_root: &Path) -> PathBuf {
    store_root
        .join(STAGING_DIR)
        .join(uuid::Uuid::new_v4().simple().to_string())
}

/// 准备好的安装（[`InstanceContent::prepare_install`] 的结果）。
pub struct PreparedInstall {
    entries: Vec<Prepared>,
    /// 要用户在浏览器里下载的（作者禁止第三方下载、Modrinth 上也没有同样的文件）
    pub manual: Vec<ManualFile>,
}

pub(crate) fn sync_manual_entry_filename(
    manual: &mut [ManualFile],
    kind: ContentKind,
    sha1: &str,
    old_name: &str,
    new_name: &str,
) {
    if let Some(item) = manual
        .iter_mut()
        .find(|m| m.kind == kind && m.sha1.eq_ignore_ascii_case(sha1) && m.file_name == old_name)
    {
        item.file_name = new_name.to_owned();
        item.path = format!("{}/{}", item.kind.folder(), new_name);
    }
}

impl PreparedInstall {
    /// 按命名设置解析全部待安装资源（模组 / 光影 / 资源包）的目标文件名，并同步更新补件列表。
    pub fn apply_naming<F>(&mut self, options: FileNamingOptions, mut zh_lookup: F)
    where
        F: FnMut(ContentSource, &str) -> Option<String>,
    {
        for entry in &mut self.entries {
            let upstream = entry
                .record
                .upstream_file_name
                .clone()
                .unwrap_or_else(|| entry.file_name.clone());
            entry.record.upstream_file_name = Some(upstream.clone());
            let zh = if options.append_chinese_name_on_download {
                zh_lookup(entry.record.source, &entry.record.project_id)
            } else {
                None
            };
            let target = crate::filename::resolve_download_filename(
                &upstream,
                zh.as_deref(),
                options.append_chinese_name_on_download,
            );
            if target != entry.file_name {
                if entry.urls.is_none() {
                    sync_manual_entry_filename(
                        &mut self.manual,
                        entry.kind,
                        &entry.sha1,
                        &entry.file_name,
                        &target,
                    );
                }
                entry.file_name = target;
            }
        }
    }

    /// 兼容旧调用方：按用户偏好给即将安装的资源加上 `[中文名] ` 前缀。
    pub fn apply_chinese_prefixes<F>(&mut self, zh_lookup: F)
    where
        F: FnMut(ContentSource, &str) -> Option<String>,
    {
        self.apply_naming(FileNamingOptions::default(), zh_lookup);
    }
}

struct Prepared {
    kind: ContentKind,
    file_name: String,
    sha1: String,
    size: u64,
    /// 下载地址；`None` 表示要用户补（补齐后从内容仓库放进来）
    urls: Option<Vec<String>>,
    record: Record,
}

/// `content.json`：键是 `<文件夹>/<文件名>`（启用时的名字）
type Records = BTreeMap<String, Record>;

pub(crate) fn safe_content_name(kind: ContentKind, file_name: &str) -> Result<(), ContentError> {
    if kind == ContentKind::Mod {
        mod_scan::safe_mod_rel_path(Path::new(kind.folder()), file_name)?;
        Ok(())
    } else {
        safe_file_name(file_name)?;
        Ok(())
    }
}

fn record_key(kind: ContentKind, file_name: &str) -> String {
    format!("{}/{file_name}", kind.folder())
}

/// 文件在实例里的相对路径（改动日志用，`/` 分隔）：`mods/sodium.jar`、停用的 `mods/sodium.jar.disabled`
fn rel_path(kind: ContentKind, file_name: &str, disabled: bool) -> Result<String, ContentError> {
    safe_content_name(kind, file_name)?;
    let suffix = if disabled { DISABLED_SUFFIX } else { "" };
    Ok(format!("{}/{file_name}{suffix}", kind.folder()))
}

/// 记录文件在实例里的相对路径（`Lumi/content.json` 这些）
fn meta_rel(file: &str) -> String {
    format!("{META_DIR}/{file}")
}

/// 和 `write_json_atomic` 写出来的一样：带缩进、最后换行
fn json_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, ContentError> {
    let mut bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| ContentError::Message(format!("整理记录失败：{e}")))?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// 更新后新记录沿用的图标：先看旧的安装记录；手动放进来的没有记录，就用识别缓存里的
fn carried_icon(old: Option<&Record>, cache: &IdentityCache, old_sha1: &str) -> Option<String> {
    old.and_then(|r| r.icon_url.clone())
        .or_else(|| cache.identity(old_sha1).and_then(|i| i.icon_url.clone()))
}

/// 实例里的一项内容。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ContentItem {
    pub kind: ContentKind,
    /// 启用时的文件名（停用的模组磁盘上多一个 `.disabled`）
    pub file_name: String,
    pub title: String,
    pub enabled: bool,
    pub size: f64,
    pub project_id: Option<String>,
    /// 当前安装的版本编号（Modrinth versionId / CurseForge fileId，切换版本高亮用）
    pub version_id: Option<String>,
    pub version_number: Option<String>,
    /// 是否锁定版本（跳过自动/批量检查与更新）
    pub locked: bool,
    /// 图标：网址或 `data:` 地址
    pub icon_url: Option<String>,
    /// 怎么认出来的；`None` 表示还没认出来（只显示文件名）
    pub source: Option<IdentitySource>,
    /// 解开的文件夹（光影、材质包可以这样放）：不能更新、不能删除
    pub is_folder: bool,
    /// 作者（刷新时从平台补，补不到为空）
    pub author: Option<String>,
    /// 作者主页（Modrinth 的才有）
    pub author_url: Option<String>,
    /// 项目在平台官网上的页面（「复制链接」「在浏览器中打开」用）
    pub page_url: Option<String>,
    /// 文件最后修改时间（毫秒；按新旧排序用）
    pub modified: f64,
    /// 中文名（中文名表或模组自带的语言文件）
    pub title_zh: Option<String>,
    /// 同一个项目在另一个平台上的编号（中文名表或同一个文件确认过的；资源中心判断「已安装」用）
    pub twin_id: Option<String>,
    /// 模组所在的版本子目录（例如 `"1.8.9"`；位于 `mods/` 根目录时为 `None`）
    #[serde(default)]
    pub mod_dir: Option<String>,
}

/// 项目在平台官网上的页面：用平台的通用地址，平台会自己跳到正确的页面
fn project_page(source: ContentSource, project_id: &str) -> Option<String> {
    let safe = !project_id.is_empty()
        && project_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    if !safe {
        return None;
    }
    Some(match source {
        ContentSource::Modrinth => format!("https://modrinth.com/project/{project_id}"),
        ContentSource::CurseForge => format!("https://www.curseforge.com/projects/{project_id}"),
    })
}

/// 这个文件是哪个平台的哪个项目：启动器自己装的看安装记录；认出来的看识别缓存
fn platform_of(
    record: Option<&Record>,
    identity: Option<&Identity>,
    sha1: Option<&str>,
    cache: &IdentityCache,
) -> Option<(ContentSource, String)> {
    if let Some(record) = record {
        return Some((record.source, record.project_id.clone()));
    }
    match identity?.source {
        IdentitySource::Modrinth => identity?
            .project_id
            .clone()
            .map(|id| (ContentSource::Modrinth, id)),
        IdentitySource::CurseForge => sha1
            .and_then(|h| cache.curseforge_project(h))
            .map(|id| (ContentSource::CurseForge, id.to_string())),
        IdentitySource::File => None,
    }
}

/// 一个可以更新（或切换）的内容。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub kind: ContentKind,
    pub file_name: String,
    pub title: String,
    pub current_version: Option<String>,
    pub version_id: String,
    pub version_number: String,
    /// 目标版本来自哪个平台（默认 Modrinth，兼容旧历史重试记录）
    #[serde(default)]
    pub source: ContentSource,
    /// 项目在平台上的编号（CurseForge 更新与补件用）
    #[serde(default)]
    pub project_id: Option<String>,
    /// 目标版本下载方式（CurseForge 作者禁止第三方下载时可能为 `Modrinth` 或 `Manual`）
    #[serde(default)]
    pub delivery: Delivery,
    /// 补件时的精确下载页
    #[serde(default)]
    pub page_url: Option<String>,
}

/// 准备好的更新（[`InstanceContent::prepare_update`] 的结果，支持 Modrinth + CurseForge 补件）。
pub struct PreparedUpdate {
    entries: Vec<PreparedUpdateEntry>,
    /// 要用户在浏览器里下载的 CurseForge 受限更新文件
    pub manual: Vec<ManualFile>,
}

impl PreparedUpdate {
    /// 兼容旧调用方：按用户偏好给即将更新的资源文件名加上 `[中文名] ` 前缀。
    pub fn apply_chinese_prefixes<F>(&mut self, mut zh_lookup: F)
    where
        F: FnMut(ContentSource, &str) -> Option<String>,
    {
        for entry in &mut self.entries {
            let zh = zh_lookup(entry.source, &entry.project_id);
            let target =
                crate::filename::resolve_download_filename(&entry.new_name, zh.as_deref(), true);
            if target != entry.new_name {
                if entry.urls.is_none() {
                    sync_manual_entry_filename(
                        &mut self.manual,
                        entry.update.kind,
                        &entry.sha1,
                        &entry.new_name,
                        &target,
                    );
                }
                entry.new_name = target;
            }
        }
    }
}

struct PreparedUpdateEntry {
    update: UpdateInfo,
    project_id: String,
    new_name: String,
    upstream_file_name: String,
    sha1: String,
    size: u64,
    urls: Option<Vec<String>>,
    source: ContentSource,
}

/// 下载好、待写入实例的更新批次。丢掉时自动清理临时下载目录。
pub struct StagedUpdate {
    prepared: PreparedUpdate,
    dir: PathBuf,
}

impl StagedUpdate {
    fn path_of(&self, index: usize, file_name: &str) -> Result<PathBuf, ContentError> {
        Ok(safe_join(&self.dir.join(index.to_string()), file_name)?)
    }
}

impl Drop for StagedUpdate {
    fn drop(&mut self) {
        remove_staging(&self.dir);
    }
}

/// 一次更新检查的结果。统计单位是实例里的内容项，不是平台返回的哈希数。
#[derive(Debug, Default, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub updates: Vec<UpdateInfo>,
    /// 已找到可验证的兼容版本，包含已有最新版本和可更新的内容。
    pub checked: u32,
    /// 文件夹、读不到的文件，以及平台没给出可验证结果的内容。
    pub unchecked: u32,
    /// 整次平台查询失败，调用方应显示失败说明。
    pub lookup_failed: bool,
    /// Modrinth 查询失败（部分失败时用于把该平台项归为 Unknown 而非 Incompatible）
    #[serde(skip)]
    #[cfg_attr(feature = "specta", specta(skip))]
    pub modrinth_failed: bool,
    /// CurseForge 查询失败（部分失败时用于把该平台项归为 Unknown 而非 Incompatible）
    #[serde(skip)]
    #[cfg_attr(feature = "specta", specta(skip))]
    pub curseforge_failed: bool,
    /// 当前文件本身已兼容目标版本且已是最新（供版本切换/升级向导区分「兼容」与「不兼容」）
    #[serde(skip)]
    #[cfg_attr(feature = "specta", specta(skip))]
    pub compatible_files: Vec<String>,
}

/// 内容管理针对的实例目录。
pub struct InstanceContent {
    /// 实例游戏目录（`versions/<实例名>/`）
    pub dir: PathBuf,
    store: ContentStore,
    /// 按实例版本与加载器约束模组扫描目录（`None` 时按全目录兼容模式）
    mod_scope: Option<(String, bool)>,
    /// 测试用：在改动的某一步模拟出事
    #[cfg(test)]
    fault: std::sync::Mutex<Option<journal::Fault>>,
}

/// 一次改动的草稿：要做的文件操作 + 改完之后的来源记录、光影 / 材质包设置。
/// 排好后交给 [`InstanceContent::commit`]，一起写进改动日志再执行。
struct Draft {
    plan: Plan,
    records: Records,
    records_were: Records,
    active: Active,
}

impl Draft {
    /// 排一个「收进仓库」：来源记录一并拿掉，正在用的光影 / 材质包关掉。返回给改动历史用的记录
    fn take(
        &mut self,
        kind: ContentKind,
        file_name: &str,
        disabled: bool,
        sha1: String,
    ) -> Result<FileRef, ContentError> {
        let enabled = self.active.is_enabled(kind, file_name, disabled);
        self.active.set(kind, file_name, false);
        self.plan
            .take(rel_path(kind, file_name, disabled)?, sha1.clone());
        Ok(FileRef {
            file_name: file_name.to_owned(),
            sha1,
            disabled,
            enabled,
            record: self.records.remove(&record_key(kind, file_name)),
        })
    }
}

/// 扫描到的一个文件
struct Scanned {
    file_name: String,
    disk_name: String,
    metadata: std::fs::Metadata,
    disabled: bool,
    mod_dir: Option<String>,
}

mod ops_active;
mod ops_install;
mod ops_scan;
mod ops_update;
use ops_active::*;
pub use ops_active::{HistoryAction, HistoryView};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_naming;
