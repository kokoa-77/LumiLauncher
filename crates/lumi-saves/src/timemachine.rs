//! 微光时光机：基于 `lumi_storage::PackStore`（FastCDC + BLAKE3 + Zstd）的世界增量快照与单区块精准回溯。
//!
//! - 快照清单持久化在 `<instance>/Lumi/timemachine/<world_key>/<snapshot_id>.json`；
//! - 分块内容按 `BLAKE3` 去重落盘至 `<game_root>/.mcl-store/v2/packs/`；
//! - 任何整档还原或单区块精准回溯执行前，强制自动创建安全保护点，杜绝误操作丢档。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use flate2::read::GzDecoder;
use lumi_foundation::fs::{read_json, safe_join, write_atomic, write_json_atomic};
use lumi_foundation::now_millis;
use lumi_foundation::paths::META_DIR;
use lumi_storage::{ChunkRef, PackError, PackStore, blake3_hex};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{cover, world_dir};

const TIMEMACHINE_DIR: &str = "timemachine";
const MAX_SNAPSHOT_FILE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_MCA_SECTOR_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const SECTOR_SIZE: usize = 4096;

#[derive(Debug, Error)]
pub enum TimeMachineError {
    #[error("世界路径无效：{0}")]
    InvalidPath(String),
    #[error("找不到指定快照：{0}")]
    SnapshotNotFound(String),
    #[error("快照存储失败：{0}")]
    Pack(#[from] PackError),
    #[error("磁盘读写失败：{0}")]
    Io(#[from] io::Error),
    #[error("世界文件超出单文件安全上限或格式无效：{0}")]
    InvalidFormat(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ChunkCoord {
    pub x: i32,
    pub z: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SnapshotSummary {
    pub snapshot_id: String,
    pub world_folder: String,
    pub reason: String,
    pub created_at_ms: f64,
    pub file_count: u32,
    pub raw_bytes: f64,
    pub stored_bytes: f64,
    pub reused_bytes: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SnapshotDiff {
    pub snapshot_id: String,
    pub added_files: u32,
    pub modified_files: u32,
    pub removed_files: u32,
    pub changed_bytes: f64,
    pub changed_paths: Vec<String>,
    pub changed_regions: Vec<ChunkCoord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct RestoreOutcome {
    pub snapshot_id: String,
    pub safety_snapshot_id: String,
    pub restored_files: u32,
    pub restored_chunks: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotFileEntry {
    rel_path: String,
    size: u64,
    mtime_ms: u64,
    blake3: String,
    chunks: Vec<ChunkRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotManifest {
    snapshot_id: String,
    world_folder: String,
    reason: String,
    created_at_ms: u64,
    raw_bytes: u64,
    stored_bytes: u64,
    reused_bytes: u64,
    files: Vec<SnapshotFileEntry>,
}

impl SnapshotManifest {
    fn summary(&self) -> SnapshotSummary {
        SnapshotSummary {
            snapshot_id: self.snapshot_id.clone(),
            world_folder: self.world_folder.clone(),
            reason: self.reason.clone(),
            created_at_ms: self.created_at_ms as f64,
            file_count: u32::try_from(self.files.len()).unwrap_or(u32::MAX),
            raw_bytes: self.raw_bytes as f64,
            stored_bytes: self.stored_bytes as f64,
            reused_bytes: self.reused_bytes as f64,
        }
    }
}

fn manifest_dir(instance_dir: &Path, world_folder: &str) -> Result<PathBuf, TimeMachineError> {
    world_dir(instance_dir, world_folder)
        .map_err(|e| TimeMachineError::InvalidPath(e.to_string()))?;
    Ok(instance_dir
        .join(META_DIR)
        .join(TIMEMACHINE_DIR)
        .join(cover::world_key(world_folder)))
}

fn manifest_path(
    instance_dir: &Path,
    world_folder: &str,
    snapshot_id: &str,
) -> Result<PathBuf, TimeMachineError> {
    let dir = manifest_dir(instance_dir, world_folder)?;
    let clean = snapshot_id.trim();
    if clean.is_empty()
        || !clean
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(TimeMachineError::InvalidPath("无效的快照 ID".to_owned()));
    }
    safe_join(&dir, &format!("{clean}.json"))
        .map_err(|e| TimeMachineError::InvalidPath(e.to_string()))
}

fn load_manifest(
    instance_dir: &Path,
    world_folder: &str,
    snapshot_id: &str,
) -> Result<SnapshotManifest, TimeMachineError> {
    let path = manifest_path(instance_dir, world_folder, snapshot_id)?;
    read_json::<SnapshotManifest>(&path)
        .map_err(|e| TimeMachineError::InvalidFormat(e.to_string()))?
        .ok_or_else(|| TimeMachineError::SnapshotNotFound(snapshot_id.to_owned()))
}

fn load_latest_manifest(instance_dir: &Path, world_folder: &str) -> Option<SnapshotManifest> {
    let dir = manifest_dir(instance_dir, world_folder).ok()?;
    let entries = fs::read_dir(&dir).ok()?;
    let mut manifests = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("json")
            && let Ok(Some(m)) = read_json::<SnapshotManifest>(&p)
        {
            manifests.push(m);
        }
    }
    manifests.sort_by_key(|a| std::cmp::Reverse(a.created_at_ms));
    manifests.into_iter().next()
}

/// 列出指定世界的全部时光机快照（最新的在前）。
pub fn list_snapshots(
    instance_dir: &Path,
    world_folder: &str,
) -> Result<Vec<SnapshotSummary>, TimeMachineError> {
    let dir = manifest_dir(instance_dir, world_folder)?;
    let Ok(entries) = fs::read_dir(&dir) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(Some(manifest)) = read_json::<SnapshotManifest>(&path) {
            out.push(manifest);
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.created_at_ms));
    Ok(out.into_iter().map(|m| m.summary()).collect())
}

/// 为指定世界创建一个增量快照（基于 `PackStore` FastCDC + BLAKE3 去重）。
pub fn create_snapshot(
    instance_dir: &Path,
    packs_root: &Path,
    world_folder: &str,
    reason: &str,
) -> Result<SnapshotSummary, TimeMachineError> {
    let world = world_dir(instance_dir, world_folder)
        .map_err(|e| TimeMachineError::InvalidPath(e.to_string()))?;
    if !world.is_dir() {
        return Err(TimeMachineError::InvalidPath(format!(
            "世界目录不存在：{world_folder}"
        )));
    }

    let previous_map: BTreeMap<String, SnapshotFileEntry> =
        load_latest_manifest(instance_dir, world_folder)
            .map(|m| {
                m.files
                    .into_iter()
                    .map(|f| (f.rel_path.clone(), f))
                    .collect()
            })
            .unwrap_or_default();

    let mut rel_files = Vec::new();
    collect_world_files(&world, &world, &mut rel_files)?;

    let mut store = PackStore::open(packs_root)?;
    let mut entries = Vec::with_capacity(rel_files.len());
    let mut raw_bytes = 0u64;
    let mut stored_bytes = 0u64;
    let mut reused_bytes = 0u64;

    for (rel_path, abs_path, size, mtime_ms) in rel_files {
        let bytes = read_bounded_bytes(&abs_path, MAX_SNAPSHOT_FILE_BYTES)?;
        let blake3_hex = blake3_hex(&bytes);
        raw_bytes = raw_bytes.saturating_add(size);

        if let Some(prev) = previous_map.get(&rel_path)
            && prev.size == size
            && prev.blake3 == blake3_hex
        {
            reused_bytes = reused_bytes.saturating_add(size);
            entries.push(SnapshotFileEntry {
                rel_path,
                size,
                mtime_ms,
                blake3: blake3_hex,
                chunks: prev.chunks.clone(),
            });
            continue;
        }

        let (chunks, rep) = store.ingest_bytes(&bytes)?;
        stored_bytes = stored_bytes.saturating_add(rep.stored_bytes);
        if rep.reused_chunks > 0 {
            let chunk_reused = (rep.reused_chunks as u64).min(rep.total_chunks as u64);
            if rep.total_chunks > 0 {
                reused_bytes = reused_bytes
                    .saturating_add(size.saturating_mul(chunk_reused) / rep.total_chunks as u64);
            }
        }
        entries.push(SnapshotFileEntry {
            rel_path,
            size,
            mtime_ms,
            blake3: blake3_hex,
            chunks,
        });
    }

    let created_at_ms = now_millis();
    let short_uuid = uuid::Uuid::new_v4().simple().to_string();
    let snapshot_id = format!("tm-{created_at_ms}-{}", &short_uuid[..8]);
    let manifest = SnapshotManifest {
        snapshot_id: snapshot_id.clone(),
        world_folder: world_folder.to_owned(),
        reason: if reason.trim().is_empty() {
            "Manual".to_owned()
        } else {
            reason.trim().to_owned()
        },
        created_at_ms,
        raw_bytes,
        stored_bytes,
        reused_bytes,
        files: entries,
    };

    let m_dir = manifest_dir(instance_dir, world_folder)?;
    fs::create_dir_all(&m_dir)?;
    let path = manifest_path(instance_dir, world_folder, &snapshot_id)?;
    write_json_atomic(&path, &manifest).map_err(|e| TimeMachineError::Io(io::Error::other(e)))?;

    Ok(manifest.summary())
}

/// 对比当前存档与目标快照之间的文件与区域差异（只读）。
pub fn diff_snapshot(
    instance_dir: &Path,
    world_folder: &str,
    snapshot_id: &str,
) -> Result<SnapshotDiff, TimeMachineError> {
    let world = world_dir(instance_dir, world_folder)
        .map_err(|e| TimeMachineError::InvalidPath(e.to_string()))?;
    let manifest = load_manifest(instance_dir, world_folder, snapshot_id)?;

    let snap_map: BTreeMap<String, &SnapshotFileEntry> = manifest
        .files
        .iter()
        .map(|f| (f.rel_path.clone(), f))
        .collect();
    let mut current_files = Vec::new();
    collect_world_files(&world, &world, &mut current_files)?;
    let cur_map: BTreeMap<String, (PathBuf, u64)> = current_files
        .into_iter()
        .map(|(rel, abs, sz, _)| (rel, (abs, sz)))
        .collect();

    let mut added_files = 0u32;
    let mut modified_files = 0u32;
    let mut removed_files = 0u32;
    let mut changed_bytes = 0u64;
    let mut changed_paths = Vec::new();
    let mut changed_regions = BTreeSet::new();

    for (rel, (abs, cur_sz)) in &cur_map {
        match snap_map.get(rel) {
            None => {
                added_files = added_files.saturating_add(1);
                changed_bytes = changed_bytes.saturating_add(*cur_sz);
                record_changed_path(rel, &mut changed_paths, &mut changed_regions);
            }
            Some(snap_entry) => {
                let changed = if snap_entry.size != *cur_sz {
                    true
                } else {
                    let bytes = read_bounded_bytes(abs, MAX_SNAPSHOT_FILE_BYTES)?;
                    blake3_hex(&bytes) != snap_entry.blake3
                };
                if changed {
                    modified_files = modified_files.saturating_add(1);
                    changed_bytes = changed_bytes.saturating_add(*cur_sz);
                    record_changed_path(rel, &mut changed_paths, &mut changed_regions);
                }
            }
        }
    }

    for (rel, snap_entry) in &snap_map {
        if !cur_map.contains_key(rel) {
            removed_files = removed_files.saturating_add(1);
            changed_bytes = changed_bytes.saturating_add(snap_entry.size);
            record_changed_path(rel, &mut changed_paths, &mut changed_regions);
        }
    }

    Ok(SnapshotDiff {
        snapshot_id: snapshot_id.to_owned(),
        added_files,
        modified_files,
        removed_files,
        changed_bytes: changed_bytes as f64,
        changed_paths,
        changed_regions: changed_regions.into_iter().collect(),
    })
}

/// 整档原子还原到目标快照（还原前自动打保护快照，失败时保留原存档不动）。
pub fn restore_snapshot(
    instance_dir: &Path,
    packs_root: &Path,
    world_folder: &str,
    snapshot_id: &str,
) -> Result<RestoreOutcome, TimeMachineError> {
    let target_world = world_dir(instance_dir, world_folder)
        .map_err(|e| TimeMachineError::InvalidPath(e.to_string()))?;
    let manifest = load_manifest(instance_dir, world_folder, snapshot_id)?;
    let safety = create_snapshot(instance_dir, packs_root, world_folder, "BeforeRestore")?;

    let store = PackStore::open(packs_root)?;
    let saves_dir = instance_dir.join("saves");
    let staging = saves_dir.join(format!(".mcl-tm-restore-{}", uuid::Uuid::new_v4().simple()));
    let old_backup = saves_dir.join(format!(".mcl-tm-old-{}", uuid::Uuid::new_v4().simple()));

    let build_res = (|| -> Result<u32, TimeMachineError> {
        fs::create_dir_all(&staging)?;
        let mut count = 0u32;
        for entry in &manifest.files {
            let bytes = store.restore_bytes(&entry.chunks)?;
            let actual = blake3_hex(&bytes);
            if actual != entry.blake3 {
                return Err(TimeMachineError::InvalidFormat(format!(
                    "快照文件校验失败：{}",
                    entry.rel_path
                )));
            }
            let out_path = safe_join(&staging, &entry.rel_path)
                .map_err(|e| TimeMachineError::InvalidPath(e.to_string()))?;
            write_atomic(&out_path, &bytes)
                .map_err(|e| TimeMachineError::Io(io::Error::other(e)))?;
            count = count.saturating_add(1);
        }
        Ok(count)
    })();

    let restored_files = match build_res {
        Ok(n) => n,
        Err(err) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(err);
        }
    };

    if target_world.exists() {
        fs::rename(&target_world, &old_backup)?;
    }
    if let Err(err) = fs::rename(&staging, &target_world) {
        if old_backup.exists() {
            let _ = fs::rename(&old_backup, &target_world);
        }
        let _ = fs::remove_dir_all(&staging);
        return Err(TimeMachineError::Io(err));
    }
    if old_backup.exists() {
        let _ = fs::remove_dir_all(&old_backup);
    }

    Ok(RestoreOutcome {
        snapshot_id: snapshot_id.to_owned(),
        safety_snapshot_id: safety.snapshot_id,
        restored_files,
        restored_chunks: 0,
    })
}

/// 区块精准回溯：仅将目标快照中指定维度与 `(chunk_x, chunk_z)` 的区块扇区覆盖回当前存档，
/// 不回档玩家背包与其他未选区建筑（兼容传统 `region/` 与 MC `26.1+` `dimensions/`）。
pub fn restore_regions_or_chunks(
    instance_dir: &Path,
    packs_root: &Path,
    world_folder: &str,
    snapshot_id: &str,
    dimension: &str,
    coords: Vec<ChunkCoord>,
) -> Result<RestoreOutcome, TimeMachineError> {
    if coords.is_empty() {
        return Err(TimeMachineError::InvalidPath(
            "未选择任何区块坐标".to_owned(),
        ));
    }
    let world = world_dir(instance_dir, world_folder)
        .map_err(|e| TimeMachineError::InvalidPath(e.to_string()))?;
    let manifest = load_manifest(instance_dir, world_folder, snapshot_id)?;
    let safety = create_snapshot(instance_dir, packs_root, world_folder, "BeforeChunkRestore")?;
    let store = PackStore::open(packs_root)?;

    // 按 region 坐标分桶
    let mut by_region: BTreeMap<(i32, i32), Vec<(usize, usize)>> = BTreeMap::new();
    for coord in coords {
        let rx = coord.x.div_euclid(32);
        let rz = coord.z.div_euclid(32);
        let lx = usize::try_from(coord.x.rem_euclid(32)).unwrap_or(0);
        let lz = usize::try_from(coord.z.rem_euclid(32)).unwrap_or(0);
        by_region.entry((rx, rz)).or_default().push((lx, lz));
    }

    let snap_map: BTreeMap<&str, &SnapshotFileEntry> = manifest
        .files
        .iter()
        .map(|f| (f.rel_path.as_str(), f))
        .collect();

    let mut restored_files = 0u32;
    let mut restored_chunks = 0u32;

    for ((rx, rz), local_coords) in by_region {
        let candidates = candidate_region_rel_paths(dimension, rx, rz);
        let Some((snap_rel, snap_entry)) = candidates
            .iter()
            .find_map(|rel| snap_map.get(rel.as_str()).map(|e| (rel.clone(), *e)))
        else {
            continue;
        };

        let snap_bytes = store.restore_bytes(&snap_entry.chunks)?;
        if snap_bytes.len() < 2 * SECTOR_SIZE {
            continue;
        }

        let live_path = safe_join(&world, &snap_rel)
            .map_err(|e| TimeMachineError::InvalidPath(e.to_string()))?;
        let live_bytes = if live_path.is_file() {
            read_bounded_bytes(&live_path, MAX_SNAPSHOT_FILE_BYTES)?
        } else {
            vec![0u8; 2 * SECTOR_SIZE]
        };

        let mut replacements = BTreeMap::new();
        for &(lx, lz) in &local_coords {
            let slot = lx + lz * 32;
            if let Some(chunk_record) = extract_raw_chunk_record(&snap_bytes, slot)? {
                replacements.insert(slot, Some(chunk_record));
                restored_chunks = restored_chunks.saturating_add(1);
            } else {
                // 若快照里该区块尚未生成，清空目标区块槽位
                replacements.insert(slot, None);
                restored_chunks = restored_chunks.saturating_add(1);
            }
        }

        let merged = rewrite_mca_sectors(&live_bytes, &replacements)?;
        write_atomic(&live_path, &merged).map_err(|e| TimeMachineError::Io(io::Error::other(e)))?;
        restored_files = restored_files.saturating_add(1);
    }

    Ok(RestoreOutcome {
        snapshot_id: snapshot_id.to_owned(),
        safety_snapshot_id: safety.snapshot_id,
        restored_files,
        restored_chunks,
    })
}

/// 删除单个快照清单文件（分块仓库保留供其他快照共享）。
pub fn delete_snapshot(
    instance_dir: &Path,
    world_folder: &str,
    snapshot_id: &str,
) -> Result<(), TimeMachineError> {
    let path = manifest_path(instance_dir, world_folder, snapshot_id)?;
    if path.is_file() {
        fs::remove_file(path)?;
    }
    Ok(())
}

/// 清理指定世界全部时光机清单（例如随世界彻底删除联动调用）。
pub fn remove_world_manifests(instance_dir: &Path, world_folder: &str) -> Result<(), io::Error> {
    let dir = instance_dir
        .join(META_DIR)
        .join(TIMEMACHINE_DIR)
        .join(cover::world_key(world_folder));
    if dir.is_dir() {
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

// ---------- `.mca` 扇区工具（供时光机与世界修护台共享） ----------

pub(crate) fn candidate_region_rel_paths(dimension: &str, rx: i32, rz: i32) -> [String; 2] {
    let file_name = format!("r.{rx}.{rz}.mca");
    match dimension {
        "minecraft:the_nether" => [
            format!("dimensions/minecraft/the_nether/region/{file_name}"),
            format!("DIM-1/region/{file_name}"),
        ],
        "minecraft:the_end" => [
            format!("dimensions/minecraft/the_end/region/{file_name}"),
            format!("DIM1/region/{file_name}"),
        ],
        _ => [
            format!("dimensions/minecraft/overworld/region/{file_name}"),
            format!("region/{file_name}"),
        ],
    }
}

/// `.mca` 单个区块记录：4 字节大端精确长度 + 1 字节压缩方式 + 有效荷载 + 4 字节原时间戳。
#[derive(Debug, Clone)]
pub(crate) struct RawChunkRecord {
    pub(crate) compression: u8,
    pub(crate) payload: Vec<u8>,
    pub(crate) timestamp: u32,
}

pub(crate) fn read_bounded_bytes(path: &Path, max_bytes: u64) -> Result<Vec<u8>, TimeMachineError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(TimeMachineError::InvalidPath(format!(
            "拒绝读取符号链接：{}",
            path.display()
        )));
    }
    if meta.len() > max_bytes {
        return Err(TimeMachineError::InvalidFormat(format!(
            "文件过大（{} MiB），超过安全上限",
            meta.len() / (1024 * 1024)
        )));
    }
    let file = File::open(path)?;
    let mut buf = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(TimeMachineError::InvalidFormat(
            "文件超出安全读取上限".to_owned(),
        ));
    }
    Ok(buf)
}

pub(crate) fn extract_raw_chunk_record(
    mca: &[u8],
    slot: usize,
) -> Result<Option<RawChunkRecord>, TimeMachineError> {
    if slot >= 1024 || mca.len() < 2 * SECTOR_SIZE {
        return Ok(None);
    }
    let hdr_off = slot * 4;
    let sector_offset =
        u32::from_be_bytes([0, mca[hdr_off], mca[hdr_off + 1], mca[hdr_off + 2]]) as usize;
    let sector_count = usize::from(mca[hdr_off + 3]);
    if sector_offset == 0 || sector_count == 0 {
        return Ok(None);
    }
    let ts_off = SECTOR_SIZE + slot * 4;
    let timestamp = u32::from_be_bytes([
        mca[ts_off],
        mca[ts_off + 1],
        mca[ts_off + 2],
        mca[ts_off + 3],
    ]);
    let byte_start = sector_offset.saturating_mul(SECTOR_SIZE);
    let byte_end = sector_offset
        .saturating_add(sector_count)
        .saturating_mul(SECTOR_SIZE);
    if byte_start + 5 > mca.len() || byte_end > mca.len() {
        return Err(TimeMachineError::InvalidFormat(
            "MCA 扇区偏移越界或文件被截断".to_owned(),
        ));
    }
    let exact_len = u32::from_be_bytes([
        mca[byte_start],
        mca[byte_start + 1],
        mca[byte_start + 2],
        mca[byte_start + 3],
    ]) as usize;
    if exact_len == 0 || exact_len as u64 > MAX_MCA_SECTOR_BYTES {
        return Err(TimeMachineError::InvalidFormat(
            "MCA 区块长度超出 16 MiB 安全上限".to_owned(),
        ));
    }
    let payload_start = byte_start + 5;
    let payload_end = byte_start + 4 + exact_len;
    if payload_end > byte_end {
        return Err(TimeMachineError::InvalidFormat("MCA 区块体越界".to_owned()));
    }
    Ok(Some(RawChunkRecord {
        compression: mca[byte_start + 4],
        payload: mca[payload_start..payload_end].to_vec(),
        timestamp,
    }))
}

/// 将原始 `.mca` 字节与指定槽位替换集合无损重排为紧凑、4 KiB 对齐的有效 `.mca` 字节流。
pub(crate) fn rewrite_mca_sectors(
    base_mca: &[u8],
    replacements: &BTreeMap<usize, Option<RawChunkRecord>>,
) -> Result<Vec<u8>, TimeMachineError> {
    let mut records: Vec<(usize, RawChunkRecord)> = Vec::new();
    for slot in 0..1024 {
        if let Some(opt_rec) = replacements.get(&slot) {
            if let Some(rec) = opt_rec {
                records.push((slot, rec.clone()));
            }
            continue;
        }
        // 保留未改动的既有区块；若某个非目标老区块损坏则跳过而非崩溃整个重排
        if let Ok(Some(rec)) = extract_raw_chunk_record(base_mca, slot) {
            records.push((slot, rec));
        }
    }

    let mut header = vec![0u8; 2 * SECTOR_SIZE];
    let mut body = Vec::new();
    let mut next_sector: u32 = 2;

    for (slot, rec) in records {
        let len_with_type = rec
            .payload
            .len()
            .checked_add(1)
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| TimeMachineError::InvalidFormat("区块体过长".to_owned()))?;
        let raw_total = 4usize + 1 + rec.payload.len();
        let sectors_needed = raw_total.div_ceil(SECTOR_SIZE);
        let sectors_u8 = u8::try_from(sectors_needed)
            .map_err(|_| TimeMachineError::InvalidFormat("区块超出单区 255 扇区上限".to_owned()))?;
        if next_sector >= 0x00FF_FFFF {
            return Err(TimeMachineError::InvalidFormat(
                "MCA 扇区索引溢出".to_owned(),
            ));
        }

        let off_bytes = next_sector.to_be_bytes();
        let hdr_off = slot * 4;
        header[hdr_off] = off_bytes[1];
        header[hdr_off + 1] = off_bytes[2];
        header[hdr_off + 2] = off_bytes[3];
        header[hdr_off + 3] = sectors_u8;

        let ts_off = SECTOR_SIZE + slot * 4;
        header[ts_off..ts_off + 4].copy_from_slice(&rec.timestamp.to_be_bytes());

        body.extend_from_slice(&len_with_type.to_be_bytes());
        body.push(rec.compression);
        body.extend_from_slice(&rec.payload);
        let rem = body.len() % SECTOR_SIZE;
        if rem != 0 {
            body.resize(body.len() + (SECTOR_SIZE - rem), 0);
        }
        next_sector = next_sector.saturating_add(u32::from(sectors_u8));
    }

    header.extend_from_slice(&body);
    Ok(header)
}

/// 从压缩的区块荷载字节按 compression_type 解压至有限缓冲（严格 `Read::take(16 MiB)`）。
pub(crate) fn decompress_chunk_payload(
    compression: u8,
    payload: &[u8],
) -> Result<Vec<u8>, TimeMachineError> {
    let mut out = Vec::new();
    match compression {
        1 => {
            GzDecoder::new(payload)
                .take(MAX_MCA_SECTOR_BYTES + 1)
                .read_to_end(&mut out)?;
        }
        2 => {
            flate2::read::ZlibDecoder::new(payload)
                .take(MAX_MCA_SECTOR_BYTES + 1)
                .read_to_end(&mut out)?;
        }
        3 => {
            if payload.len() as u64 > MAX_MCA_SECTOR_BYTES {
                return Err(TimeMachineError::InvalidFormat(
                    "未压缩区块超过 16 MiB".to_owned(),
                ));
            }
            out.extend_from_slice(payload);
        }
        other => {
            return Err(TimeMachineError::InvalidFormat(format!(
                "不支持的区块压缩方式：{other}"
            )));
        }
    }
    if out.len() as u64 > MAX_MCA_SECTOR_BYTES {
        return Err(TimeMachineError::InvalidFormat(
            "解压后区块超过 16 MiB 安全上限".to_owned(),
        ));
    }
    Ok(out)
}

fn collect_world_files(
    base: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf, u64, u64)>,
) -> Result<(), TimeMachineError> {
    let entries = fs::read_dir(dir)?;
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let fname = entry.file_name();
        let fname_str = fname.to_string_lossy();
        if fname_str == "session.lock" || fname_str.starts_with(".mcl-") {
            continue;
        }
        if meta.is_dir() {
            collect_world_files(base, &path, out)?;
        } else if meta.is_file()
            && let Ok(rel) = path.strip_prefix(base)
        {
            let rel_norm = rel.to_string_lossy().replace('\\', "/");
            let mtime_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            out.push((rel_norm, path, meta.len(), mtime_ms));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(())
}

fn record_changed_path(
    rel: &str,
    changed_paths: &mut Vec<String>,
    changed_regions: &mut BTreeSet<ChunkCoord>,
) {
    if changed_paths.len() < 200 {
        changed_paths.push(rel.to_owned());
    }
    if let Some(file_name) = rel.rsplit('/').next()
        && let Some((rx, rz)) = parse_mca_coords(file_name)
    {
        changed_regions.insert(ChunkCoord { x: rx, z: rz });
    }
}

pub(crate) fn parse_mca_coords(file_name: &str) -> Option<(i32, i32)> {
    let inner = file_name.strip_prefix("r.")?.strip_suffix(".mca")?;
    let (x, z) = inner.split_once('.')?;
    Some((x.parse().ok()?, z.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nbt::{self, Value};
    use tempfile::TempDir;

    fn make_chunk_bytes(label: &str) -> Vec<u8> {
        let root = Value::Compound(BTreeMap::from([(
            "Tag".to_owned(),
            Value::String(label.to_owned()),
        )]));
        nbt::write_zlib_chunk_nbt(&root).unwrap()
    }

    fn build_mca(chunks: &[(usize, usize, Vec<u8>)]) -> Vec<u8> {
        let mut map = BTreeMap::new();
        for (lx, lz, payload) in chunks {
            map.insert(
                lx + lz * 32,
                Some(RawChunkRecord {
                    compression: 2,
                    payload: payload.clone(),
                    timestamp: 100,
                }),
            );
        }
        rewrite_mca_sectors(&vec![0u8; 2 * SECTOR_SIZE], &map).unwrap()
    }

    #[test]
    fn incremental_snapshots_diff_and_selective_chunk_restore_round_trip() {
        let dir = TempDir::new().unwrap();
        let inst = dir.path().join("inst");
        let packs = dir.path().join(".mcl-store/v2/packs");
        let world = inst.join("saves/test-world");
        fs::create_dir_all(world.join("region")).unwrap();
        fs::write(world.join("level.dat"), b"level-v1").unwrap();
        fs::write(world.join("session.lock"), b"should-skip").unwrap();
        let mca_v1 = build_mca(&[
            (0, 0, make_chunk_bytes("chunk_0_0_v1")),
            (1, 0, make_chunk_bytes("chunk_1_0_v1")),
        ]);
        fs::write(world.join("region/r.0.0.mca"), &mca_v1).unwrap();

        let snap1 = create_snapshot(&inst, &packs, "test-world", "Initial").unwrap();
        assert_eq!(snap1.file_count, 2);

        // 仅改写 (0,0) 区块，保留 (1,0) 为新数据
        let mca_v2 = build_mca(&[
            (0, 0, make_chunk_bytes("chunk_0_0_v2")),
            (1, 0, make_chunk_bytes("chunk_1_0_v2")),
        ]);
        fs::write(world.join("region/r.0.0.mca"), &mca_v2).unwrap();

        let diff = diff_snapshot(&inst, "test-world", &snap1.snapshot_id).unwrap();
        assert_eq!(diff.modified_files, 1);
        assert_eq!(diff.changed_regions, vec![ChunkCoord { x: 0, z: 0 }]);

        // 只精准回溯 (0, 0)，保持 (1, 0) 为 v2
        let outcome = restore_regions_or_chunks(
            &inst,
            &packs,
            "test-world",
            &snap1.snapshot_id,
            "minecraft:overworld",
            vec![ChunkCoord { x: 0, z: 0 }],
        )
        .unwrap();
        assert_eq!(outcome.restored_chunks, 1);
        let live = fs::read(world.join("region/r.0.0.mca")).unwrap();
        let rec0 = extract_raw_chunk_record(&live, 0).unwrap().unwrap();
        let rec1 = extract_raw_chunk_record(&live, 1).unwrap().unwrap();
        let nbt0 = nbt::parse(&decompress_chunk_payload(rec0.compression, &rec0.payload).unwrap())
            .unwrap();
        let nbt1 = nbt::parse(&decompress_chunk_payload(rec1.compression, &rec1.payload).unwrap())
            .unwrap();
        assert_eq!(
            nbt0.get("Tag").and_then(Value::as_str),
            Some("chunk_0_0_v1")
        );
        assert_eq!(
            nbt1.get("Tag").and_then(Value::as_str),
            Some("chunk_1_0_v2")
        );
    }
}
