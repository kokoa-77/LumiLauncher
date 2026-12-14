//! 实例、启动、资源与整合包命令入口。这一层只做：取参数 → 调核心库 → 登记任务 / 会话 → 发事件。
//! 界面只传实例 ID、项目 ID，路径全部在这里由核心库解析。

mod catalog;
mod content;
mod launch;
mod modpack;

pub use catalog::*;
pub use content::*;
pub use launch::*;
pub use modpack::*;

use std::path::PathBuf;
use std::time::Duration;

use launcher_core::content::{ContentSource, InstanceContent};
use launcher_core::install::loaders;
use launcher_core::install::setup::{SetupProgress, create_instance};
use launcher_core::install::{InstallPhase, LoaderContext, LoaderProgress};
use launcher_core::instance::{self, Instance, LoaderRef};
use launcher_core::java::{self, JavaContext, JavaRequest};
use launcher_core::jobs::{JobHandle, JobMeta, JobSource, ProgressUnit};
use launcher_core::launch::GameState;
use launcher_core::net::{DownloadPriority, DownloadProgress, Downloader};
use launcher_core::paths::GameDir;
use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::downloads::{self, Retry};
use crate::error::AppError;
use crate::state::AppState;
use crate::turns::busy_error;

pub(super) const LAUNCHER_NAME: &str = "Lumi";
/// 日志批量推送的间隔
pub(super) const LOG_FLUSH: Duration = Duration::from_millis(150);
pub(crate) const SEARCH_PAGE: u32 = 20;

pub(super) fn now() -> f64 {
    launcher_core::now_millis() as f64
}

/// 批量下载器（游戏本体/整合包等大任务，遵守 75% Batch 配额不饿死交互请求）
pub(crate) fn downloader(state: &AppState) -> Downloader {
    let settings = state.settings.get();
    Downloader::from_engine(
        state.engine.clone(),
        DownloadPriority::Batch,
        settings.download.max_concurrency as usize,
    )
    .with_host_header(state.curseforge.download_header())
}

/// 绑定任务 [`PauseControl`] 与优先级的下载器。
pub(crate) fn downloader_for_job(
    state: &AppState,
    priority: DownloadPriority,
    job: &JobHandle,
) -> Downloader {
    let settings = state.settings.get();
    Downloader::from_engine(
        state.engine.clone(),
        priority,
        settings.download.max_concurrency as usize,
    )
    .with_host_header(state.curseforge.download_header())
    .with_pause(job.pause_control())
}

pub(crate) fn load_instance(state: &AppState, id: &str) -> Result<Instance, AppError> {
    instance::load(&state.game(), id)?
        .ok_or_else(|| AppError::new("instance.not_found", "找不到这个实例，可能已经被删除"))
}

pub(crate) fn game_dir_of(state: &AppState, id: &str) -> Result<PathBuf, AppError> {
    let game = state.game();
    let instance = instance::load(&game, id)?
        .ok_or_else(|| AppError::new("instance.not_found", "找不到这个实例，可能已经被删除"))?;
    Ok(instance.game_dir(&game)?)
}

pub(crate) fn content_of(state: &AppState, id: &str) -> Result<InstanceContent, AppError> {
    let instance = load_instance(state, id)?;
    let game = state.game();
    Ok(InstanceContent::for_game_with_cas(
        &game,
        instance.game_dir(&game)?,
        std::sync::Arc::new(state.cas_store()),
    )
    .with_mod_scope(
        &instance.config.game_version,
        instance.config.loader.as_ref().map(|l| l.kind),
    ))
}

/// 下载进度 → 任务进度
/// 下载进度 → 任务进度（和计数说明一起节流，几千个文件也不会刷爆事件）
pub(crate) fn report(job: &JobHandle, label: &str, p: &DownloadProgress) {
    // 换了一步（「下载整合包」→「下载整合包文件」）就记进步骤里（下载历史展开看每一步）
    job.set_step(label);
    job.set_reused(p.reused_bytes, p.reused_files);
    job.set_download_progress(
        p.done_bytes as f64,
        Some(p.total_bytes as f64),
        p.received_bytes as f64,
        u32::try_from(p.fallbacks).unwrap_or(u32::MAX),
        format!("{label} {}/{}", p.done_files, p.total_files),
    );
}

/// 补全游戏文件的几段各叫什么（下载历史里一段一步，进度条不会在几段之间来回跳着看不懂）
pub(crate) fn phase_label(phase: InstallPhase) -> &'static str {
    match phase {
        InstallPhase::AssetIndex => "下载资源索引",
        InstallPhase::Files => "补全游戏文件",
        InstallPhase::Natives => "解压本地库",
    }
}

pub(crate) fn report_loader(job: &JobHandle, progress: &LoaderProgress) {
    match progress {
        LoaderProgress::GameJar(p) => report(job, "下载原版客户端", p),
        LoaderProgress::Installer(p) => report(job, "下载加载器安装器", p),
        LoaderProgress::Libraries(p) => report(job, "下载加载器依赖", p),
        LoaderProgress::Processor { index, total, task } => {
            job.set_message(format!("安装加载器 {index}/{total}：{task}"));
        }
    }
}

// ---------- 实例 ----------

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct InstanceSummary {
    pub id: String,
    pub name: String,
    pub game_version: String,
    /// 例如「NeoForge 21.1.248」；原版为空
    pub loader: Option<String>,
    /// 辅助加载器 / 桥接（如 OptiFine、LiteLoader、Cleanroom、lwjgl3ify）
    #[serde(default)]
    pub auxiliary_loaders: Vec<String>,
    /// 来自哪个整合包
    pub pack: Option<String>,
    /// 当前安装的整合包版本号
    pub pack_version: Option<String>,
    /// 若来自在线整合包平台（Modrinth / CurseForge 且带 project_id），标识其平台
    pub pack_source: Option<ContentSource>,
    /// 整合包在平台上的项目 ID（在线一键检查更新用）
    pub pack_project_id: Option<String>,
    /// 整合包在平台上的当前版本 ID
    pub pack_version_id: Option<String>,
    /// 是否存在可一键无损回滚的整合包更新记录
    pub pack_rollback: Option<launcher_core::modpack::update::PackRollbackSummary>,
    pub created_at: f64,
    pub last_played: Option<f64>,
    /// 实例库里的分组；没分组为空
    pub group: Option<String>,
    /// 置顶的时间；没置顶为空
    pub pinned_at: Option<f64>,
    /// 挂上的别家版本：是哪家的；本启动器自己的实例为空
    pub linked: Option<launcher_core::external::Launcher>,
    /// 实例级自定义封面（或整合包官方封面/图标 URL）；无自定义且非整合包时为空
    pub cover_url: Option<String>,
    /// 实例级自定义封面的显示方式
    pub cover_fit: launcher_core::saves::cover::ImageFit,
    /// 默认微光矢量封面预设（`<徽章>:<色板>`）；为空则按实例自动分配
    pub cover_preset: Option<String>,
}

fn detect_instance_auxiliary_loaders(game: &GameDir, instance: &Instance) -> Vec<String> {
    let mut loaders = Vec::new();
    let files = instance.files(game);
    let version_id = instance.version_id();
    let dir = instance.game_dir(game).ok();

    if let Ok(mut version) = launcher_core::meta::resolve(&version_id, |id| {
        let path = files
            .version_json(id)
            .map_err(|_| launcher_core::meta::MetaError::InvalidId(id.to_owned()))?;
        let bytes = std::fs::read(&path)
            .map_err(|_| launcher_core::meta::MetaError::InvalidId(id.to_owned()))?;
        launcher_core::meta::VersionJson::parse(id, &bytes)
    }) {
        if let Some(ref game_dir) = dir
            && let Ok(Some(bundle)) = launcher_core::meta::patches::load_for_instance(game_dir)
            && let Ok(patched) =
                launcher_core::meta::patches::apply(version.clone(), &bundle, game_dir)
        {
            version = patched;
        }
        loaders = version.detect_auxiliary_loaders();
    }

    if let Some(ref game_dir) = dir {
        // 实例列表每次刷新都要跑：只看文件名，不打开 jar
        let inventory =
            launcher_core::content::mod_scan::ModInventory::scan(game_dir, &instance.config);
        for aux in inventory.quick_auxiliary_loaders() {
            if !loaders.iter().any(|existing| existing == &aux) {
                loaders.push(aux);
            }
        }
    }
    loaders
}

fn summarize_instance(state: &AppState, game: &GameDir, instance: Instance) -> InstanceSummary {
    let auxiliary_loaders = detect_instance_auxiliary_loaders(game, &instance);
    let c = instance.config;
    let pack_cover = c
        .source
        .as_ref()
        .and_then(|s| s.cover_url.clone())
        .filter(|u| u.starts_with("https://"));
    // 自定义封面放在 Lumi 自己的 `instances/<id>/Lumi/covers/`，关联实例也能安全保存不碰原启动器
    let local_cover = game
        .instance_dir(&instance.id)
        .ok()
        .and_then(|dir| launcher_core::saves::cover::instance_custom(&dir))
        .map(|(path, fit)| (state.images.url_for(&path), fit));
    let (cover_url, cover_fit) = match local_cover {
        Some((url, fit)) => (Some(url), fit),
        None => (pack_cover, launcher_core::saves::cover::ImageFit::Cover),
    };
    let pack_rollback = if c.link.is_none() {
        game.instance_dir(&instance.id)
            .ok()
            .and_then(|dir| launcher_core::modpack::update::rollback_summary(&dir))
    } else {
        None
    };
    let (pack, pack_version, pack_source, pack_project_id, pack_version_id) = match c.source {
        Some(s) => {
            let platform = match s.kind.as_str() {
                "mrpack" if s.project_id.is_some() => Some(ContentSource::Modrinth),
                "curseforge" if s.project_id.is_some() => Some(ContentSource::CurseForge),
                _ => None,
            };
            (
                Some(s.name),
                (!s.version.trim().is_empty()).then_some(s.version),
                platform,
                s.project_id,
                s.version_id,
            )
        }
        None => (None, None, None, None, None),
    };
    InstanceSummary {
        id: instance.id,
        name: c.name,
        game_version: c.game_version,
        loader: c
            .loader
            .map(|l| format!("{} {}", l.kind.label(), l.version)),
        auxiliary_loaders,
        pack,
        pack_version,
        pack_source,
        pack_project_id,
        pack_version_id,
        pack_rollback,
        created_at: c.created_at,
        last_played: c.last_played,
        group: c.group,
        pinned_at: c.pinned_at,
        linked: c.link.map(|l| l.launcher),
        cover_url,
        cover_fit,
        cover_preset: c.cover_preset,
    }
}

/// 全部实例：最近玩过的在前，没玩过的按创建时间。
#[tauri::command]
#[specta::specta]
pub fn instances_list(state: State<'_, AppState>) -> Vec<InstanceSummary> {
    let game = state.game();
    let mut list: Vec<InstanceSummary> = instance::list(&game)
        .into_iter()
        .map(|inst| summarize_instance(&state, &game, inst))
        .collect();
    list.sort_by(|a, b| {
        let key = |i: &InstanceSummary| i.last_played.unwrap_or(0.0).max(i.created_at / 1e6);
        b.last_played
            .is_some()
            .cmp(&a.last_played.is_some())
            .then_with(|| key(b).total_cmp(&key(a)))
            .then_with(|| b.created_at.total_cmp(&a.created_at))
    });
    list
}

/// 在资源管理器里打开实例的游戏文件夹（存档、模组、截图都在里面）。
/// 界面只传实例 ID，路径在这里由核心库解析，界面拿不到路径。
#[tauri::command]
#[specta::specta]
pub fn instances_open_folder(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<(), AppError> {
    use tauri_plugin_opener::OpenerExt;
    let instance = load_instance(&state, &instance_id)?;
    let dir = instance.game_dir(&state.game())?;
    tracing::info!(instance = %instance.id, "打开实例文件夹");
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|e| {
            AppError::new("instance.open_folder_failed", "打不开实例文件夹").with_detail(e)
        })
}

/// 新建实例（后台任务），返回任务 ID。`loader` 为空时建原版实例。
#[tauri::command]
#[specta::specta]
pub fn instances_create(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    game_version: String,
    loader: Option<LoaderRef>,
) -> Result<String, AppError> {
    let name = name.trim().to_owned();
    if name.is_empty() {
        return Err(AppError::new("instance.name_empty", "请给实例起个名字"));
    }
    if let Some(loader) = &loader {
        loaders::validate(&game_version, loader)?;
    }
    let title = format!("新建实例 {name}");
    let retry = Retry::CreateInstance {
        name: name.clone(),
        game_version: game_version.clone(),
        loader: loader.clone(),
        neoforge: None,
    };
    let job = state.jobs.start_with(
        format!("instance-create:{name}"),
        title,
        ProgressUnit::Bytes,
        downloads::meta(JobSource::Game, None, None, Some(&retry)),
    )?;
    let job_id = job.id().to_owned();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let result = async {
            let downloader = downloader_for_job(&state, DownloadPriority::Batch, &job);
            let java = pick_java_for(&state, &job, &downloader, &game_version).await?;
            job.set_message(if loader.is_some() {
                "准备模组加载器"
            } else {
                "准备游戏文件"
            });
            let game = state.game();
            let work_dir = game.root().join(".mcl-tmp").join("create");
            let cancel = job.cancel_token();
            let ctx = LoaderContext {
                game: &game,
                client: &state.http_client(),
                downloader: &downloader,
                java: &java,
                work_dir: &work_dir,
                cancel: &cancel,
            };
            create_instance(&ctx, &name, &game_version, loader, |p| match &p {
                SetupProgress::Loader(l) => report_loader(&job, l),
                SetupProgress::Files(phase, d) => report(&job, phase_label(*phase), d),
            })
            .await
            .map_err(|e| state.capture_app_error(&job, "下载实例文件", e))
        }
        .await;
        match result {
            Ok(instance) => {
                tracing::info!(instance = %instance.id, "实例已创建");
                job.set_instance(instance.id);
                job.succeed();
                crate::events::emit(&app, crate::events::InstancesChanged);
            }
            Err(error) if job.is_cancelled() => {
                tracing::info!(error = %error.message, "新建实例已取消");
                job.cancelled();
            }
            Err(error) => state.finish_failed_job(job, error.message),
        }
    });
    Ok(job_id)
}

/// 游戏版本、库和资源由 Lumi 管理的实例共用。在启动登记和修复写入之间用同一把锁。
pub(super) fn repair_key(game: &GameDir) -> PathBuf {
    crate::turns::directory_key(game.root()).join(".lumi-game-files")
}

pub(super) fn repair_busy() -> AppError {
    AppError::new(
        "install.repair_busy",
        "正在修复游戏文件。请等任务完成后再启动游戏",
    )
}

/// 校验 Lumi 管理的游戏文件，补回缺少或校验失败的文件。
#[tauri::command]
#[specta::specta]
pub fn instances_repair_files(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<String, AppError> {
    let game = state.game();
    let instance = load_instance(&state, &instance_id)?;
    if instance.is_linked() {
        return Err(AppError::new(
            "install.repair_linked",
            "该实例来自其他启动器，请在原启动器中修复游戏文件",
        ));
    }
    let files_turn = state
        .turns
        .try_take(&repair_key(&game))
        .ok_or_else(repair_busy)?;
    if any_game_running(&state) {
        return Err(AppError::new(
            "install.repair_game_running",
            "请先退出正在运行的游戏",
        ));
    }
    let directory = instance.game_dir(&game)?;
    let turn = state.turns.try_take(&directory).ok_or_else(busy_error)?;
    let job = state.jobs.start_with(
        format!("repair:{instance_id}"),
        format!("修复游戏文件 · {}", instance.config.name),
        ProgressUnit::Bytes,
        JobMeta {
            source: JobSource::Game,
            instance_id: Some(instance_id),
            ..JobMeta::default()
        },
    )?;
    let job_id = job.id().to_owned();
    tauri::async_runtime::spawn(async move {
        let (_files_turn, _turn) = (files_turn, turn);
        let state = app.state::<AppState>();
        let cancel = job.cancel_token();
        let result: Result<(), AppError> = async {
            use launcher_core::install::setup::{repair_base_metadata, repair_version};
            let downloader =
                downloader_for_job(&state, DownloadPriority::Batch, &job).quick_verify(false);
            let config = &instance.config;
            let version_id = instance.version_id();
            job.set_step("检查版本文件");
            let java = if config.loader.as_ref().is_some_and(|loader| {
                loader.kind.uses_processor()
                    && loader.version_id(&config.game_version) == version_id
            }) {
                repair_base_metadata(&game, &config.game_version, &state.http_client()).await?;
                pick_java_for(&state, &job, &downloader, &config.game_version).await?
            } else {
                PathBuf::new()
            };
            let work_dir = game.root().join(".mcl-tmp");
            let ctx = LoaderContext {
                game: &game,
                client: &state.http_client(),
                downloader: &downloader,
                java: &java,
                work_dir: &work_dir,
                cancel: &cancel,
            };
            repair_version(
                &ctx,
                &config.game_version,
                config.loader.as_ref(),
                &version_id,
                |p| match &p {
                    SetupProgress::Loader(progress) => report_loader(&job, progress),
                    SetupProgress::Files(_, progress) => {
                        report(&job, "校验并补全游戏文件", progress)
                    }
                },
            )
            .await
            .map_err(|e| state.capture_app_error(&job, "校验并补全游戏文件", e))?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => job.succeed(),
            Err(error) if error.code == "job.cancelled" || cancel.is_cancelled() => job.cancelled(),
            Err(error) => {
                tracing::warn!(message = %error.message, detail = ?error.detail, "修复游戏文件失败");
                state.finish_failed_job(job, error.message);
            }
        }
    });
    Ok(job_id)
}

/// 运行安装处理器用的 Java：按游戏版本的要求选，电脑上没有就下载（进度记在任务上）
pub(crate) async fn pick_java_for(
    state: &AppState,
    job: &JobHandle,
    downloader: &Downloader,
    game_version: &str,
) -> Result<std::path::PathBuf, AppError> {
    job.set_message("获取游戏版本信息");
    let vanilla = launcher_core::install::load_or_fetch_version(
        &state.game(),
        game_version,
        &state.http_client(),
    )
    .await?;
    let request = JavaRequest::of(&vanilla);
    job.set_message(format!("检查 Java {} 运行环境", request.major));
    let locator = state.java_locator();
    let cancel = job.cancel_token();
    let ctx = JavaContext {
        locator: &locator,
        client: &state.http_client(),
        downloader,
        cancel: &cancel,
    };
    let label = format!("下载 Java {}", request.major);
    let found = java::find_or_install(&ctx, &request, |p| report(job, &label, &p)).await?;
    Ok(found.executable)
}

// ---------- 游戏目录 ----------

/// 没设置时的默认游戏目录：应用数据目录下的 `minecraft`
pub fn default_game_dir(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("minecraft")
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct GameDirInfo {
    /// 只用来显示；界面不会把它传回来
    pub path: String,
    /// 由开发用的环境变量指定，界面里不能改
    pub locked: bool,
}

fn game_dir_info_of(state: &AppState) -> GameDirInfo {
    GameDirInfo {
        path: state.game().root().display().to_string(),
        locked: state.game_dir_from_env,
    }
}

#[tauri::command]
#[specta::specta]
pub fn game_dir_info(state: State<'_, AppState>) -> GameDirInfo {
    game_dir_info_of(&state)
}

pub(crate) fn any_game_running(state: &AppState) -> bool {
    state.sessions.list().iter().any(|s| {
        !matches!(
            s.state,
            GameState::Exited { .. } | GameState::Crashed { .. }
        )
    })
}

/// 弹出系统的「选择文件夹」窗口换游戏目录。用户取消时返回 `None`。
#[tauri::command]
#[specta::specta]
pub async fn game_dir_choose(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<GameDirInfo>, AppError> {
    if state.game_dir_from_env {
        return Err(AppError::new(
            "game_dir.locked",
            "开发模式下游戏目录由环境变量 MCL_GAME_DIR 指定，不能在这里改",
        ));
    }
    if any_game_running(&state) {
        return Err(AppError::new(
            "game_dir.busy",
            "游戏正在运行，请先退出游戏再换目录",
        ));
    }
    let Some(path) = pick(&app, Pick::Folder).await? else {
        return Ok(None);
    };
    let _files_turn = state
        .turns
        .try_take(&repair_key(&state.game()))
        .ok_or_else(repair_busy)?;
    // 先确认这个文件夹能写，免得之后下载到一半才失败
    let probe = path.join(".launcher-write-test");
    std::fs::create_dir_all(&path)
        .and_then(|()| std::fs::write(&probe, b"ok"))
        .and_then(|()| std::fs::remove_file(&probe))
        .map_err(|e| {
            AppError::new(
                "game_dir.not_writable",
                "这个文件夹不能写入，请换一个（比如 D 盘下新建一个）",
            )
            .with_detail(e)
        })?;
    crate::settings::update(&app, &state, |s| {
        s.game.directory = Some(path.display().to_string());
        Ok(())
    })?;
    let old_game = state.game();
    let game = GameDir::new(&path);
    migrate_instances(&game);
    state.set_game(game);
    tracing::info!(dir = %path.display(), "游戏目录已更换");
    // 新的游戏目录本来挂着的话，不再当别家的目录挂（失败只记日志：目录已经换好了）
    match crate::linked::forget_root(&state.linked, &old_game, &path) {
        Ok(Some(_)) => state.engine.set_external_roots(state.linked.root_paths()),
        Ok(None) => {}
        Err(error) => tracing::warn!(
            code = %error.code,
            message = %error.message,
            "没能把新的游戏目录从挂上的清单里去掉"
        ),
    }
    // 挂上的别家目录同步进新的游戏目录
    crate::linked::spawn_rescan(&app);
    Ok(Some(game_dir_info_of(&state)))
}

pub(crate) enum Pick {
    Folder,
    Modpack,
    /// 世界的背景图
    Image,
    /// 手动添加 Java
    Java,
    /// 挂上别家的 .minecraft
    GameRoot,
    /// 从别家启动器导入实例
    ForeignInstance,
}

/// 在后端弹出系统选择窗口（界面拿不到路径，只拿结果）
pub(crate) async fn pick(
    app: &AppHandle,
    kind: Pick,
) -> Result<Option<std::path::PathBuf>, AppError> {
    use tauri_plugin_dialog::DialogExt;
    let app = app.clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = app.dialog().file();
        if let Some(window) = app.get_webview_window(crate::window::MAIN_WINDOW) {
            dialog = dialog.set_parent(&window);
        }
        match kind {
            Pick::Folder => dialog
                .set_title("选择游戏目录（放版本、模组、存档的地方）")
                .blocking_pick_folder(),
            Pick::Modpack => dialog
                .set_title("选择要导入的整合包")
                .add_filter(
                    "整合包（Modrinth .mrpack、CurseForge .zip）",
                    &["mrpack", "zip"],
                )
                .blocking_pick_file(),
            Pick::Image => dialog
                .set_title("选择世界的背景图或动态视频")
                .add_filter(
                    "图片与动态视频（PNG、JPG、WebP、GIF、MP4、WebM）",
                    &["png", "jpg", "jpeg", "webp", "gif", "mp4", "webm"],
                )
                .blocking_pick_file(),
            Pick::Java => dialog
                .set_title("选择 Java（Java 文件夹里 bin 下面的 java.exe）")
                .add_filter("Java 程序（java.exe）", &["exe"])
                .blocking_pick_file(),
            Pick::GameRoot => dialog
                .set_title("选择别的启动器的 .minecraft 文件夹")
                .blocking_pick_folder(),
            Pick::ForeignInstance => dialog
                .set_title("选择别的启动器的实例文件夹（或者放实例的文件夹）")
                .blocking_pick_folder(),
        }
    })
    .await
    .map_err(|e| AppError::new("dialog.failed", "打开选择窗口失败").with_detail(e))?;
    picked
        .map(|p| p.into_path())
        .transpose()
        .map_err(|e| AppError::new("dialog.failed", "选中的路径无法使用").with_detail(e))
}
