//! CurseForge API（v1）：批量查文件、批量查项目、按指纹识别、搜索。
//!
//! 文档：<https://docs.curseforge.com/rest-api/>。每个请求都要带启动器自己的 API Key（请求头 `x-api-key`）；
//! 7 月 16 日起 CDN 下载也要带。**Key 只发给 CurseForge 自己的域名**（[`KEY_HOSTS`]）。
//!
//! 作者禁止第三方下载的文件，接口返回的 `downloadUrl` 是空的：**不自己拼 CDN 地址**，
//! 交给补件流程（[`super::claim`]）让用户在浏览器里下载。

use std::collections::{HashMap, HashSet, VecDeque};

use reqwest::Client;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::detail::{
    BodyFormat, ContentVersion, GalleryImage, LinkKind, ProjectDetail, ProjectMember, ReleaseType,
    https_only, links_of, supported_versions,
};
use super::modrinth::{self, PlanItem, PlanReason, ProjectHit, SearchPage};
use super::{ContentError, ContentKind, ContentSource, Delivery, SearchSort};
use lumi_foundation::redact::Secret;
use lumi_net::{HostHeader, HttpError, url_encode, url_host};

const API: &str = "https://api.curseforge.com/v1";
/// Minecraft 在 CurseForge 上的游戏编号
pub const GAME_ID: u32 = 432;
/// 运行时读 Key 的环境变量（开发时用；正式版在打包时编进程序）
pub const KEY_ENV: &str = "MCL_CURSEFORGE_KEY";
pub const KEY_HEADER: &str = "x-api-key";
/// 会带上 Key 的域名：接口和下载 CDN
pub const KEY_HOSTS: &[&str] = &[
    "api.curseforge.com",
    "edge.forgecdn.net",
    "mediafilez.forgecdn.net",
];
/// 文件下载地址只接受这些域名（都是 https）
pub const DOWNLOAD_HOSTS: &[&str] = &["edge.forgecdn.net", "mediafilez.forgecdn.net"];
/// 精确下载页只接受官网
const WEBSITE: &str = "https://www.curseforge.com/";
/// 批量接口一次最多送多少个编号（官方没写上限，整合包 500 个实测可以）
const BATCH: usize = 500;

/// 项目类型（`classId`）
pub mod class {
    pub const MOD: u32 = 6;
    pub const RESOURCE_PACK: u32 = 12;
    pub const WORLD: u32 = 17;
    pub const MODPACK: u32 = 4471;
    pub const SHADER: u32 = 6552;
    pub const DATA_PACK: u32 = 6945;
}

/// 加载器（`modLoaderType`）
pub const LOADER_NEOFORGE: u32 = 6;
/// CurseForge 的加载器编号：Forge 1、Fabric 4、Quilt 5（挂上的别家版本按它筛文件）
pub const LOADER_FORGE: u32 = 1;
pub const LOADER_FABRIC: u32 = 4;
pub const LOADER_QUILT: u32 = 5;

/// 通用加载器短名（`neoforge` / `fabric` / `forge` / `quilt`）→ CurseForge 加载器编号。
pub fn loader_id(slug: &str) -> Option<u32> {
    match slug.to_ascii_lowercase().as_str() {
        "forge" => Some(LOADER_FORGE),
        "fabric" => Some(LOADER_FABRIC),
        "quilt" => Some(LOADER_QUILT),
        "neoforge" => Some(LOADER_NEOFORGE),
        _ => None,
    }
}

/// 依赖关系（`relationType`）：3 = 必需
const RELATION_REQUIRED: u32 = 3;
/// Iris 在 CurseForge 上的项目编号：装光影时自动补上
pub const IRIS_PROJECT: u32 = 455_508;
/// 前置最多解析几层，防止循环依赖或异常数据拖垮
const MAX_DEPENDENCY_DEPTH: usize = 6;

/// 各类内容在 CurseForge 上的项目类型
pub fn class_for(kind: ContentKind) -> u32 {
    match kind {
        ContentKind::Mod => class::MOD,
        ContentKind::ResourcePack => class::RESOURCE_PACK,
        ContentKind::Shader => class::SHADER,
    }
}

/// 项目类型 → 内容种类（整合包、存档等不是实例内容，返回 `None`）
pub fn kind_of_class(class_id: Option<u32>) -> Option<ContentKind> {
    match class_id? {
        class::MOD => Some(ContentKind::Mod),
        class::RESOURCE_PACK => Some(ContentKind::ResourcePack),
        class::SHADER => Some(ContentKind::Shader),
        _ => None,
    }
}

/// 启动器的 CurseForge Key：先看环境变量（开发用），再看打包时编进来的。
pub fn api_key() -> Option<Secret<String>> {
    std::env::var(KEY_ENV)
        .ok()
        .or_else(|| option_env!("MCL_CURSEFORGE_KEY").map(str::to_owned))
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty())
        .map(Secret::new)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum CurseForgeKeySource {
    None,
    BuiltIn,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct CurseForgeKeyStatus {
    pub source: CurseForgeKeySource,
    pub in_memory_only: bool,
}

/// CurseForge 客户端（克隆是廉价的）。
#[derive(Clone)]
pub struct CurseForge {
    client: std::sync::Arc<std::sync::RwLock<Client>>,
    key: std::sync::Arc<std::sync::RwLock<Option<Secret<String>>>>,
    status: std::sync::Arc<std::sync::RwLock<CurseForgeKeyStatus>>,
}

#[derive(Deserialize)]
struct Data<T> {
    data: T,
}

fn clean_secret(key: Option<Secret<String>>) -> Option<Secret<String>> {
    key.map(|k| Secret::new(k.expose().trim().to_owned()))
        .filter(|k| !k.expose().is_empty())
}

fn resolve_startup_key(
    custom: Option<Secret<String>>,
    builtin: Option<Secret<String>>,
) -> (Option<Secret<String>>, CurseForgeKeyStatus) {
    if let Some(key) = clean_secret(custom) {
        return (
            Some(key),
            CurseForgeKeyStatus {
                source: CurseForgeKeySource::Custom,
                in_memory_only: false,
            },
        );
    }
    if let Some(key) = clean_secret(builtin) {
        return (
            Some(key),
            CurseForgeKeyStatus {
                source: CurseForgeKeySource::BuiltIn,
                in_memory_only: false,
            },
        );
    }
    (
        None,
        CurseForgeKeyStatus {
            source: CurseForgeKeySource::None,
            in_memory_only: false,
        },
    )
}

/// 展开 `reqwest` / `std::error::Error` 多级 `source()` 因果链并强制经过日志脱敏。
pub(super) fn format_error_chain(err: &dyn std::error::Error) -> String {
    let mut parts = vec![lumi_foundation::redact::redact(&err.to_string()).into_owned()];
    let mut cur = err.source();
    for _ in 0..6 {
        let Some(src) = cur else {
            break;
        };
        let msg = lumi_foundation::redact::redact(&src.to_string()).into_owned();
        if !msg.is_empty() && parts.last().is_none_or(|prev| prev != &msg) {
            parts.push(msg);
        }
        cur = src.source();
    }
    parts.join(" ← ")
}

impl CurseForge {
    pub fn new(client: Client, key: Option<Secret<String>>) -> Self {
        let clean = clean_secret(key);
        let source = if clean.is_some() {
            CurseForgeKeySource::BuiltIn
        } else {
            CurseForgeKeySource::None
        };
        Self {
            client: std::sync::Arc::new(std::sync::RwLock::new(client)),
            key: std::sync::Arc::new(std::sync::RwLock::new(clean)),
            status: std::sync::Arc::new(std::sync::RwLock::new(CurseForgeKeyStatus {
                source,
                in_memory_only: false,
            })),
        }
    }

    /// 使用外部注入的用户自定义 Key（若有）与内置/环境变量 Key 构造客户端，解除对 `auth` 的直接反向依赖。
    pub fn from_env_with_custom(client: Client, custom: Option<Secret<String>>) -> Self {
        let builtin = api_key();
        let (initial, status) = resolve_startup_key(custom, builtin);
        Self {
            client: std::sync::Arc::new(std::sync::RwLock::new(client)),
            key: std::sync::Arc::new(std::sync::RwLock::new(initial)),
            status: std::sync::Arc::new(std::sync::RwLock::new(status)),
        }
    }

    /// 优先使用系统凭据库里的用户自填 Key，其次才回退内置/环境变量 Key，确保内置 Key 被限流时用户自定义 Key 重启后依然生效。
    pub fn from_env(client: Client) -> Self {
        let custom = lumi_auth::tokens::load_curseforge_key().ok().flatten();
        Self::from_env_with_custom(client, custom)
    }

    pub fn has_key(&self) -> bool {
        self.key.read().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    pub fn key_status(&self) -> CurseForgeKeyStatus {
        *self.status.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_custom_key(
        &self,
        key: Option<Secret<String>>,
        in_memory_only: bool,
    ) -> CurseForgeKeyStatus {
        let clean = clean_secret(key);
        let (next_key, next_status) = if let Some(k) = clean {
            (
                Some(k),
                CurseForgeKeyStatus {
                    source: CurseForgeKeySource::Custom,
                    in_memory_only,
                },
            )
        } else {
            resolve_startup_key(None, api_key())
        };
        *self.key.write().unwrap_or_else(|e| e.into_inner()) = next_key;
        *self.status.write().unwrap_or_else(|e| e.into_inner()) = next_status;
        next_status
    }

    pub fn set_key(&self, key: Option<Secret<String>>) {
        let clean = clean_secret(key);
        let next_status = CurseForgeKeyStatus {
            source: if clean.is_some() {
                CurseForgeKeySource::BuiltIn
            } else {
                CurseForgeKeySource::None
            },
            in_memory_only: false,
        };
        *self.key.write().unwrap_or_else(|e| e.into_inner()) = clean;
        *self.status.write().unwrap_or_else(|e| e.into_inner()) = next_status;
    }

    /// 能不能问 CurseForge：已配置官方 API Key 时可用
    pub fn usable(&self) -> bool {
        self.has_key()
    }

    /// 底下用的 HTTP 客户端（同一个连接池，问 Modrinth 时也用它）
    pub fn http(&self) -> Client {
        self.client
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 切换代理后热替换 HTTP 客户端。
    pub fn set_client(&self, client: Client) {
        *self.client.write().unwrap_or_else(|e| e.into_inner()) = client;
    }

    /// 给下载器用：只对 CurseForge 的域名带 Key
    pub fn download_header(&self) -> Option<HostHeader> {
        self.key
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|key| HostHeader {
                hosts: KEY_HOSTS,
                name: KEY_HEADER,
                value: key.clone(),
            })
    }

    /// 用轻量游戏信息端点验证当前 Key 是否有效，绝不回传 Key 原文。
    pub async fn test_connection(&self) -> Result<bool, ContentError> {
        let _: serde_json::Value = self.get("/games/432", "验证 CurseForge API Key").await?;
        Ok(true)
    }

    /// 请求一次 CurseForge 官方接口（始终校验并仅向官方域名携带 Key）
    async fn send<T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        url: &str,
        body: Option<&[u8]>,
        what: &str,
    ) -> Result<T, ContentError> {
        let key = self
            .key
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or(ContentError::NoCurseForgeKey)?;
        let build_req = |client: &Client| {
            let mut request = client
                .request(method.clone(), url)
                .header(reqwest::header::ACCEPT, "application/json")
                .header(KEY_HEADER, key.expose().as_str());
            if let Some(body) = body {
                request = request
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(body.to_vec());
            }
            request
        };
        let response = match build_req(&self.http()).send().await {
            Ok(resp) => resp,
            Err(first_err)
                if first_err.is_connect() || first_err.is_timeout() || first_err.is_request() =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                build_req(&self.http()).send().await.map_err(|e| {
                    ContentError::Http(HttpError::AllSourcesFailed {
                        last: format!("{url}：连不上：{}", format_error_chain(&e)),
                    })
                })?
            }
            Err(e) => {
                return Err(ContentError::Http(HttpError::AllSourcesFailed {
                    last: format!("{url}：连不上：{}", format_error_chain(&e)),
                }));
            }
        };
        let status = response.status();
        let bytes = response.bytes().await.map_err(|e| {
            ContentError::Http(HttpError::AllSourcesFailed {
                last: format!("{url}：读取响应失败：{}", format_error_chain(&e)),
            })
        })?;
        if status.is_success() {
            return serde_json::from_slice(&bytes)
                .map_err(|e| ContentError::CurseForge(format!("{what}的结果格式不对：{e}")));
        }
        let code = status.as_u16();
        if matches!(
            status,
            reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
        ) {
            tracing::warn!(what, status = code, "CurseForge 拒绝了请求");
            return Err(ContentError::CurseForgeDenied {
                what: what.to_owned(),
            });
        }
        if matches!(
            status,
            reqwest::StatusCode::BAD_REQUEST
                | reqwest::StatusCode::NOT_FOUND
                | reqwest::StatusCode::GONE
        ) {
            return Err(ContentError::CurseForge(format!(
                "{what}失败：CurseForge 返回 HTTP {code}"
            )));
        }
        Err(ContentError::Http(HttpError::AllSourcesFailed {
            last: format!("{url}：HTTP {code}"),
        }))
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, what: &str) -> Result<T, ContentError> {
        let url = format!("{API}{path}");
        self.send(reqwest::Method::GET, &url, None, what).await
    }

    async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &serde_json::Value,
        what: &str,
    ) -> Result<T, ContentError> {
        let url = format!("{API}{path}");
        let body = serde_json::to_vec(body).map_err(|e| ContentError::CurseForge(e.to_string()))?;
        self.send(reqwest::Method::POST, &url, Some(&body), what)
            .await
    }

    /// 按文件编号批量查（顺序不保证；查不到的文件不在结果里）。
    pub async fn files(&self, ids: &[u32]) -> Result<Vec<File>, ContentError> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(BATCH) {
            let page: Data<Vec<File>> = self
                .post(
                    "/mods/files",
                    &serde_json::json!({ "fileIds": chunk }),
                    "查询文件信息",
                )
                .await?;
            out.extend(page.data);
        }
        Ok(out)
    }

    /// 按项目编号批量查。
    pub async fn mods(&self, ids: &[u32]) -> Result<HashMap<u32, Mod>, ContentError> {
        let mut out = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(BATCH) {
            let page: Data<Vec<Mod>> = self
                .post(
                    "/mods",
                    &serde_json::json!({ "modIds": chunk }),
                    "查询项目信息",
                )
                .await?;
            out.extend(page.data.into_iter().map(|m| (m.id, m)));
        }
        Ok(out)
    }

    /// 按指纹识别文件：返回 指纹 → 文件（只算完全匹配的）。
    pub async fn identify(&self, fingerprints: &[u32]) -> Result<HashMap<u32, File>, ContentError> {
        let mut out = HashMap::new();
        for chunk in fingerprints.chunks(BATCH) {
            let page: Data<FingerprintMatches> = self
                .post(
                    &format!("/fingerprints/{GAME_ID}"),
                    &serde_json::json!({ "fingerprints": chunk }),
                    "按指纹识别文件",
                )
                .await?;
            for found in page.data.exact_matches {
                out.insert(found.file.file_fingerprint, found.file);
            }
        }
        Ok(out)
    }

    /// 搜索项目。排序换成 CurseForge 的 `sortField`（见 [`SearchSort::curseforge_field`]）。
    pub async fn search(&self, query: &SearchQuery<'_>) -> Result<SearchPage, ContentError> {
        let (mods, total, offset) = self.search_mods(query).await?;
        Ok(SearchPage {
            total,
            offset,
            hits: mods.into_iter().map(Mod::into_hit).collect(),
        })
    }

    /// 搜索项目，返回平台的原样数据（带每个加载器最新的文件）、总数、从第几条开始。
    pub async fn search_mods(
        &self,
        query: &SearchQuery<'_>,
    ) -> Result<(Vec<Mod>, u32, u32), ContentError> {
        let limit = query.limit.clamp(1, 50);
        // 接口规定 index + pageSize 不能超过 10000
        let offset = query.offset.min(10_000 - limit);
        let text = query.text.trim();
        let mut url = format!(
            "/mods/search?gameId={GAME_ID}&classId={}&index={offset}&pageSize={limit}&sortOrder=desc&sortField={}",
            query.class_id,
            query.sort.curseforge_field(text)
        );
        if !text.is_empty() {
            url.push_str(&format!("&searchFilter={}", url_encode(text)));
        }
        // 只给一个分类：`categoryIds` 给好几个时是「同时属于」，2026-11-12 实测 [412,413] 只剩 380 个
        if let Some(category) = query.category {
            url.push_str(&format!("&categoryId={category}"));
        }
        if let Some(version) = query.game_version {
            url.push_str(&format!("&gameVersion={}", url_encode(version)));
        }
        if let Some(loader) = query.loader {
            url.push_str(&format!("&modLoaderType={loader}"));
        }
        let page: SearchResponse = self.get(&url, "搜索 CurseForge").await?;
        Ok((
            page.data,
            page.pagination.total_count.min(10_000),
            page.pagination.index,
        ))
    }

    /// 按项目 slug 精确反查 CurseForge 数字项目 ID（供粘贴项目 URL 直达使用）。
    pub async fn mod_id_by_slug(&self, slug: &str) -> Result<u32, ContentError> {
        let trimmed = slug.trim();
        if trimmed.is_empty()
            || trimmed.len() > 96
            || !trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(ContentError::CurseForge(format!(
                "CurseForge 项目标识不合法：{slug}"
            )));
        }
        let url = format!(
            "/mods/search?gameId={GAME_ID}&slug={}&pageSize=10",
            url_encode(trimmed)
        );
        let page: SearchResponse = self.get(&url, "按标识查找 CurseForge 项目").await?;
        pick_slug_match(&page.data, trimmed).ok_or_else(|| {
            ContentError::CurseForge(format!("在 CurseForge 上找不到项目：{trimmed}"))
        })
    }

    /// 一个项目的详情：项目信息和介绍（HTML）同时请求。
    pub async fn project_detail(&self, mod_id: u32) -> Result<ProjectDetail, ContentError> {
        let project_path = format!("/mods/{mod_id}");
        let body_path = format!("/mods/{mod_id}/description");
        let (project, body) = tokio::join!(
            self.get::<Data<Mod>>(&project_path, "查询项目详情"),
            self.get::<Data<String>>(&body_path, "读取项目介绍"),
        );
        let project = project?.data;
        let body = match body {
            Ok(body) => body.data,
            Err(error) => {
                tracing::warn!(%error, mod_id, "读取 CurseForge 项目介绍失败，详情页只显示简介");
                String::new()
            }
        };
        Ok(project.into_detail(body))
    }

    /// 一个项目的文件（可按游戏版本、加载器筛），新的在前。
    pub async fn mod_files(
        &self,
        mod_id: u32,
        game_version: Option<&str>,
        loader: Option<u32>,
    ) -> Result<Vec<File>, ContentError> {
        let mut url = format!("/mods/{mod_id}/files?pageSize=50");
        if let Some(version) = game_version {
            url.push_str(&format!("&gameVersion={}", url_encode(version)));
        }
        if let Some(loader) = loader {
            url.push_str(&format!("&modLoaderType={loader}"));
        }
        let page: Data<Vec<File>> = self.get(&url, "查询项目的文件").await?;
        let mut files = page.data;
        // 文件编号越大越新；不依赖接口的排序
        files.sort_by_key(|f| std::cmp::Reverse(f.id));
        Ok(files)
    }

    /// 列出项目的版本列表（项目「版本」页签与实例「切换版本」共用）。
    pub async fn project_versions(
        &self,
        mod_id: u32,
        game_version: Option<&str>,
        loader: Option<u32>,
    ) -> Result<Vec<ContentVersion>, ContentError> {
        let files = self
            .mod_files(
                mod_id,
                game_version.filter(|s| !s.trim().is_empty()),
                loader,
            )
            .await?;
        let has_manual = files
            .iter()
            .any(|f| !f.is_server_pack && f.usable_download_url().is_none());
        let website = if has_manual {
            self.mods(&[mod_id])
                .await
                .ok()
                .and_then(|mods| mods.get(&mod_id).and_then(|m| m.links.website_url.clone()))
        } else {
            None
        };
        Ok(files
            .into_iter()
            .filter(|f| !f.is_server_pack)
            .map(|f| {
                let delivery = if f.usable_download_url().is_some() {
                    Delivery::Direct
                } else {
                    Delivery::Manual
                };
                let page_url = (delivery == Delivery::Manual)
                    .then(|| download_page(website.as_deref(), f.id))
                    .flatten();
                let (loaders, game_versions) = f.compat_tags();
                let release_type = match f.release_type {
                    2 => ReleaseType::Beta,
                    3 => ReleaseType::Alpha,
                    _ => ReleaseType::Release,
                };
                let name = if f.display_name.trim().is_empty() {
                    f.file_name.clone()
                } else {
                    f.display_name.clone()
                };
                ContentVersion {
                    id: f.id.to_string(),
                    project_id: f.mod_id.to_string(),
                    source: ContentSource::CurseForge,
                    version_number: name.clone(),
                    name,
                    release_type,
                    game_versions,
                    loaders,
                    published: f.file_date,
                    downloads: f.download_count,
                    changelog: None,
                    changelog_format: BodyFormat::Html,
                    file_name: f.file_name,
                    file_size: f.file_length as f64,
                    delivery,
                    page_url,
                }
            })
            .collect())
    }

    /// 懒加载 CurseForge 单个文件的更新日志（HTML 原文，前端清洗后展示）。
    pub async fn file_changelog(&self, mod_id: u32, file_id: u32) -> Result<String, ContentError> {
        let page: Data<String> = self
            .get(
                &format!("/mods/{mod_id}/files/{file_id}/changelog"),
                "读取版本更新日志",
            )
            .await?;
        Ok(page.data)
    }

    /// 批量查一组 CurseForge 项目在指定游戏版本与加载器下的最新兼容文件。
    /// 先用单次 `POST /mods` 读 `latestFilesIndexes` 并批量 `POST /mods/files` 拉全量文件信息；
    /// 索引里没命中（如部分光影/材质包未按加载器建索引）再按需回退单项目查询。
    /// 返回 `mod_id -> (最新 File, 项目官网地址)`。
    pub async fn latest_compatible_files(
        &self,
        mod_ids: &[u32],
        game_version: &str,
        loader: Option<u32>,
        kind: ContentKind,
    ) -> Result<HashMap<u32, (File, Option<String>)>, ContentError> {
        if mod_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mods = self.mods(mod_ids).await?;
        let wanted_loader = if kind == ContentKind::Mod {
            loader
        } else {
            None
        };
        let mut index_file_ids: Vec<u32> = Vec::new();
        let mut fallback_mods: Vec<u32> = Vec::new();
        for &mod_id in mod_ids {
            let Some(m) = mods.get(&mod_id) else {
                continue;
            };
            if let Some(file_id) =
                pick_latest_index(&m.latest_files_indexes, game_version, wanted_loader)
            {
                index_file_ids.push(file_id);
            } else {
                fallback_mods.push(mod_id);
            }
        }
        let mut out: HashMap<u32, (File, Option<String>)> = HashMap::new();
        if !index_file_ids.is_empty() {
            for file in self.files(&index_file_ids).await? {
                if file.is_server_pack {
                    continue;
                }
                let website = mods
                    .get(&file.mod_id)
                    .and_then(|m| m.links.website_url.clone());
                out.insert(file.mod_id, (file, website));
            }
        }
        // 索引未命中（常见于无加载器标签的资源包/光影，或旧缓存索引）：按需兜底查一次文件列表
        for mod_id in fallback_mods {
            let mut files = match self
                .mod_files(mod_id, Some(game_version), wanted_loader)
                .await
            {
                Ok(files) => files,
                Err(error) => {
                    tracing::warn!(%error, mod_id, "回退查询 CurseForge 文件列表失败");
                    continue;
                }
            };
            if files.is_empty() && kind != ContentKind::Mod {
                files = self.mod_files(mod_id, None, None).await.unwrap_or_default();
            }
            if let Some(file) = best_file(files) {
                let website = mods.get(&mod_id).and_then(|m| m.links.website_url.clone());
                out.insert(mod_id, (file, website));
            }
        }
        Ok(out)
    }

    /// 从用户点的项目出发，解析出要装的全部文件（含必需前置；装光影时补上 Iris）。
    /// 作者禁止第三方下载的文件，查 Modrinth 上有没有一模一样的：有就标成从 Modrinth 下，没有就标成要用户下载。
    pub async fn resolve(
        &self,
        client: &Client,
        target: &Target<'_>,
        mod_id: u32,
        kind: ContentKind,
    ) -> Result<Vec<PlanItem>, ContentError> {
        self.resolve_with_file(client, target, mod_id, None, kind)
            .await
    }

    /// 解析安装 CurseForge 指定文件版本（含必需前置）。
    pub async fn resolve_version(
        &self,
        client: &Client,
        target: &Target<'_>,
        mod_id: u32,
        file_id: u32,
        kind: ContentKind,
    ) -> Result<Vec<PlanItem>, ContentError> {
        self.resolve_with_file(client, target, mod_id, Some(file_id), kind)
            .await
    }

    async fn resolve_with_file(
        &self,
        client: &Client,
        target: &Target<'_>,
        mod_id: u32,
        requested_file_id: Option<u32>,
        kind: ContentKind,
    ) -> Result<Vec<PlanItem>, ContentError> {
        if kind == ContentKind::Mod && target.loader.is_none() {
            return Err(ContentError::NeedsLoader);
        }
        let mut queue: VecDeque<(u32, Option<u32>, PlanReason, usize)> =
            VecDeque::from([(mod_id, requested_file_id, PlanReason::Requested, 0)]);
        if kind == ContentKind::Shader && !target.installed.contains(&IRIS_PROJECT) {
            if target.loader.is_none() {
                return Err(ContentError::NeedsLoader);
            }
            queue.push_back((IRIS_PROJECT, None, PlanReason::ShaderLoader, 0));
        }
        let mut chosen: Vec<(File, PlanReason, ContentKind)> = Vec::new();
        let mut seen = HashSet::new();
        while let Some((project, file_id, reason, depth)) = queue.pop_front() {
            if depth > MAX_DEPENDENCY_DEPTH || !seen.insert(project) {
                continue;
            }
            if reason != PlanReason::Requested && target.installed.contains(&project) {
                continue;
            }
            // 前置和 Iris 都是模组；只有用户点的那个按它自己的类型选版本
            let item_kind = if reason == PlanReason::Requested {
                kind
            } else {
                ContentKind::Mod
            };
            let file = match file_id {
                Some(fid) => self
                    .files(&[fid])
                    .await?
                    .into_iter()
                    .find(|f| f.id == fid && f.mod_id == project)
                    .ok_or_else(|| {
                        ContentError::CurseForge(format!("找不到项目 {project} 的文件 {fid}"))
                    })?,
                None => self.pick_file(project, target, item_kind).await?,
            };
            for dependency in file.required_dependencies() {
                queue.push_back((dependency, None, PlanReason::Dependency, depth + 1));
            }
            chosen.push((file, reason, item_kind));
        }

        let ids: Vec<u32> = chosen.iter().map(|(f, ..)| f.mod_id).collect();
        let mods = self.mods(&ids).await?;
        let blocked: Vec<String> = chosen
            .iter()
            .filter(|(f, ..)| f.usable_download_url().is_none())
            .filter_map(|(f, ..)| f.sha1())
            .collect();
        let on_modrinth = if blocked.is_empty() {
            HashMap::new()
        } else {
            modrinth::files_by_sha1(client, &blocked)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "问 Modrinth 有没有同样的文件失败");
                    HashMap::new()
                })
        };
        Ok(chosen
            .into_iter()
            .map(|(file, reason, item_kind)| {
                let project = mods.get(&file.mod_id);
                let delivery = if file.usable_download_url().is_some() {
                    Delivery::Direct
                } else if file.sha1().is_some_and(|h| on_modrinth.contains_key(&h)) {
                    Delivery::Modrinth
                } else {
                    Delivery::Manual
                };
                PlanItem {
                    project_id: file.mod_id.to_string(),
                    version_id: file.id.to_string(),
                    title: project.map_or_else(|| file.display_name.clone(), |m| m.name.clone()),
                    version_number: file.display_name.clone(),
                    file_name: file.file_name.clone(),
                    size: file.file_length as f64,
                    kind: project
                        .and_then(|m| kind_of_class(m.class_id))
                        .unwrap_or(item_kind),
                    icon_url: project.and_then(Mod::icon_url),
                    reason,
                    source: ContentSource::CurseForge,
                    delivery,
                    page_url: (delivery == Delivery::Manual)
                        .then(|| {
                            download_page(
                                project.and_then(|m| m.links.website_url.as_deref()),
                                file.id,
                            )
                        })
                        .flatten(),
                }
            })
            .collect())
    }

    /// 给一个项目挑最合适的文件：游戏版本和加载器都对得上，优先正式版，其次最新。
    /// 材质包、光影很多不标具体游戏版本，按版本找不到时就取最新的。
    async fn pick_file(
        &self,
        mod_id: u32,
        target: &Target<'_>,
        kind: ContentKind,
    ) -> Result<File, ContentError> {
        let loader = if kind == ContentKind::Mod {
            target.loader
        } else {
            None
        };
        let mut files = self
            .mod_files(mod_id, Some(target.game_version), loader)
            .await?;
        if files.is_empty() && kind != ContentKind::Mod {
            files = self.mod_files(mod_id, None, None).await?;
        }
        if let Some(file) = best_file(files) {
            return Ok(file);
        }
        let name = match self.mods(&[mod_id]).await {
            Ok(mods) => mods.get(&mod_id).map(|m| m.name.clone()),
            Err(_) => None,
        };
        Err(ContentError::NoCompatibleVersion {
            project: name.unwrap_or_else(|| format!("CurseForge 项目 {mod_id}")),
            game_version: target.game_version.to_owned(),
        })
    }
}

impl CurseForge {
    /// 给一张地图挑文件：先找标了这个游戏版本的；没有就找标的版本不高于实例版本的里最新的
    /// （老地图在新版本打开会自动升级，反过来打不开）。
    pub async fn pick_world_file(
        &self,
        mod_id: u32,
        game_version: &str,
    ) -> Result<File, ContentError> {
        let exact = self.mod_files(mod_id, Some(game_version), None).await?;
        if let Some(file) = best_file(exact) {
            return Ok(file);
        }
        let target = super::detail::version_key(game_version);
        let older: Vec<File> = self
            .mod_files(mod_id, None, None)
            .await?
            .into_iter()
            .filter(|f| {
                f.game_versions
                    .iter()
                    .filter_map(|v| super::detail::version_key(v))
                    .any(|k| target.as_ref().is_some_and(|t| &k <= t))
            })
            .collect();
        best_file(older).ok_or_else(|| ContentError::NoCompatibleVersion {
            project: format!("CurseForge 地图 {mod_id}"),
            game_version: game_version.to_owned(),
        })
    }
}

fn pick_slug_match(mods: &[Mod], slug: &str) -> Option<u32> {
    mods.iter()
        .find(|m| m.slug.eq_ignore_ascii_case(slug))
        .map(|m| m.id)
}

mod types;
pub use types::*;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod slug_tests {
    use super::*;

    #[test]
    fn picks_exact_case_insensitive_slug_match() {
        let sample: Vec<Mod> = serde_json::from_value(serde_json::json!([
            { "id": 1, "name": "Sodium Extra", "slug": "sodium-extra", "summary": "" },
            { "id": 394468, "name": "Sodium", "slug": "sodium", "summary": "" }
        ]))
        .unwrap();
        assert_eq!(pick_slug_match(&sample, "Sodium"), Some(394468));
        assert_eq!(pick_slug_match(&sample, "sodium"), Some(394468));
        assert_eq!(pick_slug_match(&sample, "missing"), None);
    }
}
