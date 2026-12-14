//! 遥测数据结构、字段白名单清洗与 UTC 日期计算。

use std::collections::BTreeMap;

use lumi_foundation::redact::sanitize_telemetry_text;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::url_host;

pub const TELEMETRY_SCHEMA_VERSION: u8 = 1;
pub const MAX_TELEMETRY_TEXT_CHARS: usize = 256;
pub const MAX_SHORT_TAG_CHARS: usize = 64;
pub const MAX_GPU_NAME_CHARS: usize = 128;
pub const MAX_AUX_LOADERS: usize = 8;
pub const MAX_FEATURE_KEYS: usize = 64;
pub const MAX_LOADER_KEYS: usize = 16;

/// 只允许以下官方或约定内置镜像域名出现在 `failedDomain` 中，其余一律归一为 `"custom"`。
const ALLOWED_TELEMETRY_HOSTS: &[&str] = &[
    "piston-meta.mojang.com",
    "launchermeta.mojang.com",
    "piston-data.mojang.com",
    "launcher.mojang.com",
    "resources.download.minecraft.net",
    "libraries.minecraft.net",
    "meta.fabricmc.net",
    "maven.fabricmc.net",
    "maven.minecraftforge.net",
    "files.minecraftforge.net",
    "maven.neoforged.net",
    "neoforged.forgecdn.net",
    "meta.quiltmc.org",
    "maven.quiltmc.org",
    "api.modrinth.com",
    "cdn.modrinth.com",
    "api.curseforge.com",
    "edge.forgecdn.net",
    "mediafilez.forgecdn.net",
    "api.adoptium.net",
    "api.azul.com",
    "bmclapi2.bangbang93.com",
    "mod.mcimirror.top",
    "lumilauncher.org",
    "lumilauncher.pages.dev",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TelemetryEvent {
    AppHeartbeat(HeartbeatEvent),
    AppStartup(StartupEvent),
    LaunchOutcome(LaunchTelemetryEvent),
    TransferOutcome(TransferTelemetryEvent),
    FeatureUsage(FeatureUsageEvent),
    ErrorEvent(ErrorTelemetryEvent),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatEvent {
    pub app_version: String,
    pub channel: String,
    pub portable: bool,
    pub os_name: String,
    pub os_version: String,
    pub arch: String,
    pub memory_mb: u32,
    pub logical_cores: u16,
    pub gpu_name: String,
    pub gpu_tier: String,
    pub screen_width: u32,
    pub screen_height: u32,
    pub ui_scale_percent: u8,
    pub language: String,
    pub theme: String,
    pub effects: String,
    pub reduce_motion: bool,
    pub proxy_mode: String,
    pub doh_enabled: bool,
    pub mc_meta_source: String,
    pub mc_file_source: String,
    pub modrinth_source: String,
    pub curseforge_source: String,
    pub mod_chinese_prefix: bool,
    pub preserve_name_affixes: bool,
    pub instance_count: u32,
    pub loader_counts: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartupEvent {
    pub first_screen_ms: u32,
    pub window_width: u32,
    pub window_height: u32,
    pub is_onboarding: bool,
    pub restored_from_tray: bool,
    pub recovered_tx_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchTelemetryEvent {
    pub mc_version: String,
    pub loader_kind: String,
    pub loader_version: String,
    pub aux_loaders: Vec<String>,
    pub java_major: u16,
    pub java_source: String,
    pub max_memory_mb: u32,
    pub gc_preset: String,
    pub enabled_mods: u32,
    pub disabled_mods: u32,
    pub shader_packs: u32,
    pub resource_packs: u32,
    pub quick_play_kind: String,
    pub preflight_ms: u32,
    pub prepare_ms: u32,
    pub spawn_to_menu_ms: Option<u32>,
    pub play_duration_secs: u32,
    pub exit_code: Option<i32>,
    pub outcome: String,
    pub error_code: String,
    pub crash_category: String,
    pub crash_summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferTelemetryEvent {
    pub action: String,
    pub platform: String,
    pub source_policy: String,
    pub actual_source: String,
    pub total_files: u32,
    pub total_bytes: u64,
    pub duration_ms: u32,
    pub avg_speed_kib_s: u32,
    pub retries: u32,
    pub hash_mismatches: u32,
    pub segmented: bool,
    pub success: bool,
    pub error_code: String,
    pub failed_domain: String,
    pub http_status: Option<u16>,
    pub root_cause: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeatureUsageEvent {
    pub counts: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorTelemetryEvent {
    pub source: String,
    pub boundary: String,
    pub error_code: String,
    pub fingerprint: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedEvent {
    pub event_id: String,
    pub occurred_at: u64,
    pub day: String,
    #[serde(flatten)]
    pub event: TelemetryEvent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchPayload {
    pub schema_version: u8,
    pub batch_id: String,
    pub installation_id: String,
    pub app_version: String,
    pub sent_at: u64,
    pub events: Vec<QueuedEvent>,
}

/// 将 Unix 毫秒时间戳转换为 `YYYY-MM-DD`（UTC），不引入额外日期库。
pub fn utc_day_from_millis(millis: u64) -> String {
    let days = i64::try_from(millis / 86_400_000).unwrap_or(0);
    // Howard Hinnant civil-from-days 算法
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}")
}

/// 读取宿主机系统名与系统版本号（脱敏安全，不含主机名或用户名）。
pub fn host_os_summary() -> (String, String) {
    let name = sysinfo::System::name().unwrap_or_else(|_| std::env::consts::OS.to_owned());
    let version = sysinfo::System::os_version().unwrap_or_default();
    (name, version)
}

/// 只允许白名单官方/内置镜像域名上报，避免任何自定义镜像、私服或内网地址外传。
pub fn classify_telemetry_domain(host_or_url: &str) -> String {
    let trimmed = host_or_url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let host = url_host(trimmed).unwrap_or_else(|| {
        trimmed
            .trim_start_matches("http://")
            .split(['/', '?', '#', ':'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    });
    if host.is_empty() {
        return String::new();
    }
    if ALLOWED_TELEMETRY_HOSTS.contains(&host.as_str()) {
        host
    } else {
        "custom".to_owned()
    }
}

/// 清洗显卡名称：去除可能混入的 PCI/序列号/路径片段并限制长度。
pub fn sanitize_gpu_name(raw: &str) -> String {
    let clean = sanitize_telemetry_text(raw, MAX_GPU_NAME_CHARS);
    clean
        .split_whitespace()
        .filter(|tok| {
            let lower = tok.to_ascii_lowercase();
            !lower.starts_with("ven_")
                && !lower.starts_with("dev_")
                && !lower.starts_with("subsys_")
                && !lower.starts_with("pci\\")
        })
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_GPU_NAME_CHARS)
        .collect()
}

pub fn sanitize_key_token(raw: &str, max_chars: usize) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .take(max_chars)
        .collect()
}

pub fn compute_error_fingerprint(source: &str, code: &str, summary: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(source.as_bytes());
    hasher.update(b"|");
    hasher.update(code.as_bytes());
    hasher.update(b"|");
    hasher.update(summary.as_bytes());
    let digest = hasher.finalize();
    lumi_foundation::hex::to_hex(&digest[..8])
}

fn clean_short(text: &str) -> String {
    sanitize_telemetry_text(text, MAX_SHORT_TAG_CHARS)
}

fn clean_text(text: &str) -> String {
    sanitize_telemetry_text(text, MAX_TELEMETRY_TEXT_CHARS)
}

impl TelemetryEvent {
    /// 入队前强制对全部可变字段做脱敏、白名单收敛与长度截断。
    pub fn sanitized(self) -> Self {
        match self {
            TelemetryEvent::AppHeartbeat(mut e) => {
                e.app_version = clean_short(&e.app_version);
                e.channel = clean_short(&e.channel);
                e.os_name = clean_short(&e.os_name);
                e.os_version = clean_short(&e.os_version);
                e.arch = clean_short(&e.arch);
                e.gpu_name = sanitize_gpu_name(&e.gpu_name);
                e.gpu_tier = clean_short(&e.gpu_tier);
                e.language = clean_short(&e.language);
                e.theme = clean_short(&e.theme);
                e.effects = clean_short(&e.effects);
                e.proxy_mode = match e.proxy_mode.as_str() {
                    "system" | "direct" | "custom" => e.proxy_mode,
                    _ => "unknown".to_owned(),
                };
                e.mc_meta_source = clean_short(&e.mc_meta_source);
                e.mc_file_source = clean_short(&e.mc_file_source);
                e.modrinth_source = clean_short(&e.modrinth_source);
                e.curseforge_source = clean_short(&e.curseforge_source);
                e.loader_counts = e
                    .loader_counts
                    .into_iter()
                    .filter_map(|(k, v)| {
                        let key = sanitize_key_token(&k, MAX_SHORT_TAG_CHARS);
                        (!key.is_empty()).then_some((key, v))
                    })
                    .take(MAX_LOADER_KEYS)
                    .collect();
                TelemetryEvent::AppHeartbeat(e)
            }
            TelemetryEvent::AppStartup(e) => TelemetryEvent::AppStartup(e),
            TelemetryEvent::LaunchOutcome(mut e) => {
                e.mc_version = clean_short(&e.mc_version);
                e.loader_kind = clean_short(&e.loader_kind);
                e.loader_version = clean_short(&e.loader_version);
                e.aux_loaders = e
                    .aux_loaders
                    .into_iter()
                    .map(|s| clean_short(&s))
                    .filter(|s| !s.is_empty())
                    .take(MAX_AUX_LOADERS)
                    .collect();
                e.java_source = match e.java_source.as_str() {
                    "system" | "managed" | "custom" => e.java_source,
                    _ => "unknown".to_owned(),
                };
                e.gc_preset = clean_short(&e.gc_preset);
                e.quick_play_kind = match e.quick_play_kind.as_str() {
                    "none" | "world" | "server" => e.quick_play_kind,
                    _ => "none".to_owned(),
                };
                e.outcome = match e.outcome.as_str() {
                    "ok" | "preflight_blocked" | "auth_failed" | "crashed" | "killed"
                    | "launch_failed" => e.outcome,
                    _ => "launch_failed".to_owned(),
                };
                e.error_code = clean_short(&e.error_code);
                e.crash_category = clean_short(&e.crash_category);
                e.crash_summary = clean_text(&e.crash_summary);
                TelemetryEvent::LaunchOutcome(e)
            }
            TelemetryEvent::TransferOutcome(mut e) => {
                e.action = clean_short(&e.action);
                e.platform = clean_short(&e.platform);
                e.source_policy = clean_short(&e.source_policy);
                e.actual_source = clean_short(&e.actual_source);
                e.error_code = clean_short(&e.error_code);
                e.failed_domain = classify_telemetry_domain(&e.failed_domain);
                e.root_cause = clean_short(&e.root_cause);
                TelemetryEvent::TransferOutcome(e)
            }
            TelemetryEvent::FeatureUsage(e) => {
                let counts = e
                    .counts
                    .into_iter()
                    .filter_map(|(k, v)| {
                        let key = sanitize_key_token(&k, 48);
                        (!key.is_empty() && v > 0).then_some((key, v))
                    })
                    .take(MAX_FEATURE_KEYS)
                    .collect();
                TelemetryEvent::FeatureUsage(FeatureUsageEvent { counts })
            }
            TelemetryEvent::ErrorEvent(mut e) => {
                e.source = clean_short(&e.source);
                e.boundary = clean_short(&e.boundary);
                e.error_code = clean_short(&e.error_code);
                e.summary = clean_text(&e.summary);
                if e.fingerprint.is_empty() {
                    e.fingerprint = compute_error_fingerprint(&e.source, &e.error_code, &e.summary);
                } else {
                    e.fingerprint = sanitize_key_token(&e.fingerprint, 32);
                }
                TelemetryEvent::ErrorEvent(e)
            }
        }
    }
}
