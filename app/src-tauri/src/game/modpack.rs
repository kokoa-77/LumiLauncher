//! 整合包本地导入、在线搜索、就绪检查与安装命令。

use std::path::PathBuf;

use launcher_core::content::curseforge as cf;
use launcher_core::content::modrinth::{self, SearchPage};
use launcher_core::content::{ContentSource, SearchSort};
use launcher_core::install::LoaderContext;
use launcher_core::instance::{self, Instance, LoaderKind};
use launcher_core::jobs::{JobHandle, JobSource, ProgressUnit};
use launcher_core::modpack::ready::{self, PackReadiness};
use launcher_core::modpack::remote::{self, PackVersion};
use launcher_core::modpack::{
    self, ImportContext, ImportProgress, PackFormat, PackOrigin, PackPlan, PackPreview, curseforge,
    mrpack, multimc,
};
use launcher_core::net::DownloadPriority;
use launcher_core::paths::GameDir;
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use super::content::{
    SearchKey, cached_search, curseforge_category, curseforge_id, curseforge_loader, loader_slug,
};
use super::{
    Pick, SEARCH_PAGE, downloader_for_job, phase_label, pick, pick_java_for, report, report_loader,
};
use crate::downloads::{self, Retry};
use crate::error::AppError;
use crate::state::AppState;

// ---------- 整合包：本地导入、在线安装 ----------

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PackChoice {
    /// 一次性的令牌，确认导入时传回来
    pub token: String,
    pub preview: PackPreview,
    /// 还缺什么（游戏本体、加载器、Java）
    pub readiness: PackReadiness,
}

/// 扫描能用的 Java（只读文件，放到后台线程）
async fn scan_java(state: &AppState) -> Vec<launcher_core::java::JavaInstall> {
    let locator = state.java_locator();
    match tauri::async_runtime::spawn_blocking(move || locator.scan()).await {
        Ok(javas) => javas,
        Err(error) => {
            tracing::warn!(%error, "扫描 Java 的任务异常结束");
            Vec::new()
        }
    }
}

/// 在后台线程里跑读压缩包的活
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, launcher_core::modpack::ModpackError> + Send + 'static,
) -> Result<T, AppError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| AppError::new("modpack.failed", "读取整合包失败").with_detail(e))?
        .map_err(AppError::from)
}

/// 读取并检查整合包：先认格式；CurseForge 包还要联网查清每个文件（要 API Key）
pub(crate) async fn inspect_file(state: &AppState, path: PathBuf) -> Result<PackPlan, AppError> {
    let probe = path.clone();
    match blocking(move || modpack::detect(&probe)).await? {
        PackFormat::Modrinth => blocking(move || mrpack::inspect(&path)).await,
        PackFormat::CurseForge => {
            let pack = blocking(move || curseforge::inspect(&path)).await?;
            Ok(curseforge::resolve(&state.http_client(), &state.curseforge, pack).await?)
        }
        PackFormat::MultiMc => blocking(move || multimc::inspect(&path)).await,
    }
}

/// 早先的实例（`versions/<实例名>/`）搬到 `instances/<实例名>/`（国际主流的实例布局）
pub(crate) fn migrate_instances(game: &GameDir) {
    let report = instance::migrate_legacy(game);
    if report.moved > 0 || report.renamed > 0 || report.failed > 0 {
        tracing::info!(
            moved = report.moved,
            renamed = report.renamed,
            failed = report.failed,
            dir = %game.root().display(),
            "实例搬家（老实例搬到 instances/，定名前的设置文件夹改名）"
        );
    }
}

/// 以前在线安装时下载的整合包放这里；现在放进每次导入自己的临时目录
fn legacy_packs_dir(game: &GameDir) -> PathBuf {
    game.root().join(".mcl-tmp").join("packs")
}

/// 启动器启动时清掉上次没删的临时文件（比如安装途中启动器被关掉）：以前的临时整合包、复制到一半的实例。
/// 导入到一半的整合包还能重试的留着（`keep`），见 [`crate::downloads::clean_imports`]。
/// 只在启动时清：那时没有任何安装在进行，不会误删正在用的东西。
pub(crate) fn clean_temp_packs(game: &GameDir, keep: &std::collections::HashSet<String>) {
    crate::downloads::clean_imports(game, keep, false);
    let temp = game.root().join(".mcl-tmp");
    let mut leftovers = vec![legacy_packs_dir(game)];
    if let Ok(entries) = std::fs::read_dir(&temp) {
        leftovers.extend(
            entries
                .flatten()
                .filter(|e| {
                    let name = e.file_name();
                    let name = name.to_string_lossy();
                    name.starts_with(instance::COPY_TEMP_PREFIX) || name.starts_with("pack-update-")
                })
                .map(|e| e.path()),
        );
    }
    // 上次没装完的安装下载的文件
    leftovers.push(
        game.root()
            .join(launcher_core::content::store::STORE_DIR)
            .join(launcher_core::content::STAGING_DIR),
    );
    for dir in leftovers {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => tracing::info!(dir = %dir.display(), "已清理上次留下的临时文件"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!(%error, dir = %dir.display(), "清理临时文件失败"),
        }
    }
}

/// 弹出选择文件窗口，读取并检查整合包，返回预览给用户确认。用户取消时返回 `None`。
#[tauri::command]
#[specta::specta]
pub async fn modpack_pick(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<PackChoice>, AppError> {
    let Some(path) = pick(&app, Pick::Modpack).await? else {
        return Ok(None);
    };
    Ok(Some(pack_choice(&state, path).await?))
}

/// 检查一个本地整合包，给出预览和还缺什么（选择文件导入、拖进窗口都用它）
pub(crate) async fn pack_choice(state: &AppState, path: PathBuf) -> Result<PackChoice, AppError> {
    let plan = inspect_file(state, path).await?;
    let javas = scan_java(state).await;
    let readiness =
        ready::readiness(&state.game(), &state.http_client(), &plan.preview, &javas).await;
    let token = uuid::Uuid::new_v4().simple().to_string();
    let preview = plan.preview.clone();
    state
        .pending_imports
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(token.clone(), plan);
    Ok(PackChoice {
        token,
        preview,
        readiness,
    })
}

/// 用户关掉本地导入的预览、不导入了：丢掉检查结果
#[tauri::command]
#[specta::specta]
pub fn modpack_discard(state: State<'_, AppState>, token: String) {
    state
        .pending_imports
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&token);
}

/// 本地导入：确认后在后台导入，返回任务 ID。`name` 为空时用整合包的名字。
#[tauri::command]
#[specta::specta]
pub fn modpack_import(
    app: AppHandle,
    state: State<'_, AppState>,
    token: String,
    name: Option<String>,
) -> Result<String, AppError> {
    let plan = state
        .pending_imports
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&token)
        .ok_or_else(|| AppError::new("modpack.expired", "请重新选择整合包"))?;
    start_file_import(&app, &state, plan, name)
}

/// 本地整合包开始导入（选文件、拖进来的、重试都走这里）。临时目录按文件定（能接着装）
fn start_file_import(
    app: &AppHandle,
    state: &AppState,
    plan: PackPlan,
    name: Option<String>,
) -> Result<String, AppError> {
    let retry = Retry::ModpackFile {
        path: plan.pack_path().to_path_buf(),
        name: name.clone(),
    };
    let resume_key = modpack::file_resume_key(plan.pack_path());
    let job = state.jobs.start_with(
        format!("modpack-import:file:{}", plan.preview.name),
        format!("导入整合包 {}", plan.preview.name),
        ProgressUnit::Bytes,
        downloads::meta(JobSource::Local, None, None, Some(&retry)),
    )?;
    let job_id = job.id().to_owned();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let result = import_plan(&app, &state, &job, &plan, name.as_deref(), &resume_key).await;
        let imported = result.is_ok();
        finish_import(&state, job, result);
        if imported {
            crate::events::emit(&app, crate::events::InstancesChanged);
        }
    });
    Ok(job_id)
}

/// 重试本地导入：重新检查一遍文件再导入，下过的文件接着用
pub(crate) async fn import_file(
    app: &AppHandle,
    path: PathBuf,
    name: Option<String>,
) -> Result<String, AppError> {
    let state = app.state::<AppState>();
    let plan = inspect_file(&state, path).await?;
    start_file_import(app, &state, plan, name)
}

/// 搜整合包。支持按游戏版本、加载器与分类筛选。`category` 按平台是 Modrinth 的分类名或 CurseForge 的分类编号。
#[allow(clippy::too_many_arguments)]
#[tauri::command]
#[specta::specta]
pub async fn modpack_search(
    state: State<'_, AppState>,
    query: String,
    source: ContentSource,
    game_version: Option<String>,
    loader: Option<LoaderKind>,
    sort: SearchSort,
    category: Option<String>,
    offset: u32,
) -> Result<SearchPage, AppError> {
    let gv = game_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let loader_str = loader.map(loader_slug);
    let key = SearchKey {
        source: source_key(source),
        kind: "modpack",
        text: &query,
        game_version: gv,
        loader: loader_str,
        client_only: false,
        sort,
        category: category.as_deref(),
        offset,
    }
    .build();
    match source {
        ContentSource::Modrinth => {
            cached_search(&state, key, || {
                let client = state.http_client();
                let query_ref = &query;
                let gv_ref = gv;
                let category_ref = category.as_deref();
                async move {
                    modrinth::search_modpacks(
                        &client,
                        query_ref,
                        gv_ref,
                        loader_str,
                        sort,
                        category_ref,
                        offset,
                        SEARCH_PAGE,
                    )
                    .await
                }
            })
            .await
        }
        ContentSource::CurseForge => {
            let query = cf::SearchQuery {
                text: &query,
                class_id: cf::class::MODPACK,
                game_version: gv,
                loader: loader.and_then(curseforge_loader),
                sort,
                category: curseforge_category(category.as_deref())?,
                offset,
                limit: SEARCH_PAGE,
            };
            cached_search(&state, key, || state.curseforge.search(&query)).await
        }
    }
}

/// 一个整合包能装的版本（新的在前，带推荐项）
#[tauri::command]
#[specta::specta]
pub async fn modpack_versions(
    state: State<'_, AppState>,
    project_id: String,
    source: ContentSource,
) -> Result<Vec<PackVersion>, AppError> {
    match source {
        ContentSource::Modrinth => Ok(remote::versions(&state.http_client(), &project_id).await?),
        ContentSource::CurseForge => {
            Ok(remote::curseforge_versions(&state.curseforge, curseforge_id(&project_id)?).await?)
        }
    }
}

/// 任务键里的来源名（资源中心按它找「安装中」的整合包）
fn source_key(source: ContentSource) -> &'static str {
    match source {
        ContentSource::Modrinth => "modrinth",
        ContentSource::CurseForge => "curseforge",
    }
}

/// 在线安装前的准备情况：整合包还没下载，只按游戏版本查（主要是看缺不缺 Java）
#[tauri::command]
#[specta::specta]
pub async fn modpack_readiness(
    state: State<'_, AppState>,
    game_version: String,
) -> Result<PackReadiness, AppError> {
    let javas = scan_java(&state).await;
    Ok(ready::for_game(
        &state.game(),
        &state.http_client(),
        &game_version,
        None,
        &javas,
    )
    .await)
}

/// 在线安装：点了就是一个后台任务，下载整合包 → 检查整个包 → 装加载器、下载模组、补全游戏 → 登记成新实例。
/// 全程在「实例」页和任务中心显示进度，可以随便切页面，可以在任务中心取消。
/// `title` 只用来在任务中心显示；`name` 为空时用整合包自己的名字。
/// `join_server`：服务器要求的整合包，装好后把这个服务器加进新实例的多人游戏列表。
// 参数一一对应界面的调用（命令参数就是前端函数的参数），合成一个结构只会让每个调用处多包一层
#[allow(clippy::too_many_arguments)]
#[tauri::command]
#[specta::specta]
pub fn modpack_install(
    app: AppHandle,
    state: State<'_, AppState>,
    project_id: String,
    version_id: String,
    title: String,
    name: Option<String>,
    source: ContentSource,
    join_server: Option<crate::discover::ServerJoin>,
) -> Result<String, AppError> {
    let cf_file = match source {
        ContentSource::CurseForge => Some(curseforge_id(&version_id)?),
        ContentSource::Modrinth => None,
    };
    let retry = Retry::ModpackInstall {
        project_id: project_id.clone(),
        version_id: version_id.clone(),
        title: title.clone(),
        name: name.clone(),
        source,
        join_server: join_server.clone(),
    };
    let resume_key = retry.resume_key().unwrap_or_else(|| version_id.clone());
    // 资源中心按项目找这个任务（显示「安装中」）；同一个整合包同时只能装一份
    let job = state.jobs.start_with(
        format!("modpack-import:{}:{project_id}", source_key(source)),
        format!("安装整合包 {title}"),
        ProgressUnit::Bytes,
        downloads::meta(downloads::content_source(source), None, None, Some(&retry)),
    )?;
    let job_id = job.id().to_owned();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let downloader = downloader_for_job(&state, DownloadPriority::Batch, &job);
        let cancel = job.cancel_token();
        let result = async {
            // 整合包下到这次导入自己的临时目录里：没装完时留着，重试时校验通过就不重下
            let staging = modpack::staging_dir(&state.game().root().join(".mcl-tmp"), &resume_key);
            let dir = staging.join("pack");
            let progress = |p| report(&job, "下载整合包", &p);
            let path = match cf_file {
                Some(file_id) => remote::curseforge_download(
                    &state.curseforge,
                    &downloader,
                    file_id,
                    &dir,
                    &cancel,
                    progress,
                )
                .await
                .map_err(|e| state.capture_app_error(&job, "下载整合包", e))?,
                None => remote::download(
                    &state.http_client(),
                    &downloader,
                    &version_id,
                    &dir,
                    &cancel,
                    progress,
                )
                .await
                .map_err(|e| state.capture_app_error(&job, "下载整合包", e))?,
            };
            job.set_message("检查整合包");
            let mut plan = inspect_file(&state, path).await?;
            plan.origin = Some(PackOrigin {
                project_id: project_id.clone(),
                version_id,
            });
            let instance =
                import_plan(&app, &state, &job, &plan, name.as_deref(), &resume_key).await?;
            // 尽量补齐整合包官方宽屏画廊图或图标作为默认封面（失败静默跳过，不影响安装成功）
            attach_pack_cover(&state, &instance, source, &project_id).await;
            // 服务器要求的整合包：装好后把服务器加进这个实例的多人游戏列表
            if let Some(server) = &join_server {
                crate::discover::add_server_to(&state, &instance, server);
            }
            Ok(instance)
        }
        .await;
        let imported = result.is_ok();
        finish_import(&state, job, result);
        if imported {
            crate::events::emit(&app, crate::events::InstancesChanged);
        }
    });
    Ok(job_id)
}

/// 按检查过的计划导入（本地导入和在线安装共用）。
/// 有作者禁止第三方下载的文件时开始补件：一边下载其他文件，一边等用户在浏览器里下载。
async fn import_plan(
    app: &AppHandle,
    state: &AppState,
    job: &JobHandle,
    plan: &PackPlan,
    name: Option<&str>,
    resume_key: &str,
) -> Result<Instance, AppError> {
    let downloader = downloader_for_job(state, DownloadPriority::Batch, job);
    let java = pick_java_for(state, job, &downloader, &plan.preview.game_version).await?;
    let claim = crate::claims::start(
        app,
        state,
        job,
        plan.preview.name.clone(),
        plan.preview.manual_files.clone(),
    );
    let game = state.game();
    let temp_root = game.root().join(".mcl-tmp");
    let cancel = job.cancel_token();
    let ctx = ImportContext {
        loader: LoaderContext {
            game: &game,
            client: &state.http_client(),
            downloader: &downloader,
            java: &java,
            work_dir: &temp_root,
            cancel: &cancel,
        },
        temp_root: &temp_root,
        manual: claim.as_ref().map(crate::claims::ClaimGuard::session),
    };
    let name = name.map(str::trim).filter(|n| !n.is_empty());
    modpack::import(&ctx, plan, name, resume_key, |p| match &p {
        ImportProgress::Loader(l) => report_loader(job, l),
        ImportProgress::Files(d) => report(job, "下载整合包文件", d),
        ImportProgress::WaitingManual(n) => {
            job.set_message(format!("等你补齐 {n} 个文件（作者不允许第三方启动器下载）"));
        }
        ImportProgress::Overrides => job.set_message("解压配置文件"),
        ImportProgress::Game(phase, d) => report(job, phase_label(*phase), d),
    })
    .await
    .map_err(|e| state.capture_app_error(job, "下载整合包文件", e))
}

fn finish_import(state: &AppState, job: JobHandle, result: Result<Instance, AppError>) {
    match result {
        Ok(instance) => {
            tracing::info!(instance = %instance.id, "整合包已导入");
            job.set_instance(instance.id);
            job.succeed();
        }
        Err(_) if job.is_cancelled() => job.cancelled(),
        Err(error) => state.finish_failed_job(job, error.message),
    }
}

/// 整合包安装完成后尝试写入官方宽屏宣传图或图标地址，供无截图时作为实例默认封面兜底。
async fn attach_pack_cover(
    state: &AppState,
    instance: &Instance,
    source: ContentSource,
    project_id: &str,
) {
    let client = state.http_client();
    let cover_url = match source {
        ContentSource::Modrinth => match modrinth::project_detail(&client, project_id).await {
            Ok(detail) => detail
                .hit
                .gallery_url
                .or_else(|| detail.gallery.first().map(|g| g.url.clone()))
                .or(detail.hit.icon_url),
            Err(error) => {
                tracing::debug!(%error, project_id, "拉取 Modrinth 整合包封面信息失败，已忽略");
                None
            }
        },
        ContentSource::CurseForge => {
            if let Ok(mod_id) = project_id.parse::<u32>() {
                match state.curseforge.project_detail(mod_id).await {
                    Ok(detail) => detail
                        .hit
                        .gallery_url
                        .or_else(|| detail.gallery.first().map(|g| g.url.clone()))
                        .or(detail.hit.icon_url),
                    Err(error) => {
                        tracing::debug!(%error, mod_id, "拉取 CurseForge 整合包封面信息失败，已忽略");
                        None
                    }
                }
            } else {
                None
            }
        }
    };
    let Some(url) = cover_url.filter(|u| u.starts_with("https://")) else {
        return;
    };
    let game = state.game();
    if let Err(error) = instance::update(&game, &instance.id, |config| {
        if let Some(pack) = &mut config.source {
            pack.cover_url = Some(url.clone());
        }
    }) {
        tracing::debug!(%error, instance = %instance.id, "写入整合包默认封面地址失败，已忽略");
    }
}
