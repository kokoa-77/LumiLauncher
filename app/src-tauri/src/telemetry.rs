//! 桌面端遥测快照组装与生命周期钩子（严格遵守脱敏与分级硬边界）。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use launcher_core::config::{EffectsMode, GcPreset, ProxyMode, ThemeMode};
use launcher_core::instance::{self, Instance, Resolved};
use launcher_core::jobs::{JobSnapshot, JobSource, JobState, ProgressUnit};
use launcher_core::launch::{
    LaunchOutcome, LaunchRecord, PreparedLaunch, QuickPlayRecord, memory::system_memory,
};
use launcher_core::link::easytier::{args::TunnelMode, status::ConnectionKind};
use launcher_core::link::room::LinkErrorCode;
use launcher_core::net::telemetry::{
    HeartbeatEvent, LaunchTelemetryEvent, StartupEvent, TelemetryClient, TelemetryEvent,
    TransferTelemetryEvent, classify_telemetry_domain, host_os_summary,
};
use launcher_core::redact::sanitize_telemetry_text;
use tauri::{AppHandle, Manager, State};

use crate::error::AppError;
use crate::state::AppState;
use crate::window::MAIN_WINDOW;

const CHANNEL_RELEASE: &str = "release";
const CHANNEL_PREVIEW: &str = "preview";
const CHANNEL_DEV: &str = "dev";

pub fn spawn_background(app: AppHandle, telemetry: Arc<TelemetryClient>) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        if telemetry.is_enabled() {
            let heartbeat = {
                let state = app.state::<AppState>();
                build_heartbeat(&app, &state)
            };
            telemetry.record_heartbeat(heartbeat);
        }
        telemetry.run_background_loop().await;
    });
}

pub fn build_heartbeat(app: &AppHandle, state: &AppState) -> HeartbeatEvent {
    let settings = state.settings.get();
    let app_version = app.package_info().version.to_string();
    let channel = if cfg!(debug_assertions) {
        CHANNEL_DEV
    } else if app_version.starts_with("0.") {
        CHANNEL_PREVIEW
    } else {
        CHANNEL_RELEASE
    }
    .to_owned();

    let (os_name, os_version) = host_os_summary();
    let memory_mb = system_memory()
        .map(|m| u32::try_from(m.total_mb).unwrap_or(u32::MAX))
        .unwrap_or(0);
    let logical_cores = std::thread::available_parallelism()
        .map(|n| u16::try_from(n.get()).unwrap_or(u16::MAX))
        .unwrap_or(0);
    let gpu_raw = lumi_platform::hal::detect_gpu_renderer();
    let gpu_tier = derive_gpu_tier(
        settings.appearance.effects,
        gpu_raw.as_deref(),
        memory_mb,
        logical_cores,
    )
    .to_owned();

    let (screen_width, screen_height) = app
        .get_webview_window(MAIN_WINDOW)
        .and_then(|win| win.current_monitor().ok().flatten())
        .map(|mon| {
            let size = mon.size();
            (size.width, size.height)
        })
        .unwrap_or((0, 0));

    let instances = instance::list(&state.game());
    let instance_count = u32::try_from(instances.len()).unwrap_or(u32::MAX);
    let mut loader_counts: BTreeMap<String, u32> = BTreeMap::new();
    for item in &instances {
        let key = item
            .config
            .loader
            .as_ref()
            .map_or_else(|| "vanilla".to_owned(), |l| l.kind.slug().to_owned());
        let entry = loader_counts.entry(key).or_insert(0);
        *entry = entry.saturating_add(1);
    }

    HeartbeatEvent {
        app_version,
        channel,
        portable: state.is_portable,
        os_name,
        os_version,
        arch: std::env::consts::ARCH.to_owned(),
        memory_mb,
        logical_cores,
        gpu_name: gpu_raw.unwrap_or_default(),
        gpu_tier,
        screen_width,
        screen_height,
        ui_scale_percent: settings.appearance.ui_scale_percent,
        language: state.ui_language(),
        theme: match settings.appearance.theme {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
        .to_owned(),
        effects: match settings.appearance.effects {
            EffectsMode::Auto => "auto",
            EffectsMode::Lite => "lite",
            EffectsMode::Rich => "rich",
        }
        .to_owned(),
        reduce_motion: settings.appearance.reduce_motion,
        proxy_mode: match settings.download.proxy.mode {
            ProxyMode::System => "system",
            ProxyMode::Direct => "direct",
            ProxyMode::Custom => "custom",
        }
        .to_owned(),
        doh_enabled: settings.download.doh_enabled,
        mc_meta_source: "officialOnly".to_owned(),
        mc_file_source: "officialOnly".to_owned(),
        modrinth_source: "officialOnly".to_owned(),
        curseforge_source: "officialOnly".to_owned(),
        mod_chinese_prefix: settings.download.append_chinese_name_on_download,
        preserve_name_affixes: settings.download.preserve_local_affixes_on_update,
        instance_count,
        loader_counts,
    }
}

pub fn record_startup(app: &AppHandle, state: &AppState, restored_from_tray: bool) {
    if !state.telemetry.is_enabled() {
        return;
    }
    let first_screen_ms = u32::try_from(state.started_at.elapsed().as_millis()).unwrap_or(u32::MAX);
    let (window_width, window_height) = app
        .get_webview_window(MAIN_WINDOW)
        .and_then(|win| win.outer_size().ok())
        .map(|s| (s.width, s.height))
        .unwrap_or((0, 0));
    let recovered_tx_count = state
        .recovery
        .try_lock()
        .map(|guard| u32::try_from(guard.len()).unwrap_or(u32::MAX))
        .unwrap_or(0);
    let is_onboarding = state.accounts.is_onboarding_required();
    let sent = state
        .telemetry
        .record_event(TelemetryEvent::AppStartup(StartupEvent {
            first_screen_ms,
            window_width,
            window_height,
            is_onboarding,
            restored_from_tray,
            recovered_tx_count,
        }));
    tracing::trace!(sent, first_screen_ms, "记录冷启动遥测事件");
}

#[allow(clippy::too_many_arguments)]
pub fn record_launch_outcome(
    state: &AppState,
    instance: &Instance,
    instance_dir: &Path,
    resolved: &Resolved,
    preflight_ms: u32,
    prepare_ms: u32,
    quick_play: Option<&QuickPlayRecord>,
    record: Option<&LaunchRecord>,
    prepared: Option<&PreparedLaunch>,
    error: Option<&AppError>,
    play_duration_secs: u32,
) {
    if !state.telemetry.is_enabled() {
        return;
    }
    let (loader_kind, loader_version) = match &instance.config.loader {
        Some(loader) => (loader.kind.slug().to_owned(), loader.version.clone()),
        None => ("vanilla".to_owned(), String::new()),
    };
    let aux_loaders = prepared
        .map(|p| p.auxiliary_loaders().to_vec())
        .or_else(|| record.map(|r| r.auxiliary_loaders.clone()))
        .unwrap_or_default();

    let java_ver_raw = prepared
        .map(|p| p.java_version().to_owned())
        .or_else(|| record.and_then(|r| r.java_version.clone()))
        .unwrap_or_default();
    let java_major = parse_java_major(&java_ver_raw);
    let java_source =
        classify_java_source(state, prepared.map(PreparedLaunch::java), &java_ver_raw);

    let max_memory_mb = prepared
        .map(PreparedLaunch::memory_mb)
        .or_else(|| record.and_then(|r| r.memory_mb))
        .unwrap_or(resolved.max_memory_mb);
    let gc_preset = match resolved.gc_preset {
        GcPreset::Auto => "auto",
        GcPreset::Zgc => "zgc",
        GcPreset::Off => "off",
    }
    .to_owned();

    let (enabled_mods, disabled_mods) = record
        .map(|r| {
            let on = r.mods.iter().filter(|m| m.enabled).count();
            let off = r.mods.len().saturating_sub(on);
            (
                u32::try_from(on).unwrap_or(u32::MAX),
                u32::try_from(off).unwrap_or(u32::MAX),
            )
        })
        .unwrap_or((0, 0));

    let shader_packs = count_dir_entries(&instance_dir.join("shaderpacks"));
    let resource_packs = count_dir_entries(&instance_dir.join("resourcepacks"));
    let quick_play_kind = match quick_play {
        Some(QuickPlayRecord::World { .. }) => "world",
        Some(QuickPlayRecord::Server { .. }) => "server",
        None => "none",
    }
    .to_owned();

    let spawn_to_menu_ms = record.and_then(|r| r.timings.as_ref().and_then(|t| t.spawn_to_menu_ms));
    let exit_code = record.and_then(|r| r.exit_code);
    let error_code = error
        .map(|e| e.code.clone())
        .or_else(|| record.and_then(|r| r.error_code.clone()))
        .unwrap_or_default();

    let outcome = if let Some(err) = error {
        if err.code.starts_with("auth.") {
            "auth_failed"
        } else {
            "launch_failed"
        }
    } else if let Some(rec) = record {
        match rec.outcome {
            LaunchOutcome::Exited => "ok",
            LaunchOutcome::Crashed => "crashed",
            LaunchOutcome::Stopped => "killed",
            LaunchOutcome::Failed => {
                if error_code.starts_with("auth.") {
                    "auth_failed"
                } else {
                    "launch_failed"
                }
            }
            LaunchOutcome::Running | LaunchOutcome::Interrupted => "launch_failed",
        }
    } else {
        "launch_failed"
    }
    .to_owned();

    let (crash_category, crash_summary) = if outcome == "crashed" {
        let diag = record.and_then(|rec| {
            launcher_core::launch::diagnostics::diagnose_detail(instance_dir, &rec.id).ok()
        });
        match diag {
            Some(d) => (
                d.rule
                    .unwrap_or_else(|| format!("{:?}", d.kind).to_ascii_lowercase()),
                d.summary
                    .or(d.evidence)
                    .map(|s| sanitize_telemetry_text(&s, 256))
                    .unwrap_or_default(),
            ),
            None => (String::new(), String::new()),
        }
    } else if let Some(err) = error {
        (err.code.clone(), sanitize_telemetry_text(&err.message, 256))
    } else {
        (String::new(), String::new())
    };

    let sent = state
        .telemetry
        .record_event(TelemetryEvent::LaunchOutcome(LaunchTelemetryEvent {
            mc_version: instance.config.game_version.clone(),
            loader_kind,
            loader_version,
            aux_loaders,
            java_major,
            java_source,
            max_memory_mb,
            gc_preset,
            enabled_mods,
            disabled_mods,
            shader_packs,
            resource_packs,
            quick_play_kind,
            preflight_ms,
            prepare_ms,
            spawn_to_menu_ms,
            play_duration_secs,
            exit_code,
            outcome,
            error_code,
            crash_category,
            crash_summary,
        }));
    tracing::trace!(sent, "记录游戏启动遥测事件");
}

pub fn record_job_transfer(state: &AppState, snapshot: &JobSnapshot) {
    if !state.telemetry.is_enabled() {
        return;
    }
    if snapshot.progress.unit != ProgressUnit::Bytes {
        return;
    }
    if snapshot.key.starts_with("launch:")
        || snapshot.key.starts_with("backup:")
        || snapshot.key.starts_with("export:")
        || snapshot.key.starts_with("copy:")
    {
        return;
    }
    let success = match snapshot.state {
        JobState::Succeeded => true,
        JobState::Failed => false,
        _ => return,
    };

    let action = if snapshot.key.starts_with("java") || snapshot.source == JobSource::Java {
        "install_java"
    } else if snapshot.key.starts_with("repair") {
        "repair"
    } else if snapshot.key.starts_with("modpack") || snapshot.key.starts_with("pack_update") {
        "import_modpack"
    } else if snapshot.key.starts_with("update") {
        "update_content"
    } else if snapshot.key.starts_with("create") {
        "install_version"
    } else if snapshot.key.starts_with("upgrade") {
        "install_loader"
    } else {
        "install_content"
    }
    .to_owned();

    let platform = match snapshot.source {
        JobSource::Game => "vanilla",
        JobSource::Java => "java",
        JobSource::Modrinth => "modrinth",
        JobSource::CurseForge => "curseforge",
        JobSource::Local => "local",
        JobSource::Other => "other",
    }
    .to_owned();

    let total_raw = snapshot.progress.total.unwrap_or(snapshot.progress.done);
    let duration_ms = snapshot
        .finished_at
        .map(|end| {
            (end - snapshot.started_at)
                .max(0.0)
                .min(f64::from(u32::MAX))
                .round() as u32
        })
        .unwrap_or(0);
    let (total_bytes, avg_speed_kib_s, actual_source) = compute_transfer_metrics(
        snapshot.progress.done,
        total_raw,
        snapshot.reused_bytes,
        duration_ms,
        success,
    );

    let first_receipt_failure = if success {
        None
    } else {
        state
            .failure_receipts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&snapshot.id)
            .and_then(|(receipt, _, _)| receipt.failed_entries.first().cloned())
    };
    let http_status = first_receipt_failure
        .as_ref()
        .and_then(|entry| entry.last_http_status);

    let (error_code, failed_domain, root_cause) = match &snapshot.diagnosis {
        Some(diag) => (
            if success {
                String::new()
            } else {
                format!("net.{:?}", diag.cause).to_ascii_lowercase()
            },
            diag.host
                .as_deref()
                .map(classify_telemetry_domain)
                .unwrap_or_default(),
            format!("{:?}", diag.cause),
        ),
        None => {
            if success {
                (String::new(), String::new(), String::new())
            } else if let Some(entry) = first_receipt_failure.as_ref() {
                let code = if let Some(status) = entry.last_http_status {
                    format!("http.{status}")
                } else {
                    format!("net.{:?}", entry.cause).to_ascii_lowercase()
                };
                let domain = entry
                    .item
                    .urls
                    .first()
                    .map(|url| classify_telemetry_domain(url))
                    .unwrap_or_default();
                let cause = format!("{:?}", entry.cause);
                (code, domain, cause)
            } else {
                ("transfer.failed".to_owned(), String::new(), String::new())
            }
        }
    };

    let sent = state
        .telemetry
        .record_event(TelemetryEvent::TransferOutcome(TransferTelemetryEvent {
            action,
            platform,
            source_policy: "officialOnly".to_owned(),
            actual_source: actual_source.to_owned(),
            total_files: snapshot.failed_count.max(1),
            total_bytes,
            duration_ms,
            avg_speed_kib_s,
            retries: snapshot.fallbacks,
            hash_mismatches: 0,
            segmented: false,
            success,
            error_code,
            failed_domain,
            http_status,
            root_cause,
        }));
    tracing::trace!(sent, job_id = %snapshot.id, "记录传输结果遥测事件");
}

fn round_non_negative_bytes(raw: f64) -> u64 {
    if raw.is_finite() && raw > 0.0 {
        raw.round() as u64
    } else {
        0
    }
}

/// 剥离本地缓存复用字节并过滤 `< 200ms` 瞬时任务，避免写出 `1.46 GB/s` 失真均值速度。
pub(crate) fn compute_transfer_metrics(
    done: f64,
    total_raw: f64,
    reused: f64,
    duration_ms: u32,
    success: bool,
) -> (u64, u32, &'static str) {
    let done_bytes = round_non_negative_bytes(done);
    let total_bytes_raw = round_non_negative_bytes(total_raw);
    let reused_bytes = round_non_negative_bytes(reused);
    let is_local_reuse = reused_bytes > 0 && reused_bytes >= done_bytes;
    let actual_source = if is_local_reuse {
        "local_reuse"
    } else {
        "official"
    };
    let net_bytes = done_bytes.saturating_sub(reused_bytes);
    let avg_speed_kib_s = if !is_local_reuse && net_bytes > 0 && duration_ms >= 200 {
        u32::try_from((net_bytes / 1024).saturating_mul(1000) / u64::from(duration_ms))
            .unwrap_or(u32::MAX)
    } else {
        0
    };
    let reported_bytes = if !is_local_reuse && net_bytes > 0 {
        net_bytes
    } else if success && is_local_reuse {
        done_bytes
    } else {
        total_bytes_raw
    };
    (reported_bytes, avg_speed_kib_s, actual_source)
}

fn derive_gpu_tier(
    mode: EffectsMode,
    renderer: Option<&str>,
    memory_mb: u32,
    cores: u16,
) -> &'static str {
    // 非 Windows 平台 detect_gpu_renderer() 返回 None，与前端 App.tsx（info.gpuRenderer ?? "hardware"）
    // 保持一致：仅在明确识别到软渲染器名称时判为软渲染，避免 Linux / macOS 全被误记为 lite。
    let is_soft = renderer.is_some_and(|name| {
        let lower = name.to_ascii_lowercase();
        [
            "swiftshader",
            "basic render",
            "microsoft basic",
            "llvmpipe",
            "software",
            "softpipe",
        ]
        .iter()
        .any(|s| lower.contains(s))
    });
    let low_end = is_soft
        || (memory_mb > 0 && memory_mb < 6 * 1024)
        || (cores > 0 && cores <= 4 && memory_mb > 0 && memory_mb <= 8 * 1024);
    let level_lite = match mode {
        EffectsMode::Lite => true,
        EffectsMode::Rich => false,
        EffectsMode::Auto => low_end,
    };
    if level_lite {
        "lite"
    } else if is_soft || (cores > 0 && cores <= 6) || (memory_mb > 0 && memory_mb <= 8 * 1024) {
        "balanced"
    } else {
        "high"
    }
}

fn parse_java_major(version: &str) -> u16 {
    let trimmed = version.trim();
    if trimmed.is_empty() {
        return 0;
    }
    let mut parts = trimmed.split(['.', '_', '+', '-']);
    let Some(first) = parts.next().and_then(|s| s.parse::<u16>().ok()) else {
        return 0;
    };
    if first == 1 {
        parts
            .next()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(8)
    } else {
        first
    }
}

fn classify_java_source(state: &AppState, java_exe: Option<&Path>, raw_ver: &str) -> String {
    let Some(exe) = java_exe else {
        return if raw_ver.is_empty() {
            "unknown"
        } else {
            "system"
        }
        .to_owned();
    };
    let managed_root = state.game().root().join(".mcl-java");
    if exe.starts_with(&managed_root) {
        return "managed".to_owned();
    }
    let prefs = state.java_prefs.get();
    if prefs.manual.iter().any(|home| exe.starts_with(home)) {
        return "custom".to_owned();
    }
    "system".to_owned()
}

fn count_dir_entries(dir: &Path) -> u32 {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return 0;
    };
    let count = read_dir
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| !name.starts_with('.'))
        })
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[tauri::command]
#[specta::specta]
pub fn telemetry_report_error(
    state: State<'_, AppState>,
    source: String,
    boundary: String,
    code: String,
    summary: String,
) {
    state
        .telemetry
        .record_error(&source, &boundary, &code, &summary);
}

#[tauri::command]
#[specta::specta]
pub fn telemetry_track_features(state: State<'_, AppState>, counts: BTreeMap<String, u32>) {
    state.telemetry.track_features(&counts);
}

pub fn is_valid_feature_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 48
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// 以 +1 计数记录单条白名单脱敏功能指标（键长 <= 48，仅字母数字与 `_.-`）。
pub fn track_feature(telemetry: &TelemetryClient, key: &str) {
    if !is_valid_feature_key(key) {
        return;
    }
    let counts = BTreeMap::from([(key.to_owned(), 1)]);
    telemetry.track_features(&counts);
}

pub const fn link_mode_feature_key(mode: TunnelMode) -> &'static str {
    match mode {
        TunnelMode::Standard => "link_mode_pref_auto",
        TunnelMode::DirectOnly => "link_mode_pref_direct",
        TunnelMode::Privacy => "link_mode_pref_relay",
    }
}

pub const fn link_conn_feature_key(kind: ConnectionKind) -> Option<&'static str> {
    match kind {
        ConnectionKind::Direct => Some("link_conn_direct"),
        ConnectionKind::Relay => Some("link_conn_relay"),
        ConnectionKind::Local | ConnectionKind::Unknown => None,
    }
}

/// 仅上报静态脱敏的联机错误码与默认说明，绝不附带房间码、IP、昵称或路径。
pub fn record_link_error(telemetry: &TelemetryClient, boundary: &str, code: LinkErrorCode) {
    telemetry.record_error("link", boundary, code.as_str(), code.default_message());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_telemetry_keys_match_d1_schema_constraints() {
        let keys = [
            "link_host_start_ok",
            "link_host_start_err",
            "link_guest_join_ok",
            "link_guest_join_err",
            link_mode_feature_key(TunnelMode::Standard),
            link_mode_feature_key(TunnelMode::DirectOnly),
            link_mode_feature_key(TunnelMode::Privacy),
            link_conn_feature_key(ConnectionKind::Direct).unwrap(),
            link_conn_feature_key(ConnectionKind::Relay).unwrap(),
        ];
        for key in keys {
            assert!(is_valid_feature_key(key), "invalid key: {key}");
        }
        assert_eq!(link_conn_feature_key(ConnectionKind::Local), None);
        assert_eq!(link_conn_feature_key(ConnectionKind::Unknown), None);
    }

    #[test]
    fn link_error_messages_are_static_and_bounded() {
        for code in LinkErrorCode::ALL {
            assert!(code.as_str().starts_with("link."));
            assert!(!code.default_message().is_empty());
            assert!(code.default_message().chars().count() <= 256);
        }
    }

    #[test]
    fn transfer_metrics_exclude_local_reuse_and_sub_200ms_cache_hits() {
        // 全量本地复用：速度必须为 0，来源为 local_reuse
        let (bytes, speed, src) =
            compute_transfer_metrics(600_000_000.0, 600_000_000.0, 600_000_000.0, 412, true);
        assert_eq!(bytes, 600_000_000);
        assert_eq!(speed, 0);
        assert_eq!(src, "local_reuse");

        // < 200ms 瞬时命中（无复用标记）：速度归 0，不产生假 GB/s
        let (bytes, speed, src) =
            compute_transfer_metrics(10_485_760.0, 10_485_760.0, 0.0, 50, true);
        assert_eq!(bytes, 10_485_760);
        assert_eq!(speed, 0);
        assert_eq!(src, "official");

        // 部分复用（100 MiB 总量，80 MiB 复用，20 MiB 真实下载耗时 10s -> ~2048 KiB/s）
        let (bytes, speed, src) =
            compute_transfer_metrics(104_857_600.0, 104_857_600.0, 83_886_080.0, 10_000, true);
        assert_eq!(bytes, 20_971_520);
        assert_eq!(speed, 2048);
        assert_eq!(src, "official");

        // 失败任务且无真实净下载字节：回退记录总期望体积，速度为 0
        let (bytes, speed, src) = compute_transfer_metrics(0.0, 32_652_000.0, 0.0, 5000, false);
        assert_eq!(bytes, 32_652_000);
        assert_eq!(speed, 0);
        assert_eq!(src, "official");
    }

    #[test]
    fn derive_gpu_tier_matches_frontend_when_renderer_unprobed_or_software() {
        // 非 Windows 平台未探测到显卡名（None）时与前端对齐，不误判为软渲染
        assert_eq!(derive_gpu_tier(EffectsMode::Auto, None, 16384, 12), "high");
        assert_eq!(
            derive_gpu_tier(EffectsMode::Auto, None, 8192, 8),
            "balanced"
        );
        assert_eq!(
            derive_gpu_tier(EffectsMode::Auto, None, 16384, 6),
            "balanced"
        );
        assert_eq!(derive_gpu_tier(EffectsMode::Auto, None, 4096, 8), "lite");
        assert_eq!(derive_gpu_tier(EffectsMode::Auto, None, 8192, 4), "lite");
        assert_eq!(derive_gpu_tier(EffectsMode::Auto, None, 0, 4), "balanced");

        // 明确软渲染器
        for soft in [
            "Microsoft Basic Display Adapter",
            "llvmpipe (LLVM 15.0)",
            "ANGLE (Google, SwiftShader)",
        ] {
            assert_eq!(
                derive_gpu_tier(EffectsMode::Auto, Some(soft), 32768, 16),
                "lite",
                "renderer={soft}"
            );
            assert_eq!(
                derive_gpu_tier(EffectsMode::Rich, Some(soft), 32768, 16),
                "balanced",
                "renderer={soft}"
            );
        }

        // 硬件显卡
        let hw = Some("NVIDIA GeForce RTX 4070");
        assert_eq!(derive_gpu_tier(EffectsMode::Auto, hw, 32768, 16), "high");
        assert_eq!(derive_gpu_tier(EffectsMode::Lite, hw, 32768, 16), "lite");
    }
}
