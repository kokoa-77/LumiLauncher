use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use lumi_foundation::config::SegmentMode;
use lumi_foundation::fs::{remove_with_win_retry, remove_with_win_retry_sync};

use super::super::download::DownloadItem;
use super::super::throttle::DiskMediaKind;
use super::{MIN_SPLIT_CHUNK, MIN_VICTIM_REMAINING};

pub const MIN_SEGMENT_FILE_SIZE: u64 = 4 * 1024 * 1024; // 4 MiB

pub fn align_4k_down(offset: u64) -> u64 {
    offset & !4095u64
}

pub fn part_seg_path(target: &Path, seg_id: u32) -> PathBuf {
    let mut name = target
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(format!(".part.s{seg_id}"));
    target.with_file_name(name)
}

pub fn part_meta_path(target: &Path) -> PathBuf {
    let mut name = target
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".part.meta");
    target.with_file_name(name)
}

/// 分段准入总门控（零 HEAD 前置判定）。
#[allow(clippy::too_many_arguments)]
pub fn can_segment(
    item: &DownloadItem,
    segment_mode: SegmentMode,
    disk_kind: DiskMediaKind,
    disk_ewma_ms: f64,
    sni_blocked: bool,
    effective_limit_kib: u32,
) -> bool {
    if segment_mode == SegmentMode::Off || disk_kind == DiskMediaKind::Hdd {
        return false;
    }
    if disk_ewma_ms >= 50.0 || sni_blocked {
        return false;
    }
    if effective_limit_kib > 0 && effective_limit_kib < 2048 {
        return false;
    }
    item.size.is_some_and(|sz| sz >= MIN_SEGMENT_FILE_SIZE)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedSegment {
    pub id: u32,
    pub start: u64,
    pub end: u64,
    pub written: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartMeta {
    pub total_size: u64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub segments: Vec<SavedSegment>,
}

impl PartMeta {
    pub(super) fn validator_matches(
        &self,
        etag: Option<&str>,
        last_modified: Option<&str>,
    ) -> bool {
        if let (Some(a), Some(b)) = (&self.etag, etag) {
            return a == b;
        }
        if let (Some(a), Some(b)) = (&self.last_modified, last_modified) {
            return a == b;
        }
        // 两者都没变或仅一方不存在时不误杀同体积强哈希文件
        self.etag.is_none() || etag.is_none()
    }
}

pub enum SegmentedOutcome {
    /// 成功落盘完成；返回新接收的字节数与使用过的候选主版本号。
    Done { received: u64 },
    /// 用户按下暂停；所有 `.part.s*` 与 `.part.meta` 已刷新落盘，等待恢复后重进。
    Paused,
    /// 下载取消。
    Cancelled,
    /// 当前 URL 不可继续或需换源。
    NextUrl(String),
    /// 可重试错误。
    Retry {
        reason: String,
        delay_override: Option<Duration>,
        connect_failed: bool,
    },
}

pub(super) struct SegmentState {
    pub(super) id: u32,
    pub(super) start: u64,
    pub(super) end: AtomicU64,
    pub(super) written: AtomicU64,
    pub(super) speed_bps: AtomicU64,
    pub(super) last_rx_ms: AtomicU64,
    pub(super) started_at: Instant,
    pub(super) done: AtomicBool,
}

impl SegmentState {
    pub(super) fn new(id: u32, start: u64, end: u64, written: u64, now_ms: u64) -> Self {
        Self {
            id,
            start,
            end: AtomicU64::new(end),
            written: AtomicU64::new(written),
            speed_bps: AtomicU64::new(0),
            last_rx_ms: AtomicU64::new(now_ms),
            started_at: Instant::now(),
            done: AtomicBool::new(false),
        }
    }

    pub(super) fn cursor(&self) -> u64 {
        self.start
            .saturating_add(self.written.load(Ordering::Acquire))
    }

    pub(super) fn remaining(&self) -> u64 {
        let end = self.end.load(Ordering::Acquire);
        let cursor = self.cursor();
        (end + 1).saturating_sub(cursor)
    }
}

pub(super) struct Coordinator {
    pub(super) segments: Mutex<Vec<Arc<SegmentState>>>,
    pub(super) next_id: Mutex<u32>,
    started_epoch_ms: Instant,
}

impl Coordinator {
    pub(super) fn new(initial: Vec<Arc<SegmentState>>, next_id: u32) -> Self {
        Self {
            segments: Mutex::new(initial),
            next_id: Mutex::new(next_id),
            started_epoch_ms: Instant::now(),
        }
    }

    pub(super) fn now_rel_ms(&self) -> u64 {
        u64::try_from(self.started_epoch_ms.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// 按 ETA 工作窃取：选剩余 ETA 最大的慢活跃段，在 4 KiB 边界速度加权切分。
    pub(super) fn try_steal(&self, thief_speed_bps: u64) -> Option<(Arc<SegmentState>, bool)> {
        let now = Instant::now();
        let now_ms = self.now_rel_ms();
        let mut guard = self.segments.lock().unwrap_or_else(|e| e.into_inner());
        let mut best: Option<(usize, f64, bool)> = None;

        for (idx, seg) in guard.iter().enumerate() {
            if seg.done.load(Ordering::Acquire) {
                continue;
            }
            let written = seg.written.load(Ordering::Acquire);
            if now.saturating_duration_since(seg.started_at) < Duration::from_millis(1500)
                && written == 0
            {
                continue;
            }
            let rem = seg.remaining();
            let last_rx = seg.last_rx_ms.load(Ordering::Acquire);
            let stalled = now_ms.saturating_sub(last_rx) > 1000 && written > 0;
            if stalled {
                if rem < MIN_SPLIT_CHUNK {
                    continue;
                }
            } else if rem < MIN_VICTIM_REMAINING {
                continue;
            }
            let v_bps = if stalled {
                32 * 1024
            } else {
                seg.speed_bps.load(Ordering::Acquire).max(32 * 1024)
            };
            let eta = rem as f64 / v_bps as f64;
            if !stalled && eta < 1.0 {
                continue;
            }
            if best.is_none_or(|(_, best_eta, _)| eta > best_eta) {
                best = Some((idx, eta, stalled));
            }
        }

        let (victim_idx, _, stalled) = best?;
        let victim = guard[victim_idx].clone();
        let cursor = victim.cursor();
        let old_end = victim.end.load(Ordering::Acquire);
        let rem = (old_end + 1).saturating_sub(cursor);
        if rem < MIN_VICTIM_REMAINING {
            return None;
        }
        let v_victim = victim.speed_bps.load(Ordering::Acquire).max(32 * 1024) as f64;
        let v_thief = thief_speed_bps.max(32 * 1024) as f64;
        let ratio = v_victim / (v_victim + v_thief);
        let raw_victim_keep =
            (rem as f64 * ratio).clamp(MIN_SPLIT_CHUNK as f64, (rem - MIN_SPLIT_CHUNK) as f64);
        let mut split = align_4k_down(cursor + raw_victim_keep as u64);
        let min_split = cursor + MIN_SPLIT_CHUNK;
        let max_split = old_end + 1 - MIN_SPLIT_CHUNK;
        if split < min_split {
            split = min_split;
        }
        if split > max_split {
            split = max_split;
        }
        if split <= cursor || old_end < split {
            return None;
        }

        victim.end.store(split - 1, Ordering::Release);
        let seg_id = {
            let mut id_guard = self.next_id.lock().unwrap_or_else(|e| e.into_inner());
            let id = *id_guard;
            *id_guard += 1;
            id
        };
        let new_seg = Arc::new(SegmentState::new(seg_id, split, old_end, 0, now_ms));
        guard.push(new_seg.clone());
        Some((new_seg, stalled))
    }

    pub(super) fn snapshot_meta(
        &self,
        total_size: u64,
        etag: Option<String>,
        lm: Option<String>,
    ) -> PartMeta {
        let guard = self.segments.lock().unwrap_or_else(|e| e.into_inner());
        let segments = guard
            .iter()
            .filter_map(|s| {
                let end = s.end.load(Ordering::Acquire);
                let written = s.written.load(Ordering::Acquire).min(end + 1 - s.start);
                if end < s.start {
                    return None;
                }
                Some(SavedSegment {
                    id: s.id,
                    start: s.start,
                    end,
                    written,
                })
            })
            .collect();
        PartMeta {
            total_size,
            etag,
            last_modified: lm,
            segments,
        }
    }

    pub(super) fn total_remaining(&self) -> u64 {
        let guard = self.segments.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().map(|s| s.remaining()).sum()
    }

    pub(super) fn max_segment_remaining(&self) -> u64 {
        let guard = self.segments.lock().unwrap_or_else(|e| e.into_inner());
        guard.iter().map(|s| s.remaining()).max().unwrap_or(0)
    }

    pub(super) fn segment_speed(&self, seg_id: u32) -> u64 {
        let guard = self.segments.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .find(|s| s.id == seg_id)
            .map_or(0, |s| s.speed_bps.load(Ordering::Acquire))
    }

    pub(super) fn active_count(&self) -> usize {
        let guard = self.segments.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .iter()
            .filter(|s| !s.done.load(Ordering::Acquire) && s.remaining() > 0)
            .count()
    }
}

/// 清理 `target` 所属的 `.part.s*` 与 `.part.meta` 碎片。
pub async fn clean_segment_artifacts(target: &Path, cancel: &CancellationToken) {
    let meta = part_meta_path(target);
    let _ = remove_with_win_retry(&meta, cancel).await;
    if let (Some(parent), Some(fname)) = (target.parent(), target.file_name()) {
        let prefix = format!("{}.part.s", fname.to_string_lossy());
        if let Ok(mut rd) = tokio::fs::read_dir(parent).await {
            while let Ok(Some(entry)) = rd.next_entry().await {
                if entry.file_name().to_string_lossy().starts_with(&prefix) {
                    let _ = remove_with_win_retry(&entry.path(), cancel).await;
                }
            }
        }
    }
}

/// 检查 `.part` / `.part.meta` 是否可续传（存在任意碎片文件）。
pub fn has_resumable_artifacts(target: &Path) -> bool {
    part_meta_path(target).is_file() || part_seg_path(target, 0).is_file()
}

/// 清理超过指定存活时间的孤儿 `.part` / `.part.s*` / `.part.meta` 文件（供启动延迟 GC 与存储清理面板复用）。
pub fn clean_orphan_part_files(root: &Path, min_age: Duration) -> (u64, u64) {
    process_orphan_parts(root, min_age, true)
}

/// 扫描超过指定存活时间的孤儿 `.part` / `.part.s*` / `.part.meta` 占用字节与数量。
pub fn scan_orphan_part_files(root: &Path, min_age: Duration) -> (u64, u64) {
    process_orphan_parts(root, min_age, false)
}

fn process_orphan_parts(root: &Path, min_age: Duration, delete: bool) -> (u64, u64) {
    const SUBDIRS: &[&str] = &[
        ".mcl-tmp",
        ".mcl-store",
        "libraries",
        "assets",
        "versions",
        "instances",
    ];
    let mut bytes = 0u64;
    let mut files = 0u64;

    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if depth == 0 {
                    let name = entry.file_name();
                    if !SUBDIRS.iter().any(|s| name.to_string_lossy() == *s) {
                        continue;
                    }
                }
                if depth < 8 {
                    stack.push((p, depth + 1));
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_orphan_part_name(&name) {
                continue;
            }
            let old_enough = if min_age.is_zero() {
                true
            } else {
                meta.modified()
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age >= min_age)
            };
            if !old_enough {
                continue;
            }
            let len = meta.len();
            if delete {
                if remove_with_win_retry_sync(&p).is_ok() {
                    bytes = bytes.saturating_add(len);
                    files = files.saturating_add(1);
                }
            } else {
                bytes = bytes.saturating_add(len);
                files = files.saturating_add(1);
            }
        }
    }
    (bytes, files)
}

fn is_orphan_part_name(name: &str) -> bool {
    if name.ends_with(".part") || name.ends_with(".part.meta") || name.ends_with(".part.etag") {
        return true;
    }
    if let Some((_, suffix)) = name.rsplit_once(".part.s") {
        return !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit());
    }
    false
}
