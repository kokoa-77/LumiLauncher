//! 主窗口：无边框 + 透明。Windows 11 上加云母（Mica）背景，Windows 10 用实心背景。
//! 窗口一开始是隐藏的，等前端第一帧画好调用 `app_ready` 再显示，避免白屏；
//! 如果前端迟迟没报告（比如脚本加载失败），超时后强制显示，并记一条警告方便排查。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use lumi_platform::winmem;
use serde::Serialize;
use tauri::menu::{Menu, MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_window_state::{AppHandleExt, StateFlags};

use crate::state::AppState;
use crate::window_lifecycle::{Lifecycle, OpenAction};

pub const MAIN_WINDOW: &str = "main";
const MAIN_TRAY: &str = "lumi-tray";
const SHOW_FALLBACK: Duration = Duration::from_secs(5);
/// 隐藏到托盘后超过该时长仍未唤起且无活跃前端弹窗，自动释放 WebView2 进程树（内存降至 ~15–35 MB）
const TRAY_AUTO_RELEASE_DELAY: Duration = Duration::from_secs(30);
static FORCE_EXIT: AtomicBool = AtomicBool::new(false);
static TRAY_HIDE_GEN: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub struct MainWindow(Mutex<Lifecycle>);

impl MainWindow {
    fn lock(&self) -> MutexGuard<'_, Lifecycle> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub fn saved_state_flags() -> StateFlags {
    StateFlags::all().difference(StateFlags::VISIBLE)
}

pub fn next_release_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub enum Backdrop {
    /// Windows 11 云母（透明圆角窗口方案下停用，保留枚举项以兼容前端类型）
    #[expect(dead_code, reason = "保留给前端 Backdrop 类型与兼容判断")]
    Mica,
    /// 实心背景
    Solid,
}

pub fn apply_backdrop(_window: &WebviewWindow) -> Backdrop {
    // 透明无边框 WebView2 容器负责外圆角与边缘渲染，不启用会覆盖出 8px 系统方框的 DWM Mica
    Backdrop::Solid
}

/// 任务栏点击触发的「播完淡出再最小化」请求的代号：0 表示没有进行中的请求。
///
/// 兜底计时器只处理自己那一次请求。期间用户再点一次任务栏（取消）、前端已经完成最小化、
/// 或者窗口已经被还原，代号都会变，兜底就什么都不做——不再把刚还原的窗口又缩回去。
static PENDING_MINIMIZE: AtomicU64 = AtomicU64::new(0);
static MINIMIZE_GENERATION: AtomicU64 = AtomicU64::new(0);

#[cfg_attr(not(windows), allow(dead_code))]
/// 任务栏又点了一次：淡出还没播完就是「取消」（前端同时会原路淡回），否则开始一次新的请求。
/// 返回需要兜底的代号；取消时返回 `None`。
fn begin_or_cancel_minimize() -> Option<u64> {
    if PENDING_MINIMIZE.swap(0, Ordering::SeqCst) != 0 {
        return None;
    }
    let generation = MINIMIZE_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    PENDING_MINIMIZE.store(generation, Ordering::SeqCst);
    Some(generation)
}

/// 最小化已完成或窗口已还原：作废进行中的请求。
fn settle_minimize() {
    PENDING_MINIMIZE.store(0, Ordering::SeqCst);
}

/// 关闭系统默认最小化/放大动画，并接管任务栏图标点击与还原通知。
pub fn install_smooth_transitions(handle: &AppHandle, window: &WebviewWindow) {
    #[cfg(windows)]
    {
        let Ok(hwnd) = window.hwnd() else {
            return;
        };
        let raw = hwnd.0 as isize;
        let min_handle = handle.clone();
        let on_minimize_request = Arc::new(move || {
            // 前端收到后自己判断：淡出途中再收到一次就原路淡回（和这里的「取消」一致）
            let generation = begin_or_cancel_minimize();
            crate::events::emit(&min_handle, crate::events::WindowMinimizeRequested);
            let Some(generation) = generation else {
                return;
            };
            // 兜底：界面卡住没回应时，600ms 后直接最小化；只认自己这一次请求
            let fallback_handle = min_handle.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(600)).await;
                if PENDING_MINIMIZE.load(Ordering::SeqCst) != generation {
                    return;
                }
                on_main_thread(&fallback_handle, move |app| {
                    if PENDING_MINIMIZE.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    settle_minimize();
                    if let Some(win) = app.get_webview_window(MAIN_WINDOW)
                        && let Ok(current) = win.hwnd()
                    {
                        let current_raw = current.0 as isize;
                        if !winmem::is_window_minimized(current_raw) {
                            tracing::warn!("界面没有回应最小化请求，直接最小化");
                            winmem::minimize_window_immediate(current_raw);
                        }
                    }
                });
            });
        });
        let minimized_handle = handle.clone();
        let on_minimized = Arc::new(move || {
            settle_minimize();
            tracing::debug!("主窗口已进入最小化状态");
            crate::events::emit(&minimized_handle, crate::events::WindowMinimized);
        });
        let restore_handle = handle.clone();
        let on_restore = Arc::new(move || {
            settle_minimize();
            set_webview_hibernated(&restore_handle, false);
            tracing::debug!("主窗口从最小化恢复");
            crate::events::emit(&restore_handle, crate::events::WindowRestored);
        });
        if !winmem::install_smooth_window_transitions(
            raw,
            on_minimize_request,
            on_minimized,
            on_restore,
        ) {
            tracing::warn!("挂载窗口平滑过渡子类化失败");
        }
    }
    #[cfg(not(windows))]
    {
        drop((handle, window));
    }
}

/// 切换 WebView2 内存目标级别（游戏中保持窗口态可设 `low = true` 压降内存）。
pub fn set_webview_low_memory(handle: &AppHandle, low: bool) {
    #[cfg(windows)]
    {
        on_main_thread(handle, move |app| {
            let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
                return;
            };
            if let Err(err) = window.with_webview(move |wv| {
                winmem::webview_set_low_memory(&wv.controller(), low);
            }) {
                tracing::debug!(%err, low, "failed to toggle webview low memory mode");
            }
        });
    }
    #[cfg(not(windows))]
    {
        drop((handle, low));
    }
}

/// 一级休眠 / 立即唤醒：最小化或隐藏托盘时同时切 `LOW` 内存级别并 `TrySuspend`；恢复时先 `Resume` 再回 `NORMAL`。
pub fn set_webview_hibernated(handle: &AppHandle, hibernated: bool) {
    #[cfg(windows)]
    {
        on_main_thread(handle, move |app| {
            let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
                return;
            };
            if let Err(err) = window.with_webview(move |wv| {
                let controller = wv.controller();
                if hibernated {
                    winmem::webview_set_low_memory(&controller, true);
                    winmem::webview_set_suspended(&controller, true);
                } else {
                    winmem::webview_set_suspended(&controller, false);
                    winmem::webview_set_low_memory(&controller, false);
                }
            }) {
                tracing::debug!(%err, hibernated, "failed to toggle webview hibernation");
            }
        });
    }
    #[cfg(not(windows))]
    {
        drop((handle, hibernated));
    }
}

/// 前端播完柔和渐变虚化淡出后，执行零 DWM 缩小的最终最小化，并触发轻度内存收缩与 WebView2 一级休眠。
pub fn finish_minimize(handle: &AppHandle) {
    settle_minimize();
    let Some(window) = handle.get_webview_window(MAIN_WINDOW) else {
        return;
    };
    let minimized = {
        #[cfg(windows)]
        {
            window
                .hwnd()
                .ok()
                .is_some_and(|hwnd| winmem::minimize_window_immediate(hwnd.0 as isize))
        }
        #[cfg(not(windows))]
        {
            false
        }
    };
    if !minimized && let Err(error) = window.minimize() {
        tracing::warn!(%error, "最终最小化主窗口失败");
    }
    set_webview_hibernated(handle, true);
    schedule_idle_shrink(handle, false);
}

/// 隐藏到系统托盘（一级休眠立即挂起 WebView2 并收缩 Rust 工作集；30 秒未唤起则升级为二级释放销毁 WebView2，点击托盘 0.4s 重建）。
pub fn hide_to_tray(handle: &AppHandle) -> Result<(), String> {
    let Some(window) = handle.get_webview_window(MAIN_WINDOW) else {
        return Ok(());
    };
    if cfg!(windows) && init_tray(handle).is_ok() {
        window.hide().map_err(|e| e.to_string())?;
        set_webview_hibernated(handle, true);
        schedule_idle_shrink(handle, true);
        let generation = TRAY_HIDE_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        let app = handle.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(TRAY_AUTO_RELEASE_DELAY).await;
            if TRAY_HIDE_GEN.load(Ordering::SeqCst) != generation {
                return;
            }
            let still_hidden = app
                .get_webview_window(MAIN_WINDOW)
                .is_some_and(|w| !w.is_visible().unwrap_or(true));
            if !still_hidden {
                return;
            }
            tracing::info!("托盘驻留已满 30 秒，自动释放 WebView2 进程以大幅降低内存占用");
            release_main(&app, next_release_id());
            schedule_idle_shrink(&app, true);
        });
    } else {
        window.minimize().map_err(|e| e.to_string())?;
        schedule_idle_shrink(handle, false);
    }
    Ok(())
}

/// 延迟 1 秒在后台阻塞线程收缩内存并修剪本进程工作集，避开窗口隐藏/最小化动画关键帧。
pub fn schedule_idle_shrink(handle: &AppHandle, aggressive: bool) {
    let app = handle.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if let Err(err) = tauri::async_runtime::spawn_blocking(move || {
            if let Some(state) = app.try_state::<AppState>() {
                state.shrink_for_idle(aggressive);
            }
        })
        .await
        {
            tracing::warn!(%err, aggressive, "idle memory shrink blocking task failed");
        }
    });
}

pub fn show_main(handle: &AppHandle) {
    TRAY_HIDE_GEN.fetch_add(1, Ordering::SeqCst);
    set_webview_hibernated(handle, false);
    let Some(window) = handle.get_webview_window(MAIN_WINDOW) else {
        tracing::error!("找不到主窗口");
        return;
    };
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd()
        && !winmem::ensure_dwm_transitions_disabled(hwnd.0 as isize)
    {
        tracing::debug!("failed to disable DWM transitions on show_main");
    }
    for (action, result) in [
        ("取消最小化", window.unminimize()),
        ("显示", window.show()),
        ("聚焦", window.set_focus()),
    ] {
        if let Err(error) = result {
            tracing::warn!(%error, action, "主窗口操作失败");
        }
    }
    crate::events::emit(handle, crate::events::WindowRestored);
}

/// 启动游戏后最小化主窗口并触发 WebView2 休眠与后台内存收缩。
pub fn minimize_main(handle: &AppHandle) {
    on_main_thread(handle, |handle| {
        if let Some(window) = handle.get_webview_window(MAIN_WINDOW)
            && let Err(error) = window.minimize()
        {
            tracing::warn!(%error, "最小化主窗口失败");
        }
        set_webview_hibernated(handle, true);
        schedule_idle_shrink(handle, false);
    });
}

pub fn spawn_show_fallback(handle: &AppHandle) {
    let generation = handle.state::<MainWindow>().lock().generation;
    let handle = handle.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(SHOW_FALLBACK).await;
        on_main_thread(&handle, move |handle| {
            let lifecycle = handle.state::<MainWindow>();
            let ready = handle.state::<AppState>().ui_ready.load(Ordering::SeqCst);
            if !ready && lifecycle.lock().generation == generation {
                tracing::warn!("界面没有在规定时间内报告就绪，强制显示窗口（前端可能加载失败）");
                show_main(handle);
            }
        });
    });
}

/// 向主线程交接与窗口生命周期相关的操作，避免同时处理销毁、托盘点击和游戏退出。
fn on_main_thread(handle: &AppHandle, action: impl FnOnce(&AppHandle) + Send + 'static) {
    let app = handle.clone();
    if let Err(error) = handle.run_on_main_thread(move || action(&app)) {
        tracing::warn!(%error, "窗口操作没有送到主线程");
    }
}

pub fn release_main(handle: &AppHandle, game: u64) {
    // 目前 Lumi 发布 Windows 安装包；要能点托盘图标重新打开，才可以释放主窗口。
    if !cfg!(windows) {
        return;
    }
    on_main_thread(handle, move |handle| {
        let Some(window) = handle.get_webview_window(MAIN_WINDOW) else {
            return;
        };
        let main = handle.state::<MainWindow>();
        if main.lock().keep_running() || !handle.state::<AppState>().ui_ready.load(Ordering::SeqCst)
        {
            return;
        }
        if let Err(error) = init_tray(handle) {
            tracing::warn!(%error, "托盘图标无法显示，保留启动器界面");
            return;
        }
        if let Err(error) = handle.save_window_state(saved_state_flags()) {
            tracing::warn!(%error, "释放界面前保存窗口状态失败");
        }
        if !main.lock().begin_release(game) {
            return;
        }
        crate::shortcuts::pause_requests(handle);
        crate::backups::pause_prompts(handle);
        if let Err(error) = window.destroy() {
            main.lock().finish_rebuild(true);
            crate::shortcuts::resume_requests(handle);
            crate::backups::resume_prompts(handle);
            tracing::warn!(%error, "释放启动器界面失败");
        }
    });
}

fn build_tray_menu(handle: &AppHandle, english: bool) -> tauri::Result<Menu<tauri::Wry>> {
    let (show_text, quit_text) = if english {
        ("Show Lumi", "Quit Lumi")
    } else {
        ("显示 Lumi", "退出 Lumi")
    };
    let show = MenuItemBuilder::with_id("tray_show", show_text).build(handle)?;
    let quit = MenuItemBuilder::with_id("tray_quit", quit_text).build(handle)?;
    MenuBuilder::new(handle).items(&[&show, &quit]).build()
}

/// 初始化并常驻 Windows 右下角系统托盘图标（左键唤起窗口，右键原生菜单）。
pub fn init_tray(handle: &AppHandle) -> tauri::Result<()> {
    if !cfg!(windows) {
        return Ok(());
    }
    if let Some(tray) = handle.tray_by_id(MAIN_TRAY) {
        return tray.set_visible(true);
    }
    let icon = handle
        .default_window_icon()
        .ok_or(tauri::Error::AssetNotFound("Lumi".to_owned()))?;
    let english = handle.try_state::<AppState>().is_some_and(|state| {
        state
            .ui_language
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .starts_with("en")
    });
    let menu = build_tray_menu(handle, english)?;
    TrayIconBuilder::with_id(MAIN_TRAY)
        .icon(icon.clone())
        .tooltip(handle.package_info().name.clone())
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray_show" => open_main(app),
            "tray_quit" => exit_app(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                open_main(tray.app_handle());
            }
        })
        .build(handle)?;
    Ok(())
}

/// 语言切换后刷新系统托盘右键菜单文案。
pub fn update_tray_language(handle: &AppHandle, language: &str) {
    let Some(tray) = handle.tray_by_id(MAIN_TRAY) else {
        return;
    };
    match build_tray_menu(handle, language.starts_with("en")) {
        Ok(menu) => {
            if let Err(error) = tray.set_menu(Some(menu)) {
                tracing::warn!(%error, "更新系统托盘菜单失败");
            }
        }
        Err(error) => tracing::warn!(%error, "构建系统托盘菜单失败"),
    }
}

pub fn exit_app(handle: &AppHandle) {
    FORCE_EXIT.store(true, Ordering::SeqCst);
    handle.exit(0);
}

pub fn is_released(handle: &AppHandle) -> bool {
    handle
        .try_state::<MainWindow>()
        .is_some_and(|main| main.lock().keep_running())
}

pub fn open_main(handle: &AppHandle) {
    request_open(handle, None);
}

pub fn game_finished(handle: &AppHandle, game: u64) {
    request_open(handle, Some(game));
}

fn request_open(handle: &AppHandle, game: Option<u64>) {
    on_main_thread(handle, move |handle| {
        let action = handle
            .try_state::<MainWindow>()
            .map_or(OpenAction::Show, |main| main.lock().request_open(game));
        apply_open(handle, action);
    });
}

pub fn on_event(handle: &AppHandle, event: RunEvent) {
    match event {
        RunEvent::ExitRequested {
            code: None, api, ..
        } if is_released(handle) && !FORCE_EXIT.load(Ordering::SeqCst) => {
            // 销毁最后一个窗口会触发隐式退出，托盘模式中保留任务和游戏会话。
            api.prevent_exit();
        }
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::CloseRequested { api, .. },
            ..
        } if label == MAIN_WINDOW && !FORCE_EXIT.load(Ordering::SeqCst) => {
            let close_to_tray = handle
                .try_state::<AppState>()
                .is_some_and(|state| state.settings.get().game.close_to_tray);
            if close_to_tray && handle.get_webview_window(MAIN_WINDOW).is_some() {
                api.prevent_close();
                if let Err(error) = hide_to_tray(handle) {
                    tracing::warn!(%error, "关闭窗口到系统托盘失败");
                }
            }
        }
        RunEvent::Exit => {
            // 关窗口、托盘退出、系统关机都走到这里：取消进行中的任务，历史写完整，
            // 外部 Java（Forge 处理器）随任务被丢弃一起结束，下次打开显示「已中断」并能重试
            if let Some(state) = handle.try_state::<AppState>() {
                state.jobs.shutdown(std::time::Duration::from_secs(3));
                tauri::async_runtime::block_on(
                    state.link.shutdown(std::time::Duration::from_secs(2)),
                );
                tauri::async_runtime::block_on(
                    state
                        .telemetry
                        .flush_on_exit(std::time::Duration::from_secs(1)),
                );
            }
        }
        RunEvent::WindowEvent {
            label,
            event: WindowEvent::Destroyed,
            ..
        } if label == MAIN_WINDOW => {
            let main = handle.state::<MainWindow>();
            let action = main.lock().window_destroyed();
            apply_open(handle, action);
        }
        _ => {}
    }
}

fn apply_open(handle: &AppHandle, action: OpenAction) {
    match action {
        OpenAction::Show => show_main(handle),
        OpenAction::Wait => {}
        OpenAction::Rebuild => {
            handle
                .state::<AppState>()
                .ui_ready
                .store(false, Ordering::SeqCst);
            let handle = handle.clone();
            // Windows 上从同步命令或事件处理器创建 WebView2 窗口可能死锁。
            tauri::async_runtime::spawn_blocking(move || {
                let result = rebuild_main(&handle);
                on_main_thread(&handle, move |handle| {
                    let main = handle.state::<MainWindow>();
                    main.lock().finish_rebuild(result.is_ok());
                    match result {
                        Ok(()) => {
                            if let Some(window) = handle.get_webview_window(MAIN_WINDOW) {
                                install_smooth_transitions(handle, &window);
                            }
                            spawn_show_fallback(handle);
                            tracing::info!("启动器界面已重建");
                        }
                        Err(error) => tracing::error!(%error, "重建启动器界面失败，可从托盘再试"),
                    }
                });
            });
        }
    }
}

fn rebuild_main(handle: &AppHandle) -> tauri::Result<()> {
    let config = handle
        .config()
        .app
        .windows
        .iter()
        .find(|config| config.label == MAIN_WINDOW)
        .ok_or_else(|| tauri::Error::WindowNotFound)?;
    let window = WebviewWindowBuilder::from_config(handle, config)?.build()?;
    // 重建时窗口状态插件已经恢复了记住的大小；换了更小的显示器、放不下时按屏幕重算
    crate::window_size::fit_to_screen(&window, true);
    let backdrop = apply_backdrop(&window);
    *handle
        .state::<AppState>()
        .backdrop
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = backdrop;
    Ok(())
}

#[cfg(test)]
mod minimize_tests {
    use super::{PENDING_MINIMIZE, begin_or_cancel_minimize, settle_minimize};
    use std::sync::atomic::Ordering;

    #[test]
    fn a_second_taskbar_click_cancels_and_the_fallback_ignores_stale_requests() {
        settle_minimize();
        // 第一次点：开始一次请求，兜底认这个代号
        let first = begin_or_cancel_minimize().expect("第一次点击应开始请求");
        assert_eq!(PENDING_MINIMIZE.load(Ordering::SeqCst), first);
        // 淡出途中再点：取消，没有新的兜底
        assert_eq!(begin_or_cancel_minimize(), None);
        assert_eq!(PENDING_MINIMIZE.load(Ordering::SeqCst), 0);
        // 第三次点：新的代号；第一次的兜底醒来时代号对不上，不会动窗口
        let third = begin_or_cancel_minimize().expect("第三次点击应开始新请求");
        assert_ne!(third, first);
        assert_ne!(PENDING_MINIMIZE.load(Ordering::SeqCst), first);
        // 前端完成最小化或窗口被还原：作废
        settle_minimize();
        assert_eq!(PENDING_MINIMIZE.load(Ordering::SeqCst), 0);
    }
}
