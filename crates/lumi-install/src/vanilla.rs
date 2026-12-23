//! 原版文件补全：依赖库、本地库、资源文件、日志配置、客户端 jar。
//!
//! 已经装好的文件会被跳过，所以「安装」和「启动前补全」是同一个函数：
//! 安装时用完整校验，启动前用快速校验（只比大小），断网时也能启动装好的版本。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use reqwest::Client;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::InstallError;
use lumi_foundation::fs::{safe_join, write_atomic};
use lumi_foundation::paths::GameDir;
use lumi_foundation::zip_name::decode_entry_name;
use lumi_meta::maven::{MavenCoord, compare_version};
use lumi_meta::{
    Environment, Library, MetaError, VersionJson, fetch_manifest, fetch_version_json, resolve,
    rules_allow,
};
use lumi_net::{DownloadItem, DownloadProgress, Downloader};

const LIBRARIES_BASE: &str = "https://libraries.minecraft.net";
const FORGE_MAVEN_BASE: &str = "https://maven.minecraftforge.net";
const MAVEN_CENTRAL_BASE: &str = "https://repo1.maven.org/maven2";
const RESOURCES_BASE: &str = "https://resources.download.minecraft.net";

pub(crate) fn normalize_library_repo_url(base: &str) -> String {
    let trimmed = base.trim().trim_end_matches('/');
    if trimmed.eq_ignore_ascii_case("http://files.minecraftforge.net/maven")
        || trimmed.eq_ignore_ascii_case("https://files.minecraftforge.net/maven")
        || trimmed.eq_ignore_ascii_case("http://maven.minecraftforge.net")
    {
        return FORGE_MAVEN_BASE.to_owned();
    }
    if trimmed.eq_ignore_ascii_case("http://libraries.minecraft.net") {
        return LIBRARIES_BASE.to_owned();
    }
    if trimmed.eq_ignore_ascii_case("http://repo1.maven.org/maven2")
        || trimmed.eq_ignore_ascii_case("http://repo.maven.apache.org/maven2")
    {
        return MAVEN_CENTRAL_BASE.to_owned();
    }
    trimmed.to_owned()
}

pub(crate) fn library_fallback_urls(primary_base: Option<&str>, relative: &str) -> Vec<String> {
    let normalized = primary_base.map(normalize_library_repo_url);
    let mut urls = Vec::new();
    let mut push_unique = |base: &str| {
        let candidate = format!("{}/{relative}", base.trim_end_matches('/'));
        if !urls.contains(&candidate) {
            urls.push(candidate);
        }
    };
    if let Some(base) = normalized.as_deref()
        && !base.is_empty()
    {
        push_unique(base);
    }
    push_unique(LIBRARIES_BASE);
    if normalized
        .as_deref()
        .is_some_and(|b| b.contains("minecraftforge.net"))
        || normalized.is_none()
    {
        push_unique(FORGE_MAVEN_BASE);
        push_unique(MAVEN_CENTRAL_BASE);
    }
    urls
}
/// 从清单补版本描述文件的最大次数（原版 ← 加载器 ← 自定义，够用了）
const MAX_FETCH_ROUNDS: usize = 4;
/// 旧版原生库压缩包解压总字节上限（防压缩炸弹）
const MAX_NATIVES_BYTES: u64 = 256 * 1024 * 1024;
/// 启动前检查修补版 FreeType 清单的短超时上限（不拖慢离线/弱网启动）
const FREETYPE_REFRESH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallPhase {
    /// 下载资源索引
    AssetIndex,
    /// 下载依赖库、客户端、资源文件、日志配置
    Files,
    /// 解压旧版本的本地库
    Natives,
}

/// 一个依赖库文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryFile {
    pub name: String,
    pub path: PathBuf,
    /// 没有下载地址的库（由加载器安装器生成）为 `None`，只检查是否存在
    pub download: Option<DownloadItem>,
    /// 是否放进 classpath（旧版本的本地库压缩包不放）
    pub on_classpath: bool,
    /// 旧版本的本地库：需要解压到 natives 目录，值是要排除的路径前缀
    pub extract_natives: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AssetIndex {
    pub objects: BTreeMap<String, AssetObject>,
    /// 1.6 以前：资源要按原始文件名复制到 `assets/virtual/<索引>`
    #[serde(default, rename = "virtual")]
    pub is_virtual: bool,
    /// 更早的版本：资源要复制到游戏目录的 `resources/`
    #[serde(default)]
    pub map_to_resources: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AssetObject {
    pub hash: String,
    pub size: u64,
}

/// 启动 classpath 去重与 ASM 版本诊断摘要
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ClasspathDiagSummary {
    pub asm_version: Option<String>,
    pub duplicate_resolved_count: u32,
    pub total_libraries: u32,
    pub resolved_conflicts: Vec<String>,
}

/// 补全完成后，启动需要的全部信息。
#[derive(Debug, Clone)]
pub struct InstalledVersion {
    /// 合并后的完整版本描述
    pub version: VersionJson,
    /// 依赖库 + 客户端 jar，按顺序
    pub classpath: Vec<PathBuf>,
    pub client_jar: PathBuf,
    pub natives_dir: PathBuf,
    pub asset_index_id: Option<String>,
    /// 旧版本的资源目录（`${game_assets}`），新版本为 `None`
    pub legacy_assets_dir: Option<PathBuf>,
    /// `1.6` 以前版本需要将资源映射至游戏工作目录下的 `resources/`
    pub map_to_resources: bool,
    pub log_config: Option<PathBuf>,
    /// classpath 去重及 ASM 版本摘要
    pub classpath_summary: ClasspathDiagSummary,
}

/// 读取并合并版本描述。本地有就只读本地（断网也能用）；缺哪个原版就从官方清单补哪个。
pub async fn load_or_fetch_version(
    game: &GameDir,
    id: &str,
    client: &Client,
) -> Result<VersionJson, InstallError> {
    for _ in 0..MAX_FETCH_ROUNDS {
        match resolve(id, |vid| read_local(game, vid)) {
            Ok(version) => return Ok(version),
            Err(MetaError::NotFound(missing)) => {
                fetch_into(game, &missing, client).await?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(MetaError::NotFound(id.to_owned()).into())
}

pub(super) fn read_local(game: &GameDir, id: &str) -> Result<VersionJson, MetaError> {
    let path = game
        .version_json(id)
        .map_err(|_| MetaError::InvalidId(id.to_owned()))?;
    match std::fs::read(&path) {
        Ok(bytes) => VersionJson::parse(id, &bytes),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(MetaError::NotFound(id.to_owned())),
        Err(source) => Err(MetaError::Io { path, source }),
    }
}

/// 判断版本描述中是否包含存在 Minecraft2Shell（FreeType 越界写，业界常关联引用 CVE-2026-10701）
/// 风险的旧版 `org.lwjgl:lwjgl-freetype`。已打补丁或 `>= 3.4.2` 视为安全。
pub fn vulnerable_lwjgl_freetype_version(version: &VersionJson) -> Option<String> {
    for lib in &version.libraries {
        let mut parts = lib.name.split(':');
        let (Some(group), Some(artifact), Some(ver)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if group == "org.lwjgl"
            && artifact == "lwjgl-freetype"
            && is_unpatched_freetype_version(ver)
        {
            return Some(ver.to_owned());
        }
    }
    None
}

fn is_unpatched_freetype_version(ver: &str) -> bool {
    if let Some((_, suffix)) = ver.split_once('-') {
        let lower = suffix.to_ascii_lowercase();
        if lower.contains("patch") || lower.contains("2.15") {
            return false;
        }
        if let Some(after) = lower.strip_prefix("mojang-") {
            let mut segs = after.split('.').map(|s| s.parse::<u32>().unwrap_or(0));
            let major = segs.next().unwrap_or(0);
            let minor = segs.next().unwrap_or(0);
            if (major, minor) >= (2, 15) {
                return false;
            }
        }
    }
    let core = ver.split(['-', '+']).next().unwrap_or(ver).trim();
    let mut segs = core.split('.').map(|s| s.parse::<u32>().unwrap_or(0));
    let a = segs.next().unwrap_or(0);
    let b = segs.next().unwrap_or(0);
    let c = segs.next().unwrap_or(0);
    (a, b, c) < (3, 4, 2)
}

fn resolve_base_version_id(game: &GameDir, version_id: &str) -> String {
    let mut current = version_id.to_owned();
    for _ in 0..MAX_FETCH_ROUNDS {
        match read_local(game, &current) {
            Ok(local) => match local.inherits_from {
                Some(parent) if !parent.is_empty() && parent != current => current = parent,
                _ => break,
            },
            Err(_) => break,
        }
    }
    current
}

/// 当本地版本描述命中旧版 `lwjgl-freetype` 时，以短超时比对 Mojang 官方清单 SHA-1；
/// 若官方已发布修补清单则原子更新本地 `<base>.json` 并重新合并返回，离线或超时绝不阻断启动。
pub async fn refresh_if_vulnerable_freetype(
    game: &GameDir,
    version_id: &str,
    version: &VersionJson,
    client: &Client,
) -> Option<VersionJson> {
    let vuln_ver = vulnerable_lwjgl_freetype_version(version)?;
    let base_id = resolve_base_version_id(game, version_id);
    let work = async {
        let manifest = fetch_manifest(client).await.ok()?;
        let entry = manifest.find(&base_id)?;
        let local_path = game.version_json(&base_id).ok()?;
        if let (Some(expected_sha1), Ok(local_bytes)) =
            (entry.sha1.as_deref(), std::fs::read(&local_path))
        {
            use sha1::{Digest, Sha1};
            let actual_sha1 = lumi_net::to_hex(&Sha1::digest(&local_bytes));
            if actual_sha1.eq_ignore_ascii_case(expected_sha1) {
                return None;
            }
        }
        let (_, raw) = fetch_version_json(client, entry).await.ok()?;
        write_atomic(&local_path, &raw).ok()?;
        let refreshed = resolve(version_id, |vid| read_local(game, vid)).ok()?;
        tracing::info!(
            version = version_id,
            base = %base_id,
            previous_freetype = %vuln_ver,
            "已从官方清单刷新版本描述以获取修补后的 lwjgl-freetype"
        );
        Some(refreshed)
    };
    match tokio::time::timeout(FREETYPE_REFRESH_TIMEOUT, work).await {
        Ok(result) => result,
        Err(_) => {
            tracing::warn!(
                version = version_id,
                previous_freetype = %vuln_ver,
                "检查 lwjgl-freetype 官方修补清单超时，继续使用本地版本"
            );
            None
        }
    }
}

pub(super) async fn fetch_into(
    game: &GameDir,
    id: &str,
    client: &Client,
) -> Result<(), InstallError> {
    let manifest = fetch_manifest(client).await?;
    let entry = manifest
        .find(id)
        .ok_or_else(|| MetaError::NotFound(id.to_owned()))?;
    let (_, raw) = fetch_version_json(client, entry).await?;
    write_atomic(&game.version_json(id)?, &raw)?;
    tracing::info!(version = id, "已从官方清单获取版本描述文件");
    Ok(())
}

/// 同一版本描述中出现同 `group:artifact[:classifier]` 的重复库时，遵循合并顺序首次命中生效
/// （加载器/子版本在前的锁版条目不被后续条目按版本号大小强行覆盖），仅当先到的条目不进
/// classpath 而后到条目需要进 classpath 时允许替换。
struct TrackedLibrary {
    index: usize,
    version: Option<String>,
    url: Option<String>,
}

struct CandidateLibrary<'a> {
    name: &'a str,
    on_classpath: bool,
    version: Option<&'a str>,
    url: Option<&'a str>,
}

fn is_standalone_mixin_coord(c: &MavenCoord) -> bool {
    (c.group == "org.spongepowered" && c.artifact == "mixin")
        || (c.group == "net.fabricmc" && c.artifact == "sponge-mixin")
}

/// 当实例同时加载独立 Mixin 与内置旧版 Mixin（0.5.x）的 LiteLoader 时，
/// 将独立 Mixin 库放到 LiteLoader 之前，确保现代 Mixin 模组（如 0.8.x）优先抢占 `org.spongepowered.asm.*`。
fn prioritize_mixin_over_liteloader(
    files: &mut Vec<LibraryFile>,
    resolved_conflicts: &mut Vec<String>,
) {
    let first_lite_idx = files.iter().position(|f| {
        f.on_classpath
            && MavenCoord::parse(&f.name)
                .is_some_and(|c| c.group == "com.mumfrey" && c.artifact == "liteloader")
    });
    let Some(lite_idx) = first_lite_idx else {
        return;
    };
    let has_later_mixin = files[lite_idx + 1..].iter().any(|f| {
        f.on_classpath && MavenCoord::parse(&f.name).is_some_and(|c| is_standalone_mixin_coord(&c))
    });
    if !has_later_mixin {
        return;
    }

    let mut mixin_later = Vec::new();
    let mut head = Vec::with_capacity(files.len());
    for (idx, file) in files.drain(..).enumerate() {
        let is_later_mixin = idx > lite_idx
            && file.on_classpath
            && MavenCoord::parse(&file.name).is_some_and(|c| is_standalone_mixin_coord(&c));
        if is_later_mixin {
            mixin_later.push(file);
        } else {
            head.push(file);
        }
    }
    let insert_at = head
        .iter()
        .position(|f| {
            f.on_classpath
                && MavenCoord::parse(&f.name)
                    .is_some_and(|c| c.group == "com.mumfrey" && c.artifact == "liteloader")
        })
        .unwrap_or(0);
    head.splice(insert_at..insert_at, mixin_later);
    *files = head;
    resolved_conflicts.push("prioritized standalone Mixin ahead of LiteLoader".to_owned());
}

fn should_replace_library(
    merged_from_inheritance: bool,
    existing_on_classpath: bool,
    existing: &TrackedLibrary,
    candidate: CandidateLibrary<'_>,
) -> bool {
    if !existing_on_classpath && candidate.on_classpath {
        return true;
    }
    if existing_on_classpath != candidate.on_classpath {
        return false;
    }
    // 继承链合并时（resolve）子版本已被排在前面，保持先到先得不降级
    if merged_from_inheritance {
        return false;
    }
    // 扁平单文件 JSON（如 PCL2 / 第三方合并格式）常把原版排在前面、加载器库排在后面：
    // 若后出现的 ASM、独立 Mixin 或显式加载器仓库库版本号严格高于先前条目，则升级为高版本
    let is_asm_or_mixin = MavenCoord::parse(candidate.name)
        .is_some_and(|c| c.group == "org.ow2.asm" || is_standalone_mixin_coord(&c));
    let loader_overrides_mojang = candidate.url.is_some() && existing.url.is_none();
    if (is_asm_or_mixin || loader_overrides_mojang)
        && let (Some(existing_ver), Some(candidate_ver)) =
            (existing.version.as_deref(), candidate.version)
    {
        return compare_version(candidate_ver, existing_ver) == std::cmp::Ordering::Greater;
    }
    false
}

/// 统计最终规划列表中的 ASM 版本与重名库冲突摘要
pub fn inspect_classpath_conflicts(libraries: &[LibraryFile]) -> ClasspathDiagSummary {
    let mut asm_version: Option<String> = None;
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut resolved_conflicts = Vec::new();
    let mut total_libraries = 0_u32;

    for file in libraries.iter().filter(|l| l.on_classpath) {
        total_libraries = total_libraries.saturating_add(1);
        if let Some(coord) = MavenCoord::parse(&file.name) {
            if coord.group == "org.ow2.asm" && coord.artifact == "asm" {
                let replace = asm_version.as_deref().is_none_or(|cur| {
                    compare_version(&coord.version, cur) == std::cmp::Ordering::Greater
                });
                if replace {
                    asm_version = Some(coord.version.clone());
                }
            }
            let key = format!(
                "{}:{}:{}",
                coord.group,
                coord.artifact,
                coord.classifier.as_deref().unwrap_or("")
            );
            if let Some(prev) = seen.get(&key) {
                if prev != &coord.version {
                    resolved_conflicts.push(format!(
                        "{}:{} {} -> {}",
                        coord.group, coord.artifact, prev, coord.version
                    ));
                }
            } else {
                seen.insert(key, coord.version.clone());
            }
        }
    }

    if asm_version.is_none() {
        for file in libraries.iter().filter(|l| l.on_classpath) {
            if let Some(coord) = MavenCoord::parse(&file.name)
                && coord.group == "org.ow2.asm"
            {
                let replace = asm_version.as_deref().is_none_or(|cur| {
                    compare_version(&coord.version, cur) == std::cmp::Ordering::Greater
                });
                if replace {
                    asm_version = Some(coord.version);
                }
            }
        }
    }

    ClasspathDiagSummary {
        asm_version,
        duplicate_resolved_count: resolved_conflicts.len() as u32,
        total_libraries,
        resolved_conflicts,
    }
}

/// 算出当前系统需要哪些依赖库文件（rules 已过滤）。
pub fn plan_libraries(
    version: &VersionJson,
    game: &GameDir,
    env: &Environment,
) -> Result<Vec<LibraryFile>, InstallError> {
    Ok(plan_libraries_with_summary(version, game, env)?.0)
}

fn plan_libraries_with_summary(
    version: &VersionJson,
    game: &GameDir,
    env: &Environment,
) -> Result<(Vec<LibraryFile>, ClasspathDiagSummary), InstallError> {
    let mut files: Vec<LibraryFile> = Vec::new();
    let mut main_libraries: HashMap<String, TrackedLibrary> = HashMap::new();
    let mut native_libraries: HashMap<(String, String), TrackedLibrary> = HashMap::new();
    let mut resolved_conflicts = Vec::new();

    for lib in version
        .libraries
        .iter()
        .filter(|l| rules_allow(l.rules.as_deref(), env))
    {
        let lib_version = lib.coord().map(|c| c.version);
        let lib_url = lib.url.clone();
        // 旧版本写法：natives 把系统名映射到一个 classifier
        if let Some(template) = lib.natives.as_ref().and_then(|n| n.get(&env.os_name)) {
            let bits = if env.os_arch == "x86" { "32" } else { "64" };
            let classifier = template.replace("${arch}", bits);
            if let Some(file) = natives_file(lib, &classifier, game)? {
                let key = (lib.identity(), classifier);
                match native_libraries.get_mut(&key) {
                    None => {
                        let idx = files.len();
                        files.push(file);
                        native_libraries.insert(
                            key,
                            TrackedLibrary {
                                index: idx,
                                version: lib_version.clone(),
                                url: lib_url.clone(),
                            },
                        );
                    }
                    Some(tracked) => {
                        if should_replace_library(
                            version.merged_from_inheritance,
                            files[tracked.index].on_classpath,
                            tracked,
                            CandidateLibrary {
                                name: &lib.name,
                                on_classpath: file.on_classpath,
                                version: lib_version.as_deref(),
                                url: lib_url.as_deref(),
                            },
                        ) {
                            resolved_conflicts.push(format!(
                                "{} {} -> {}",
                                lib.identity(),
                                tracked.version.as_deref().unwrap_or("?"),
                                lib_version.as_deref().unwrap_or("?")
                            ));
                            files[tracked.index] = file;
                            tracked.version = lib_version.clone();
                            tracked.url = lib_url.clone();
                        }
                    }
                }
            }
            let natives_only = lib.downloads.as_ref().is_none_or(|d| d.artifact.is_none());
            if natives_only {
                continue;
            }
        }
        // 规则生效后按库标识去重：同版本保持先到先得（子版本优先），
        // 若扁平单文件 JSON 将旧版原版库排在新版加载器库之前（如 asm:9.6 → asm:9.10.1），则升级为高版本。
        if let Some(file) = main_file(lib, game)? {
            let key = lib.identity();
            match main_libraries.get_mut(&key) {
                None => {
                    let idx = files.len();
                    files.push(file);
                    main_libraries.insert(
                        key,
                        TrackedLibrary {
                            index: idx,
                            version: lib_version,
                            url: lib_url,
                        },
                    );
                }
                Some(tracked) => {
                    if should_replace_library(
                        version.merged_from_inheritance,
                        files[tracked.index].on_classpath,
                        tracked,
                        CandidateLibrary {
                            name: &lib.name,
                            on_classpath: file.on_classpath,
                            version: lib_version.as_deref(),
                            url: lib_url.as_deref(),
                        },
                    ) {
                        resolved_conflicts.push(format!(
                            "{} {} -> {}",
                            key,
                            tracked.version.as_deref().unwrap_or("?"),
                            lib_version.as_deref().unwrap_or("?")
                        ));
                        files[tracked.index] = file;
                        tracked.version = lib_version;
                        tracked.url = lib_url;
                    } else if tracked.version != lib_version {
                        resolved_conflicts.push(format!(
                            "{} kept {} over {}",
                            key,
                            tracked.version.as_deref().unwrap_or("?"),
                            lib_version.as_deref().unwrap_or("?")
                        ));
                    }
                }
            }
        }
    }

    prioritize_mixin_over_liteloader(&mut files, &mut resolved_conflicts);

    let mut summary = inspect_classpath_conflicts(&files);
    if !resolved_conflicts.is_empty() {
        summary.duplicate_resolved_count = resolved_conflicts.len() as u32;
        summary.resolved_conflicts = resolved_conflicts;
    }
    Ok((files, summary))
}

fn main_file(lib: &Library, game: &GameDir) -> Result<Option<LibraryFile>, InstallError> {
    let on_classpath = !lib.download_only;
    if let Some(local) = &lib.local_path {
        return Ok(Some(LibraryFile {
            name: lib.name.clone(),
            path: local.clone(),
            download: None,
            on_classpath,
            extract_natives: None,
        }));
    }
    if let Some(artifact) = lib.downloads.as_ref().and_then(|d| d.artifact.as_ref()) {
        let Some(relative) = artifact
            .path
            .clone()
            .or_else(|| lib.coord().map(|c| c.path()))
        else {
            tracing::warn!(library = %lib.name, "库没有路径也无法解析坐标，跳过");
            return Ok(None);
        };
        let path = game.library(&relative)?;
        let download = (!artifact.url.is_empty()).then(|| DownloadItem {
            urls: vec![artifact.url.clone()],
            path: path.clone(),
            sha1: artifact.sha1.clone(),
            size: artifact.size,
            ..Default::default()
        });
        return Ok(Some(LibraryFile {
            name: lib.name.clone(),
            path,
            download,
            on_classpath,
            extract_natives: None,
        }));
    }

    // 没有 downloads（Fabric 等）：按 Maven 规则拼出地址
    let Some(coord) = lib.coord() else {
        tracing::warn!(library = %lib.name, "无法解析库坐标，跳过");
        return Ok(None);
    };
    let relative = coord.path();
    let path = game.library(&relative)?;
    let base = lib.url.as_deref().unwrap_or(LIBRARIES_BASE);
    let urls = library_fallback_urls(Some(base), &relative);
    Ok(Some(LibraryFile {
        name: lib.name.clone(),
        path: path.clone(),
        download: Some(DownloadItem {
            urls,
            path,
            sha1: lib.sha1.clone(),
            size: lib.size,
            ..Default::default()
        }),
        on_classpath,
        extract_natives: None,
    }))
}

fn natives_file(
    lib: &Library,
    classifier: &str,
    game: &GameDir,
) -> Result<Option<LibraryFile>, InstallError> {
    let exclude = lib
        .extract
        .as_ref()
        .map(|e| e.exclude.clone())
        .unwrap_or_default();
    let classified = lib
        .downloads
        .as_ref()
        .and_then(|d| d.classifiers.as_ref())
        .and_then(|c| c.get(classifier));

    let (relative, url, sha1, size) = match classified {
        Some(artifact) => {
            let relative = match &artifact.path {
                Some(path) => path.clone(),
                None => match lib.coord() {
                    Some(mut coord) => {
                        coord.classifier = Some(classifier.to_owned());
                        coord.path()
                    }
                    None => return Ok(None),
                },
            };
            (
                relative,
                artifact.url.clone(),
                artifact.sha1.clone(),
                artifact.size,
            )
        }
        None => {
            let Some(mut coord) = lib.coord() else {
                return Ok(None);
            };
            coord.classifier = Some(classifier.to_owned());
            let relative = coord.path();
            let base = lib.url.as_deref().unwrap_or(LIBRARIES_BASE);
            let url = format!("{}/{relative}", base.trim_end_matches('/'));
            (relative, url, None, None)
        }
    };
    let path = game.library(&relative)?;
    Ok(Some(LibraryFile {
        name: format!("{}:{classifier}", lib.name),
        path: path.clone(),
        download: (!url.is_empty()).then(|| DownloadItem {
            urls: vec![url],
            path,
            sha1,
            size,
            ..Default::default()
        }),
        on_classpath: false,
        extract_natives: Some(exclude),
    }))
}

/// 补全一个版本的全部文件。`version` 必须是已经合并过继承链的完整描述。
pub async fn install_files<F>(
    version: VersionJson,
    game: &GameDir,
    env: &Environment,
    downloader: &Downloader,
    cancel: &CancellationToken,
    on_progress: F,
) -> Result<InstalledVersion, InstallError>
where
    F: Fn(InstallPhase, DownloadProgress) + Send + Sync,
{
    let (libraries, classpath_summary) = plan_libraries_with_summary(&version, game, env)?;
    let jar_id = version.jar.clone().unwrap_or_else(|| version.id.clone());
    let client_jar = game.version_jar(&jar_id)?;

    let mut items: Vec<DownloadItem> = libraries
        .iter()
        .filter_map(|l| l.download.clone())
        .collect();

    match version.downloads.as_ref().and_then(|d| d.client.as_ref()) {
        Some(client) => items.push(DownloadItem {
            urls: vec![client.url.clone()],
            path: client_jar.clone(),
            sha1: client.sha1.clone(),
            size: client.size,
            ..Default::default()
        }),
        None if client_jar.exists() => {}
        None => return Err(InstallError::NoClientDownload(version.id.clone())),
    }

    let log_config = match version.logging.as_ref().and_then(|l| l.client.as_ref()) {
        Some(logging) => {
            let path = game.log_config(&logging.file.id)?;
            items.push(DownloadItem {
                urls: vec![logging.file.url.clone()],
                path: path.clone(),
                sha1: logging.file.sha1.clone(),
                size: logging.file.size,
                ..Default::default()
            });
            Some(path)
        }
        None => None,
    };

    let mut index = None;
    if let Some(index_ref) = &version.asset_index {
        let index_path = game.asset_index(&index_ref.id)?;
        let index_item = DownloadItem {
            urls: vec![index_ref.url.clone()],
            path: index_path.clone(),
            sha1: index_ref.sha1.clone(),
            size: index_ref.size,
            ..Default::default()
        };
        downloader
            .download_all(std::slice::from_ref(&index_item), cancel, |p| {
                on_progress(InstallPhase::AssetIndex, p);
            })
            .await?;
        let bytes = tokio::fs::read(&index_path)
            .await
            .map_err(|source| InstallError::Io {
                path: index_path.clone(),
                source,
            })?;
        let parsed: AssetIndex =
            serde_json::from_slice(&bytes).map_err(|source| InstallError::AssetIndex {
                id: index_ref.id.clone(),
                source,
            })?;

        let mut seen = HashSet::new();
        for object in parsed.objects.values() {
            if !seen.insert(object.hash.as_str()) {
                continue; // 不同文件名可能指向同一个资源
            }
            // 先校验哈希格式（40 位十六进制），再用它拼地址
            let path = game.asset_object(&object.hash)?;
            let url = format!("{RESOURCES_BASE}/{}/{}", &object.hash[..2], object.hash);
            items.push(DownloadItem {
                urls: vec![url],
                path,
                sha1: Some(object.hash.clone()),
                size: Some(object.size),
                ..Default::default()
            });
        }
        index = Some((index_ref.id.clone(), parsed));
    }

    let mut seen_paths = HashSet::new();
    items.retain(|item| seen_paths.insert(item.path.clone()));
    downloader
        .download_all(&items, cancel, |p| on_progress(InstallPhase::Files, p))
        .await?;

    for lib in &libraries {
        if lib.download.is_none() && !lib.path.exists() {
            return Err(InstallError::MissingLibrary(lib.name.clone()));
        }
    }

    let natives_dir = game.natives_dir(&version.id, &env.os_name, &env.os_arch)?;
    tokio::fs::create_dir_all(&natives_dir)
        .await
        .map_err(|source| InstallError::Io {
            path: natives_dir.clone(),
            source,
        })?;
    for sub in natives_subdirs(&version, env) {
        if let Ok(path) = safe_join(&natives_dir, &sub) {
            tokio::fs::create_dir_all(&path)
                .await
                .map_err(|source| InstallError::Io { path, source })?;
        }
    }
    let to_extract: Vec<(PathBuf, Vec<String>)> = libraries
        .iter()
        .filter_map(|l| l.extract_natives.clone().map(|ex| (l.path.clone(), ex)))
        .collect();
    if !to_extract.is_empty() {
        on_progress(InstallPhase::Natives, DownloadProgress::default());
        let dest = natives_dir.clone();
        run_blocking(move || {
            for (jar, exclude) in &to_extract {
                extract_natives(jar, &dest, exclude).map_err(|source| InstallError::Extract {
                    path: jar.clone(),
                    source,
                })?;
            }
            Ok(())
        })
        .await?;
    }

    let mut legacy_assets_dir = None;
    let mut map_to_resources = false;
    if let Some((id, parsed)) = index {
        map_to_resources = parsed.map_to_resources;
        let target = if parsed.map_to_resources {
            Some(game.root().join("resources"))
        } else if parsed.is_virtual {
            Some(safe_join(&game.assets().join("virtual"), &id)?)
        } else {
            None
        };
        if let Some(dir) = target {
            let objects_root = game.clone();
            let dest = dir.clone();
            run_blocking(move || copy_legacy_assets(&objects_root, &parsed, &dest)).await?;
            legacy_assets_dir = Some(dir);
        }
    }

    let mut classpath: Vec<PathBuf> = Vec::new();
    for path in libraries
        .iter()
        .filter(|l| l.on_classpath)
        .map(|l| &l.path)
        .chain([&client_jar])
    {
        if !classpath.contains(path) {
            classpath.push(path.clone());
        }
    }

    Ok(InstalledVersion {
        asset_index_id: version.asset_index.as_ref().map(|a| a.id.clone()),
        version,
        classpath,
        client_jar,
        natives_dir,
        legacy_assets_dir,
        map_to_resources,
        log_config,
        classpath_summary,
    })
}

/// 收集版本 JVM 参数中引用的 `${natives_directory}/<子目录>`（如 26.2+ 的 `java`/`jna`/`lwjgl`/`netty`）。
fn natives_subdirs(version: &VersionJson, env: &Environment) -> Vec<String> {
    const PREFIX: &str = "${natives_directory}/";
    let Some(arguments) = version.arguments.as_ref() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for arg in &arguments.jvm {
        let tokens: &[String] = match arg {
            lumi_meta::Argument::Plain(token) => std::slice::from_ref(token),
            lumi_meta::Argument::Conditional { rules, value } => {
                if !rules_allow(Some(rules), env) {
                    continue;
                }
                value.values()
            }
        };
        for token in tokens {
            let Some(pos) = token.find(PREFIX) else {
                continue;
            };
            let rest = &token[pos + PREFIX.len()..];
            let sub = rest.trim_matches(['/', '\\']);
            if !sub.is_empty() && !sub.contains("${") && seen.insert(sub.to_owned()) {
                out.push(sub.to_owned());
            }
        }
    }
    out
}

pub(super) async fn run_blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, InstallError> + Send + 'static,
) -> Result<T, InstallError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| InstallError::Io {
            path: PathBuf::new(),
            source: io::Error::other(e),
        })?
}

/// 把旧版本的本地库压缩包解压到 natives 目录（跳过 META-INF、排除项与符号链接，路径与解压字节经过安全校验）。
fn extract_natives(jar: &Path, dest: &Path, exclude: &[String]) -> io::Result<()> {
    extract_natives_with_budget(jar, dest, exclude, MAX_NATIVES_BYTES)
}

fn extract_natives_with_budget(
    jar: &Path,
    dest: &Path,
    exclude: &[String],
    budget: u64,
) -> io::Result<()> {
    use std::io::Read;
    let file = std::fs::File::open(jar)?;
    let mut archive = zip::ZipArchive::new(file).map_err(io::Error::other)?;
    let mut remaining = budget;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(io::Error::other)?;
        if entry.is_dir() {
            continue;
        }
        let name = decode_entry_name(entry.name_raw());
        if entry.is_symlink() {
            tracing::warn!(entry = %name, "本地库压缩包里包含符号链接，已跳过");
            continue;
        }
        if name.starts_with("META-INF/") || exclude.iter().any(|e| name.starts_with(e.as_str())) {
            continue;
        }
        let Ok(target) = safe_join(dest, &name) else {
            tracing::warn!(entry = %name, "本地库压缩包里有不安全的路径，已跳过");
            continue;
        };
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&target)?;
        let mut limited = entry.take(remaining.saturating_add(1));
        let written = io::copy(&mut limited, &mut out)?;
        if written > remaining {
            drop(out);
            if let Err(rm_err) = std::fs::remove_file(&target) {
                tracing::warn!(%rm_err, path = %target.display(), "清理超限临时本地库文件失败");
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "本地库解压体积超出安全上限",
            ));
        }
        remaining -= written;
    }
    Ok(())
}

/// 旧版本按原始文件名复制资源（已存在的跳过）。
fn copy_legacy_assets(game: &GameDir, index: &AssetIndex, dest: &Path) -> Result<(), InstallError> {
    for (name, object) in &index.objects {
        let target = safe_join(dest, name)?;
        if target.exists() {
            continue;
        }
        let source = game.asset_object(&object.hash)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| InstallError::Io {
                path: parent.to_path_buf(),
                source: e,
            })?;
        }
        std::fs::copy(&source, &target).map_err(|e| InstallError::Io {
            path: target.clone(),
            source: e,
        })?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "vanilla_tests.rs"]
mod tests;
