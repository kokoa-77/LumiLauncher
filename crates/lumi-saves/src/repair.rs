//! 世界修护台：纯 Rust 零 JVM 异常实体清理、损坏区块复位与荒野区块热力图修剪。
//!
//! - 兼容传统目录（`region/`、`entities/`、`DIM-1`、`DIM1`）与 MC `26.1+` `dimensions/` 布局；
//! - 任何破坏性修护或修剪操作前，强制通过 [`timemachine::create_snapshot`] 自动创建恢复快照；
//! - 所有 `.mca` 解压均受单区块 `16 MiB` 流式硬限流保护，防止畸形区块头触发内存溢出。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use lumi_foundation::fs::{safe_join, write_atomic};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::nbt::{self, Value};
use crate::timemachine::{
    self, ChunkCoord, RawChunkRecord, SECTOR_SIZE, TimeMachineError, candidate_region_rel_paths,
    decompress_chunk_payload, extract_raw_chunk_record, parse_mca_coords, read_bounded_bytes,
    rewrite_mca_sectors,
};
use crate::{MAX_LEVEL_BYTES, world_dir};

const MAX_MCA_BYTES: u64 = 128 * 1024 * 1024;
const HIGH_ENTITY_THRESHOLD: usize = 500;
const MAX_HEAT_CELLS: usize = 4096;

#[derive(Debug, Error)]
pub enum RepairError {
    #[error("世界路径无效：{0}")]
    InvalidPath(String),
    #[error("自动安全快照创建失败，已中止修护：{0}")]
    Snapshot(#[from] TimeMachineError),
    #[error("读写存档失败：{0}")]
    Io(#[from] io::Error),
    #[error("区块 NBT 解析失败：{0}")]
    Nbt(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct CorruptedChunk {
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub region_file: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ProblemEntity {
    pub entity_id: String,
    pub uuid: Option<String>,
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub entity_index: u32,
    pub from_crash_log: bool,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ChunkHeatCell {
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub inhabited_ticks: f64,
    pub entity_count: u32,
    pub corrupted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct WorldHealthReport {
    pub dimension: String,
    pub scanned_regions: u32,
    pub total_chunks: u32,
    pub corrupted_chunks: Vec<CorruptedChunk>,
    pub problem_entities: Vec<ProblemEntity>,
    pub heatmap: Vec<ChunkHeatCell>,
    pub crash_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct RepairOutcome {
    pub safety_snapshot_id: String,
    pub modified_chunks: u32,
    pub removed_chunks: u32,
    pub removed_entities: u32,
}

struct CrashClues {
    hint: Option<String>,
    uuids: BTreeSet<String>,
    coords: Vec<(i32, i32)>,
}

fn scan_latest_crash_clues(instance_dir: &Path) -> CrashClues {
    let crash_dir = instance_dir.join("crash-reports");
    let Ok(entries) = fs::read_dir(&crash_dir) else {
        return CrashClues {
            hint: None,
            uuids: BTreeSet::new(),
            coords: Vec::new(),
        };
    };
    let latest = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let mod_time = e.metadata().ok()?.modified().ok()?;
            Some((mod_time, e.path()))
        })
        .max_by_key(|(t, _)| *t)
        .map(|(_, p)| p);
    let Some(path) = latest else {
        return CrashClues {
            hint: None,
            uuids: BTreeSet::new(),
            coords: Vec::new(),
        };
    };
    let Ok(file) = File::open(&path) else {
        return CrashClues {
            hint: None,
            uuids: BTreeSet::new(),
            coords: Vec::new(),
        };
    };
    let mut text = String::new();
    let mut bytes = Vec::new();
    if file.take(512 * 1024).read_to_end(&mut bytes).is_err() {
        return CrashClues {
            hint: None,
            uuids: BTreeSet::new(),
            coords: Vec::new(),
        };
    }
    text.push_str(&String::from_utf8_lossy(&bytes));

    let mut uuids = BTreeSet::new();
    let mut coords = Vec::new();
    let mut hint = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.contains("Ticking entity") || trimmed.contains("Ticking block entity") {
            hint = Some(trimmed.to_owned());
        }
        if let Some(pos) = trimmed.find("Entity's Exact location:") {
            let rest = &trimmed[pos + "Entity's Exact location:".len()..];
            let nums: Vec<f64> = rest
                .split(',')
                .filter_map(|s| s.trim().parse::<f64>().ok())
                .collect();
            if nums.len() >= 3 {
                coords.push((
                    (nums[0].floor() as i32).div_euclid(16),
                    (nums[2].floor() as i32).div_euclid(16),
                ));
            }
        }
        if let Some(pos) = trimmed.find("UUID:") {
            let candidate = trimmed[pos + 5..].trim();
            if let Some(prefix) = candidate.get(..36)
                && prefix.is_ascii()
            {
                uuids.insert(prefix.to_ascii_lowercase());
            }
        }
    }
    CrashClues {
        hint,
        uuids,
        coords,
    }
}

fn candidate_dimension_subdirs(world: &Path, dimension: &str, folder: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let sub = match dimension {
        "minecraft:the_nether" => [
            world
                .join("dimensions")
                .join("minecraft")
                .join("the_nether")
                .join(folder),
            world.join("DIM-1").join(folder),
        ],
        "minecraft:the_end" => [
            world
                .join("dimensions")
                .join("minecraft")
                .join("the_end")
                .join(folder),
            world.join("DIM1").join(folder),
        ],
        _ => [
            world
                .join("dimensions")
                .join("minecraft")
                .join("overworld")
                .join(folder),
            world.join(folder),
        ],
    };
    for cand in sub {
        if cand.is_dir() {
            out.push(cand);
        }
    }
    out
}

fn list_mca_files(dir: &Path) -> Vec<(i32, i32, String, PathBuf)> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some((rx, rz)) = parse_mca_coords(name) {
            out.push((rx, rz, name.to_owned(), path));
        }
    }
    out.sort_by_key(|(rx, rz, _, _)| (*rx, *rz));
    out
}

/// 勘探指定维度下的全部 `.mca` 与实体区文件（只读限流）。
pub fn scan_world_health(
    instance_dir: &Path,
    world_folder: &str,
    dimension: &str,
) -> Result<WorldHealthReport, RepairError> {
    let world = world_dir(instance_dir, world_folder)
        .map_err(|e| RepairError::InvalidPath(e.to_string()))?;
    if !world.is_dir() {
        return Err(RepairError::InvalidPath(format!(
            "世界目录不存在：{world_folder}"
        )));
    }

    let crash = scan_latest_crash_clues(instance_dir);
    let mut scanned_regions = 0u32;
    let mut total_chunks = 0u32;
    let mut corrupted_chunks = Vec::new();
    let mut problem_entities = Vec::new();
    let mut heat_map: BTreeMap<(i32, i32), ChunkHeatCell> = BTreeMap::new();

    for region_dir in candidate_dimension_subdirs(&world, dimension, "region") {
        for (rx, rz, file_name, path) in list_mca_files(&region_dir) {
            scanned_regions = scanned_regions.saturating_add(1);
            let bytes = read_bounded_bytes(&path, MAX_MCA_BYTES)?;
            if bytes.len() < 2 * SECTOR_SIZE {
                continue;
            }
            for slot in 0..1024 {
                let lx = i32::try_from(slot % 32).unwrap_or(0);
                let lz = i32::try_from(slot / 32).unwrap_or(0);
                let chunk_x = rx * 32 + lx;
                let chunk_z = rz * 32 + lz;
                let hdr_off = slot * 4;
                let off =
                    u32::from_be_bytes([0, bytes[hdr_off], bytes[hdr_off + 1], bytes[hdr_off + 2]]);
                let cnt = bytes[hdr_off + 3];
                if off == 0 || cnt == 0 {
                    continue;
                }
                total_chunks = total_chunks.saturating_add(1);
                let parsed = extract_raw_chunk_record(&bytes, slot).and_then(|opt| match opt {
                    Some(rec) => {
                        decompress_chunk_payload(rec.compression, &rec.payload).and_then(|raw| {
                            nbt::parse(&raw)
                                .map_err(|e| TimeMachineError::InvalidFormat(e.to_string()))
                        })
                    }
                    None => Err(TimeMachineError::InvalidFormat("空扇区".to_owned())),
                });
                match parsed {
                    Ok(root) => {
                        let data = root.get("Level").unwrap_or(&root);
                        let inhabited = data
                            .get("InhabitedTime")
                            .and_then(Value::as_i64)
                            .unwrap_or(0)
                            .max(0) as f64;
                        let entities = extract_entities_list(data);
                        let entity_count = u32::try_from(entities.len()).unwrap_or(u32::MAX);
                        inspect_chunk_entities(
                            entities,
                            chunk_x,
                            chunk_z,
                            &crash,
                            &mut problem_entities,
                        );
                        heat_map.insert(
                            (chunk_x, chunk_z),
                            ChunkHeatCell {
                                chunk_x,
                                chunk_z,
                                inhabited_ticks: inhabited,
                                entity_count,
                                corrupted: false,
                            },
                        );
                    }
                    Err(err) => {
                        corrupted_chunks.push(CorruptedChunk {
                            chunk_x,
                            chunk_z,
                            region_file: file_name.clone(),
                            reason: err.to_string(),
                        });
                        heat_map.insert(
                            (chunk_x, chunk_z),
                            ChunkHeatCell {
                                chunk_x,
                                chunk_z,
                                inhabited_ticks: 0.0,
                                entity_count: 0,
                                corrupted: true,
                            },
                        );
                    }
                }
            }
        }
    }

    // MC 1.17+ 独立实体区 (`entities/` & `dimensions/.../entities/`)
    for ent_dir in candidate_dimension_subdirs(&world, dimension, "entities") {
        for (rx, rz, file_name, path) in list_mca_files(&ent_dir) {
            let bytes = read_bounded_bytes(&path, MAX_MCA_BYTES)?;
            if bytes.len() < 2 * SECTOR_SIZE {
                continue;
            }
            for slot in 0..1024 {
                let lx = i32::try_from(slot % 32).unwrap_or(0);
                let lz = i32::try_from(slot / 32).unwrap_or(0);
                let chunk_x = rx * 32 + lx;
                let chunk_z = rz * 32 + lz;
                let hdr_off = slot * 4;
                if bytes[hdr_off] == 0
                    && bytes[hdr_off + 1] == 0
                    && bytes[hdr_off + 2] == 0
                    && bytes[hdr_off + 3] == 0
                {
                    continue;
                }
                let parsed = extract_raw_chunk_record(&bytes, slot).and_then(|opt| match opt {
                    Some(rec) => {
                        decompress_chunk_payload(rec.compression, &rec.payload).and_then(|raw| {
                            nbt::parse(&raw)
                                .map_err(|e| TimeMachineError::InvalidFormat(e.to_string()))
                        })
                    }
                    None => Err(TimeMachineError::InvalidFormat("空扇区".to_owned())),
                });
                match parsed {
                    Ok(root) => {
                        let entities = extract_entities_list(&root);
                        let ent_len = u32::try_from(entities.len()).unwrap_or(u32::MAX);
                        inspect_chunk_entities(
                            entities,
                            chunk_x,
                            chunk_z,
                            &crash,
                            &mut problem_entities,
                        );
                        if let Some(cell) = heat_map.get_mut(&(chunk_x, chunk_z)) {
                            cell.entity_count = cell.entity_count.saturating_add(ent_len);
                        }
                    }
                    Err(err) => {
                        corrupted_chunks.push(CorruptedChunk {
                            chunk_x,
                            chunk_z,
                            region_file: format!("entities/{file_name}"),
                            reason: err.to_string(),
                        });
                    }
                }
            }
        }
    }

    let heatmap: Vec<ChunkHeatCell> = heat_map.into_values().take(MAX_HEAT_CELLS).collect();
    Ok(WorldHealthReport {
        dimension: dimension.to_owned(),
        scanned_regions,
        total_chunks,
        corrupted_chunks,
        problem_entities,
        heatmap,
        crash_hint: crash.hint,
    })
}

/// 移除指定区块内造成卡死/崩服的异常实体（自动先创建快照）。
pub fn remove_entity(
    instance_dir: &Path,
    packs_root: &Path,
    world_folder: &str,
    dimension: &str,
    chunk_x: i32,
    chunk_z: i32,
    entity_index: u32,
) -> Result<RepairOutcome, RepairError> {
    let world = world_dir(instance_dir, world_folder)
        .map_err(|e| RepairError::InvalidPath(e.to_string()))?;
    let safety =
        timemachine::create_snapshot(instance_dir, packs_root, world_folder, "BeforeRemoveEntity")?;

    let rx = chunk_x.div_euclid(32);
    let rz = chunk_z.div_euclid(32);
    let lx = usize::try_from(chunk_x.rem_euclid(32)).unwrap_or(0);
    let lz = usize::try_from(chunk_z.rem_euclid(32)).unwrap_or(0);
    let slot = lx + lz * 32;

    let mut candidate_paths: Vec<PathBuf> =
        candidate_dimension_subdirs(&world, dimension, "entities")
            .into_iter()
            .map(|d| d.join(format!("r.{rx}.{rz}.mca")))
            .collect();
    for rel in candidate_region_rel_paths(dimension, rx, rz) {
        if let Ok(p) = safe_join(&world, &rel) {
            candidate_paths.push(p);
        }
    }

    let mut removed_entities = 0u32;
    let mut modified_chunks = 0u32;

    for mca_path in candidate_paths {
        if !mca_path.is_file() {
            continue;
        }
        let bytes = read_bounded_bytes(&mca_path, MAX_MCA_BYTES)?;
        let Ok(Some(rec)) = extract_raw_chunk_record(&bytes, slot) else {
            continue;
        };
        let raw_nbt = decompress_chunk_payload(rec.compression, &rec.payload)?;
        let mut root = nbt::parse(&raw_nbt).map_err(|e| RepairError::Nbt(e.to_string()))?;
        let removed_here = strip_entity_at(&mut root, entity_index as usize);
        if !removed_here {
            continue;
        }
        let encoded = nbt::write_zlib_chunk_nbt(&root)?;
        let new_rec = RawChunkRecord {
            compression: 2,
            payload: encoded,
            timestamp: rec.timestamp,
        };
        let mut replacements = BTreeMap::new();
        replacements.insert(slot, Some(new_rec));
        let rewritten = rewrite_mca_sectors(&bytes, &replacements)?;
        write_atomic(&mca_path, &rewritten).map_err(|e| RepairError::Io(io::Error::other(e)))?;
        removed_entities = 1;
        modified_chunks = 1;
        break;
    }

    Ok(RepairOutcome {
        safety_snapshot_id: safety.snapshot_id,
        modified_chunks,
        removed_chunks: 0,
        removed_entities,
    })
}

/// 重置指定的损坏区块槽位，交由游戏下次加载时按种子干净重建（自动先创建快照）。
pub fn reset_corrupted_chunks(
    instance_dir: &Path,
    packs_root: &Path,
    world_folder: &str,
    dimension: &str,
    coords: Vec<ChunkCoord>,
) -> Result<RepairOutcome, RepairError> {
    prune_slots_in_dimension(
        instance_dir,
        packs_root,
        world_folder,
        dimension,
        "BeforeResetCorrupted",
        coords,
    )
}

/// 一键修剪停留刻数 `<= max_inhabited_ticks` 且在出生点保护半径之外的荒野区块（自动先创建快照）。
pub fn prune_uninhabited_chunks(
    instance_dir: &Path,
    packs_root: &Path,
    world_folder: &str,
    dimension: &str,
    max_inhabited_ticks: f64,
    spawn_protect_radius_chunks: u32,
) -> Result<RepairOutcome, RepairError> {
    let report = scan_world_health(instance_dir, world_folder, dimension)?;
    let world = world_dir(instance_dir, world_folder)
        .map_err(|e| RepairError::InvalidPath(e.to_string()))?;
    let (spawn_cx, spawn_cz) = read_spawn_chunk(&world).unwrap_or((0, 0));
    let protect = i32::try_from(spawn_protect_radius_chunks).unwrap_or(i32::MAX);

    let targets: Vec<ChunkCoord> = report
        .heatmap
        .into_iter()
        .filter(|cell| {
            let dx = (cell.chunk_x - spawn_cx).abs();
            let dz = (cell.chunk_z - spawn_cz).abs();
            let outside_spawn = dimension != "minecraft:overworld" || dx.max(dz) > protect;
            outside_spawn && cell.inhabited_ticks <= max_inhabited_ticks && !cell.corrupted
        })
        .map(|cell| ChunkCoord {
            x: cell.chunk_x,
            z: cell.chunk_z,
        })
        .collect();

    prune_slots_in_dimension(
        instance_dir,
        packs_root,
        world_folder,
        dimension,
        "BeforePruneWilderness",
        targets,
    )
}

fn prune_slots_in_dimension(
    instance_dir: &Path,
    packs_root: &Path,
    world_folder: &str,
    dimension: &str,
    reason: &str,
    coords: Vec<ChunkCoord>,
) -> Result<RepairOutcome, RepairError> {
    let safety = timemachine::create_snapshot(instance_dir, packs_root, world_folder, reason)?;
    if coords.is_empty() {
        return Ok(RepairOutcome {
            safety_snapshot_id: safety.snapshot_id,
            modified_chunks: 0,
            removed_chunks: 0,
            removed_entities: 0,
        });
    }
    let world = world_dir(instance_dir, world_folder)
        .map_err(|e| RepairError::InvalidPath(e.to_string()))?;

    let mut by_region: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
    for coord in coords {
        let rx = coord.x.div_euclid(32);
        let rz = coord.z.div_euclid(32);
        let lx = usize::try_from(coord.x.rem_euclid(32)).unwrap_or(0);
        let lz = usize::try_from(coord.z.rem_euclid(32)).unwrap_or(0);
        by_region.entry((rx, rz)).or_default().push(lx + lz * 32);
    }

    let mut removed_chunks = 0u32;
    for ((rx, rz), slots) in by_region {
        let mut replacements = BTreeMap::new();
        for s in &slots {
            replacements.insert(*s, None);
        }

        let mut dirs = candidate_dimension_subdirs(&world, dimension, "region");
        dirs.extend(candidate_dimension_subdirs(&world, dimension, "entities"));
        let mut region_cleared = false;
        for dir in dirs {
            let p = dir.join(format!("r.{rx}.{rz}.mca"));
            if !p.is_file() {
                continue;
            }
            let bytes = read_bounded_bytes(&p, MAX_MCA_BYTES)?;
            let rewritten = rewrite_mca_sectors(&bytes, &replacements)?;
            write_atomic(&p, &rewritten).map_err(|e| RepairError::Io(io::Error::other(e)))?;
            if dir.file_name().and_then(|n| n.to_str()) == Some("region") {
                region_cleared = true;
            }
        }
        if region_cleared {
            removed_chunks =
                removed_chunks.saturating_add(u32::try_from(slots.len()).unwrap_or(u32::MAX));
        }
    }

    Ok(RepairOutcome {
        safety_snapshot_id: safety.snapshot_id,
        modified_chunks: 0,
        removed_chunks,
        removed_entities: 0,
    })
}

fn read_spawn_chunk(world: &Path) -> Option<(i32, i32)> {
    let file = File::open(world.join("level.dat")).ok()?;
    let mut bytes = Vec::new();
    GzDecoder::new(file)
        .take(MAX_LEVEL_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let root = nbt::parse(&bytes).ok()?;
    let data = root.get("Data").unwrap_or(&root);
    if let Some(arr) = data
        .get("spawn")
        .and_then(|s| s.get("pos"))
        .and_then(Value::as_i32_array)
        && arr.len() >= 3
    {
        return Some((arr[0].div_euclid(16), arr[2].div_euclid(16)));
    }
    let sx = data.get("SpawnX").and_then(Value::as_i64)? as i32;
    let sz = data.get("SpawnZ").and_then(Value::as_i64)? as i32;
    Some((sx.div_euclid(16), sz.div_euclid(16)))
}

fn extract_entities_list(root: &Value) -> &[Value] {
    if let Some(Value::List(items)) = root.get("Entities") {
        return items;
    }
    if let Some(level) = root.get("Level")
        && let Some(Value::List(items)) = level.get("Entities")
    {
        return items;
    }
    &[]
}

fn strip_entity_at(root: &mut Value, idx: usize) -> bool {
    if let Value::Compound(map) = root {
        if let Some(Value::List(list)) = map.get_mut("Entities")
            && idx < list.len()
        {
            list.remove(idx);
            return true;
        }
        if let Some(Value::Compound(level)) = map.get_mut("Level")
            && let Some(Value::List(list)) = level.get_mut("Entities")
            && idx < list.len()
        {
            list.remove(idx);
            return true;
        }
    }
    false
}

fn inspect_chunk_entities(
    entities: &[Value],
    chunk_x: i32,
    chunk_z: i32,
    crash: &CrashClues,
    out: &mut Vec<ProblemEntity>,
) {
    let overcrowded = entities.len() > HIGH_ENTITY_THRESHOLD;
    let coord_match = crash.coords.contains(&(chunk_x, chunk_z));
    for (idx, ent) in entities.iter().enumerate() {
        let eid = ent
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let uuid = extract_entity_uuid(ent);
        let uuid_match = uuid.as_ref().is_some_and(|u| crash.uuids.contains(u));
        if overcrowded || coord_match || uuid_match {
            let reason = if uuid_match || coord_match {
                "与最近崩服日志坐标或 UUID 高度吻合".to_owned()
            } else {
                format!("单区块实体异常堆积（共 {} 个）", entities.len())
            };
            if out.len() < 200 {
                out.push(ProblemEntity {
                    entity_id: eid,
                    uuid,
                    chunk_x,
                    chunk_z,
                    entity_index: u32::try_from(idx).unwrap_or(u32::MAX),
                    from_crash_log: uuid_match || coord_match,
                    reason,
                });
            }
            // 超密实体簇只上报代表性前几个，避免列表爆炸
            if overcrowded && !coord_match && !uuid_match && idx >= 3 {
                break;
            }
        }
    }
}

fn extract_entity_uuid(ent: &Value) -> Option<String> {
    if let Some(ints) = ent.get("UUID").and_then(Value::as_i32_array)
        && ints.len() == 4
    {
        let u = ((ints[0] as u32 as u128) << 96)
            | ((ints[1] as u32 as u128) << 64)
            | ((ints[2] as u32 as u128) << 32)
            | (ints[3] as u32 as u128);
        let hex = format!("{u:032x}");
        return Some(format!(
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..32]
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn make_chunk_nbt(inhabited: i64, entity_ids: &[&str]) -> Vec<u8> {
        let ents: Vec<Value> = entity_ids
            .iter()
            .map(|id| {
                Value::Compound(BTreeMap::from([(
                    "id".to_owned(),
                    Value::String((*id).to_owned()),
                )]))
            })
            .collect();
        let root = Value::Compound(BTreeMap::from([
            ("InhabitedTime".to_owned(), Value::Long(inhabited)),
            ("Entities".to_owned(), Value::List(ents)),
        ]));
        nbt::write_zlib_chunk_nbt(&root).unwrap()
    }

    fn build_mca_from_records(records: &[(usize, Vec<u8>)]) -> Vec<u8> {
        let mut map = BTreeMap::new();
        for (slot, payload) in records {
            map.insert(
                *slot,
                Some(RawChunkRecord {
                    compression: 2,
                    payload: payload.clone(),
                    timestamp: 1,
                }),
            );
        }
        rewrite_mca_sectors(&vec![0u8; 2 * SECTOR_SIZE], &map).unwrap()
    }

    #[test]
    fn scans_corrupt_chunks_removes_entity_and_prunes_wilderness_with_auto_snapshot() {
        let dir = TempDir::new().unwrap();
        let inst = dir.path().join("inst");
        let packs = dir.path().join(".mcl-store/v2/packs");
        let world = inst.join("saves/repair-world");
        fs::create_dir_all(world.join("region")).unwrap();
        fs::create_dir_all(world.join("entities")).unwrap();
        let lvl = Value::Compound(BTreeMap::from([(
            "Data".to_owned(),
            Value::Compound(BTreeMap::from([
                ("SpawnX".to_owned(), Value::Int(0)),
                ("SpawnZ".to_owned(), Value::Int(0)),
            ])),
        )]));
        fs::write(world.join("level.dat"), nbt::write_gzip_nbt(&lvl).unwrap()).unwrap();

        // 0 号槽：受保护出生点；5 号槽：荒野路过(InhabitedTime=10)；6 号槽：损坏区块；entities 0 号槽：505 个羊驼堆积
        let many_llamas: Vec<&str> = vec!["minecraft:llama"; 505];
        let mut mca = build_mca_from_records(&[
            (0, make_chunk_nbt(10_000, &[])),
            (5, make_chunk_nbt(10, &[])),
            (6, b"not-valid-zlib-chunk".to_vec()),
        ]);
        // 对槽位 6 写入合法扇区包裹的假数据即可触发解压错误
        let _ = &mut mca;
        fs::write(world.join("region/r.0.0.mca"), &mca).unwrap();
        let ent_mca = build_mca_from_records(&[(0, make_chunk_nbt(0, &many_llamas))]);
        fs::write(world.join("entities/r.0.0.mca"), &ent_mca).unwrap();

        let report = scan_world_health(&inst, "repair-world", "minecraft:overworld").unwrap();
        assert_eq!(report.scanned_regions, 1);
        assert_eq!(report.total_chunks, 3);
        assert_eq!(report.corrupted_chunks.len(), 1);
        assert_eq!(report.corrupted_chunks[0].chunk_x, 6);
        assert!(!report.problem_entities.is_empty());

        // 移除实体会先打快照并成功删掉第 0 号实体
        let rm_out = remove_entity(
            &inst,
            &packs,
            "repair-world",
            "minecraft:overworld",
            0,
            0,
            0,
        )
        .unwrap();
        assert_eq!(rm_out.removed_entities, 1);
        assert!(!rm_out.safety_snapshot_id.is_empty());
        assert_eq!(
            timemachine::list_snapshots(&inst, "repair-world")
                .unwrap()
                .len(),
            1
        );

        // 修剪荒野：保留出生点 (0,0)，清理路过 (5,0)
        let prune_out = prune_uninhabited_chunks(
            &inst,
            &packs,
            "repair-world",
            "minecraft:overworld",
            600.0,
            2,
        )
        .unwrap();
        assert_eq!(prune_out.removed_chunks, 1);
    }

    /// 目录下每个文件（相对路径 → 内容），用来比对扫描前后有没有改动
    fn tree_contents(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut out = BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let rel = path.strip_prefix(root).unwrap().to_path_buf();
                    out.insert(rel, fs::read(&path).unwrap());
                }
            }
        }
        out
    }

    /// 整改阶段 5：世界修复只剩扫描。扫描前后实例目录里的每个文件内容都不变，也不多出文件（不打快照）。
    #[test]
    fn scan_world_health_never_touches_the_world() {
        let dir = TempDir::new().unwrap();
        let inst = dir.path().join("inst");
        let world = inst.join("saves/scan-only");
        fs::create_dir_all(world.join("region")).unwrap();
        fs::create_dir_all(world.join("entities")).unwrap();
        let lvl = Value::Compound(BTreeMap::from([(
            "Data".to_owned(),
            Value::Compound(BTreeMap::from([
                ("SpawnX".to_owned(), Value::Int(0)),
                ("SpawnZ".to_owned(), Value::Int(0)),
            ])),
        )]));
        fs::write(world.join("level.dat"), nbt::write_gzip_nbt(&lvl).unwrap()).unwrap();
        let many_llamas: Vec<&str> = vec!["minecraft:llama"; 505];
        let mca = build_mca_from_records(&[
            (0, make_chunk_nbt(10_000, &[])),
            (5, make_chunk_nbt(10, &[])),
            (6, b"not-valid-zlib-chunk".to_vec()),
        ]);
        fs::write(world.join("region/r.0.0.mca"), &mca).unwrap();
        let ent_mca = build_mca_from_records(&[(0, make_chunk_nbt(0, &many_llamas))]);
        fs::write(world.join("entities/r.0.0.mca"), &ent_mca).unwrap();

        let before = tree_contents(&inst);
        let report = scan_world_health(&inst, "scan-only", "minecraft:overworld").unwrap();
        assert_eq!(report.corrupted_chunks.len(), 1, "损坏区块照样报出来");
        assert!(!report.problem_entities.is_empty(), "可疑实体照样报出来");
        assert_eq!(tree_contents(&inst), before);
    }

    #[test]
    fn rejects_crafted_oversized_mca_offset_safely() {
        let mut fake = vec![0u8; 2 * SECTOR_SIZE];
        // offset = 99999 sectors -> 远超文件实际大小
        fake[0] = 0x01;
        fake[1] = 0x86;
        fake[2] = 0x9F;
        fake[3] = 0x01;
        assert!(extract_raw_chunk_record(&fake, 0).is_err());
    }
}
