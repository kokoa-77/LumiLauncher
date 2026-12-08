//! Modrinth 版本列表、依赖解析与 SHA-1 哈希识别。

use super::*;

#[derive(Debug, Clone, Deserialize)]
pub struct Version {
    pub id: String,
    pub project_id: String,
    #[serde(default)]
    pub name: String,
    pub version_number: String,
    #[serde(default)]
    pub version_type: String,
    #[serde(default)]
    pub date_published: Option<String>,
    #[serde(default)]
    pub downloads: Option<f64>,
    #[serde(default)]
    pub changelog: Option<String>,
    #[serde(default)]
    pub loaders: Vec<String>,
    #[serde(default)]
    pub game_versions: Vec<String>,
    #[serde(default)]
    pub files: Vec<VersionFile>,
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
}

/// 列出项目的版本（可按游戏版本、加载器过滤），新的在前。
pub async fn project_versions(
    client: &Client,
    project_id: &str,
    game_version: Option<&str>,
    loader: Option<&str>,
) -> Result<Vec<ContentVersion>, ContentError> {
    let mut url = format!("{API}/project/{}/version", encode(project_id));
    let mut params = Vec::new();
    if let Some(gv) = game_version.filter(|s| !s.trim().is_empty()) {
        let json = serde_json::to_string(&[gv]).map_err(|e| ContentError::Api(e.to_string()))?;
        params.push(format!("game_versions={}", encode(&json)));
    }
    if let Some(l) = loader.filter(|s| !s.trim().is_empty()) {
        let json = serde_json::to_string(&[l]).map_err(|e| ContentError::Api(e.to_string()))?;
        params.push(format!("loaders={}", encode(&json)));
    }
    if !params.is_empty() {
        url.push('?');
        url.push_str(&params.join("&"));
    }
    let versions: Vec<Version> = get_json(client, &[url]).await?;
    Ok(versions
        .into_iter()
        .filter_map(|v| {
            let file = v.primary_file()?.clone();
            let release_type = match v.version_type.as_str() {
                "beta" => ReleaseType::Beta,
                "alpha" => ReleaseType::Alpha,
                _ => ReleaseType::Release,
            };
            let display_name = if v.name.trim().is_empty() {
                v.version_number.clone()
            } else {
                v.name
            };
            Some(ContentVersion {
                id: v.id,
                project_id: v.project_id,
                source: ContentSource::Modrinth,
                name: display_name,
                version_number: v.version_number,
                release_type,
                game_versions: v.game_versions,
                loaders: v.loaders,
                published: v.date_published,
                downloads: v.downloads,
                changelog: v.changelog.filter(|c| !c.trim().is_empty()),
                changelog_format: BodyFormat::Markdown,
                file_name: file.filename,
                file_size: file.size as f64,
                delivery: Delivery::Direct,
                page_url: None,
            })
        })
        .collect())
}

impl Version {
    /// 主文件（没标主文件就取第一个）
    pub fn primary_file(&self) -> Option<&VersionFile> {
        self.files
            .iter()
            .find(|f| f.primary)
            .or_else(|| self.files.first())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct VersionFile {
    pub url: String,
    pub filename: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub hashes: HashMap<String, String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Dependency {
    #[serde(default)]
    pub version_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    pub dependency_type: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct Project {
    id: String,
    title: String,
    project_type: String,
    #[serde(default)]
    team: String,
    #[serde(default)]
    icon_url: Option<String>,
}

/// 安装计划里的一项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PlanItem {
    pub project_id: String,
    pub version_id: String,
    pub title: String,
    pub version_number: String,
    pub file_name: String,
    pub size: f64,
    pub kind: ContentKind,
    pub icon_url: Option<String>,
    pub reason: PlanReason,
    /// 哪个平台的项目（`project_id` / `version_id` 是这个平台的编号）
    #[serde(default)]
    pub source: ContentSource,
    /// 怎么拿到文件
    #[serde(default)]
    pub delivery: Delivery,
    /// 要用户在浏览器里下载时的精确下载页
    #[serde(default)]
    pub page_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum PlanReason {
    /// 用户点的
    Requested,
    /// 前置
    Dependency,
    /// 装光影需要的光影加载器（Iris）
    ShaderLoader,
}

/// 解析安装计划需要知道的实例信息。
pub struct Target<'a> {
    pub game_version: &'a str,
    /// 实例的模组加载器（`neoforge`）；原版实例为 `None`
    pub loader: Option<&'a str>,
    /// 已经装了的项目（按文件哈希识别出来的），不会重复安装
    pub installed: &'a HashSet<String>,
}

/// 从用户点的项目出发，解析出要装的全部版本（含必需前置；装光影时补上 Iris）。
pub async fn resolve(
    client: &Client,
    target: &Target<'_>,
    project_id: &str,
    kind: ContentKind,
) -> Result<Vec<PlanItem>, ContentError> {
    resolve_with_version(client, target, project_id, None, kind).await
}

/// 解析安装指定版本（含必需前置；装光影时补上 Iris）。
pub async fn resolve_version(
    client: &Client,
    target: &Target<'_>,
    project_id: &str,
    version_id: &str,
    kind: ContentKind,
) -> Result<Vec<PlanItem>, ContentError> {
    resolve_with_version(client, target, project_id, Some(version_id), kind).await
}

pub(super) async fn resolve_with_version(
    client: &Client,
    target: &Target<'_>,
    project_id: &str,
    requested_version: Option<&str>,
    kind: ContentKind,
) -> Result<Vec<PlanItem>, ContentError> {
    if kind == ContentKind::Mod && target.loader.is_none() {
        return Err(ContentError::NeedsLoader);
    }
    let mut queue: VecDeque<(String, Option<String>, PlanReason, usize)> = VecDeque::from([(
        project_id.to_owned(),
        requested_version.map(str::to_owned),
        PlanReason::Requested,
        0,
    )]);
    if kind == ContentKind::Shader && !target.installed.contains(IRIS_PROJECT) {
        if target.loader.is_none() {
            return Err(ContentError::NeedsLoader);
        }
        queue.push_back((IRIS_PROJECT.to_owned(), None, PlanReason::ShaderLoader, 0));
    }

    let mut chosen: Vec<(Version, PlanReason)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    while let Some((project, version_id, reason, depth)) = queue.pop_front() {
        if depth > MAX_DEPENDENCY_DEPTH || !seen.insert(project.clone()) {
            continue;
        }
        if reason != PlanReason::Requested && target.installed.contains(&project) {
            continue;
        }
        let version = match version_id {
            Some(id) => fetch_version(client, &id).await?,
            None => pick_version(client, &project, target, kind_for_project(reason, kind)).await?,
        };
        for dependency in version
            .dependencies
            .iter()
            .filter(|d| d.dependency_type == "required")
        {
            let dep_project = match (&dependency.project_id, &dependency.version_id) {
                (Some(project), _) => project.clone(),
                (None, Some(version)) => fetch_version(client, version).await?.project_id,
                (None, None) => continue,
            };
            queue.push_back((
                dep_project,
                dependency.version_id.clone(),
                PlanReason::Dependency,
                depth + 1,
            ));
        }
        chosen.push((version, reason));
    }

    let ids: Vec<String> = chosen.iter().map(|(v, _)| v.project_id.clone()).collect();
    let projects = fetch_projects(client, &ids).await?;
    chosen
        .into_iter()
        .map(|(version, reason)| {
            let project = projects.get(&version.project_id);
            let file = version.primary_file().ok_or_else(|| {
                ContentError::Api(format!("版本 {} 没有文件", version.version_number))
            })?;
            Ok(PlanItem {
                project_id: version.project_id.clone(),
                version_id: version.id.clone(),
                title: project.map_or_else(|| version.project_id.clone(), |p| p.title.clone()),
                version_number: version.version_number.clone(),
                file_name: file.filename.clone(),
                size: file.size as f64,
                kind: project
                    .and_then(|p| ContentKind::from_project_type(&p.project_type))
                    .unwrap_or(ContentKind::Mod),
                icon_url: project.and_then(|p| p.icon_url.clone()),
                reason,
                source: ContentSource::Modrinth,
                delivery: Delivery::Direct,
                page_url: None,
            })
        })
        .collect()
}

/// 前置和 Iris 都是模组；只有用户点的那个按它自己的类型选版本
pub(super) fn kind_for_project(reason: PlanReason, requested: ContentKind) -> ContentKind {
    match reason {
        PlanReason::Requested => requested,
        PlanReason::Dependency | PlanReason::ShaderLoader => ContentKind::Mod,
    }
}

/// 给一个项目挑最合适的版本：游戏版本和加载器都对得上，优先正式版，其次最新。
pub(super) async fn pick_version(
    client: &Client,
    project: &str,
    target: &Target<'_>,
    kind: ContentKind,
) -> Result<Version, ContentError> {
    let loaders = loaders_for(kind, target.loader);
    let url = format!(
        "{API}/project/{}/version?loaders={}&game_versions={}",
        encode(project),
        encode(&serde_json::to_string(&loaders).unwrap_or_default()),
        encode(&serde_json::to_string(&[target.game_version]).unwrap_or_default()),
    );
    let versions: Vec<Version> = get_json(client, &[url]).await?;
    best_version(versions).ok_or_else(|| ContentError::NoCompatibleVersion {
        project: project.to_owned(),
        game_version: target.game_version.to_owned(),
    })
}

/// 版本列表是新的在前：取第一个正式版，没有正式版就取最新的
pub(super) fn best_version(versions: Vec<Version>) -> Option<Version> {
    let release = versions.iter().position(|v| v.version_type == "release");
    let index = release.unwrap_or(0);
    versions.into_iter().nth(index)
}

pub async fn fetch_version(client: &Client, id: &str) -> Result<Version, ContentError> {
    get_json(client, &[format!("{API}/version/{}", encode(id))]).await
}

/// 按 ID 批量取版本（安装时用：装的就是用户确认过的那些版本）
pub async fn fetch_versions(client: &Client, ids: &[String]) -> Result<Vec<Version>, ContentError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = serde_json::to_string(ids).map_err(|e| ContentError::Api(e.to_string()))?;
    get_json(client, &[format!("{API}/versions?ids={}", encode(&ids))]).await
}

pub(super) async fn fetch_projects(
    client: &Client,
    ids: &[String],
) -> Result<HashMap<String, Project>, ContentError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let ids = serde_json::to_string(ids).map_err(|e| ContentError::Api(e.to_string()))?;
    let projects: Vec<Project> =
        get_json(client, &[format!("{API}/projects?ids={}", encode(&ids))]).await?;
    Ok(projects.into_iter().map(|p| (p.id.clone(), p)).collect())
}

/// 一批项目的作者（项目编号 → 作者名）：一次查项目、一次批量查团队，和项目数量无关。
pub async fn project_owners(
    client: &Client,
    ids: &[String],
) -> Result<HashMap<String, String>, ContentError> {
    let projects = fetch_projects(client, ids).await?;
    let teams: Vec<String> = projects
        .values()
        .map(|p| p.team.clone())
        .filter(|t| url_safe(t))
        .collect();
    if teams.is_empty() {
        return Ok(HashMap::new());
    }
    let teams_json = serde_json::to_string(&teams).map_err(|e| ContentError::Api(e.to_string()))?;
    let groups: Vec<Vec<RawMember>> = get_json(
        client,
        &[format!("{API}/teams?ids={}", encode(&teams_json))],
    )
    .await?;
    let owner_of_team: HashMap<String, String> = groups
        .into_iter()
        .filter_map(|members| {
            let team = members.first()?.team_id.clone();
            let owner = members_of(members).into_iter().next()?.name;
            Some((team, owner))
        })
        .collect();
    Ok(projects
        .into_values()
        .filter_map(|p| owner_of_team.get(&p.team).map(|o| (p.id, o.clone())))
        .collect())
}

/// 按 SHA-1 识别文件属于哪个项目（整合包装的、手动放进去的模组也能认出来）。
/// 返回 哈希 → 项目 ID；Modrinth 上没有的文件不在结果里。
pub async fn identify(
    client: &Client,
    sha1_hashes: &[String],
) -> Result<HashMap<String, String>, ContentError> {
    Ok(versions_for_hashes(client, sha1_hashes)
        .await?
        .into_iter()
        .map(|(hash, v)| (hash, v.project_id))
        .collect())
}

/// 按 SHA-1 批量查文件对应的版本（一次请求）。
pub(super) async fn versions_for_hashes(
    client: &Client,
    sha1_hashes: &[String],
) -> Result<BTreeMap<String, Version>, ContentError> {
    if sha1_hashes.is_empty() {
        return Ok(BTreeMap::new());
    }
    post_json(
        client,
        "version_files",
        &serde_json::json!({ "hashes": sha1_hashes, "algorithm": "sha1" }),
        "识别已装文件",
    )
    .await
}

/// 文件在 Modrinth 上支持哪些加载器和游戏版本（拖进来的模组看能不能装）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCompat {
    pub project_id: String,
    pub version_number: String,
    pub loaders: Vec<String>,
    pub game_versions: Vec<String>,
}

/// 按 SHA-1 批量查（一次请求），返回 小写哈希 → 支持情况；Modrinth 上没有的不在里面。
pub async fn compat_by_sha1(
    client: &Client,
    sha1_hashes: &[String],
) -> Result<HashMap<String, FileCompat>, ContentError> {
    Ok(versions_for_hashes(client, sha1_hashes)
        .await?
        .into_iter()
        .map(|(hash, v)| {
            (
                hash.to_ascii_lowercase(),
                FileCompat {
                    project_id: v.project_id,
                    version_number: v.version_number,
                    loaders: v.loaders,
                    game_versions: v.game_versions,
                },
            )
        })
        .collect())
}

/// 按 SHA-1 找 Modrinth 上**一模一样的文件**（一次请求），返回 哈希 → 文件。
/// 只收 Modrinth 自己 CDN 上的文件。用来替补 CurseForge 上作者禁止第三方下载的文件：
/// 同一个哈希就是同一个文件，而且是作者自己发在 Modrinth 上的。
pub async fn files_by_sha1(
    client: &Client,
    sha1_hashes: &[String],
) -> Result<HashMap<String, VersionFile>, ContentError> {
    let versions = versions_for_hashes(client, sha1_hashes).await?;
    Ok(versions
        .into_iter()
        .filter_map(|(hash, version)| {
            let file = version.files.into_iter().find(|f| {
                f.hashes
                    .get("sha1")
                    .is_some_and(|h| h.eq_ignore_ascii_case(&hash))
            })?;
            let on_cdn = lumi_net::url_host(&file.url).as_deref() == Some(CDN_HOST);
            on_cdn.then_some((hash.to_ascii_lowercase(), file))
        })
        .collect())
}

/// 远程身份：文件在 Modrinth 上是哪个项目的哪个版本
#[derive(Debug, Clone)]
pub struct RemoteIdentity {
    pub project_id: String,
    pub version_id: String,
    pub version_number: String,
    pub title: String,
    pub icon_url: Option<String>,
    pub file_name: Option<String>,
}

/// 按 SHA-1 批量识别，带上项目名字和图标（两次请求，和文件数量无关）。
pub async fn identify_detailed(
    client: &Client,
    sha1_hashes: &[String],
) -> Result<HashMap<String, RemoteIdentity>, ContentError> {
    let versions = versions_for_hashes(client, sha1_hashes).await?;
    let ids: Vec<String> = versions.values().map(|v| v.project_id.clone()).collect();
    let projects = fetch_projects(client, &ids).await?;
    Ok(versions
        .into_iter()
        .map(|(hash, v)| {
            let project = projects.get(&v.project_id);
            let file_name = v
                .files
                .iter()
                .find(|f| {
                    f.hashes
                        .get("sha1")
                        .is_some_and(|h| h.eq_ignore_ascii_case(&hash))
                })
                .or_else(|| v.primary_file())
                .map(|f| f.filename.clone());
            let identity = RemoteIdentity {
                title: project.map_or_else(|| v.project_id.clone(), |p| p.title.clone()),
                icon_url: project.and_then(|p| p.icon_url.clone()),
                project_id: v.project_id,
                version_id: v.id,
                version_number: v.version_number,
                file_name,
            };
            (hash, identity)
        })
        .collect())
}

/// 按 SHA-1 批量查「同一个项目、适用于这个游戏版本和加载器的最新版本」（一次请求）。
/// 返回 哈希 → 最新版本；Modrinth 上没有的文件不在结果里。
pub async fn latest_versions(
    client: &Client,
    sha1_hashes: &[String],
    loaders: &[&str],
    game_version: &str,
) -> Result<BTreeMap<String, Version>, ContentError> {
    if sha1_hashes.is_empty() {
        return Ok(BTreeMap::new());
    }
    post_json(
        client,
        "version_files/update",
        &serde_json::json!({
            "hashes": sha1_hashes,
            "algorithm": "sha1",
            "loaders": loaders,
            "game_versions": [game_version],
        }),
        "检查更新",
    )
    .await
}

/// 各类内容在 Modrinth 上用的「加载器」筛选值（Quilt 兼容多数未专门标 Quilt 的 Fabric 模组）
pub fn loaders_for(kind: ContentKind, mod_loader: Option<&str>) -> Vec<&str> {
    match kind {
        ContentKind::Mod => match mod_loader {
            Some("quilt") => vec!["quilt", "fabric"],
            Some(other) => vec![other],
            None => Vec::new(),
        },
        ContentKind::Shader => vec!["iris", "optifine"],
        ContentKind::ResourcePack => vec!["minecraft"],
    }
}

/// 请求 Modrinth 官方接口（`api.modrinth.com`）。
pub(super) async fn get_json<T: serde::de::DeserializeOwned>(
    client: &Client,
    urls: &[String],
) -> Result<T, ContentError> {
    let url = urls
        .first()
        .ok_or_else(|| ContentError::Api("没有要问的地址".to_owned()))?;
    let bytes = fetch_official(client, reqwest::Method::GET, url, None)
        .await
        .map_err(|error| match error {
            ModrinthHttpError::Rejected(status) => {
                ContentError::Api(format!("Modrinth 返回 HTTP {status}"))
            }
            ModrinthHttpError::Unavailable(reason) => {
                ContentError::Http(HttpError::AllSourcesFailed {
                    last: format!("{url}：{reason}"),
                })
            }
        })?;
    serde_json::from_slice(&bytes)
        .map_err(|e| ContentError::Api(format!("Modrinth 返回的数据格式不对：{e}")))
}

pub(super) async fn post_json<T: serde::de::DeserializeOwned>(
    client: &Client,
    path: &str,
    body: &serde_json::Value,
    what: &str,
) -> Result<T, ContentError> {
    let body = serde_json::to_vec(body).map_err(|e| ContentError::Api(e.to_string()))?;
    let url = format!("{API}/{path}");
    let bytes = fetch_official(client, reqwest::Method::POST, &url, Some(&body))
        .await
        .map_err(|error| match error {
            ModrinthHttpError::Rejected(status) => {
                ContentError::Api(format!("{what}失败：Modrinth 返回 HTTP {status}"))
            }
            ModrinthHttpError::Unavailable(reason) => {
                ContentError::Api(format!("{what}失败：{reason}"))
            }
        })?;
    serde_json::from_slice(&bytes)
        .map_err(|e| ContentError::Api(format!("{what}结果格式不对：{e}")))
}

pub(super) enum ModrinthHttpError {
    Rejected(u16),
    Unavailable(String),
}

pub(super) async fn fetch_official(
    client: &Client,
    method: reqwest::Method,
    url: &str,
    body: Option<&[u8]>,
) -> Result<Vec<u8>, ModrinthHttpError> {
    let mut request = client
        .request(method, url)
        .header(reqwest::header::ACCEPT, "application/json");
    if let Some(body) = body {
        request = request
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_vec());
    }
    let response = request
        .send()
        .await
        .map_err(|e| ModrinthHttpError::Unavailable(format!("连不上：{e}")))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| ModrinthHttpError::Unavailable(format!("读取响应失败：{e}")))?;
    if status.is_success() {
        return Ok(bytes.to_vec());
    }
    if matches!(
        status,
        reqwest::StatusCode::BAD_REQUEST
            | reqwest::StatusCode::NOT_FOUND
            | reqwest::StatusCode::GONE
    ) {
        return Err(ModrinthHttpError::Rejected(status.as_u16()));
    }
    Err(ModrinthHttpError::Unavailable(format!(
        "HTTP {}",
        status.as_u16()
    )))
}
