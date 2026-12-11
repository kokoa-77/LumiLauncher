//! Modrinth API（v2）：搜索、选版本、解析前置、按哈希识别已装的文件。
//!
//! 文档：<https://docs.modrinth.com/api/>。只读接口不需要登录；请求头带启动器自己的 User-Agent。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use reqwest::Client;
use serde::{Deserialize, Serialize};

use super::detail::{
    BodyFormat, ContentVersion, GalleryImage, LinkKind, ProjectDetail, ProjectMember, ReleaseType,
    https_only, supported_versions,
};

use super::{ContentError, ContentKind, ContentSource, Delivery, SearchSort, modrinth_category};
use lumi_net::{HttpError, url_encode as encode};

const API: &str = "https://api.modrinth.com/v2";
/// Modrinth 的文件 CDN
const CDN_HOST: &str = "cdn.modrinth.com";
/// Iris 的项目 ID：装光影时自动补上（NeoForge / Fabric 上运行光影需要它）
pub const IRIS_PROJECT: &str = "YL57xq9U";
/// 前置最多解析几层，防止循环依赖或异常数据拖垮
const MAX_DEPENDENCY_DEPTH: usize = 6;

/// 搜索结果里的一个项目。
/// 给界面用的搜索结果（字段齐全，不含可选的怪形状）。收藏夹也原样存这一份（所以能读回来）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ProjectHit {
    pub project_id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub author: String,
    pub icon_url: Option<String>,
    pub downloads: f64,
    pub display_categories: Vec<String>,
    /// 哪个平台的项目（`project_id` 是这个平台的编号）
    pub source: ContentSource,
    /// 要装在哪一端（Modrinth 的标注；CurseForge 没有这项）
    pub side: Option<Side>,
    /// 项目在平台官网上的页面（「在浏览器中打开」用）
    pub page_url: Option<String>,
    /// 展示图（大图卡片用）：Modrinth 的精选图，CurseForge 的第一张截图
    #[serde(default)]
    pub gallery_url: Option<String>,
    /// 作者主页（点作者名用浏览器打开）
    #[serde(default)]
    pub author_url: Option<String>,
    /// 最后更新时间（ISO 8601，界面换算成「4 小时前」）
    #[serde(default)]
    pub updated: Option<String>,
    /// 项目创建时间（ISO 8601；两个平台合在一起按「最新发布」排时用）
    #[serde(default)]
    pub published: Option<String>,
    /// 多人服务器才有：地址、在线人数、要不要先装它的整合包
    #[serde(default)]
    pub server: Option<ServerInfo>,
    /// 作者不许第三方启动器下载（CurseForge 的设置）：只能去平台页面手动下载
    #[serde(default)]
    pub manual_only: bool,
    /// 中文名（中文名表或装过的文件自带的）。搜索命令返回前补上
    #[serde(default)]
    pub title_zh: Option<String>,
    /// 同一个项目在另一个平台上的编号（中文名表或同一个文件确认过的）。搜索命令返回前补上
    #[serde(default)]
    pub twin_id: Option<String>,
}

/// 一个多人服务器（Modrinth 的服务器列表）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    /// 服务器地址（可以带端口）
    pub address: String,
    /// 平台最近一次测到的在线人数、最多人数
    pub players_online: Option<f64>,
    pub players_max: Option<f64>,
    /// 支持的游戏版本（新的在前）
    #[serde(default)]
    pub game_versions: Vec<String>,
    /// 要先装服务器自己的整合包才能进：整合包在 Modrinth 上的版本编号
    pub modpack_version: Option<String>,
    /// 那个整合包的项目编号：大多就是服务器自己，也有服务器用别人发的整合包
    #[serde(default)]
    pub modpack_project: Option<String>,
}

/// 短名、用户名这类放进网址的值：只认字母数字和 `-_.`
fn url_safe(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// Modrinth 用户主页
pub(crate) fn modrinth_user(name: &str) -> Option<String> {
    url_safe(name).then(|| format!("https://modrinth.com/user/{name}"))
}

/// Modrinth 项目页：`https://modrinth.com/<类型>/<短名>`。类型或短名不像正常值时不给地址。
fn modrinth_page(project_type: &str, slug: &str) -> Option<String> {
    let kind = match project_type {
        "mod" | "modpack" | "resourcepack" | "shader" | "datapack" | "plugin" => project_type,
        _ => return None,
    };
    url_safe(slug).then(|| format!("https://modrinth.com/{kind}/{slug}"))
}

/// 一个项目要装在哪一端。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum Side {
    /// 只装在客户端（服务端用不了）
    Client,
    /// 只装在服务端
    Server,
    /// 两端都必须装
    Both,
    /// 装在哪一端都行
    Either,
}

/// Modrinth 的 `client_side` / `server_side`（required、optional、unsupported、unknown）→ 装在哪一端
fn side_of(client: &str, server: &str) -> Option<Side> {
    let ok = |s: &str| matches!(s, "required" | "optional");
    match (client, server) {
        (c, "unsupported") if ok(c) => Some(Side::Client),
        ("unsupported", s) if ok(s) => Some(Side::Server),
        ("required", "required") => Some(Side::Both),
        (c, s) if ok(c) && ok(s) => Some(Side::Either),
        _ => None,
    }
}

/// Modrinth 返回的原始格式（下划线命名，很多字段可能缺）
#[derive(Debug, Deserialize)]
struct RawHit {
    project_id: String,
    slug: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    downloads: f64,
    #[serde(default)]
    display_categories: Vec<String>,
    #[serde(default)]
    client_side: String,
    #[serde(default)]
    server_side: String,
    #[serde(default)]
    project_type: String,
    /// 作者选的精选图
    #[serde(default)]
    featured_gallery: Option<String>,
    #[serde(default)]
    gallery: Vec<String>,
    #[serde(default)]
    date_modified: Option<String>,
    #[serde(default)]
    date_created: Option<String>,
}

impl From<RawHit> for ProjectHit {
    fn from(raw: RawHit) -> Self {
        let page_url = modrinth_page(&raw.project_type, &raw.slug);
        let gallery_url = raw
            .featured_gallery
            .filter(|u| !u.is_empty())
            .or_else(|| raw.gallery.into_iter().next())
            .and_then(https_only);
        let author_url = modrinth_user(&raw.author);
        Self {
            project_id: raw.project_id,
            slug: raw.slug,
            title: raw.title,
            description: raw.description,
            author: raw.author,
            icon_url: raw.icon_url.filter(|u| !u.is_empty()),
            downloads: raw.downloads,
            side: side_of(&raw.client_side, &raw.server_side),
            page_url,
            display_categories: raw.display_categories,
            source: ContentSource::Modrinth,
            gallery_url,
            author_url,
            updated: raw.date_modified,
            published: raw.date_created,
            server: None,
            manual_only: false,
            title_zh: None,
            twin_id: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SearchPage {
    pub hits: Vec<ProjectHit>,
    pub total: u32,
    pub offset: u32,
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    hits: Vec<RawHit>,
    total_hits: u32,
    offset: u32,
}

/// 搜索条件。
#[derive(Debug, Clone)]
pub struct SearchQuery<'a> {
    pub text: &'a str,
    pub kind: ContentKind,
    pub game_version: Option<&'a str>,
    /// 模组加载器（例如 `neoforge`），只对模组生效
    pub loader: Option<&'a str>,
    pub sort: SearchSort,
    /// 只看这一个分类（Modrinth 的分类名，例如 `technology`）
    pub category: Option<&'a str>,
    /// 仅看无需服务端安装的客户端模组（仅 `ContentKind::Mod` 生效）
    pub client_only: bool,
    pub offset: u32,
    pub limit: u32,
}

pub(crate) fn mod_search_facets(
    kind: ContentKind,
    game_version: Option<&str>,
    loader: Option<&str>,
    client_only: bool,
) -> Vec<Vec<String>> {
    let mut facets: Vec<Vec<String>> = vec![vec![format!("project_type:{}", kind.project_type())]];
    if let Some(version) = game_version.filter(|v| !v.trim().is_empty()) {
        facets.push(vec![format!("versions:{version}")]);
    }
    if kind == ContentKind::Mod {
        if let Some(loader) = loader.map(str::trim).filter(|l| !l.is_empty()) {
            let group = if loader == "quilt" {
                vec![
                    "categories:quilt".to_owned(),
                    "categories:fabric".to_owned(),
                ]
            } else {
                vec![format!("categories:{loader}")]
            };
            facets.push(group);
        }
        if client_only {
            facets.push(vec![
                "client_side:required".to_owned(),
                "client_side:optional".to_owned(),
            ]);
            facets.push(vec!["server_side:unsupported".to_owned()]);
        }
    }
    facets
}

pub async fn search(client: &Client, query: &SearchQuery<'_>) -> Result<SearchPage, ContentError> {
    let mut facets = mod_search_facets(
        query.kind,
        query.game_version,
        query.loader,
        query.client_only,
    );
    push_category(&mut facets, query.category);
    let url = search_url(
        &format!("{API}/search"),
        &facets,
        query.text,
        query.sort,
        query.offset,
        query.limit,
    )?;
    fetch_page(client, url).await
}

/// 分类筛选：和其他条件是「并且」的关系（facets 外层是 AND）
fn push_category(facets: &mut Vec<Vec<String>>, category: Option<&str>) {
    if let Some(category) = category.and_then(modrinth_category) {
        facets.push(vec![format!("categories:{category}")]);
    }
}

/// 目前能导入的整合包加载器（含原版数据包包与 Legacy Fabric / Babric）。
pub const PACK_LOADERS: &[&str] = &[
    "neoforge",
    "fabric",
    "forge",
    "quilt",
    "legacy-fabric",
    "babric",
    "minecraft",
];

pub(crate) fn modpack_search_facets(
    game_version: Option<&str>,
    loader: Option<&str>,
) -> Vec<Vec<String>> {
    let mut facets = vec![vec!["project_type:modpack".to_owned()]];
    if let Some(version) = game_version.filter(|v| !v.trim().is_empty()) {
        facets.push(vec![format!("versions:{version}")]);
    }
    if let Some(loader) = loader.map(str::trim).filter(|l| !l.is_empty()) {
        let group = if loader == "quilt" {
            vec![
                "categories:quilt".to_owned(),
                "categories:fabric".to_owned(),
            ]
        } else {
            vec![format!("categories:{loader}")]
        };
        facets.push(group);
    }
    facets
}

/// 搜索整合包。未指定加载器时不限制具体加载器分类，避免过滤掉新版/原版或小众加载器整合包；
/// 真正安装的版本仍由 [`pack_versions`] 进一步过滤。
#[allow(clippy::too_many_arguments)]
pub async fn search_modpacks(
    client: &Client,
    text: &str,
    game_version: Option<&str>,
    loader: Option<&str>,
    sort: SearchSort,
    category: Option<&str>,
    offset: u32,
    limit: u32,
) -> Result<SearchPage, ContentError> {
    let mut facets = modpack_search_facets(game_version, loader);
    push_category(&mut facets, category);
    let url = search_url(&format!("{API}/search"), &facets, text, sort, offset, limit)?;
    fetch_page(client, url).await
}

/// 搜索 Modrinth 数据包（`project_type:datapack`）。
pub async fn search_datapacks(
    client: &Client,
    text: &str,
    game_version: Option<&str>,
    sort: SearchSort,
    category: Option<&str>,
    offset: u32,
    limit: u32,
) -> Result<SearchPage, ContentError> {
    let mut facets = vec![vec!["project_type:datapack".to_owned()]];
    if let Some(version) = game_version.filter(|v| !v.trim().is_empty()) {
        facets.push(vec![format!("versions:{version}")]);
    }
    push_category(&mut facets, category);
    let url = search_url(&format!("{API}/search"), &facets, text, sort, offset, limit)?;
    fetch_page(client, url).await
}

/// 挑一个匹配游戏版本（没有匹配时取最新）的 Modrinth 数据包版本主文件。
pub async fn pick_datapack_file(
    client: &Client,
    project_id: &str,
    game_version: Option<&str>,
) -> Result<(String, VersionFile), ContentError> {
    let encoded_id = encode(project_id);
    let versions: Vec<Version> = if let Some(gv) = game_version.filter(|s| !s.trim().is_empty()) {
        let json = serde_json::to_string(&[gv]).map_err(|e| ContentError::Api(e.to_string()))?;
        let filtered_url = format!(
            "{API}/project/{encoded_id}/version?game_versions={}",
            encode(&json)
        );
        let matched: Vec<Version> = get_json(client, &[filtered_url]).await?;
        if matched.is_empty() {
            let fallback_url = format!("{API}/project/{encoded_id}/version");
            get_json(client, &[fallback_url]).await?
        } else {
            matched
        }
    } else {
        let fallback_url = format!("{API}/project/{encoded_id}/version");
        get_json(client, &[fallback_url]).await?
    };
    let chosen = versions
        .iter()
        .find(|v| v.version_type == "release" && v.primary_file().is_some())
        .or_else(|| versions.iter().find(|v| v.primary_file().is_some()))
        .ok_or_else(|| ContentError::Api("没有可用的数据包版本文件".to_owned()))?;
    let file = chosen
        .primary_file()
        .ok_or_else(|| ContentError::Api("数据包版本缺少文件".to_owned()))?
        .clone();
    Ok((chosen.id.clone(), file))
}

/// 拼搜索地址（v2、v3 共用）
fn search_url(
    endpoint: &str,
    facets: &[Vec<String>],
    text: &str,
    sort: SearchSort,
    offset: u32,
    limit: u32,
) -> Result<String, ContentError> {
    let facets = serde_json::to_string(facets).map_err(|e| ContentError::Api(e.to_string()))?;
    Ok(format!(
        "{endpoint}?query={}&facets={}&index={}&offset={offset}&limit={}",
        encode(text.trim()),
        encode(&facets),
        sort.modrinth_index(text),
        limit.clamp(1, 50)
    ))
}

async fn fetch_page(client: &Client, url: String) -> Result<SearchPage, ContentError> {
    let response: SearchResponse = get_json(client, &[url]).await?;
    Ok(SearchPage {
        hits: response.hits.into_iter().map(Into::into).collect(),
        total: response.total_hits,
        offset: response.offset,
    })
}

/// Modrinth 项目接口的原始格式（只取详情页要用的）
#[derive(Debug, Deserialize)]
struct RawProject {
    id: String,
    slug: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    downloads: f64,
    #[serde(default)]
    followers: Option<f64>,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    client_side: String,
    #[serde(default)]
    server_side: String,
    #[serde(default)]
    project_type: String,
    #[serde(default)]
    published: Option<String>,
    #[serde(default)]
    updated: Option<String>,
    #[serde(default)]
    license: Option<RawLicense>,
    #[serde(default)]
    issues_url: Option<String>,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    wiki_url: Option<String>,
    #[serde(default)]
    discord_url: Option<String>,
    #[serde(default)]
    donation_urls: Vec<RawDonation>,
    #[serde(default)]
    gallery: Vec<RawGallery>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RawLicense {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct RawDonation {
    #[serde(default)]
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawGallery {
    url: String,
    #[serde(default)]
    featured: bool,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    ordering: i64,
}

#[derive(Debug, Deserialize)]
struct RawMember {
    #[serde(default)]
    team_id: String,
    user: RawUser,
    #[serde(default)]
    role: String,
    #[serde(default)]
    ordering: i64,
}

#[derive(Debug, Deserialize)]
struct RawUser {
    username: String,
    #[serde(default)]
    avatar_url: Option<String>,
}

/// 角色排第几：所有者 → 项目负责人 / 主要开发者 → 其他人
fn role_rank(role: &str) -> u8 {
    match role.trim().to_ascii_lowercase().as_str() {
        "owner" => 0,
        "project lead" | "lead developer" | "lead" | "creator" | "author" => 1,
        _ => 2,
    }
}

/// 作者团队：所有者在前，其次项目负责人，其余按作者排的顺序
fn members_of(mut members: Vec<RawMember>) -> Vec<ProjectMember> {
    members.sort_by_key(|m| (role_rank(&m.role), m.ordering));
    members
        .into_iter()
        .map(|m| ProjectMember {
            url: modrinth_user(&m.user.username),
            avatar_url: m.user.avatar_url.and_then(https_only),
            role: Some(m.role).filter(|r| !r.trim().is_empty()),
            name: m.user.username,
        })
        .collect()
}

/// 许可证名：自定义许可证 Modrinth 只给编号（`LicenseRef-Polyform-Shield-1.0.0`），去掉前缀、把横线换成空格
fn license_name(license: Option<RawLicense>) -> Option<String> {
    let license = license?;
    let raw = if license.name.trim().is_empty() {
        license.id
    } else {
        license.name
    };
    let name = match raw.strip_prefix("LicenseRef-") {
        Some(rest) => rest.replace('-', " "),
        None => raw,
    };
    (!name.trim().is_empty()).then_some(name)
}

impl RawProject {
    fn into_detail(self, members: Vec<ProjectMember>) -> ProjectDetail {
        let author = members.first().map(|m| m.name.clone()).unwrap_or_default();
        let mut gallery = self.gallery;
        // 精选图在前，其余按作者排的顺序
        gallery.sort_by_key(|g| (!g.featured, g.ordering));
        let gallery: Vec<GalleryImage> = gallery
            .into_iter()
            .filter_map(|g| {
                let url = https_only(g.url)?;
                Some(GalleryImage {
                    thumb_url: url.clone(),
                    url,
                    title: g.title.filter(|t| !t.trim().is_empty()),
                })
            })
            .collect();
        let links = super::detail::links_of(
            [
                (LinkKind::Source, self.source_url),
                (LinkKind::Issues, self.issues_url),
                (LinkKind::Wiki, self.wiki_url),
                (LinkKind::Discord, self.discord_url),
            ]
            .into_iter()
            .chain(
                self.donation_urls
                    .into_iter()
                    .map(|d| (LinkKind::Donate, d.url)),
            ),
        );
        let hit = ProjectHit {
            page_url: modrinth_page(&self.project_type, &self.slug),
            author_url: modrinth_user(&author),
            gallery_url: gallery.first().map(|g| g.url.clone()),
            project_id: self.id,
            slug: self.slug,
            title: self.title,
            description: self.description,
            author,
            icon_url: self.icon_url.filter(|u| !u.is_empty()),
            downloads: self.downloads,
            display_categories: self.categories,
            source: ContentSource::Modrinth,
            side: side_of(&self.client_side, &self.server_side),
            updated: self.updated,
            published: self.published.clone(),
            server: None,
            manual_only: false,
            title_zh: None,
            twin_id: None,
        };
        ProjectDetail {
            hit,
            body: self.body,
            body_format: BodyFormat::Markdown,
            gallery,
            links,
            license: license_name(self.license),
            published: self.published,
            followers: self.followers,
            game_versions: supported_versions(self.game_versions),
            loaders: self.loaders,
            members,
        }
    }
}

/// 一个项目的详情（介绍、图片、链接）。项目信息和团队成员同时请求；作者拿不到不影响看介绍。
pub async fn project_detail(
    client: &Client,
    project_id: &str,
) -> Result<ProjectDetail, ContentError> {
    let project_url = format!("{API}/project/{}", encode(project_id));
    let members_url = format!("{API}/project/{}/members", encode(project_id));
    let project_urls = [project_url];
    let members_urls = [members_url];
    let (project, members) = tokio::join!(
        get_json::<RawProject>(client, &project_urls),
        get_json::<Vec<RawMember>>(client, &members_urls),
    );
    let project = project?;
    let members = match members {
        Ok(members) => members_of(members),
        Err(error) => {
            tracing::warn!(%error, project = project_id, "读取 Modrinth 项目成员失败，详情页不显示作者");
            Vec::new()
        }
    };
    Ok(project.into_detail(members))
}

/// Modrinth 第 3 版搜索接口里的一个服务器（只取要用的）
#[derive(Debug, Deserialize)]
struct RawServerHit {
    project_id: String,
    #[serde(default)]
    slug: String,
    name: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    downloads: f64,
    #[serde(default)]
    display_categories: Vec<String>,
    #[serde(default)]
    featured_gallery: Option<String>,
    #[serde(default)]
    gallery: Vec<String>,
    #[serde(default)]
    date_modified: Option<String>,
    #[serde(default)]
    date_created: Option<String>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    minecraft_java_server: Option<RawJavaServer>,
}

#[derive(Debug, Deserialize)]
struct RawJavaServer {
    #[serde(default)]
    address: String,
    #[serde(default)]
    content: Option<RawServerContent>,
    #[serde(default)]
    ping: Option<RawPing>,
}

#[derive(Debug, Deserialize)]
struct RawServerContent {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    version_id: Option<String>,
    #[serde(default)]
    project_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawPing {
    #[serde(default)]
    data: Option<RawPingData>,
}

#[derive(Debug, Deserialize)]
struct RawPingData {
    #[serde(default)]
    players_online: Option<f64>,
    #[serde(default)]
    players_max: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct ServerSearchResponse {
    hits: Vec<RawServerHit>,
    #[serde(default)]
    total_hits: u32,
    #[serde(default)]
    offset: u32,
}

impl RawServerHit {
    /// 没有地址的服务器进不去，不要
    fn into_hit(self) -> Option<ProjectHit> {
        let java = self.minecraft_java_server?;
        let address = java.address.trim().to_owned();
        if address.is_empty() {
            return None;
        }
        let ping = java.ping.and_then(|p| p.data);
        let modpack = java.content.filter(|c| c.kind == "modpack");
        let modpack_project = modpack
            .as_ref()
            .and_then(|c| c.project_id.clone())
            .filter(|v| url_safe(v));
        let modpack_version = modpack.and_then(|c| c.version_id).filter(|v| url_safe(v));
        let gallery_url = self
            .featured_gallery
            .filter(|u| !u.is_empty())
            .or_else(|| self.gallery.into_iter().next())
            .and_then(https_only);
        Some(ProjectHit {
            // 服务器页的路径以后可能变，用通用的项目地址，Modrinth 会自己跳过去
            page_url: url_safe(&self.project_id)
                .then(|| format!("https://modrinth.com/project/{}", self.project_id)),
            author_url: modrinth_user(&self.author),
            project_id: self.project_id,
            slug: self.slug,
            title: self.name,
            description: self.summary,
            author: self.author,
            icon_url: self.icon_url.filter(|u| !u.is_empty()),
            downloads: self.downloads,
            display_categories: self.display_categories,
            source: ContentSource::Modrinth,
            side: None,
            gallery_url,
            updated: self.date_modified,
            published: self.date_created,
            server: Some(ServerInfo {
                address,
                players_online: ping.as_ref().and_then(|p| p.players_online),
                players_max: ping.as_ref().and_then(|p| p.players_max),
                game_versions: supported_versions(self.game_versions),
                modpack_version,
                modpack_project,
            }),
            manual_only: false,
            title_zh: None,
            twin_id: None,
        })
    }
}

/// 搜多人服务器（Modrinth 的服务器列表，第 3 版接口）。没有关键词时按热度排。
pub async fn search_servers(
    client: &Client,
    text: &str,
    sort: SearchSort,
    category: Option<&str>,
    offset: u32,
    limit: u32,
) -> Result<SearchPage, ContentError> {
    let mut facets = vec![vec!["project_types:minecraft_java_server".to_owned()]];
    push_category(&mut facets, category);
    let url = search_url(
        "https://api.modrinth.com/v3/search",
        &facets,
        text,
        sort,
        offset,
        limit,
    )?;
    let response: ServerSearchResponse = get_json(client, &[url]).await?;
    Ok(SearchPage {
        hits: response
            .hits
            .into_iter()
            .filter_map(RawServerHit::into_hit)
            .collect(),
        total: response.total_hits,
        offset: response.offset,
    })
}

pub(crate) fn pack_versions_url(project_id: &str) -> Result<String, ContentError> {
    let loaders =
        serde_json::to_string(PACK_LOADERS).map_err(|e| ContentError::Api(e.to_string()))?;
    Ok(format!(
        "{API}/project/{}/version?loaders={}",
        encode(project_id),
        encode(&loaders)
    ))
}

/// 整合包里能装的版本（加载器在 [`PACK_LOADERS`] 里，含原版 `"minecraft"`），新的在前。
pub async fn pack_versions(
    client: &Client,
    project_id: &str,
) -> Result<Vec<Version>, ContentError> {
    let url = pack_versions_url(project_id)?;
    get_json(client, &[url]).await
}

/// Modrinth 平台返回的游戏版本标签（含正式版、快照与预发布）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct GameVersionTag {
    pub version: String,
    pub version_type: String,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub major: bool,
}

/// Modrinth 平台返回的加载器标签。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct LoaderTag {
    #[serde(default)]
    pub icon: Option<String>,
    pub name: String,
    #[serde(default)]
    pub supported_project_types: Vec<String>,
}

/// 从 Modrinth `/v2/tag/*` 实时同步的平台游戏版本与加载器标签。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PlatformTags {
    pub game_versions: Vec<GameVersionTag>,
    pub loaders: Vec<LoaderTag>,
    pub fetched_at_ms: f64,
}

#[derive(Debug, Deserialize)]
struct RawGameVersionTag {
    version: String,
    #[serde(default)]
    version_type: String,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    major: bool,
}

#[derive(Debug, Deserialize)]
struct RawLoaderTag {
    #[serde(default)]
    icon: Option<String>,
    name: String,
    #[serde(default)]
    supported_project_types: Vec<String>,
}

/// 从 Modrinth `/tag/game_version` 与 `/tag/loader` 拉取最新的平台支持版本与加载器标签。
pub async fn fetch_platform_tags(client: &Client) -> Result<PlatformTags, ContentError> {
    let gv_urls = [format!("{API}/tag/game_version")];
    let loader_urls = [format!("{API}/tag/loader")];
    let (raw_gvs, raw_loaders) = tokio::join!(
        get_json::<Vec<RawGameVersionTag>>(client, &gv_urls),
        get_json::<Vec<RawLoaderTag>>(client, &loader_urls),
    );
    let game_versions = raw_gvs?
        .into_iter()
        .map(|g| GameVersionTag {
            version: g.version,
            version_type: g.version_type,
            date: g.date,
            major: g.major,
        })
        .collect();
    let loaders = raw_loaders?
        .into_iter()
        .map(|l| LoaderTag {
            icon: l.icon,
            name: l.name,
            supported_project_types: l.supported_project_types,
        })
        .collect();
    Ok(PlatformTags {
        game_versions,
        loaders,
        fetched_at_ms: lumi_foundation::now_millis() as f64,
    })
}

mod resolve;
pub use resolve::*;

#[cfg(test)]
mod tests;
