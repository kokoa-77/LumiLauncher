//! 投影工坊：纯 Rust 流式限流（`≤ 32 MiB`）解析三大主流建筑蓝图格式并输出材料清单。
//!
//! 支持：
//! - Litematica（`.litematic`）：多子区域、调色板与紧凑位打包 `LongArray`；
//! - Sponge Schematic v2 / v3（`.schem`）：支持根复合层或 `Schematic` 嵌套与 VarInt `BlockData`；
//! - 原版结构方块（`.nbt`）：解析 `size`、`palette` 与 `blocks`。

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use flate2::read::GzDecoder;
use lumi_foundation::fs::{safe_file_name, safe_join, write_atomic};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::nbt::{self, Value};
use crate::world_dir;

const MAX_SCHEMATIC_BYTES: u64 = 32 * 1024 * 1024;
const MAX_VOXELS: usize = 16_000_000;
const MAX_PREVIEW_DIM: u32 = 64;

#[derive(Debug, Error)]
pub enum SchematicError {
    #[error("蓝图路径或后缀无效：{0}")]
    InvalidPath(String),
    #[error("蓝图文件超出 32 MiB 安全上限或已损坏：{0}")]
    InvalidFormat(String),
    #[error("蓝图读写失败：{0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SchematicMaterial {
    pub block_id: String,
    pub count: u32,
    pub stacks: u32,
    pub remainder: u32,
    pub shulker_boxes: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SchematicLayerCell {
    pub x: u32,
    pub z: u32,
    pub height: u32,
    pub top_block: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SchematicSummary {
    pub file_name: String,
    pub format: String,
    pub name: String,
    pub author: String,
    pub width: u32,
    pub height: u32,
    pub length: u32,
    pub total_blocks: f64,
    pub entity_count: u32,
    pub materials: Vec<SchematicMaterial>,
    pub preview_grid: Vec<SchematicLayerCell>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct InstanceSchematicEntry {
    pub file_name: String,
    pub location: String,
    pub size_bytes: f64,
    pub rel_path: String,
}

/// 以 `32 MiB` 限流读取并解析 `.litematic` / `.schem` / `.nbt` 蓝图，返回尺寸、材料表与俯视缩略网格。
pub fn inspect_schematic(path: &Path) -> Result<SchematicSummary, SchematicError> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("blueprint")
        .to_owned();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(ext.as_str(), "litematic" | "schem" | "nbt") {
        return Err(SchematicError::InvalidPath(format!(
            "仅支持 .litematic / .schem / .nbt：{file_name}"
        )));
    }

    let nbt_bytes = read_nbt_payload_bounded(path)?;
    let root = nbt::parse(&nbt_bytes).map_err(|e| SchematicError::InvalidFormat(e.to_string()))?;

    match ext.as_str() {
        "litematic" => parse_litematica(&root, &file_name),
        "schem" => parse_sponge_schem(&root, &file_name),
        "nbt" => parse_vanilla_structure(&root, &file_name),
        _ => unreachable!(),
    }
}

/// 列出实例下 `schematics/` 与各存档 `generated/minecraft/structures/` 里的蓝图文件。
pub fn list_instance_schematics(instance_dir: &Path) -> Vec<InstanceSchematicEntry> {
    let mut out = Vec::new();
    let schem_dir = instance_dir.join("schematics");
    collect_dir_schematics(&schem_dir, "schematics", "schematics", &mut out);

    if let Ok(worlds) = fs::read_dir(instance_dir.join("saves")) {
        for w in worlds.flatten() {
            let wp = w.path();
            if !wp.is_dir() {
                continue;
            }
            let Some(wname) = wp.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let struct_dir = wp.join("generated/minecraft/structures");
            let rel_prefix = format!("saves/{wname}/generated/minecraft/structures");
            collect_dir_schematics(&struct_dir, wname, &rel_prefix, &mut out);
        }
    }
    out.sort_by_key(|a| a.file_name.to_lowercase());
    out
}

/// 校验蓝图合法性并安全复制到实例 `schematics/` 或指定世界结构目录。
pub fn import_schematic_to_instance(
    source_path: &Path,
    instance_dir: &Path,
    target_world_folder: Option<&str>,
) -> Result<InstanceSchematicEntry, SchematicError> {
    let summary = inspect_schematic(source_path)?;
    let safe_name = safe_file_name(&summary.file_name)
        .map_err(|e| SchematicError::InvalidPath(e.to_string()))?;
    let bytes = fs::read(source_path)?;

    let (dest_dir, location, rel_path) = match target_world_folder {
        Some(folder) if !folder.trim().is_empty() => {
            let wdir = world_dir(instance_dir, folder)
                .map_err(|e| SchematicError::InvalidPath(e.to_string()))?;
            (
                wdir.join("generated/minecraft/structures"),
                folder.trim().to_owned(),
                format!(
                    "saves/{}/generated/minecraft/structures/{safe_name}",
                    folder.trim()
                ),
            )
        }
        _ => (
            instance_dir.join("schematics"),
            "schematics".to_owned(),
            format!("schematics/{safe_name}"),
        ),
    };

    let dest =
        safe_join(&dest_dir, safe_name).map_err(|e| SchematicError::InvalidPath(e.to_string()))?;
    write_atomic(&dest, &bytes).map_err(|e| SchematicError::Io(io::Error::other(e)))?;

    Ok(InstanceSchematicEntry {
        file_name: safe_name.to_owned(),
        location,
        size_bytes: bytes.len() as f64,
        rel_path,
    })
}

fn collect_dir_schematics(
    dir: &Path,
    location: &str,
    rel_prefix: &str,
    out: &mut Vec<InstanceSchematicEntry>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = fname.to_ascii_lowercase();
        if !(lower.ends_with(".litematic") || lower.ends_with(".schem") || lower.ends_with(".nbt"))
        {
            continue;
        }
        let size_bytes = entry.metadata().map_or(0.0, |m| m.len() as f64);
        out.push(InstanceSchematicEntry {
            file_name: fname.to_owned(),
            location: location.to_owned(),
            size_bytes,
            rel_path: format!("{rel_prefix}/{fname}"),
        });
    }
}

fn read_nbt_payload_bounded(path: &Path) -> Result<Vec<u8>, SchematicError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Err(SchematicError::InvalidPath(
            "拒绝读取符号链接蓝图".to_owned(),
        ));
    }
    if meta.len() > MAX_SCHEMATIC_BYTES {
        return Err(SchematicError::InvalidFormat(
            "文件体积超过 32 MiB 上限".to_owned(),
        ));
    }
    let file = File::open(path)?;
    let mut raw = Vec::new();
    file.take(MAX_SCHEMATIC_BYTES + 1).read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_SCHEMATIC_BYTES {
        return Err(SchematicError::InvalidFormat(
            "文件体积超过 32 MiB 上限".to_owned(),
        ));
    }
    if raw.starts_with(&[0x1F, 0x8B]) {
        let mut out = Vec::new();
        GzDecoder::new(&raw[..])
            .take(MAX_SCHEMATIC_BYTES + 1)
            .read_to_end(&mut out)?;
        if out.len() as u64 > MAX_SCHEMATIC_BYTES {
            return Err(SchematicError::InvalidFormat(
                "解压后超出 32 MiB 上限".to_owned(),
            ));
        }
        Ok(out)
    } else {
        Ok(raw)
    }
}

fn is_air(block: &str) -> bool {
    matches!(
        block,
        "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air" | "minecraft:structure_void"
    )
}

fn build_materials(counts: BTreeMap<String, u64>) -> (u64, Vec<SchematicMaterial>) {
    let mut total = 0u64;
    let mut list: Vec<SchematicMaterial> = counts
        .into_iter()
        .map(|(block_id, cnt)| {
            total = total.saturating_add(cnt);
            let cnt_u32 = u32::try_from(cnt).unwrap_or(u32::MAX);
            SchematicMaterial {
                block_id,
                count: cnt_u32,
                stacks: cnt_u32 / 64,
                remainder: cnt_u32 % 64,
                shulker_boxes: ((cnt as f64 / 1728.0) * 100.0).round() / 100.0,
            }
        })
        .collect();
    list.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.block_id.cmp(&b.block_id))
    });
    (total, list)
}

fn downsample_top_grid(
    width: u32,
    length: u32,
    top_cells: HashMap<(u32, u32), (u32, String)>,
) -> Vec<SchematicLayerCell> {
    let step_x = (width.div_ceil(MAX_PREVIEW_DIM)).max(1);
    let step_z = (length.div_ceil(MAX_PREVIEW_DIM)).max(1);
    let mut grid = BTreeMap::new();
    for ((x, z), (y, blk)) in top_cells {
        let gx = x / step_x;
        let gz = z / step_z;
        grid.entry((gx, gz))
            .and_modify(|cur: &mut (u32, String)| {
                if y >= cur.0 {
                    *cur = (y, blk.clone());
                }
            })
            .or_insert((y, blk));
    }
    grid.into_iter()
        .map(|((x, z), (height, top_block))| SchematicLayerCell {
            x,
            z,
            height,
            top_block,
        })
        .collect()
}

fn parse_litematica(root: &Value, file_name: &str) -> Result<SchematicSummary, SchematicError> {
    let meta = root.get("Metadata");
    let name = meta
        .and_then(|m| m.get("Name"))
        .and_then(Value::as_str)
        .unwrap_or(file_name)
        .to_owned();
    let author = meta
        .and_then(|m| m.get("Author"))
        .and_then(Value::as_str)
        .unwrap_or("Unknown")
        .to_owned();
    let enc = meta.and_then(|m| m.get("EnclosingSize"));
    let mut enc_w = enc
        .and_then(|s| s.get("x"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .unsigned_abs() as u32;
    let mut enc_h = enc
        .and_then(|s| s.get("y"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .unsigned_abs() as u32;
    let mut enc_l = enc
        .and_then(|s| s.get("z"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .unsigned_abs() as u32;

    let Some(Value::Compound(regions)) = root.get("Regions") else {
        return Err(SchematicError::InvalidFormat(
            "Litematica 缺少 Regions 表".to_owned(),
        ));
    };

    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut top_cells: HashMap<(u32, u32), (u32, String)> = HashMap::new();
    let mut entity_count = 0u32;

    for region in regions.values() {
        let Some(size) = region.get("Size") else {
            continue;
        };
        let sx = size
            .get("x")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .unsigned_abs() as usize;
        let sy = size
            .get("y")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .unsigned_abs() as usize;
        let sz = size
            .get("z")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .unsigned_abs() as usize;
        enc_w = enc_w.max(u32::try_from(sx).unwrap_or(0));
        enc_h = enc_h.max(u32::try_from(sy).unwrap_or(0));
        enc_l = enc_l.max(u32::try_from(sz).unwrap_or(0));

        let volume = sx.saturating_mul(sy).saturating_mul(sz);
        if volume == 0 || volume > MAX_VOXELS {
            return Err(SchematicError::InvalidFormat(format!(
                "Litematica 子区域体素数异常：{volume}"
            )));
        }

        if let Some(Value::List(ents)) = region.get("Entities") {
            entity_count = entity_count.saturating_add(u32::try_from(ents.len()).unwrap_or(0));
        }

        let Some(Value::List(palette)) = region.get("BlockStatePalette") else {
            continue;
        };
        let palette_names: Vec<String> = palette
            .iter()
            .map(|entry| {
                entry
                    .get("Name")
                    .and_then(Value::as_str)
                    .unwrap_or("minecraft:air")
                    .to_owned()
            })
            .collect();
        if palette_names.is_empty() {
            continue;
        }
        let Some(longs) = region.get("BlockStates").and_then(Value::as_i64_array) else {
            continue;
        };

        let bits =
            (usize::BITS - (palette_names.len().saturating_sub(1)).leading_zeros()).max(2) as usize;
        let mask = (1u64 << bits) - 1;
        for idx in 0..volume {
            let bit_index = idx.saturating_mul(bits);
            let long_idx = bit_index / 64;
            let bit_off = bit_index % 64;
            let Some(&raw_lo) = longs.get(long_idx) else {
                break;
            };
            let lo = (raw_lo as u64) >> bit_off;
            let pal_idx = if bit_off + bits <= 64 {
                (lo & mask) as usize
            } else {
                let hi = longs.get(long_idx + 1).copied().unwrap_or(0) as u64;
                ((lo | (hi << (64 - bit_off))) & mask) as usize
            };
            let Some(block_name) = palette_names.get(pal_idx) else {
                continue;
            };
            if is_air(block_name) {
                continue;
            }
            *counts.entry(block_name.clone()).or_insert(0) += 1;
            let x = u32::try_from(idx % sx).unwrap_or(0);
            let z = u32::try_from((idx / sx) % sz).unwrap_or(0);
            let y = u32::try_from((idx / (sx * sz)) % sy).unwrap_or(0) + 1;
            top_cells
                .entry((x, z))
                .and_modify(|cur| {
                    if y >= cur.0 {
                        *cur = (y, block_name.clone());
                    }
                })
                .or_insert((y, block_name.clone()));
        }
    }

    let (total_blocks, materials) = build_materials(counts);
    Ok(SchematicSummary {
        file_name: file_name.to_owned(),
        format: "Litematica".to_owned(),
        name,
        author,
        width: enc_w,
        height: enc_h,
        length: enc_l,
        total_blocks: total_blocks as f64,
        entity_count,
        materials,
        preview_grid: downsample_top_grid(enc_w, enc_l, top_cells),
    })
}

fn parse_sponge_schem(root: &Value, file_name: &str) -> Result<SchematicSummary, SchematicError> {
    // Sponge v3 包裹在 `Schematic` 复合层里，v2 直接在根复合层
    let node = root.get("Schematic").unwrap_or(root);
    let width = u32::try_from(
        node.get("Width")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0),
    )
    .unwrap_or(0);
    let height = u32::try_from(
        node.get("Height")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0),
    )
    .unwrap_or(0);
    let length = u32::try_from(
        node.get("Length")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0),
    )
    .unwrap_or(0);
    let volume = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(length as usize);
    if volume == 0 || volume > MAX_VOXELS {
        return Err(SchematicError::InvalidFormat(format!(
            "Sponge 蓝图体素规模异常：{width}x{height}x{length}"
        )));
    }

    let blocks_node = node.get("Blocks").unwrap_or(node);
    let palette_val = blocks_node.get("Palette").or_else(|| node.get("Palette"));
    let Some(Value::Compound(palette_map)) = palette_val else {
        return Err(SchematicError::InvalidFormat(
            "Sponge 蓝图缺少 Palette".to_owned(),
        ));
    };
    let mut id_to_block: HashMap<u32, String> = HashMap::new();
    for (blk_raw, id_val) in palette_map {
        if let Some(id) = id_val.as_i64().and_then(|v| u32::try_from(v).ok()) {
            let clean = blk_raw.split('[').next().unwrap_or(blk_raw).to_owned();
            id_to_block.insert(id, clean);
        }
    }

    let block_data = blocks_node
        .get("Data")
        .or_else(|| node.get("BlockData"))
        .and_then(Value::as_i8_array)
        .ok_or_else(|| SchematicError::InvalidFormat("Sponge 蓝图缺少 BlockData".to_owned()))?;

    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut top_cells: HashMap<(u32, u32), (u32, String)> = HashMap::new();
    let mut cursor = 0usize;
    let mut voxel_idx = 0usize;
    while cursor < block_data.len() && voxel_idx < volume {
        let mut pal_id: u32 = 0;
        let mut shift = 0u32;
        while let Some(&b_raw) = block_data.get(cursor) {
            cursor += 1;
            let b = b_raw as u8;
            pal_id |= u32::from(b & 0x7F) << shift;
            if (b & 0x80) == 0 || shift >= 28 {
                break;
            }
            shift += 7;
        }
        if let Some(blk) = id_to_block.get(&pal_id)
            && !is_air(blk)
        {
            *counts.entry(blk.clone()).or_insert(0) += 1;
            let w = width as usize;
            let l = length as usize;
            let x = u32::try_from(voxel_idx % w).unwrap_or(0);
            let z = u32::try_from((voxel_idx / w) % l).unwrap_or(0);
            let y = u32::try_from(voxel_idx / (w * l)).unwrap_or(0) + 1;
            top_cells
                .entry((x, z))
                .and_modify(|cur| {
                    if y >= cur.0 {
                        *cur = (y, blk.clone());
                    }
                })
                .or_insert((y, blk.clone()));
        }
        voxel_idx += 1;
    }

    let meta = node.get("Metadata");
    let name = meta
        .and_then(|m| m.get("Name"))
        .and_then(Value::as_str)
        .unwrap_or(file_name)
        .to_owned();
    let author = meta
        .and_then(|m| m.get("Author"))
        .and_then(Value::as_str)
        .unwrap_or("Unknown")
        .to_owned();
    let entity_count = node
        .get("Entities")
        .and_then(|v| match v {
            Value::List(l) => Some(u32::try_from(l.len()).unwrap_or(0)),
            _ => None,
        })
        .unwrap_or(0);

    let (total_blocks, materials) = build_materials(counts);
    Ok(SchematicSummary {
        file_name: file_name.to_owned(),
        format: if root.get("Schematic").is_some() {
            "Sponge v3".to_owned()
        } else {
            "Sponge v2".to_owned()
        },
        name,
        author,
        width,
        height,
        length,
        total_blocks: total_blocks as f64,
        entity_count,
        materials,
        preview_grid: downsample_top_grid(width, length, top_cells),
    })
}

fn parse_vanilla_structure(
    root: &Value,
    file_name: &str,
) -> Result<SchematicSummary, SchematicError> {
    let Some(Value::List(size_arr)) = root.get("size") else {
        return Err(SchematicError::InvalidFormat(
            "原版结构缺少 size 列表".to_owned(),
        ));
    };
    if size_arr.len() < 3 {
        return Err(SchematicError::InvalidFormat(
            "原版结构 size 维度不足".to_owned(),
        ));
    }
    let width = u32::try_from(size_arr[0].as_i64().unwrap_or(0).max(0)).unwrap_or(0);
    let height = u32::try_from(size_arr[1].as_i64().unwrap_or(0).max(0)).unwrap_or(0);
    let length = u32::try_from(size_arr[2].as_i64().unwrap_or(0).max(0)).unwrap_or(0);
    if (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(length as usize)
        > MAX_VOXELS
    {
        return Err(SchematicError::InvalidFormat(
            "原版结构维度超过安全上限".to_owned(),
        ));
    }

    let Some(Value::List(palette)) = root.get("palette") else {
        return Err(SchematicError::InvalidFormat(
            "原版结构缺少 palette".to_owned(),
        ));
    };
    let pal_names: Vec<String> = palette
        .iter()
        .map(|p| {
            p.get("Name")
                .and_then(Value::as_str)
                .unwrap_or("minecraft:air")
                .to_owned()
        })
        .collect();

    let Some(Value::List(blocks)) = root.get("blocks") else {
        return Err(SchematicError::InvalidFormat(
            "原版结构缺少 blocks".to_owned(),
        ));
    };

    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut top_cells: HashMap<(u32, u32), (u32, String)> = HashMap::new();
    for b in blocks {
        let state_idx = usize::try_from(b.get("state").and_then(Value::as_i64).unwrap_or(-1)).ok();
        let Some(blk) = state_idx.and_then(|i| pal_names.get(i)) else {
            continue;
        };
        if is_air(blk) {
            continue;
        }
        *counts.entry(blk.clone()).or_insert(0) += 1;
        if let Some(Value::List(pos)) = b.get("pos")
            && pos.len() >= 3
        {
            let x = u32::try_from(pos[0].as_i64().unwrap_or(0).max(0)).unwrap_or(0);
            let y = u32::try_from(pos[1].as_i64().unwrap_or(0).max(0)).unwrap_or(0) + 1;
            let z = u32::try_from(pos[2].as_i64().unwrap_or(0).max(0)).unwrap_or(0);
            top_cells
                .entry((x, z))
                .and_modify(|cur| {
                    if y >= cur.0 {
                        *cur = (y, blk.clone());
                    }
                })
                .or_insert((y, blk.clone()));
        }
    }

    let author = root
        .get("author")
        .and_then(Value::as_str)
        .unwrap_or("Vanilla")
        .to_owned();
    let entity_count = root
        .get("entities")
        .and_then(|v| match v {
            Value::List(l) => Some(u32::try_from(l.len()).unwrap_or(0)),
            _ => None,
        })
        .unwrap_or(0);

    let (total_blocks, materials) = build_materials(counts);
    Ok(SchematicSummary {
        file_name: file_name.to_owned(),
        format: "Vanilla NBT".to_owned(),
        name: file_name.trim_end_matches(".nbt").to_owned(),
        author,
        width,
        height,
        length,
        total_blocks: total_blocks as f64,
        entity_count,
        materials,
        preview_grid: downsample_top_grid(width, length, top_cells),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn parses_all_three_blueprint_formats_and_imports_safely() {
        let dir = TempDir::new().unwrap();

        // 1. 原版结构方块 (.nbt)
        let vanilla = Value::Compound(BTreeMap::from([
            (
                "size".to_owned(),
                Value::List(vec![Value::Int(2), Value::Int(1), Value::Int(2)]),
            ),
            (
                "palette".to_owned(),
                Value::List(vec![
                    Value::Compound(BTreeMap::from([(
                        "Name".to_owned(),
                        Value::String("minecraft:stone".to_owned()),
                    )])),
                    Value::Compound(BTreeMap::from([(
                        "Name".to_owned(),
                        Value::String("minecraft:air".to_owned()),
                    )])),
                ]),
            ),
            (
                "blocks".to_owned(),
                Value::List(vec![
                    Value::Compound(BTreeMap::from([
                        ("state".to_owned(), Value::Int(0)),
                        (
                            "pos".to_owned(),
                            Value::List(vec![Value::Int(0), Value::Int(0), Value::Int(0)]),
                        ),
                    ])),
                    Value::Compound(BTreeMap::from([
                        ("state".to_owned(), Value::Int(0)),
                        (
                            "pos".to_owned(),
                            Value::List(vec![Value::Int(1), Value::Int(0), Value::Int(1)]),
                        ),
                    ])),
                ]),
            ),
        ]));
        let nbt_path = dir.path().join("house.nbt");
        fs::write(&nbt_path, nbt::write_gzip_nbt(&vanilla).unwrap()).unwrap();
        let sum_nbt = inspect_schematic(&nbt_path).unwrap();
        assert_eq!(sum_nbt.format, "Vanilla NBT");
        assert_eq!(sum_nbt.total_blocks, 2.0);
        assert_eq!(sum_nbt.materials[0].block_id, "minecraft:stone");

        // 2. Sponge v2 (.schem) VarInt 测试
        let schem = Value::Compound(BTreeMap::from([
            ("Width".to_owned(), Value::Short(2)),
            ("Height".to_owned(), Value::Short(1)),
            ("Length".to_owned(), Value::Short(2)),
            (
                "Palette".to_owned(),
                Value::Compound(BTreeMap::from([
                    ("minecraft:oak_planks".to_owned(), Value::Int(0)),
                    (
                        "minecraft:glass[waterlogged=false]".to_owned(),
                        Value::Int(1),
                    ),
                ])),
            ),
            ("BlockData".to_owned(), Value::ByteArray(vec![0, 1, 0, 1])),
        ]));
        let schem_path = dir.path().join("tower.schem");
        fs::write(&schem_path, nbt::write_gzip_nbt(&schem).unwrap()).unwrap();
        let sum_schem = inspect_schematic(&schem_path).unwrap();
        assert_eq!(sum_schem.format, "Sponge v2");
        assert_eq!(sum_schem.total_blocks, 4.0);
        assert_eq!(sum_schem.materials.len(), 2);

        // 3. Litematica (.litematic)
        let region = Value::Compound(BTreeMap::from([
            (
                "Size".to_owned(),
                Value::Compound(BTreeMap::from([
                    ("x".to_owned(), Value::Int(2)),
                    ("y".to_owned(), Value::Int(1)),
                    ("z".to_owned(), Value::Int(2)),
                ])),
            ),
            (
                "BlockStatePalette".to_owned(),
                Value::List(vec![
                    Value::Compound(BTreeMap::from([(
                        "Name".to_owned(),
                        Value::String("minecraft:air".to_owned()),
                    )])),
                    Value::Compound(BTreeMap::from([(
                        "Name".to_owned(),
                        Value::String("minecraft:deepslate_bricks".to_owned()),
                    )])),
                ]),
            ),
            // 4 个体素每块 2 bit -> 值 [1, 1, 0, 1] = 0b11_00_01_01 (小端低位起: 01, 01, 00, 01 = 0x45)
            (
                "BlockStates".to_owned(),
                Value::LongArray(vec![0b01_00_01_01]),
            ),
        ]));
        let litematic = Value::Compound(BTreeMap::from([
            (
                "Metadata".to_owned(),
                Value::Compound(BTreeMap::from([
                    ("Name".to_owned(), Value::String("红石塔".to_owned())),
                    ("Author".to_owned(), Value::String("Lumi".to_owned())),
                ])),
            ),
            (
                "Regions".to_owned(),
                Value::Compound(BTreeMap::from([("Main".to_owned(), region)])),
            ),
        ]));
        let lite_path = dir.path().join("redstone.litematic");
        fs::write(&lite_path, nbt::write_gzip_nbt(&litematic).unwrap()).unwrap();
        let sum_lite = inspect_schematic(&lite_path).unwrap();
        assert_eq!(sum_lite.format, "Litematica");
        assert_eq!(sum_lite.name, "红石塔");
        assert_eq!(sum_lite.total_blocks, 3.0);
        assert_eq!(sum_lite.materials[0].block_id, "minecraft:deepslate_bricks");

        // 导入到实例目录
        let inst = dir.path().join("inst");
        fs::create_dir_all(&inst).unwrap();
        let imported = import_schematic_to_instance(&lite_path, &inst, None).unwrap();
        assert_eq!(imported.location, "schematics");
        assert_eq!(list_instance_schematics(&inst).len(), 1);
    }

    #[test]
    fn rejects_crafted_giant_dimensions_without_oom() {
        let dir = TempDir::new().unwrap();
        let schem = Value::Compound(BTreeMap::from([
            ("Width".to_owned(), Value::Int(10_000)),
            ("Height".to_owned(), Value::Int(10_000)),
            ("Length".to_owned(), Value::Int(10_000)),
        ]));
        let p = dir.path().join("bomb.schem");
        fs::write(&p, nbt::write(&schem).unwrap()).unwrap();
        assert!(matches!(
            inspect_schematic(&p),
            Err(SchematicError::InvalidFormat(_))
        ));
    }
}
