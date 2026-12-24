//! 纯本地 7 日游玩周报统计（独立于每次 20 条上限的启动记录轮转，永不联网上报）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use lumi_foundation::fs::{read_json, write_json_atomic};
use lumi_instance::META_DIR;

const STATS_FILE: &str = "play-stats.json";
const STATS_SCHEMA_VERSION: u32 = 1;
const MAX_RETAINED_SESSIONS: usize = 5000;
const MS_PER_DAY: i64 = 86_400_000;
pub const DEFAULT_HEATMAP_DAYS: u32 = 365;
pub const MAX_HEATMAP_DAYS: u32 = 366;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaySessionRecord {
    pub instance_id: String,
    pub instance_name: String,
    pub world: Option<String>,
    pub started_at_ms: f64,
    pub ended_at_ms: f64,
    pub duration_secs: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatsFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    sessions: Vec<PlaySessionRecord>,
}

fn default_version() -> u32 {
    STATS_SCHEMA_VERSION
}

impl Default for StatsFile {
    fn default() -> Self {
        Self {
            version: STATS_SCHEMA_VERSION,
            sessions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct DailyPlayBucket {
    pub date_label: String,
    pub day_start_ms: f64,
    pub seconds: f64,
    pub sessions: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PlayEntityStat {
    pub name: String,
    pub seconds: f64,
    pub sessions: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct WeeklyReport {
    pub total_seconds: f64,
    pub session_count: u32,
    pub longest_session_secs: f64,
    pub daily: Vec<DailyPlayBucket>,
    pub top_instances: Vec<PlayEntityStat>,
    pub top_worlds: Vec<PlayEntityStat>,
}

/// 游玩日历热力图的单日聚合数据（纯本地统计，不联网）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PlayHeatmapDay {
    /// 本地自然日（`YYYY-MM-DD`）
    pub date: String,
    /// 当日累计游玩时长（秒）
    pub play_secs: f64,
    /// 当日游玩次数
    pub sessions: u32,
}

fn stats_path(game_root: &Path) -> PathBuf {
    game_root.join(META_DIR).join(STATS_FILE)
}

/// 记录一次游玩时长（仅本地追加并保留最近 2000 条有效记录）。
pub fn append_session(game_root: &Path, entry: PlaySessionRecord) {
    if !entry.duration_secs.is_finite() || entry.duration_secs <= 0.0 {
        return;
    }
    let path = stats_path(game_root);
    let mut file: StatsFile = match read_json(&path) {
        Ok(Some(existing)) => existing,
        Ok(None) => StatsFile::default(),
        Err(error) => {
            if path.is_file() {
                let ts = entry.ended_at_ms.max(0.0) as u64;
                let backup = path.with_file_name(format!("play-stats.corrupt-{ts}.json"));
                if let Err(rename_err) = std::fs::rename(&path, &backup) {
                    tracing::warn!(%error, %rename_err, "游玩统计文件损坏且备份失败，将重建");
                } else {
                    tracing::warn!(%error, backup = %backup.display(), "游玩统计文件损坏，已自动备份并重置");
                }
            } else {
                tracing::warn!(%error, "读取游玩统计失败，将创建新文件");
            }
            StatsFile::default()
        }
    };
    file.version = STATS_SCHEMA_VERSION;
    file.sessions.push(entry);
    if file.sessions.len() > MAX_RETAINED_SESSIONS {
        let drop_n = file.sessions.len() - MAX_RETAINED_SESSIONS;
        file.sessions.drain(0..drop_n);
    }
    if let Err(error) = write_json_atomic(&path, &file) {
        tracing::warn!(%error, "保存本地游玩统计失败");
    }
}

/// Unix 纪元天号 → (年, 月, 日)，用于无额外日期依赖计算本地 MM/DD。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

/// 生成截至 `now_ms` 的本地最近 7 个自然日游玩周报。
pub fn weekly_report(game_root: &Path, now_ms: f64, utc_offset_minutes: i32) -> WeeklyReport {
    weekly_report_named(game_root, now_ms, utc_offset_minutes, &HashMap::new())
}

/// 生成截至 `now_ms` 的本地最近 7 个自然日游玩周报，按 `instance_id` 聚合并优先显示最新/实时实例名称。
pub fn weekly_report_named(
    game_root: &Path,
    now_ms: f64,
    utc_offset_minutes: i32,
    live_instance_names: &HashMap<String, String>,
) -> WeeklyReport {
    let offset_ms = i64::from(utc_offset_minutes.clamp(-840, 840)) * 60_000;
    let local_now_ms = now_ms as i64 + offset_ms;
    let today_day = local_now_ms.div_euclid(MS_PER_DAY);
    let start_day = today_day - 6;

    let mut daily: Vec<DailyPlayBucket> = (start_day..=today_day)
        .map(|day| {
            let (_, m, d) = civil_from_days(day);
            DailyPlayBucket {
                date_label: format!("{m:02}/{d:02}"),
                day_start_ms: (day * MS_PER_DAY - offset_ms) as f64,
                seconds: 0.0,
                sessions: 0,
            }
        })
        .collect();

    let file: StatsFile = match read_json(&stats_path(game_root)) {
        Ok(Some(existing)) => existing,
        Ok(None) => StatsFile::default(),
        Err(error) => {
            tracing::warn!(%error, "读取游玩统计失败，暂按空数据生成周报");
            StatsFile::default()
        }
    };

    let mut total_seconds = 0.0;
    let mut session_count = 0u32;
    let mut longest_session_secs = 0.0f64;
    // 按 instance_id 聚合：(最新 ended_at_ms, 历史最近名称, 总秒数, 总次数)
    let mut instances_by_id: HashMap<String, (f64, String, f64, u32)> = HashMap::new();
    let mut worlds: HashMap<String, (f64, u32)> = HashMap::new();

    for item in file.sessions {
        if !item.duration_secs.is_finite() || item.duration_secs <= 0.0 {
            continue;
        }
        let local_end = item.ended_at_ms as i64 + offset_ms;
        let item_day = local_end.div_euclid(MS_PER_DAY);
        if item_day < start_day || item_day > today_day {
            continue;
        }
        let bucket_idx = (item_day - start_day) as usize;
        if let Some(bucket) = daily.get_mut(bucket_idx) {
            bucket.seconds += item.duration_secs;
            bucket.sessions += 1;
        }
        total_seconds += item.duration_secs;
        session_count += 1;
        longest_session_secs = longest_session_secs.max(item.duration_secs);

        let fallback_name = if item.instance_name.trim().is_empty() {
            item.instance_id.clone()
        } else {
            item.instance_name.clone()
        };
        let entry = instances_by_id
            .entry(item.instance_id.clone())
            .or_insert_with(|| (item.ended_at_ms, fallback_name.clone(), 0.0, 0));
        if item.ended_at_ms >= entry.0 && !item.instance_name.trim().is_empty() {
            entry.0 = item.ended_at_ms;
            entry.1 = item.instance_name.clone();
        }
        entry.2 += item.duration_secs;
        entry.3 += 1;

        if let Some(world) = item
            .world
            .as_deref()
            .map(str::trim)
            .filter(|w| !w.is_empty())
        {
            let world_entry = worlds.entry(world.to_owned()).or_insert((0.0, 0));
            world_entry.0 += item.duration_secs;
            world_entry.1 += 1;
        }
    }

    let instances: HashMap<String, (f64, u32)> = instances_by_id.into_iter().fold(
        HashMap::new(),
        |mut acc, (id, (_ts, fallback, secs, count))| {
            let name = live_instance_names
                .get(&id)
                .map(String::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .map(str::to_owned)
                .unwrap_or(fallback);
            let slot = acc.entry(name).or_insert((0.0, 0));
            slot.0 += secs;
            slot.1 += count;
            acc
        },
    );

    let to_sorted = |map: HashMap<String, (f64, u32)>| {
        let mut items: Vec<PlayEntityStat> = map
            .into_iter()
            .map(|(name, (seconds, sessions))| PlayEntityStat {
                name,
                seconds,
                sessions,
            })
            .collect();
        items.sort_by(|a, b| {
            b.seconds
                .total_cmp(&a.seconds)
                .then_with(|| a.name.cmp(&b.name))
        });
        items.truncate(5);
        items
    };

    WeeklyReport {
        total_seconds,
        session_count,
        longest_session_secs,
        daily,
        top_instances: to_sorted(instances),
        top_worlds: to_sorted(worlds),
    }
}

fn normalize_heatmap_days(days: u32) -> u32 {
    if days == 0 {
        DEFAULT_HEATMAP_DAYS
    } else {
        days.clamp(1, MAX_HEATMAP_DAYS)
    }
}

/// 读取本地游玩统计并按自然日聚合最近 `days` 天（`0` 视为默认 365，结果限 `1..=366`）。
/// 返回按日期升序排列的连续自然日列表，无游玩记录的日期为 `play_secs = 0.0, sessions = 0`。
pub fn play_heatmap(
    game_root: &Path,
    now_ms: f64,
    days: u32,
    utc_offset_minutes: i32,
) -> Vec<PlayHeatmapDay> {
    let span = i64::from(normalize_heatmap_days(days));
    let offset_ms = i64::from(utc_offset_minutes.clamp(-840, 840)) * 60_000;
    let local_now_ms = now_ms as i64 + offset_ms;
    let today_day = local_now_ms.div_euclid(MS_PER_DAY);
    let start_day = today_day - (span - 1);

    let mut buckets: Vec<PlayHeatmapDay> = (start_day..=today_day)
        .map(|day| {
            let (y, m, d) = civil_from_days(day);
            PlayHeatmapDay {
                date: format!("{y:04}-{m:02}-{d:02}"),
                play_secs: 0.0,
                sessions: 0,
            }
        })
        .collect();

    let file: StatsFile = match read_json(&stats_path(game_root)) {
        Ok(Some(existing)) => existing,
        Ok(None) => StatsFile::default(),
        Err(error) => {
            tracing::warn!(%error, "读取游玩统计失败，暂按空数据生成热力图");
            StatsFile::default()
        }
    };

    for item in file.sessions {
        if !item.duration_secs.is_finite()
            || item.duration_secs <= 0.0
            || !item.ended_at_ms.is_finite()
        {
            continue;
        }
        let local_end = item.ended_at_ms as i64 + offset_ms;
        let item_day = local_end.div_euclid(MS_PER_DAY);
        if item_day < start_day || item_day > today_day {
            continue;
        }
        let idx = (item_day - start_day) as usize;
        if let Some(bucket) = buckets.get_mut(idx) {
            bucket.play_secs += item.duration_secs;
            bucket.sessions = bucket.sessions.saturating_add(1);
        }
    }

    buckets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_sessions_beyond_20_launch_limit_and_computes_7_day_report() {
        let root = tempfile::tempdir().unwrap();
        // UTC 2026-06-10 12:00:00
        let now_ms = 1_781_092_800_000.0;
        // 写入 25 条记录（超过 launch/record.rs KEEP=20 上限，全部保留），外加一条 10 天前旧记录
        append_session(
            root.path(),
            PlaySessionRecord {
                instance_id: "old".to_owned(),
                instance_name: "Old Pack".to_owned(),
                world: Some("Old World".to_owned()),
                started_at_ms: now_ms - 10.0 * MS_PER_DAY as f64 - 600_000.0,
                ended_at_ms: now_ms - 10.0 * MS_PER_DAY as f64,
                duration_secs: 600.0,
            },
        );
        for i in 0..25 {
            append_session(
                root.path(),
                PlaySessionRecord {
                    instance_id: "inst-1".to_owned(),
                    instance_name: "Lumi Survival".to_owned(),
                    world: Some("Starlight".to_owned()),
                    started_at_ms: now_ms - 120_000.0 * (i as f64 + 1.0),
                    ended_at_ms: now_ms - 120_000.0 * (i as f64),
                    duration_secs: 120.0,
                },
            );
        }

        let report = weekly_report(root.path(), now_ms, 0);
        assert_eq!(report.daily.len(), 7);
        assert_eq!(report.session_count, 25);
        assert_eq!(report.total_seconds, 3000.0);
        assert_eq!(report.longest_session_secs, 120.0);
        assert_eq!(report.top_instances[0].name, "Lumi Survival");
        assert_eq!(report.top_worlds[0].name, "Starlight");
    }

    #[test]
    fn aggregates_renamed_instance_under_latest_or_live_name() {
        let root = tempfile::tempdir().unwrap();
        let now_ms = 1_781_092_800_000.0;
        append_session(
            root.path(),
            PlaySessionRecord {
                instance_id: "inst-a".to_owned(),
                instance_name: "Old Name".to_owned(),
                world: None,
                started_at_ms: now_ms - 500_000.0,
                ended_at_ms: now_ms - 200_000.0,
                duration_secs: 300.0,
            },
        );
        append_session(
            root.path(),
            PlaySessionRecord {
                instance_id: "inst-a".to_owned(),
                instance_name: "Mid Name".to_owned(),
                world: None,
                started_at_ms: now_ms - 100_000.0,
                ended_at_ms: now_ms - 40_000.0,
                duration_secs: 60.0,
            },
        );

        let no_live = weekly_report(root.path(), now_ms, 0);
        assert_eq!(no_live.top_instances.len(), 1);
        assert_eq!(no_live.top_instances[0].name, "Mid Name");
        assert_eq!(no_live.top_instances[0].seconds, 360.0);
        assert_eq!(no_live.top_instances[0].sessions, 2);

        let live = HashMap::from([("inst-a".to_owned(), "Live Renamed".to_owned())]);
        let with_live = weekly_report_named(root.path(), now_ms, 0, &live);
        assert_eq!(with_live.top_instances.len(), 1);
        assert_eq!(with_live.top_instances[0].name, "Live Renamed");
        assert_eq!(with_live.top_instances[0].seconds, 360.0);
    }

    #[test]
    fn backs_up_corrupt_stats_file_before_appending() {
        let root = tempfile::tempdir().unwrap();
        let path = stats_path(root.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{corrupt json").unwrap();

        let now_ms = 1_781_092_800_000.0;
        append_session(
            root.path(),
            PlaySessionRecord {
                instance_id: "inst-1".to_owned(),
                instance_name: "Pack".to_owned(),
                world: None,
                started_at_ms: now_ms - 60_000.0,
                ended_at_ms: now_ms,
                duration_secs: 60.0,
            },
        );

        let report = weekly_report(root.path(), now_ms, 0);
        assert_eq!(report.total_seconds, 60.0);
        let backups: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("play-stats.corrupt-")
            })
            .collect();
        assert_eq!(backups.len(), 1);
    }

    #[test]
    fn play_heatmap_aggregates_by_local_calendar_day_and_clamps_range() {
        let root = tempfile::tempdir().unwrap();
        // UTC 2024-03-01 01:00:00（闰年 2024-02-29 的次日）
        let now_ms = 1_709_254_800_000.0;
        // 落在 UTC 2024-02-29 22:00:00：
        // - UTC+0 时区属于 2024-02-29
        // - UTC+8 时区属于 2024-03-01 06:00:00
        let leap_eve_ms = now_ms - 3.0 * 3_600_000.0;
        append_session(
            root.path(),
            PlaySessionRecord {
                instance_id: "inst-1".to_owned(),
                instance_name: "Lumi".to_owned(),
                world: None,
                started_at_ms: leap_eve_ms - 1_800_000.0,
                ended_at_ms: leap_eve_ms,
                duration_secs: 1800.0,
            },
        );
        append_session(
            root.path(),
            PlaySessionRecord {
                instance_id: "inst-1".to_owned(),
                instance_name: "Lumi".to_owned(),
                world: None,
                started_at_ms: now_ms - 600_000.0,
                ended_at_ms: now_ms,
                duration_secs: 600.0,
            },
        );
        // 400 天前的老记录不应进入 365/366 窗口
        append_session(
            root.path(),
            PlaySessionRecord {
                instance_id: "inst-old".to_owned(),
                instance_name: "Old".to_owned(),
                world: None,
                started_at_ms: now_ms - 400.0 * MS_PER_DAY as f64 - 300_000.0,
                ended_at_ms: now_ms - 400.0 * MS_PER_DAY as f64,
                duration_secs: 300.0,
            },
        );

        // 默认 0 -> 365 天，超出 366 -> 夹紧到 366 天
        assert_eq!(play_heatmap(root.path(), now_ms, 0, 0).len(), 365);
        assert_eq!(play_heatmap(root.path(), now_ms, 999, 0).len(), 366);

        // UTC+0：最近 3 天应为 2024-02-28、2024-02-29、2024-03-01
        let utc_days = play_heatmap(root.path(), now_ms, 3, 0);
        assert_eq!(
            utc_days,
            vec![
                PlayHeatmapDay {
                    date: "2024-02-28".to_owned(),
                    play_secs: 0.0,
                    sessions: 0,
                },
                PlayHeatmapDay {
                    date: "2024-02-29".to_owned(),
                    play_secs: 1800.0,
                    sessions: 1,
                },
                PlayHeatmapDay {
                    date: "2024-03-01".to_owned(),
                    play_secs: 600.0,
                    sessions: 1,
                },
            ]
        );

        // UTC+8（+480 分钟）：两次游玩均落在 2024-03-01
        let cst_days = play_heatmap(root.path(), now_ms, 2, 480);
        assert_eq!(
            cst_days,
            vec![
                PlayHeatmapDay {
                    date: "2024-02-29".to_owned(),
                    play_secs: 0.0,
                    sessions: 0,
                },
                PlayHeatmapDay {
                    date: "2024-03-01".to_owned(),
                    play_secs: 2400.0,
                    sessions: 2,
                },
            ]
        );
    }
}
