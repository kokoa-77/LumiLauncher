//! 实例启动准备、预检、运行期会话与日志命令。

use std::sync::{Arc, Mutex};

use launcher_core::instance;
use launcher_core::jobs::{JobMeta, JobSource, ProgressUnit};
use launcher_core::launch::{
    GameEvent, GameState, LaunchOptions, LaunchOutcome, LaunchTimings, LogLevel, LogLine,
    MemoryChoice, PrepareContext, PrepareProgress, QuickPlay, QuickPlayRecord, RecordEnd,
    autocover, prepare, run_game,
};
use launcher_core::net::DownloadPriority;
use lumi_platform::winmem;
use tauri::{AppHandle, Manager, State};

use super::content::{instance_working, settle_before_launch};
use super::{
    LAUNCHER_NAME, LOG_FLUSH, content_of, downloader_for_job, load_instance, now, repair_busy,
    repair_key, report, report_loader,
};
use crate::error::AppError;
use crate::events::{GameLogBatch, SessionUpdated, emit};
use crate::records::{self, Recorder};
use crate::sessions::SessionSnapshot;
use crate::state::AppState;
use crate::turns::busy_error;

// ---------- 启动 ----------

pub(crate) struct LaunchRequest {
    pub instance_id: String,
    pub world: Option<String>,
    pub server: Option<String>,
    pub memory_mb: Option<u32>,
    pub record_quick_play: bool,
    pub link_play: bool,
}

fn build_launch_auth_blocked(request: &LaunchRequest) -> crate::events::LaunchAuthBlocked {
    crate::events::LaunchAuthBlocked {
        instance_id: request.instance_id.clone(),
        world: request.world.clone(),
        server_address: if request.link_play {
            None
        } else {
            request.server.clone()
        },
        memory_mb: request.memory_mb,
        link_play: request.link_play,
        code: String::new(),
        message: String::new(),
    }
}

/// 启动实例。`world` 是要直接进入的存档文件夹名，`server` 是要直接进入的服务器地址（两个都给时进存档）。
/// `memory_mb` 是「这次给多少内存」（启动前检查发现内存不够、用户选了这次少给一点时传），平时为空。
/// 准备过程是一个任务，游戏状态通过事件推送。
#[tauri::command]
#[specta::specta]
pub fn launch_start(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    world: Option<String>,
    server: Option<String>,
    memory_mb: Option<u32>,
) -> Result<(), AppError> {
    start_launch(
        app,
        &state,
        LaunchRequest {
            instance_id,
            world,
            server,
            memory_mb,
            record_quick_play: true,
            link_play: false,
        },
    )
}

pub(crate) fn start_launch(
    app: AppHandle,
    state: &AppState,
    request: LaunchRequest,
) -> Result<(), AppError> {
    let auth_blocked = build_launch_auth_blocked(&request);
    let LaunchRequest {
        instance_id,
        world,
        server,
        memory_mb,
        record_quick_play,
        link_play: _,
    } = request;
    let selection = crate::accounts::preflight(state)?;
    let instance = load_instance(state, &instance_id)?;
    let game = state.game();
    let directory = instance.game_dir(&game)?;
    let directory_key = crate::turns::directory_key(&directory);
    let files_turn = if instance.is_linked() {
        None
    } else {
        Some(
            state
                .turns
                .try_take(&repair_key(&game))
                .ok_or_else(repair_busy)?,
        )
    };
    let resolved_qp = resolve_quick_play(
        &instance.config.game_version,
        world,
        server,
        record_quick_play,
    );
    let quick_play = resolved_qp.launch;
    if state.sessions.running_in(&directory_key) {
        return Err(AppError::new(
            "launch.already_running",
            "同一个游戏目录已有实例在运行",
        ));
    }
    if instance_working(state, &instance_id, &directory) {
        return Err(AppError::new(
            "launch.instance_busy",
            format!(
                "「{}」所在的游戏目录有任务进行中，等做完再启动（任务中心里能看到进度）",
                instance.config.name
            ),
        ));
    }
    let turn = state.turns.try_take(&directory).ok_or_else(busy_error)?;
    // 启动前的准备不进下载历史（每次进游戏都有一条，太多）
    let job = state.jobs.start_with(
        format!("launch:{instance_id}"),
        format!("准备启动 {}", instance.config.name),
        ProgressUnit::Bytes,
        JobMeta {
            source: JobSource::Game,
            instance_id: Some(instance_id.clone()),
            transient: true,
            ..JobMeta::default()
        },
    )?;
    let Some(stop) = state.sessions.begin(&instance_id, directory_key, now()) else {
        return Err(AppError::new(
            "launch.already_running",
            "同一个游戏目录已有实例在运行",
        ));
    };
    if let Some(snapshot) = state
        .sessions
        .list()
        .into_iter()
        .find(|s| s.instance_id == instance_id)
    {
        emit(&app, SessionUpdated(snapshot));
    }
    let quick_play_record = resolved_qp.record;

    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let _turn = turn;
        // 共享文件锁拿到准备完成：这期间「修复游戏文件」进不来
        let mut files_turn = files_turn;
        let notify_auth = |error: &AppError| {
            if error.code.starts_with("auth.") && error.code != "auth.cancelled" {
                emit(
                    &app,
                    crate::events::LaunchAuthBlocked {
                        code: error.code.clone(),
                        message: error.message.clone(),
                        ..auth_blocked.clone()
                    },
                );
            }
        };
        // 这一次的完整记录：读模组列表要一点时间，放在后台，不拖慢点击
        let recorder = records::begin(&state, &instance, quick_play_record.clone());
        if let Some(record_id) = records::id(&recorder)
            && let Some(snapshot) = state.sessions.set_record(&instance_id, &record_id)
        {
            emit(&app, SessionUpdated(snapshot));
        }
        let settings = state.settings.get();
        let downloader = downloader_for_job(&state, DownloadPriority::Interactive, &job);
        let temp_root = game.root().join(".mcl-tmp");
        let cancel = job.cancel_token();
        let java_locator = state.java_locator();
        // 全局设置 + 这个实例自己的设置，没单独设的那组跟全局
        let resolved = instance::resolve(&settings.game, &instance.config.overrides);
        let hook_ctx = launcher_core::launch::hooks::HookContext {
            instance_id: instance.id.clone(),
            instance_name: instance.config.name.clone(),
            game_version: instance.config.game_version.clone(),
            loader: instance
                .config
                .loader
                .as_ref()
                .map(|l| format!("{} {}", l.kind.label(), l.version)),
            game_dir: directory.clone(),
        };
        let custom_title = launcher_core::launch::hooks::render_window_title(
            &resolved.custom_window_title,
            &hook_ctx,
            &selection.player_name,
        );
        let discord_enabled = settings.game.discord_rpc;
        let mut options = LaunchOptions::from_resolved(&resolved);
        let ui_lang = state.ui_language();
        options.default_language = settings
            .game
            .default_language
            .resolve(Some(ui_lang.as_str()))
            .map(str::to_owned);
        let memory = match memory_mb {
            Some(mb) => MemoryChoice::Manual(mb.clamp(512, 65536)),
            None => MemoryChoice::from_resolved(&resolved),
        };
        let verify_account = async || {
            job.set_step("核验 Java 版游玩权限");
            tokio::select! {
                _ = stop.cancelled() => Err(AppError::new("auth.cancelled", "已取消启动")),
                result = crate::accounts::ready(&app, &state, &selection, &cancel) => result,
            }
        };
        // 预检留下的模组清单（有就复用，没有就开始游戏时自己扫一份）
        let prior_inventory = state
            .mod_inventories
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&crate::turns::directory_key(&directory));
        let prepare_started = std::time::Instant::now();
        let prepared = async {
            let account = verify_account().await?;
            // 启动前钩子：非空时先执行，失败中止启动
            if !resolved.hooks.pre_launch.is_empty() {
                job.set_step("执行启动前钩子");
                launcher_core::launch::hooks::run_hook(&resolved.hooks.pre_launch, &hook_ctx)
                    .await
                    .map_err(|e| {
                        AppError::new("launch.hook_failed", format!("启动前钩子失败：{e}"))
                            .with_detail(e)
                    })?;
            }
            // 获取许可后才回滚未完成的内容操作和准备游戏文件。
            settle_before_launch(&state, &game, &instance, directory).await?;
            if let Some(QuickPlay::World(folder)) = &quick_play {
                crate::backups::before_play(&state, &job, &instance_id, folder).await;
            }
            // 启动前将本机共享同步库增量拉取到该实例（开启总开关且未脱离同步时生效）
            crate::sync::before_launch(&state, &instance).await;
            let prepare_account = async |account: &launcher_core::auth::LaunchAccount,
                                         quick_play| {
                let ctx = PrepareContext {
                    game: &game,
                    client: &state.http_client(),
                    downloader: &downloader,
                    temp_root: &temp_root,
                    cancel: &cancel,
                    account,
                    java: &java_locator,
                    memory,
                    options: &options,
                    launcher_name: LAUNCHER_NAME,
                    launcher_version: env!("CARGO_PKG_VERSION"),
                    prior_mod_inventory: prior_inventory.as_deref(),
                };
                prepare(&ctx, &instance_id, quick_play, |progress| match progress {
                    PrepareProgress::Loader(loader) => report_loader(&job, &loader),
                    PrepareProgress::Files(_, files) => report(&job, "检查游戏文件", &files),
                    PrepareProgress::Java(java) => report(&job, "下载 Java", &java),
                })
                .await
            };
            match prepare_account(&account, quick_play.clone()).await {
                Err(launcher_core::launch::LaunchError::Authorization(
                    launcher_core::auth::LaunchAuthorizationError::Expired,
                )) => {
                    let refreshed = verify_account().await?;
                    prepare_account(&refreshed, quick_play)
                        .await
                        .map_err(|e| state.capture_app_error(&job, "检查游戏文件", e))
                }
                result => result.map_err(|e| state.capture_app_error(&job, "检查游戏文件", e)),
            }
        }
        .await;
        let prepare_ms = u32::try_from(prepare_started.elapsed().as_millis()).unwrap_or(u32::MAX);
        let prepared = match prepared {
            Ok(prepared) => {
                job.succeed();
                drop(files_turn.take());
                prepared
            }
            Err(error) => {
                notify_auth(&error);
                records::with(&recorder, |writer| writer.set_failure_code(&error.code));
                let failed_record = records::finish(
                    &app,
                    &recorder,
                    &instance_id,
                    RecordEnd {
                        ended_at: 0.0,
                        outcome: LaunchOutcome::Failed,
                        exit_code: None,
                        reached_world: false,
                        reached_main_menu: false,
                        error: Some(error.message.clone()),
                        crash_report: None,
                        timings: Some(LaunchTimings {
                            prepare_ms: Some(prepare_ms),
                            ..Default::default()
                        }),
                        log_warnings: Vec::new(),
                    },
                    None,
                );
                crate::telemetry::record_launch_outcome(
                    &state,
                    &instance,
                    &hook_ctx.game_dir,
                    &resolved,
                    0,
                    prepare_ms,
                    quick_play_record.as_ref(),
                    failed_record.as_ref(),
                    None,
                    Some(&error),
                    0,
                );
                if error.code != "auth.cancelled" && error.code != "jobs.cancelled" {
                    state.telemetry.record_error(
                        "backend_cmd",
                        "launch_start",
                        &error.code,
                        &error.message,
                    );
                }
                if let Some(snapshot) = state.sessions.fail(&instance_id, error.message.clone()) {
                    emit(&app, SessionUpdated(snapshot));
                }
                state.finish_failed_job(job, error.message);
                return;
            }
        };
        records::with(&recorder, |w| {
            w.set_launch(
                prepared.java(),
                prepared.java_version(),
                prepared.memory_mb(),
            );
            w.set_prepared_meta(
                prepared.auxiliary_loaders().to_vec(),
                prepared.redacted_jvm_args().to_vec(),
                prepared.classpath_summary().cloned(),
            );
        });
        crate::system::prefer_gpu(&state, prepared.java());
        tracing::info!(
            instance = %instance_id,
            java = %prepared.java_version(),
            memory_mb = prepared.memory_mb(),
            "开始启动游戏"
        );

        // 日志攒一小批再推给界面
        let pending: Arc<Mutex<Vec<LogLine>>> = Arc::default();
        let flusher = {
            let pending = pending.clone();
            let app = app.clone();
            let instance_id = instance_id.clone();
            let recorder = recorder.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(LOG_FLUSH).await;
                    flush_logs(&app, &instance_id, &pending, &recorder);
                }
            })
        };

        // 这次有没有进过世界（「永不玩坏」：进过世界并且正常退出，才算这个状态能玩）
        let reached_world = std::sync::atomic::AtomicBool::new(false);
        let reached_main_menu = std::sync::atomic::AtomicBool::new(false);
        // 真实进程拉起时间戳（排除资源补全与加载器解压耗时，供游玩时长统计使用）
        let play_started_ms = std::sync::atomic::AtomicU64::new(0);
        // 这次从什么时候开始玩（自动备份按它找这次玩过的世界）
        let started_ms = launcher_core::now_millis();
        let mut spawn_instant: Option<std::time::Instant> = None;
        let mut spawn_to_window_ms: Option<u32> = None;
        let mut spawn_to_menu_ms: Option<u32> = None;
        let mut spawn_to_world_ms: Option<u32> = None;
        // 自动封面：进程起来后开始跟着游戏状态截图，游戏结束时发送端一丢就停
        let (cover_state, cover_watch) = tokio::sync::watch::channel(GameState::Starting);
        let mut cover_watch = Some(cover_watch);
        let mut game_pid: Option<u32> = None;
        let mut was_playable = false;
        let mut maximized_once = false;
        let should_maximize = resolved.window.mode == launcher_core::config::WindowMode::Maximized;
        let mut release_id = None;
        let mut minimized_by_launch = false;
        // Discord 活动状态（默认关闭，纯本地管道，未运行 Discord 时静默跳过）
        let discord_task = if discord_enabled {
            let name = hook_ctx.instance_name.clone();
            let ver = hook_ctx.game_version.clone();
            let loader = hook_ctx.loader.clone();
            Some(tauri::async_runtime::spawn_blocking(move || {
                launcher_core::launch::discord::DiscordSession::connect(
                    &name,
                    &ver,
                    loader.as_deref(),
                )
            }))
        } else {
            None
        };
        let result = run_game(&prepared, &stop, |event| match event {
            GameEvent::Spawned(pid) => {
                play_started_ms.store(
                    launcher_core::now_millis(),
                    std::sync::atomic::Ordering::Relaxed,
                );
                spawn_instant.get_or_insert_with(std::time::Instant::now);
                game_pid = Some(pid);
                if let Some(watch) = cover_watch.take() {
                    let app = app.clone();
                    tauri::async_runtime::spawn(autocover::run(
                        prepared.game_dir().to_path_buf(),
                        pid,
                        watch,
                        move || {
                            let s = app.state::<AppState>().settings.get();
                            autocover::CaptureSettings {
                                auto_cover: s.appearance.auto_cover,
                                album_enabled: s.appearance.auto_cover && s.worlds.album_enabled,
                            }
                        },
                    ));
                }
            }
            GameEvent::Log(line) => {
                state.link.observe_game_log(&instance_id, &line.message);
                pending.lock().unwrap_or_else(|e| e.into_inner()).push(line);
            }
            GameEvent::State(game_state) => {
                state.link.observe_game_state(&instance_id, &game_state);
                cover_state.send_replace(game_state.clone());
                // 自定义游戏窗口标题：游戏窗口出现与进入主菜单时更新一次标题
                if let (Some(pid), Some(title)) = (game_pid, custom_title.as_ref())
                    && matches!(
                        game_state,
                        GameState::Loading | GameState::MainMenu | GameState::InWorld
                    )
                {
                    let title = title.clone();
                    tauri::async_runtime::spawn_blocking(move || {
                        let _ = winmem::set_process_window_title(pid, &title);
                    });
                }
                // 启动时最大化游戏窗口：窗口就绪后仅执行一次，绝不干扰玩家后续手动调整
                if should_maximize
                    && !maximized_once
                    && let Some(pid) = game_pid
                    && matches!(
                        game_state,
                        GameState::Loading | GameState::MainMenu | GameState::InWorld
                    )
                {
                    maximized_once = true;
                    tauri::async_runtime::spawn_blocking(move || {
                        let _ = winmem::maximize_process_window(pid);
                    });
                }
                if matches!(game_state, GameState::MainMenu | GameState::InWorld)
                    && !std::mem::replace(&mut was_playable, true)
                {
                    match state.settings.get().game.after_launch {
                        launcher_core::config::AfterLaunchBehavior::Keep => {
                            crate::window::set_webview_low_memory(&app, true);
                            crate::window::schedule_idle_shrink(&app, false);
                        }
                        launcher_core::config::AfterLaunchBehavior::Minimize => {
                            minimized_by_launch = true;
                            crate::window::minimize_main(&app);
                        }
                        launcher_core::config::AfterLaunchBehavior::Release => {
                            let id = crate::window::next_release_id();
                            release_id = Some(id);
                            crate::window::release_main(&app, id);
                        }
                    }
                }
                if matches!(
                    game_state,
                    GameState::Loading | GameState::MainMenu | GameState::InWorld
                ) && spawn_to_window_ms.is_none()
                    && let Some(t) = spawn_instant
                {
                    spawn_to_window_ms =
                        Some(u32::try_from(t.elapsed().as_millis()).unwrap_or(u32::MAX));
                }
                if matches!(game_state, GameState::MainMenu | GameState::InWorld) {
                    reached_main_menu.store(true, std::sync::atomic::Ordering::Relaxed);
                    records::with(&recorder, |w| w.mark_reached_main_menu());
                    if spawn_to_menu_ms.is_none()
                        && let Some(t) = spawn_instant
                    {
                        spawn_to_menu_ms =
                            Some(u32::try_from(t.elapsed().as_millis()).unwrap_or(u32::MAX));
                    }
                }
                if game_state == GameState::InWorld {
                    reached_world.store(true, std::sync::atomic::Ordering::Relaxed);
                    records::with(&recorder, |w| w.mark_reached_world());
                    if spawn_to_world_ms.is_none()
                        && let Some(t) = spawn_instant
                    {
                        spawn_to_world_ms =
                            Some(u32::try_from(t.elapsed().as_millis()).unwrap_or(u32::MAX));
                    }
                }
                if let Some(snapshot) = state.sessions.set_state(&instance_id, game_state) {
                    emit(&app, SessionUpdated(snapshot));
                }
            }
        })
        .await;
        state.link.observe_game_exit(&instance_id);
        if let Some(task) = discord_task
            && let Ok(Some(session)) = task.await
        {
            let _ = tauri::async_runtime::spawn_blocking(move || session.clear()).await;
        }
        drop(cover_state);
        flusher.abort();
        crate::window::set_webview_low_memory(&app, false);
        flush_logs(&app, &instance_id, &pending, &recorder);
        let reached = reached_world.load(std::sync::atomic::Ordering::Relaxed);
        let reached_menu = reached_main_menu.load(std::sync::atomic::Ordering::Relaxed);
        if let Err(error) = &result {
            let code = match error {
                launcher_core::launch::LaunchError::Authorization(_) => "auth.account_changed",
                launcher_core::launch::LaunchError::Parameters(_) => "launch.auth_parameters",
                _ => "launch.failed",
            };
            records::with(&recorder, |writer| writer.set_failure_code(code));
        }
        let actual_play_start = play_started_ms.load(std::sync::atomic::Ordering::Relaxed) as f64;
        let timings = LaunchTimings {
            prepare_ms: Some(prepare_ms),
            spawn_to_window_ms,
            spawn_to_menu_ms,
            spawn_to_world_ms,
        };
        let finished_record = records::finish(
            &app,
            &recorder,
            &instance_id,
            record_end(
                &result,
                stop.is_cancelled(),
                reached,
                reached_menu,
                Some(timings),
            ),
            Some(&prepared),
        );
        let mut play_duration_secs = 0_u32;
        if let Some(done) = finished_record.as_ref()
            && done.outcome != LaunchOutcome::Failed
            && actual_play_start > 0.0
            && let Some(ended_at) = done.ended_at
            && ended_at > actual_play_start
        {
            play_duration_secs =
                ((ended_at - actual_play_start) / 1000.0).min(f64::from(u32::MAX)) as u32;
            let world_folder = match &done.quick_play {
                Some(launcher_core::launch::QuickPlayRecord::World { folder }) => {
                    Some(folder.clone())
                }
                _ => None,
            };
            launcher_core::launch::stats::append_session(
                state.game().root(),
                launcher_core::launch::stats::PlaySessionRecord {
                    instance_id: instance_id.clone(),
                    instance_name: hook_ctx.instance_name.clone(),
                    world: world_folder,
                    started_at_ms: actual_play_start,
                    ended_at_ms: ended_at,
                    duration_secs: (ended_at - actual_play_start) / 1000.0,
                },
            );
        }
        let telemetry_err = result.as_ref().err().map(|err| {
            let code = match err {
                launcher_core::launch::LaunchError::Authorization(_) => "auth.account_changed",
                launcher_core::launch::LaunchError::Parameters(_) => "launch.auth_parameters",
                _ => "launch.failed",
            };
            AppError::new(code, err.to_string())
        });
        crate::telemetry::record_launch_outcome(
            &state,
            &instance,
            &hook_ctx.game_dir,
            &resolved,
            0,
            prepare_ms,
            quick_play_record.as_ref(),
            finished_record.as_ref(),
            Some(&prepared),
            telemetry_err.as_ref(),
            play_duration_secs,
        );
        if let Some(id) = release_id {
            crate::window::game_finished(&app, id);
        } else if minimized_by_launch || state.settings.get().game.refocus_on_exit {
            crate::window::open_main(&app);
        }
        // 退出后钩子：异步运行，失败仅记日志不阻塞退出收尾
        if !resolved.hooks.post_exit.is_empty() {
            let cmd = resolved.hooks.post_exit.clone();
            let ctx = hook_ctx.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = launcher_core::launch::hooks::run_hook(&cmd, &ctx).await {
                    tracing::warn!(%error, "退出后钩子执行失败");
                }
            });
        }
        match result {
            // 正常退出：把该实例改动的按键/设置与服务器增量回写共享库（即使只在主菜单改过设置也回写）
            Ok(GameState::Exited { code: Some(0) }) => {
                crate::sync::after_exit(&state, &instance_id).await;
                if reached_world.load(std::sync::atomic::Ordering::Relaxed) {
                    if launcher_core::launch::bisect::get_session(&hook_ctx.game_dir).is_some() {
                        tracing::info!(
                            instance = %instance_id,
                            "二分排错进行中，跳过写入健康快照，防止残缺模组集合覆盖原始状态"
                        );
                    } else {
                        // 进过世界、正常退出：把现在的模组等内容记成「上次能玩的状态」，以后改坏了能一键回来
                        match content_of(&state, &instance_id) {
                            Ok(content) => {
                                if let Err(error) = content.mark_good().await {
                                    tracing::warn!(%error, "记下能玩的状态失败");
                                }
                            }
                            Err(error) => {
                                tracing::warn!(error = %error.message, "记下能玩的状态失败")
                            }
                        }
                    }
                    // 自动备份这次玩过的世界（设置里开着时）
                    crate::backups::after_game(&app, &instance_id, started_ms);
                }
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "启动未完成");
                let error = AppError::from(error);
                notify_auth(&error);
                if let Some(snapshot) = state.sessions.fail(&instance_id, error.message) {
                    emit(&app, SessionUpdated(snapshot));
                }
            }
        }
    });
    Ok(())
}

/// 游戏结束时这一次记录的结局（统一走 `lumi_launch::resolve_outcome` 单一真相映射）
fn record_end(
    result: &Result<GameState, launcher_core::launch::LaunchError>,
    stopped: bool,
    reached_world: bool,
    reached_main_menu: bool,
    timings: Option<LaunchTimings>,
) -> RecordEnd {
    let (outcome, exit_code, crash_report, error) = match result {
        Ok(state) => {
            let outcome = launcher_core::launch::resolve_outcome(state, stopped);
            let (exit_code, crash_report) = match state {
                GameState::Crashed { code, crash_report } => (*code, crash_report.clone()),
                GameState::Exited { code } => (*code, None),
                _ => (None, None),
            };
            (outcome, exit_code, crash_report, None)
        }
        Err(error) => (LaunchOutcome::Failed, None, None, Some(error.to_string())),
    };
    RecordEnd {
        ended_at: 0.0,
        outcome,
        exit_code,
        reached_world,
        reached_main_menu,
        error,
        crash_report,
        timings,
        log_warnings: Vec::new(),
    }
}

/// 单次 150ms 推送给前端的实时日志上限，避免极端刷屏模组卡死 WebView IPC。
const MAX_IPC_LOG_BATCH: usize = 200;

fn cap_ipc_log_batch(lines: Vec<LogLine>, max: usize) -> Vec<LogLine> {
    if max == 0 || lines.len() <= max {
        return lines;
    }
    let keep = max - 1;
    let dropped = lines.len() - keep;
    let mut capped = Vec::with_capacity(max);
    capped.push(LogLine {
        level: LogLevel::Warn,
        thread: Some("Lumi".to_owned()),
        message: format!("日志输出过快，本次界面刷新省略了 {dropped} 条（完整输出已写入日志文件）"),
    });
    capped.extend(lines.into_iter().skip(dropped));
    capped
}

fn flush_logs(
    app: &AppHandle,
    instance_id: &str,
    pending: &Mutex<Vec<LogLine>>,
    recorder: &Recorder,
) {
    let lines = std::mem::take(&mut *pending.lock().unwrap_or_else(|e| e.into_inner()));
    if lines.is_empty() {
        return;
    }
    records::append(recorder, &lines);
    let ipc_lines = cap_ipc_log_batch(lines, MAX_IPC_LOG_BATCH);
    app.state::<AppState>()
        .sessions
        .push_logs(instance_id, &ipc_lines);
    emit(
        app,
        GameLogBatch {
            instance_id: instance_id.to_owned(),
            lines: ipc_lines,
        },
    );
}

fn resolve_preflight_java_major(
    pinned_java_id: Option<&str>,
    installs: &[launcher_core::java::JavaInstall],
    base_req: u32,
) -> Option<u32> {
    match pinned_java_id {
        Some(id) => installs
            .iter()
            .find(|install| install.id() == id)
            .map(|install| install.major),
        // 未手动固定 Java 时，只检查能通过 `java::select` 自动选中的目标主版本；
        // 若本机暂缺所需版本，实际启动会自动下载对应 Java，严禁拿首条无关高版本（如 Java 26）替代预检。
        None => launcher_core::java::select(installs, base_req).map(|j| j.major),
    }
}

/// 启动前极速本地预检：只读本地元信息，拦截高确定性必崩问题和手动 Java 错配。
#[tauri::command]
#[specta::specta]
pub async fn launch_preflight(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<launcher_core::launch::preflight::PreflightReport, AppError> {
    let game = state.game();
    let instance = load_instance(&state, &instance_id)?;
    let settings = state.settings.get();
    let resolved = instance::resolve(&settings.game, &instance.config.overrides);
    let pinned_java_id = resolved.java_id.clone();
    let locator = state.java_locator();
    let report = tauri::async_runtime::spawn_blocking(move || {
        let installs = locator.scan();
        let instance_dir = instance.game_dir(&game).ok();
        let resolved_version = launcher_core::meta::resolve(&instance.version_id(), |id| {
            let path = instance
                .files(&game)
                .version_json(id)
                .map_err(|_| launcher_core::meta::MetaError::InvalidId(id.to_owned()))?;
            let bytes = std::fs::read(&path)
                .map_err(|_| launcher_core::meta::MetaError::InvalidId(id.to_owned()))?;
            launcher_core::meta::VersionJson::parse(id, &bytes)
        })
        .ok()
        .map(|ver| {
            if let Some(dir) = instance_dir.as_deref()
                && let Ok(Some(bundle)) = launcher_core::meta::patches::load_for_instance(dir)
                && let Ok(patched) = launcher_core::meta::patches::apply(ver.clone(), &bundle, dir)
            {
                patched
            } else {
                ver
            }
        });
        let base_req = resolved_version
            .as_ref()
            .map(|v| {
                v.effective_java_range()
                    .min_major()
                    .unwrap_or_else(|| v.required_java())
            })
            .unwrap_or(21);
        let selected_major =
            resolve_preflight_java_major(pinned_java_id.as_deref(), &installs, base_req);
        // 预检和随后的开始游戏共用一份模组清单：jar 在这里打开一遍，开始游戏时文件没变就直接复用
        let inventory = instance.game_dir(&game).ok().map(|dir| {
            let inventory = std::sync::Arc::new(
                launcher_core::content::mod_scan::ModInventory::scan(&dir, &instance.config),
            );
            (dir, inventory)
        });
        let report = match &inventory {
            Some((_, inventory)) => launcher_core::launch::preflight::check_with(
                &game,
                &instance,
                selected_major,
                inventory,
            ),
            None => launcher_core::launch::preflight::check(&game, &instance, selected_major),
        };
        (report, inventory)
    })
    .await
    .map_err(|e| AppError::new("launch.failed", "启动前检查失败").with_detail(e))?;
    let (report, inventory) = report;
    if let Some((dir, inventory)) = inventory {
        state
            .mod_inventories
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(crate::turns::directory_key(&dir), inventory);
    }
    if !report.issues.is_empty() {
        tracing::info!(
            instance = %instance_id,
            checked_mods = report.checked_mods,
            issues = report.issues.len(),
            elapsed_ms = report.elapsed_ms,
            "启动前预检发现风险项"
        );
    }
    Ok(report)
}

/// 结束游戏（强制）。返回游戏是否在运行。
#[tauri::command]
#[specta::specta]
pub fn launch_stop(state: State<'_, AppState>, instance_id: String) -> bool {
    state.sessions.stop(&instance_id)
}

#[tauri::command]
#[specta::specta]
pub fn launch_sessions(state: State<'_, AppState>) -> Vec<SessionSnapshot> {
    state.sessions.list()
}

/// 某个实例最近一次运行的日志（最多 5000 行）
#[tauri::command]
#[specta::specta]
pub fn launch_log(state: State<'_, AppState>, instance_id: String) -> Vec<LogLine> {
    state.sessions.log(&instance_id)
}

#[derive(Debug, PartialEq, Eq)]
struct ResolvedQuickPlay {
    launch: Option<QuickPlay>,
    record: Option<QuickPlayRecord>,
}

fn resolve_quick_play(
    game_version: &str,
    world: Option<String>,
    server: Option<String>,
    record_quick_play: bool,
) -> ResolvedQuickPlay {
    let launch = match world {
        Some(folder) => launcher_core::saves::supports_quick_play(game_version)
            .then_some(QuickPlay::World(folder)),
        None => server
            .map(|addr| addr.trim().to_owned())
            .filter(|addr| !addr.is_empty())
            .filter(|_| launcher_core::saves::supports_server_quick_play(game_version))
            .map(QuickPlay::Server),
    };
    let record = if record_quick_play {
        launch.as_ref().map(QuickPlayRecord::from)
    } else {
        None
    };
    ResolvedQuickPlay { launch, record }
}

#[cfg(test)]
mod tests {
    use super::resolve_preflight_java_major;
    use launcher_core::java::{JavaArch, JavaInstall, JavaOrigin};
    use std::path::PathBuf;

    fn fake_java(home: &str, version: &str, major: u32) -> JavaInstall {
        JavaInstall {
            home: PathBuf::from(home),
            executable: PathBuf::from(home).join("bin/java"),
            version: version.to_owned(),
            major,
            is_64bit: true,
            arch: JavaArch::X64,
            origin: JavaOrigin::System,
            vendor: Some("Adoptium".to_owned()),
        }
    }

    #[test]
    fn auto_java_missing_required_does_not_pick_unrelated_java_26() {
        let installs = vec![fake_java("/opt/jdk-26", "26.0.2", 26)];
        assert_eq!(resolve_preflight_java_major(None, &installs, 21), None);
    }

    #[test]
    fn auto_java_with_matching_java_21_selects_21() {
        let installs = vec![
            fake_java("/opt/jdk-26", "26.0.2", 26),
            fake_java("/opt/jdk-21", "21.0.7", 21),
        ];
        assert_eq!(resolve_preflight_java_major(None, &installs, 21), Some(21));
    }

    #[test]
    fn pinned_java_26_is_reported_for_preflight() {
        let j26 = fake_java("/opt/jdk-26", "26.0.2", 26);
        let j26_id = j26.id();
        let installs = vec![j26, fake_java("/opt/jdk-21", "21.0.7", 21)];
        assert_eq!(
            resolve_preflight_java_major(Some(&j26_id), &installs, 21),
            Some(26)
        );
    }

    #[test]
    fn guards_server_quick_play_and_omits_ephemeral_link_records() {
        let recorded =
            super::resolve_quick_play("1.12.2", None, Some(" 127.0.0.1:25565 ".into()), true);
        assert_eq!(
            recorded.launch,
            Some(launcher_core::launch::QuickPlay::Server(
                "127.0.0.1:25565".into()
            ))
        );
        assert_eq!(
            recorded.record,
            Some(launcher_core::launch::QuickPlayRecord::Server {
                address: "127.0.0.1:25565".into()
            })
        );

        // 1.21.1 与 1.12.2 联机临时回环服：启动仍直连，但记录永不保存该地址
        for ver in ["1.21.1", "1.12.2"] {
            let ephemeral =
                super::resolve_quick_play(ver, None, Some(" 127.0.0.1:45678 ".into()), false);
            assert_eq!(
                ephemeral.launch,
                Some(launcher_core::launch::QuickPlay::Server(
                    "127.0.0.1:45678".into()
                ))
            );
            assert_eq!(ephemeral.record, None);
        }

        assert_eq!(
            super::resolve_quick_play("1.7.1", None, Some("127.0.0.1:25565".into()), true).launch,
            None
        );
        assert_eq!(
            super::resolve_quick_play("1.21.1", None, Some("   ".into()), true).launch,
            None
        );
    }

    #[test]
    fn ephemeral_link_launch_writes_null_quick_play_on_disk() {
        use launcher_core::launch::{LaunchOutcome, LaunchRecord, RecordEnd, RecordWriter, record};

        let dir = tempfile::tempdir().expect("创建临时目录");
        let resolved =
            super::resolve_quick_play("1.21.1", None, Some("127.0.0.1:45678".into()), false);
        assert!(resolved.launch.is_some());
        assert!(resolved.record.is_none());

        let started = LaunchRecord::start(
            1_700_000_000_000.0,
            "1.21.1".to_owned(),
            None,
            resolved.record,
            &[],
        );
        let writer = RecordWriter::begin(dir.path(), started).expect("初始化启动记录");
        let id = writer.id().to_owned();
        let _done = writer.finish(RecordEnd {
            ended_at: 1_700_000_005_000.0,
            outcome: LaunchOutcome::Exited,
            exit_code: Some(0),
            reached_world: true,
            reached_main_menu: true,
            error: None,
            crash_report: None,
            timings: None,
            log_warnings: Vec::new(),
        });

        let json_path = record::records_dir(dir.path()).join(format!("{id}.json"));
        let raw = std::fs::read_to_string(&json_path).expect("读取启动记录 JSON");
        let parsed: serde_json::Value = serde_json::from_str(&raw).expect("解析启动记录 JSON");
        assert!(parsed["quickPlay"].is_null());
        assert!(!raw.contains("127.0.0.1:45678"));
    }

    #[test]
    fn link_play_auth_blocked_payload_redacts_ephemeral_loopback_address() {
        let normal = super::build_launch_auth_blocked(&super::LaunchRequest {
            instance_id: "inst-1".to_owned(),
            world: None,
            server: Some("play.lumi.example".to_owned()),
            memory_mb: Some(4096),
            record_quick_play: true,
            link_play: false,
        });
        assert!(!normal.link_play);
        assert_eq!(normal.server_address.as_deref(), Some("play.lumi.example"));

        let link = super::build_launch_auth_blocked(&super::LaunchRequest {
            instance_id: "inst-1".to_owned(),
            world: None,
            server: Some("127.0.0.1:45678".to_owned()),
            memory_mb: Some(4096),
            record_quick_play: false,
            link_play: true,
        });
        assert!(link.link_play);
        assert_eq!(link.server_address, None);
        assert_eq!(link.memory_mb, Some(4096));
    }

    #[test]
    fn cap_ipc_log_batch_keeps_tail_and_reports_dropped_count() {
        let make = |i: usize| super::LogLine {
            level: super::LogLevel::Info,
            thread: Some("main".to_owned()),
            message: format!("line-{i}"),
        };
        let small: Vec<_> = (0..5).map(make).collect();
        assert_eq!(super::cap_ipc_log_batch(small.clone(), 5).len(), 5);
        assert_eq!(super::cap_ipc_log_batch(small, 10)[0].message, "line-0");

        let burst: Vec<_> = (0..250).map(make).collect();
        let capped = super::cap_ipc_log_batch(burst, 200);
        assert_eq!(capped.len(), 200);
        assert_eq!(capped[0].level, super::LogLevel::Warn);
        assert!(capped[0].message.contains("51"), "{}", capped[0].message);
        assert_eq!(capped[1].message, "line-51");
        assert_eq!(capped[199].message, "line-249");
    }
}
