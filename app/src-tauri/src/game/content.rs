//! Modrinth / CurseForge 搜索与实例内容管理（安装、启停、更新、依赖、时间线）。

use std::path::PathBuf;

use launcher_core::content::curseforge as cf;
use launcher_core::content::modrinth::{
    self, PlanItem, PlanReason, SearchPage, SearchQuery, Target,
};
use launcher_core::content::{
    BatchResolveItem, BatchResolveResult, ContentItem, ContentKind, ContentSource,
    FileNamingOptions, HistoryView, ImpactAction, InstanceContent, ModDepsGraph, ModImpactReport,
    ModRelationsView, RollbackOffer, SearchSort, TimelineView, UpdateCheckResult, UpdateInfo,
};
use launcher_core::instance::{Instance, LoaderKind};
use launcher_core::jobs::{JobSource, JobState, ProgressUnit};
use launcher_core::net::DownloadPriority;
use launcher_core::paths::GameDir;
use tauri::{AppHandle, Manager, State};

use super::{SEARCH_PAGE, content_of, downloader_for_job, game_dir_of, load_instance, report};
use crate::downloads::{self, Retry};
use crate::error::AppError;
use crate::state::AppState;
use crate::turns::busy_error;

// ---------- 资源（Modrinth）----------

/// 搜索。给了实例时按实例的游戏版本和加载器筛选。
/// `category` 是 Modrinth 的分类名（例如 `technology`），只看这一类。
#[allow(clippy::too_many_arguments)] // 参数一一对应界面的调用
#[tauri::command]
#[specta::specta]
pub async fn modrinth_search(
    state: State<'_, AppState>,
    query: String,
    kind: ContentKind,
    instance_id: Option<String>,
    game_version: Option<String>,
    loader: Option<LoaderKind>,
    client_only: bool,
    sort: SearchSort,
    category: Option<String>,
    offset: u32,
) -> Result<SearchPage, AppError> {
    let instance = instance_id
        .map(|id| load_instance(&state, &id))
        .transpose()?;
    let resolved_gv = game_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| instance.as_ref().map(|i| i.config.game_version.as_str()));
    let resolved_loader = loader.map(loader_slug).or_else(|| {
        instance
            .as_ref()
            .and_then(|i| i.config.loader.as_ref())
            .map(|l| loader_slug(l.kind))
    });
    let client_only = client_only && kind == ContentKind::Mod;
    let query = SearchQuery {
        text: &query,
        kind,
        game_version: resolved_gv,
        loader: resolved_loader,
        sort,
        category: category.as_deref(),
        client_only,
        offset,
        limit: SEARCH_PAGE,
    };
    let key = SearchKey {
        source: "modrinth",
        kind: &format!("{kind:?}"),
        text: query.text,
        game_version: query.game_version,
        loader: query.loader,
        client_only,
        sort,
        category: query.category,
        offset,
    }
    .build();
    let query_ref = &query;
    cached_search(&state, key, || {
        let client = state.http_client();
        async move { modrinth::search(&client, query_ref).await }
    })
    .await
}

/// 搜索缓存的键：同样的条件才算同一次搜索
pub(crate) struct SearchKey<'a> {
    pub source: &'a str,
    pub kind: &'a str,
    pub text: &'a str,
    pub game_version: Option<&'a str>,
    pub loader: Option<&'a str>,
    pub client_only: bool,
    pub sort: SearchSort,
    pub category: Option<&'a str>,
    pub offset: u32,
}

impl SearchKey<'_> {
    /// 平台、类型、版本、加载器、仅客户端、排序、分类、第几页、关键词（关键词放最后，里面可能有分隔符）
    pub(crate) fn build(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}",
            self.source,
            self.kind,
            self.game_version.unwrap_or(""),
            self.loader.unwrap_or(""),
            u8::from(self.client_only),
            self.sort.key(),
            self.category.unwrap_or(""),
            self.offset,
            self.text.trim().to_lowercase()
        )
    }
}

/// CurseForge 的分类编号（界面传字符串，和 Modrinth 的分类共用一个参数）
pub(crate) fn curseforge_category(category: Option<&str>) -> Result<Option<u32>, AppError> {
    category
        .map(|c| {
            c.parse()
                .map_err(|_| AppError::new("curseforge.bad_category", "CurseForge 分类编号不对"))
        })
        .transpose()
}

/// 先查缓存，没有再搜；请求失败且系统代理刚变动时自动热刷新客户端重试一次（失败结果不进缓存）。
pub(crate) async fn cached_search<Fut>(
    state: &AppState,
    key: String,
    mut search: impl FnMut() -> Fut,
) -> Result<SearchPage, AppError>
where
    Fut: std::future::Future<Output = Result<SearchPage, launcher_core::content::ContentError>>,
{
    let mut page = match state.search_cache.get(&key) {
        Some(page) => page,
        None => {
            let page = match search().await {
                Ok(page) => page,
                Err(_) if state.refresh_proxy_if_changed().is_some() => search().await?,
                Err(err) => return Err(err.into()),
            };
            state.search_cache.insert(key, page.clone());
            page
        }
    };
    // 中文名、另一个平台的编号每次现补（装了新模组、名表更新都能马上用上）
    state.learned_names().annotate(&mut page.hits);
    Ok(page)
}

pub(super) fn loader_slug(kind: LoaderKind) -> &'static str {
    kind.slug()
}

/// 加载器在 CurseForge 上的编号
pub(super) fn curseforge_loader(kind: LoaderKind) -> Option<u32> {
    match kind {
        LoaderKind::NeoForge => Some(cf::LOADER_NEOFORGE),
        LoaderKind::Forge => Some(cf::LOADER_FORGE),
        LoaderKind::Fabric => Some(cf::LOADER_FABRIC),
        LoaderKind::Quilt => Some(cf::LOADER_QUILT),
        LoaderKind::LegacyFabric | LoaderKind::Babric => None,
    }
}

/// 搜 CurseForge。给了实例时按实例的游戏版本和加载器筛选。
/// 启动器的 Key 没有搜索权限时返回 `curseforge.denied`（界面据此提示「CurseForge 搜索还没开通」）。
/// `category` 是 CurseForge 的分类编号。
#[allow(clippy::too_many_arguments)] // 参数一一对应界面的调用
#[tauri::command]
#[specta::specta]
pub async fn curseforge_search(
    state: State<'_, AppState>,
    query: String,
    kind: ContentKind,
    instance_id: Option<String>,
    game_version: Option<String>,
    loader: Option<LoaderKind>,
    sort: SearchSort,
    category: Option<String>,
    offset: u32,
) -> Result<SearchPage, AppError> {
    let instance = instance_id
        .map(|id| load_instance(&state, &id))
        .transpose()?;
    let resolved_gv = game_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| instance.as_ref().map(|i| i.config.game_version.as_str()));
    let resolved_loader = loader
        .and_then(curseforge_loader)
        .or_else(|| {
            instance
                .as_ref()
                .and_then(|i| i.config.loader.as_ref())
                .and_then(|l| curseforge_loader(l.kind))
        })
        .filter(|_| kind == ContentKind::Mod);
    let query = cf::SearchQuery {
        text: &query,
        class_id: cf::class_for(kind),
        game_version: resolved_gv,
        loader: resolved_loader,
        sort,
        category: curseforge_category(category.as_deref())?,
        offset,
        limit: SEARCH_PAGE,
    };
    let loader_str = resolved_loader.map(|l| l.to_string());
    let key = SearchKey {
        source: "curseforge",
        kind: &format!("{kind:?}"),
        text: query.text,
        game_version: query.game_version,
        loader: loader_str.as_deref(),
        client_only: false,
        sort,
        category: category.as_deref(),
        offset,
    }
    .build();
    cached_search(&state, key, || state.curseforge.search(&query)).await
}

pub(crate) fn curseforge_id(id: &str) -> Result<u32, AppError> {
    id.parse()
        .map_err(|_| AppError::new("curseforge.bad_id", "CurseForge 项目编号不对"))
}

/// 在资源管理器里选中这个文件（停用的模组也找得到）。
#[tauri::command]
#[specta::specta]
pub fn content_reveal(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
    file_name: String,
) -> Result<(), AppError> {
    use tauri_plugin_opener::OpenerExt;
    let path = content_of(&state, &instance_id)?.locate(kind, &file_name)?;
    app.opener().reveal_item_in_dir(&path).map_err(|e| {
        AppError::new("content.reveal_failed", "打不开文件所在的文件夹").with_detail(e)
    })
}

/// 一次删好几个：只记一条改动历史，一次撤销全部回来。返回删掉了几个。
#[tauri::command]
#[specta::specta]
pub async fn content_remove_many(
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
    file_names: Vec<String>,
) -> Result<u32, AppError> {
    ensure_not_running(&state, &instance_id)?;
    let _turn = take_content_turn(&state, &instance_id)?;
    let content = content_of(&state, &instance_id)?;
    let count = content.remove_many(kind, &file_names).await?;
    tracing::info!(instance = %instance_id, count, "批量删除");
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// 解析安装指定版本的计划（含前置、光影加载器）。
#[tauri::command]
#[specta::specta]
pub async fn content_resolve_version(
    state: State<'_, AppState>,
    instance_id: String,
    project_id: String,
    version_id: String,
    kind: ContentKind,
    source: ContentSource,
) -> Result<Vec<PlanItem>, AppError> {
    let instance = load_instance(&state, &instance_id)?;
    let game = state.game();
    let content = InstanceContent::for_game_with_cas(
        &game,
        instance.game_dir(&game)?,
        std::sync::Arc::new(state.cas_store()),
    );
    if source == ContentSource::CurseForge {
        let mod_id = curseforge_id(&project_id)?;
        let file_id = curseforge_id(&version_id)?;
        let installed = content.installed_curseforge(&state.curseforge).await?;
        let target = cf::Target {
            game_version: &instance.config.game_version,
            loader: instance
                .config
                .loader
                .as_ref()
                .and_then(|l| curseforge_loader(l.kind)),
            installed: &installed,
        };
        return Ok(state
            .curseforge
            .resolve_version(&state.http_client(), &target, mod_id, file_id, kind)
            .await?);
    }
    let installed = content.installed_projects(&state.http_client()).await?;
    let target = Target {
        game_version: &instance.config.game_version,
        loader: instance.config.loader.as_ref().map(|l| loader_slug(l.kind)),
        installed: &installed,
    };
    Ok(modrinth::resolve_version(
        &state.http_client(),
        &target,
        &project_id,
        &version_id,
        kind,
    )
    .await?)
}

/// 锁定或取消锁定实例内某项内容的版本。
#[tauri::command]
#[specta::specta]
pub fn content_set_locked(
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
    file_name: String,
    locked: bool,
) -> Result<bool, AppError> {
    let content = content_of(&state, &instance_id)?;
    let next = content.set_locked(kind, &file_name, locked)?;
    tracing::info!(instance = %instance_id, file = %file_name, locked = next, "切换内容版本锁定");
    Ok(next)
}

/// 解析安装计划（含前置、光影加载器），给用户确认。
#[tauri::command]
#[specta::specta]
pub async fn content_resolve(
    state: State<'_, AppState>,
    instance_id: String,
    project_id: String,
    kind: ContentKind,
    source: ContentSource,
) -> Result<Vec<PlanItem>, AppError> {
    let instance = load_instance(&state, &instance_id)?;
    let game = state.game();
    let content = InstanceContent::for_game_with_cas(
        &game,
        instance.game_dir(&game)?,
        std::sync::Arc::new(state.cas_store()),
    );
    if source == ContentSource::CurseForge {
        let mod_id = curseforge_id(&project_id)?;
        let installed = content.installed_curseforge(&state.curseforge).await?;
        let target = cf::Target {
            game_version: &instance.config.game_version,
            loader: instance
                .config
                .loader
                .as_ref()
                .and_then(|l| curseforge_loader(l.kind)),
            installed: &installed,
        };
        return Ok(state
            .curseforge
            .resolve(&state.http_client(), &target, mod_id, kind)
            .await?);
    }
    let installed = content.installed_projects(&state.http_client()).await?;
    let target = Target {
        game_version: &instance.config.game_version,
        loader: instance.config.loader.as_ref().map(|l| loader_slug(l.kind)),
        installed: &installed,
    };
    Ok(modrinth::resolve(&state.http_client(), &target, &project_id, kind).await?)
}

/// 批量并发预检待装内容：自动合并公共前置并去重，单条失败项收集返回而非整批报错。
#[tauri::command]
#[specta::specta]
pub async fn content_resolve_batch(
    state: State<'_, AppState>,
    instance_id: String,
    items: Vec<BatchResolveItem>,
) -> Result<BatchResolveResult, AppError> {
    let instance = load_instance(&state, &instance_id)?;
    let game = state.game();
    let content = InstanceContent::for_game_with_cas(
        &game,
        instance.game_dir(&game)?,
        std::sync::Arc::new(state.cas_store()),
    );
    let loader_ref = instance.config.loader.as_ref();
    let mr_loader = loader_ref.map(|l| loader_slug(l.kind));
    let cf_loader = loader_ref.and_then(|l| curseforge_loader(l.kind));
    Ok(content
        .resolve_batch(
            &state.http_client(),
            &state.curseforge,
            &instance.config.game_version,
            mr_loader,
            cf_loader,
            &items,
        )
        .await?)
}

/// 是否有后台安装 / 更新 / 拖入 / 备份任务正在操作此游戏目录。
fn has_running_instance_job(
    state: &AppState,
    instance_id: &str,
    directory: &std::path::Path,
) -> bool {
    let prefixes = [
        format!("content:{instance_id}:"),
        format!("drop:{instance_id}:"),
        format!("map-install:{instance_id}:"),
        // 正在备份、恢复这个实例的世界：游戏一开就会写存档
        format!("backup:{instance_id}:"),
    ];
    let directory = crate::turns::directory_key(directory);
    state.jobs.list().into_iter().any(|job| {
        job.state == JobState::Running
            && (prefixes.iter().any(|p| job.key.starts_with(p))
                || (["backup:", "map-install:", "drop:", "content:"]
                    .iter()
                    .any(|p| job.key.starts_with(p))
                    && job
                        .instance_id
                        .as_deref()
                        .and_then(|id| game_dir_of(state, id).ok())
                        .is_some_and(|dir| crate::turns::directory_key(&dir) == directory)))
    })
}

/// 这个实例上有没有正在装的东西：正在改文件的（排到了的），加上还在下载、排队的安装和更新、
/// 拖进来正在装的、正在装的地图（下载期间不占实例的锁，但装完要放进实例，这时启动游戏会冲突）
pub(super) fn instance_working(
    state: &AppState,
    instance_id: &str,
    directory: &std::path::Path,
) -> bool {
    state.turns.is_busy(directory) || has_running_instance_job(state, instance_id, directory)
}

/// 安装用户确认过的计划（后台任务），返回任务 ID。
#[tauri::command]
#[specta::specta]
pub fn content_install(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    plan: Vec<PlanItem>,
) -> Result<String, AppError> {
    ensure_not_running(&state, &instance_id)?;
    let content = content_of(&state, &instance_id)?;
    let directory = game_dir_of(&state, &instance_id)?;
    let requested_count = plan
        .iter()
        .filter(|p| p.reason == PlanReason::Requested)
        .count();
    let title = match plan.first() {
        Some(first) if requested_count > 1 => {
            format!("安装 {} 等 {} 项", first.title, requested_count)
        }
        Some(first) if plan.len() > 1 => format!("安装 {} 等 {} 项", first.title, plan.len()),
        Some(first) => format!("安装 {}", first.title),
        None => return Err(AppError::new("content.empty_plan", "没有要安装的内容")),
    };
    let key = if requested_count > 1 {
        format!(
            "content:{instance_id}:batch:{}",
            uuid::Uuid::new_v4().simple()
        )
    } else {
        format!("content:{instance_id}:{}", plan[0].project_id)
    };
    // 同一个东西已经在装了（连点了两下）：不报错，就是那个任务
    if let Some(running) = state
        .jobs
        .list()
        .into_iter()
        .find(|j| j.key == key && j.state == JobState::Running)
    {
        tracing::info!(job = %running.id, key, "已经在装了，不重复开任务");
        return Ok(running.id);
    }
    let retry = Retry::ContentInstall {
        instance_id: instance_id.clone(),
        plan: plan.clone(),
    };
    let job = state.jobs.start_with(
        key,
        title.clone(),
        ProgressUnit::Bytes,
        downloads::meta(
            downloads::content_source(plan[0].source),
            Some(&instance_id),
            plan[0].icon_url.clone(),
            Some(&retry),
        ),
    )?;
    let job_id = job.id().to_owned();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let downloader = downloader_for_job(&state, DownloadPriority::Interactive, &job);
        let cancel = job.cancel_token();
        let result: Result<(), AppError> = async {
            let mut prepared = content
                .prepare_install(&state.http_client(), &state.curseforge, &plan)
                .await
                .map_err(|e| state.capture_app_error(&job, "下载", e))?;
            let dl_cfg = state.settings.get().download;
            let naming = FileNamingOptions {
                append_chinese_name_on_download: dl_cfg.append_chinese_name_on_download,
                preserve_local_affixes_on_update: dl_cfg.preserve_local_affixes_on_update,
            };
            if naming.append_chinese_name_on_download {
                let learned = state.learned_names();
                prepared.apply_naming(naming, |source, id| learned.zh(source, id));
            }
            // 作者禁止第三方下载、Modrinth 上也没有同样文件的：开始补件，一边下载其他文件一边等
            let claim =
                crate::claims::start(&app, &state, &job, title.clone(), prepared.manual.clone());
            // 下载几个安装可以一起（各下到自己的临时文件夹）
            let staged = content
                .download_install(
                    &downloader,
                    prepared,
                    claim.as_ref().map(crate::claims::ClaimGuard::session),
                    &cancel,
                    |p| report(&job, "下载", &p),
                )
                .await
                .map_err(|e| state.capture_app_error(&job, "下载", e))?;
            drop(claim);
            // 放进实例要排队：同一个实例同一时间只有一个在改文件和来源记录
            let Some(_turn) = state.turns.wait(&directory, &job).await else {
                return Err(AppError::new("job.cancelled", "已取消"));
            };
            ensure_not_running(&state, &instance_id)?;
            job.set_message("放进实例");
            content.finish_install(staged).await?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => job.succeed(),
            Err(_) if job.is_cancelled() => job.cancelled(),
            Err(error) => state.finish_failed_job(job, error.message),
        }
    });
    Ok(job_id)
}

#[tauri::command]
#[specta::specta]
pub fn content_list(
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
) -> Result<Vec<ContentItem>, AppError> {
    Ok(content_of(&state, &instance_id)?.list(kind)?)
}

#[tauri::command]
#[specta::specta]
pub async fn content_set_enabled(
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
    file_name: String,
    enabled: bool,
) -> Result<(), AppError> {
    ensure_not_running(&state, &instance_id)?;
    let dir = game_dir_of(&state, &instance_id)?;
    // 真正有安装/更新/备份等后台任务在跑时直接拦住；
    // 若只是玩家连续快点多个开关导致上一个瞬时改名还没释放锁，则安静排队顺序执行，不误报「正在装东西」。
    let _turn = match state.turns.try_take(&dir) {
        Some(turn) => turn,
        None if has_running_instance_job(&state, &instance_id, &dir) => return Err(busy_error()),
        None => {
            let turn = state.turns.take(&dir).await;
            ensure_not_running(&state, &instance_id)?;
            turn
        }
    };
    let content = content_of(&state, &instance_id)?;
    // 上次改到一半的先退回
    content.recover().await?;
    // 启用 / 停用也是改动：还没有快照的话先记一份，改完后再写入时间线节点
    content.snapshot_before_change().await;
    let tl_guard = content.begin_timeline_change().await;
    content.set_enabled(kind, &file_name, enabled)?;
    let verb = if enabled { "启用" } else { "停用" };
    let stem = file_name
        .strip_suffix(".jar")
        .or_else(|| file_name.strip_suffix(".zip"))
        .unwrap_or(&file_name);
    content
        .finish_timeline_toggle(
            tl_guard,
            kind,
            &file_name,
            enabled,
            format!("{verb} {stem}"),
        )
        .await;
    Ok(())
}

/// 一次启用 / 停用好几个：要么全改、要么一个不改。返回真的改了的那些，
/// 界面上的「撤销」就是拿它反过来再调一次。
#[tauri::command]
#[specta::specta]
pub async fn content_set_many_enabled(
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
    file_names: Vec<String>,
    enabled: bool,
) -> Result<Vec<String>, AppError> {
    ensure_not_running(&state, &instance_id)?;
    let _turn = take_content_turn(&state, &instance_id)?;
    let changed = content_of(&state, &instance_id)?
        .set_many_enabled(kind, &file_names, enabled)
        .await?;
    tracing::info!(instance = %instance_id, count = changed.len(), enabled, "批量启用 / 停用");
    Ok(changed)
}

/// 在启动持有目录锁时，先收尾上次中断的世界恢复、整合包更新及模组改动。
pub(super) async fn settle_before_launch(
    state: &AppState,
    game: &GameDir,
    instance: &Instance,
    directory: PathBuf,
) -> Result<(), AppError> {
    let content = InstanceContent::for_game_with_cas(
        game,
        &directory,
        std::sync::Arc::new(state.cas_store()),
    );
    if launcher_core::modpack::update::has_pending_update(&directory)
        && let Some(recovered) =
            launcher_core::modpack::update::recover_pending(game, &instance.id).await?
    {
        tracing::warn!(
            instance = %instance.id,
            restored = %recovered.restored_version,
            "启动前退回了上次中断的整合包更新"
        );
    }
    crate::backups::settle(directory).await?;
    if !content.has_pending() {
        return Ok(());
    }
    if let Some(recovered) = content.recover().await? {
        tracing::warn!(instance = %instance.id, summary = %recovered.summary, "启动前退回了上次没做完的改动");
    }
    Ok(())
}

/// 这个实例的游戏开着吗（准备启动、加载、在世界里都算）
pub(crate) fn instance_running(state: &AppState, instance_id: &str) -> bool {
    game_dir_of(state, instance_id).is_ok_and(|path| {
        state
            .sessions
            .running_in(&crate::turns::directory_key(&path))
    })
}

fn take_content_turn(state: &AppState, instance_id: &str) -> Result<crate::turns::Turn, AppError> {
    state
        .turns
        .try_take(&game_dir_of(state, instance_id)?)
        .ok_or_else(busy_error)
}

/// 游戏开着时不能动它的文件（游戏锁着文件，而且改了也不会生效）
fn ensure_not_running(state: &AppState, instance_id: &str) -> Result<(), AppError> {
    if instance_running(state, instance_id) {
        return Err(AppError::new(
            "content.game_running",
            "游戏正在运行，先退出游戏再改模组（游戏开着时改了也不会生效）",
        ));
    }
    Ok(())
}

/// 认出还不认识的文件（联网问 Modrinth/CurseForge，问不到就读文件自带的说明），返回最新列表。
/// `force = Some(true)` 时绕过否定缓存重查此前只有本地说明的条目。
#[tauri::command]
#[specta::specta]
pub async fn content_refresh(
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
    force: Option<bool>,
) -> Result<Vec<ContentItem>, AppError> {
    Ok(content_of(&state, &instance_id)?
        .refresh_with_force(
            &state.http_client(),
            &state.curseforge,
            kind,
            force.unwrap_or(false),
        )
        .await?)
}

/// 检查这一类内容的更新（同时支持 Modrinth 与 CurseForge，跳过已锁定项），并报告实际检查了多少项。
#[tauri::command]
#[specta::specta]
pub async fn content_check_updates(
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
) -> Result<UpdateCheckResult, AppError> {
    let instance = load_instance(&state, &instance_id)?;
    let content = content_of(&state, &instance_id)?;
    let loader = instance.config.loader.as_ref().map(|l| loader_slug(l.kind));
    Ok(content
        .check_updates(
            &state.http_client(),
            &state.curseforge,
            kind,
            &instance.config.game_version,
            loader,
        )
        .await?)
}

fn start_update_job(
    app: AppHandle,
    state: &AppState,
    instance_id: String,
    updates: Vec<UpdateInfo>,
    title: String,
    verb: &'static str,
) -> Result<String, AppError> {
    ensure_not_running(state, &instance_id)?;
    let content = content_of(state, &instance_id)?;
    let directory = game_dir_of(state, &instance_id)?;
    if updates.is_empty() {
        return Err(AppError::new("content.empty_plan", "没有要更新的内容"));
    }
    let retry = Retry::ContentUpdate {
        instance_id: instance_id.clone(),
        updates: updates.clone(),
    };
    let source = if updates
        .iter()
        .all(|u| u.source == ContentSource::CurseForge)
    {
        JobSource::CurseForge
    } else {
        JobSource::Modrinth
    };
    let job = state.jobs.start_with(
        format!("content:{instance_id}:update"),
        title.clone(),
        ProgressUnit::Bytes,
        downloads::meta(source, Some(&instance_id), None, Some(&retry)),
    )?;
    let job_id = job.id().to_owned();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let downloader = downloader_for_job(&state, DownloadPriority::Interactive, &job);
        let cancel = job.cancel_token();
        let result: Result<(), AppError> = async {
            let mut prepared = content
                .prepare_update(&state.http_client(), &state.curseforge, &updates)
                .await
                .map_err(|e| state.capture_app_error(&job, "下载新版本", e))?;
            let dl_cfg = state.settings.get().download;
            let naming = FileNamingOptions {
                append_chinese_name_on_download: dl_cfg.append_chinese_name_on_download,
                preserve_local_affixes_on_update: dl_cfg.preserve_local_affixes_on_update,
            };
            let learned = state.learned_names();
            content
                .apply_update_naming(&mut prepared, naming, |source, id| learned.zh(source, id))
                .await;
            let claim =
                crate::claims::start(&app, &state, &job, title.clone(), prepared.manual.clone());
            let staged = content
                .download_update(
                    &downloader,
                    prepared,
                    claim.as_ref().map(crate::claims::ClaimGuard::session),
                    &cancel,
                    |p| report(&job, "下载新版本", &p),
                )
                .await
                .map_err(|e| state.capture_app_error(&job, "下载新版本", e))?;
            drop(claim);
            let Some(_turn) = state.turns.wait(&directory, &job).await else {
                return Err(AppError::new("job.cancelled", "已取消"));
            };
            ensure_not_running(&state, &instance_id)?;
            job.set_message("替换文件");
            content.finish_update(staged, verb).await?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => job.succeed(),
            Err(_) if job.is_cancelled() => job.cancelled(),
            Err(error) => state.finish_failed_job(job, error.message),
        }
    });
    Ok(job_id)
}

/// 更新（后台任务，支持 Modrinth 与 CurseForge 含受限补件），返回任务 ID。旧文件进内容仓库，可在「改动历史」里撤销。
#[tauri::command]
#[specta::specta]
pub fn content_update(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    updates: Vec<UpdateInfo>,
) -> Result<String, AppError> {
    let title = match updates.first() {
        Some(first) if updates.len() > 1 => format!("更新 {} 等 {} 项", first.title, updates.len()),
        Some(first) => format!("更新 {}", first.title),
        None => return Err(AppError::new("content.empty_plan", "没有要更新的内容")),
    };
    start_update_job(app, &state, instance_id, updates, title, "更新")
}

/// 切换某项内容到指定版本（后台任务，记入改动历史可撤销）。
#[tauri::command]
#[specta::specta]
pub fn content_switch_version(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    update: UpdateInfo,
) -> Result<String, AppError> {
    let title = format!("切换 {} 到 {}", update.title, update.version_number);
    start_update_job(app, &state, instance_id, vec![update], title, "切换版本")
}

/// 删除（文件进内容仓库，可以撤销）。
#[tauri::command]
#[specta::specta]
pub async fn content_remove(
    state: State<'_, AppState>,
    instance_id: String,
    kind: ContentKind,
    file_name: String,
) -> Result<(), AppError> {
    ensure_not_running(&state, &instance_id)?;
    let _turn = take_content_turn(&state, &instance_id)?;
    Ok(content_of(&state, &instance_id)?
        .remove(kind, &file_name)
        .await?)
}

/// 改动历史（安装、更新、删除），新的在前。
#[tauri::command]
#[specta::specta]
pub fn content_history(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<Vec<HistoryView>, AppError> {
    Ok(content_of(&state, &instance_id)?.history())
}

/// 撤销一次改动。
#[tauri::command]
#[specta::specta]
pub async fn content_rollback(
    state: State<'_, AppState>,
    instance_id: String,
    id: String,
) -> Result<(), AppError> {
    ensure_not_running(&state, &instance_id)?;
    let _turn = take_content_turn(&state, &instance_id)?;
    Ok(content_of(&state, &instance_id)?.rollback(&id).await?)
}

/// 游戏崩溃后问一句：和「能玩的时候」比，改过什么？没改过（或者还没有记下能玩的状态）返回 `None`。
#[tauri::command]
#[specta::specta]
pub async fn content_crash_offer(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<Option<RollbackOffer>, AppError> {
    Ok(content_of(&state, &instance_id)?.crash_offer().await?)
}

/// 一键回到「能玩的时候」（或者第一次改动之前）。返回动了几个文件；这次放回记在改动历史里，可以撤销。
#[tauri::command]
#[specta::specta]
pub async fn content_restore_snapshot(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<u32, AppError> {
    ensure_not_running(&state, &instance_id)?;
    let _turn = take_content_turn(&state, &instance_id)?;
    Ok(content_of(&state, &instance_id)?.restore_snapshot().await?)
}

/// 「永不玩坏」融合时间线（改动快照节点 + 历史启动/崩溃记录，按时间倒序排列）。
#[tauri::command]
#[specta::specta]
pub async fn content_timeline(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<TimelineView, AppError> {
    let running = state.sessions.running_record(&instance_id);
    Ok(content_of(&state, &instance_id)?
        .timeline(running.as_deref())
        .await?)
}

/// 一键恢复到时间线上的任意历史快照节点（恢复前自动为当前态留存保护节点，随时可前滚回来）。
#[tauri::command]
#[specta::specta]
pub async fn content_restore_timeline_node(
    state: State<'_, AppState>,
    instance_id: String,
    node_id: String,
) -> Result<u32, AppError> {
    ensure_not_running(&state, &instance_id)?;
    let _turn = take_content_turn(&state, &instance_id)?;
    Ok(content_of(&state, &instance_id)?
        .restore_timeline_node(&node_id)
        .await?)
}

/// 离线读取实例的模组正/反向依赖图（带缓存，供内容列表展示「被 XX 依赖」与「孤儿前置」标记）。
#[tauri::command]
#[specta::specta]
pub async fn content_mod_deps(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<ModDepsGraph, AppError> {
    let content = content_of(&state, &instance_id)?;
    tauri::async_runtime::spawn_blocking(move || content.mod_deps())
        .await
        .map_err(|e| AppError::new("content.deps_failed", "分析模组依赖失败").with_detail(e))?
        .map_err(AppError::from)
}

/// 停用或卸载指定模组前的依赖影响分析（被依赖预警 + 卸载后将失去依赖方的孤儿前置列表）。
#[tauri::command]
#[specta::specta]
pub async fn content_mod_impact(
    state: State<'_, AppState>,
    instance_id: String,
    file_names: Vec<String>,
    action: ImpactAction,
) -> Result<ModImpactReport, AppError> {
    let content = content_of(&state, &instance_id)?;
    tauri::async_runtime::spawn_blocking(move || content.analyze_mod_impact(&file_names, action))
        .await
        .map_err(|e| AppError::new("content.impact_failed", "分析模组影响失败").with_detail(e))?
        .map_err(AppError::from)
}

/// 按需探测单个模组（`.jar` / `.jar.disabled`）的 Jar-in-Jar 嵌套子模组与依赖/冲突关系详情。
#[tauri::command]
#[specta::specta]
pub async fn content_mod_relations(
    state: State<'_, AppState>,
    instance_id: String,
    file_name: String,
) -> Result<ModRelationsView, AppError> {
    let content = content_of(&state, &instance_id)?;
    tauri::async_runtime::spawn_blocking(move || content.mod_relations(&file_name))
        .await
        .map_err(|e| {
            AppError::new("content.relations_failed", "读取模组嵌套与依赖关系失败").with_detail(e)
        })?
        .map_err(AppError::from)
}
