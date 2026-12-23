//! CurseForge 接口数据模型与辅助函数。

use super::*;

/// 解析 CurseForge 安装计划需要知道的实例信息。
pub struct Target<'a> {
    pub game_version: &'a str,
    /// 实例的加载器（CurseForge 的编号，例如 [`LOADER_NEOFORGE`]）；原版实例为 `None`
    pub loader: Option<u32>,
    /// 已经装了的 CurseForge 项目（含按指纹认出来的），不会重复安装
    pub installed: &'a HashSet<u32>,
}

/// 文件列表是新的在前：取第一个正式版（服务端包除外），没有正式版就取最新的
pub(super) fn best_file(files: Vec<File>) -> Option<File> {
    let mut files: Vec<File> = files.into_iter().filter(|f| !f.is_server_pack).collect();
    let index = files.iter().position(File::is_release).unwrap_or(0);
    (index < files.len()).then(|| files.swap_remove(index))
}

/// 搜索条件。
#[derive(Debug, Clone)]
pub struct SearchQuery<'a> {
    pub text: &'a str,
    pub class_id: u32,
    pub game_version: Option<&'a str>,
    pub loader: Option<u32>,
    pub sort: SearchSort,
    /// 只看这一个分类（CurseForge 的分类编号）
    pub category: Option<u32>,
    pub offset: u32,
    pub limit: u32,
}

#[derive(Debug, Deserialize)]
pub(super) struct SearchResponse {
    pub(super) data: Vec<Mod>,
    pub(super) pagination: Pagination,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Pagination {
    pub(super) index: u32,
    pub(super) total_count: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FingerprintMatches {
    #[serde(default)]
    pub(super) exact_matches: Vec<FingerprintMatch>,
}

#[derive(Debug, Deserialize)]
pub(super) struct FingerprintMatch {
    pub(super) file: File,
}

/// 一个项目（模组、材质包、整合包……）。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mod {
    pub id: u32,
    #[serde(default)]
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub class_id: Option<u32>,
    #[serde(default)]
    pub links: Links,
    #[serde(default)]
    pub logo: Option<Logo>,
    #[serde(default)]
    pub authors: Vec<Author>,
    #[serde(default)]
    pub download_count: f64,
    /// 作者是否允许第三方启动器下载；`false` 时文件的 `downloadUrl` 为空
    #[serde(default)]
    pub allow_mod_distribution: Option<bool>,
    #[serde(default)]
    pub categories: Vec<Category>,
    #[serde(default)]
    pub screenshots: Vec<Screenshot>,
    #[serde(default)]
    pub date_created: Option<String>,
    #[serde(default)]
    pub date_modified: Option<String>,
    /// 每个游戏版本、加载器最新的那个文件（详情页的「兼容性」从这里拿）
    #[serde(default)]
    pub latest_files_indexes: Vec<FileIndex>,
    /// 每个加载器最新的几个文件（带 SHA-1；生成中文名表时拿它去 Modrinth 对同一个文件）
    #[serde(default)]
    pub latest_files: Vec<File>,
}

/// 从项目的 `latest_files_indexes` 里挑出匹配游戏版本与加载器的最新文件编号（优先正式版，其次编号最大）。
pub(crate) fn pick_latest_index(
    indexes: &[FileIndex],
    game_version: &str,
    loader: Option<u32>,
) -> Option<u32> {
    let mut matches: Vec<&FileIndex> = indexes
        .iter()
        .filter(|idx| idx.file_id > 0 && idx.game_version == game_version)
        .filter(|idx| match loader {
            Some(wanted) => idx.mod_loader == Some(wanted),
            None => true,
        })
        .collect();
    matches.sort_by_key(|idx| (idx.release_type == 1, idx.file_id));
    matches.last().map(|idx| idx.file_id)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileIndex {
    #[serde(default)]
    pub game_version: String,
    #[serde(default)]
    pub file_id: u32,
    /// 1 正式版、2 测试版、3 预览版
    #[serde(default)]
    pub release_type: u32,
    /// 加载器编号：1 Forge、4 Fabric、5 Quilt、6 NeoForge
    #[serde(default)]
    pub mod_loader: Option<u32>,
}

/// CurseForge 的加载器编号 → 名字（和 Modrinth 的写法一致）
pub(super) fn loader_name(id: u32) -> Option<&'static str> {
    match id {
        1 => Some("forge"),
        4 => Some("fabric"),
        5 => Some("quilt"),
        6 => Some("neoforge"),
        _ => None,
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Links {
    #[serde(default)]
    pub website_url: Option<String>,
    #[serde(default)]
    pub wiki_url: Option<String>,
    #[serde(default)]
    pub issues_url: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
}

/// 作者上传的截图
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Screenshot {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub thumbnail_url: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Logo {
    #[serde(default)]
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Author {
    pub name: String,
    /// 作者在 CurseForge 上的主页
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Category {
    pub name: String,
}

impl Mod {
    pub fn icon_url(&self) -> Option<String> {
        self.logo
            .as_ref()
            .and_then(|l| l.thumbnail_url.clone())
            .filter(|u| u.starts_with("https://"))
    }

    /// 截图（只认 https）：(大图, 缩略图, 标题)
    fn gallery(&self) -> Vec<GalleryImage> {
        self.screenshots
            .iter()
            .filter_map(|s| {
                let url = s.url.clone().and_then(https_only)?;
                let thumb_url = s
                    .thumbnail_url
                    .clone()
                    .and_then(https_only)
                    .unwrap_or_else(|| url.clone());
                Some(GalleryImage {
                    url,
                    thumb_url,
                    title: s.title.clone().filter(|t| !t.trim().is_empty()),
                })
            })
            .collect()
    }

    pub(super) fn into_hit(self) -> ProjectHit {
        let manual_only = self.allow_mod_distribution == Some(false);
        let icon_url = self.icon_url();
        let gallery_url = self.gallery().into_iter().next().map(|g| g.thumb_url);
        let author_url = self
            .authors
            .first()
            .and_then(|a| a.url.clone())
            .filter(|url| url.starts_with(WEBSITE));
        // 只认 CurseForge 官网的地址
        let page_url = self
            .links
            .website_url
            .clone()
            .filter(|url| url.starts_with(WEBSITE));
        ProjectHit {
            project_id: self.id.to_string(),
            slug: String::new(),
            title: self.name,
            description: self.summary,
            author: self
                .authors
                .into_iter()
                .next()
                .map(|a| a.name)
                .unwrap_or_default(),
            icon_url,
            downloads: self.download_count,
            display_categories: self.categories.into_iter().map(|c| c.name).collect(),
            source: ContentSource::CurseForge,
            side: None,
            page_url,
            gallery_url,
            author_url,
            updated: self.date_modified,
            published: self.date_created,
            server: None,
            manual_only,
            title_zh: None,
            twin_id: None,
        }
    }

    pub(super) fn into_detail(self, body: String) -> ProjectDetail {
        let gallery = self.gallery();
        let links = links_of([
            (LinkKind::Source, self.links.source_url.clone()),
            (LinkKind::Issues, self.links.issues_url.clone()),
            (LinkKind::Wiki, self.links.wiki_url.clone()),
        ]);
        let published = self.date_created.clone();
        let game_versions = supported_versions(
            self.latest_files_indexes
                .iter()
                .map(|f| f.game_version.clone()),
        );
        let mut loaders: Vec<String> = Vec::new();
        for name in self
            .latest_files_indexes
            .iter()
            .filter_map(|f| f.mod_loader.and_then(loader_name))
        {
            if !loaders.iter().any(|l| l == name) {
                loaders.push(name.to_owned());
            }
        }
        let members = self
            .authors
            .iter()
            .map(|a| ProjectMember {
                name: a.name.clone(),
                role: None,
                avatar_url: None,
                url: a.url.clone().filter(|url| url.starts_with(WEBSITE)),
            })
            .collect();
        let summary = self.summary.clone();
        let hit = self.into_hit();
        // 介绍读不到时用一句话简介顶上
        let body = if body.trim().is_empty() {
            summary
        } else {
            body
        };
        ProjectDetail {
            hit,
            body,
            body_format: BodyFormat::Html,
            gallery,
            links,
            license: None,
            published,
            followers: None,
            game_versions,
            loaders,
            members,
        }
    }
}

/// 一个文件（项目的某个版本）。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct File {
    pub id: u32,
    pub mod_id: u32,
    #[serde(default)]
    pub display_name: String,
    pub file_name: String,
    /// 1 正式版、2 测试版、3 预览版
    #[serde(default)]
    pub release_type: u32,
    #[serde(default)]
    pub file_date: Option<String>,
    #[serde(default)]
    pub download_count: Option<f64>,
    #[serde(default)]
    pub hashes: Vec<FileHash>,
    #[serde(default)]
    pub file_length: u64,
    /// 作者禁止第三方下载时为空
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub game_versions: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<FileDependency>,
    #[serde(default)]
    pub file_fingerprint: u32,
    /// 整合包的服务端包（客户端不装）
    #[serde(default)]
    pub is_server_pack: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FileHash {
    pub value: String,
    /// 1 = SHA-1，2 = MD5
    pub algo: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDependency {
    pub mod_id: u32,
    pub relation_type: u32,
}

impl File {
    /// 有效的 SHA-1（小写）；没有或格式不对时为 `None`
    pub fn sha1(&self) -> Option<String> {
        self.hashes
            .iter()
            .filter(|h| h.algo == 1)
            .map(|h| h.value.to_ascii_lowercase())
            .find(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    /// 能直接下载的地址（必须是 CurseForge 的 CDN）；作者禁止第三方下载时为 `None`
    pub fn usable_download_url(&self) -> Option<&str> {
        self.download_url
            .as_deref()
            .filter(|url| is_curseforge_download(url))
    }

    /// 必需的前置项目
    pub fn required_dependencies(&self) -> impl Iterator<Item = u32> + '_ {
        self.dependencies
            .iter()
            .filter(|d| d.relation_type == RELATION_REQUIRED)
            .map(|d| d.mod_id)
    }

    pub fn is_release(&self) -> bool {
        self.release_type == 1
    }

    /// 从 CurseForge 文件标签提取（加载器列表、游戏版本列表），保留预发布/快照并去重。
    pub fn compat_tags(&self) -> (Vec<String>, Vec<String>) {
        let mut loaders = Vec::new();
        let mut game_versions = Vec::new();
        for tag in &self.game_versions {
            let trimmed = tag.trim();
            match trimmed.to_ascii_lowercase().as_str() {
                "neoforge" | "forge" | "fabric" | "quilt" => {
                    let lower = trimmed.to_ascii_lowercase();
                    if !loaders.contains(&lower) {
                        loaders.push(lower);
                    }
                }
                _ if crate::detail::is_game_version_tag(trimmed) => {
                    let owned = trimmed.to_owned();
                    if !game_versions.contains(&owned) {
                        game_versions.push(owned);
                    }
                }
                _ => {}
            }
        }
        (loaders, game_versions)
    }
}

/// 下载地址是不是 CurseForge 自己的 CDN
pub fn is_curseforge_download(url: &str) -> bool {
    url_host(url).is_some_and(|host| DOWNLOAD_HOSTS.contains(&host.as_str()))
}

/// 文件的精确下载页（官网的「下载这个文件」页面，打开后浏览器会开始下载这个版本）。
/// 项目没有官网地址、或地址不是 CurseForge 官网时返回 `None`。
pub fn download_page(website_url: Option<&str>, file_id: u32) -> Option<String> {
    let website = website_url?.trim_end_matches('/');
    website
        .starts_with(WEBSITE)
        .then(|| format!("{website}/download/{file_id}"))
}
