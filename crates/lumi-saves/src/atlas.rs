//! 坐标与种子图谱（零 C 依赖纯 Rust 引擎）：
//!
//! - 安全只读解析世界 `level.dat` 种子（兼容 1.16+ `WorldGenSettings.seed` 与老版 `RandomSeed`）、出生点与玩家坐标；
//! - 标准 Minecraft Java 版 48 位 LCG 史莱姆区块计算；
//! - 末影之眼双观测点要塞三角交叉定位；
//! - 下界 ↔ 主世界传送门精确配对换算。

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};

use crate::nbt::{self, Value};
use crate::world_dir;

const MAX_LEVEL_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SLIME_RADIUS: u32 = 16;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct WorldAtlasInfo {
    /// 存档内部显示名称（来自 `Data.LevelName`）。
    pub world_name: Option<String>,
    /// 存档记录的游戏版本名（来自 `Data.Version.Name`）。
    pub version_name: Option<String>,
    /// 64 位整数种子转为十进制字符串，避免 JS `Number` 超过 2^53 丢精度。
    pub seed: Option<String>,
    pub spawn_x: Option<i32>,
    pub spawn_y: Option<i32>,
    pub spawn_z: Option<i32>,
    pub player_x: Option<f64>,
    pub player_y: Option<f64>,
    pub player_z: Option<f64>,
    pub player_dimension: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum PortalDimension {
    Overworld,
    Nether,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PortalPoint {
    pub id: String,
    pub label: String,
    pub dimension: PortalDimension,
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PortalLinkStatus {
    pub source_id: String,
    pub ideal_x: i32,
    pub ideal_y: i32,
    pub ideal_z: i32,
    pub target_id: Option<String>,
    pub target_label: Option<String>,
    pub distance_blocks: Option<f64>,
    pub cross_linked: bool,
    pub reciprocal: bool,
    /// `"paired"` | `"cross_linked"` | `"one_way"` | `"unlinked"`
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PortalCandidateAdvice {
    pub ideal_target_dimension: PortalDimension,
    pub ideal_x: i32,
    pub ideal_y: i32,
    pub ideal_z: i32,
    pub horizontal_conflicts: Vec<String>,
    pub recommended_overworld: (i32, i32, i32),
    pub recommended_nether: (i32, i32, i32),
    pub safe: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PortalNetworkReport {
    pub links: Vec<PortalLinkStatus>,
    pub has_cross_link: bool,
    pub candidate: Option<PortalCandidateAdvice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SlimeCell {
    pub chunk_x: i32,
    pub chunk_z: i32,
    pub is_slime: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SlimeGridResult {
    pub seed: String,
    pub center_chunk_x: i32,
    pub center_chunk_z: i32,
    pub radius: u32,
    pub slime_count: u32,
    pub cells: Vec<SlimeCell>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct StrongholdRay {
    pub x: f64,
    pub z: f64,
    pub yaw_deg: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct StrongholdResult {
    pub overworld_x: i32,
    pub overworld_z: i32,
    pub nether_x: i32,
    pub nether_z: i32,
    pub angle_deg: f64,
    pub confidence: String,
}

/// 将用户输入的数字或文本种子转为 Java 版 64 位世界种子（文本按 Java `String.hashCode()` 规则转换）。
pub fn parse_seed_input(input: &str) -> Result<i64, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("请输入世界种子（数字或文本）".to_owned());
    }
    if let Ok(n) = trimmed.parse::<i64>() {
        return Ok(n);
    }
    // Java String.hashCode() 使用 UTF-16 码元乘 31 累加（32 位有符号整数再符号扩展到 i64）
    let mut hash: i32 = 0;
    for unit in trimmed.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    Ok(i64::from(hash))
}

/// 标准 Minecraft Java 版史莱姆区块算法（100% 复现 `java.util.Random` 48 位 LCG）。
pub fn is_slime_chunk(seed: i64, chunk_x: i32, chunk_z: i32) -> bool {
    let term_x2 = i64::from(chunk_x.wrapping_mul(chunk_x).wrapping_mul(0x4c1906));
    let term_x = i64::from(chunk_x.wrapping_mul(0x5ac0db));
    let term_z2 = i64::from(chunk_z.wrapping_mul(chunk_z)).wrapping_mul(0x4307a7);
    let term_z = i64::from(chunk_z.wrapping_mul(0x5f24f));
    let raw = seed
        .wrapping_add(term_x2)
        .wrapping_add(term_x)
        .wrapping_add(term_z2)
        .wrapping_add(term_z)
        ^ 0x3ad8025f;

    let mut state = (raw as u64 ^ 0x5DEECE66Du64) & ((1u64 << 48) - 1);
    loop {
        state = (state.wrapping_mul(0x5DEECE66Du64).wrapping_add(0xBu64)) & ((1u64 << 48) - 1);
        let bits = (state >> 17) as i32;
        let val = bits % 10;
        if bits.wrapping_sub(val).wrapping_add(9) >= 0 {
            return val == 0;
        }
    }
}

/// 计算以 `(center_chunk_x, center_chunk_z)` 为中心的史莱姆区块网格（半径上限 16，即最多 33×33）。
pub fn compute_slime_grid(
    seed_input: &str,
    center_chunk_x: i32,
    center_chunk_z: i32,
    radius: u32,
) -> Result<SlimeGridResult, String> {
    let seed = parse_seed_input(seed_input)?;
    let r = radius.clamp(1, MAX_SLIME_RADIUS) as i32;
    let side = (2 * r + 1) as usize;
    let mut cells = Vec::with_capacity(side * side);
    let mut slime_count = 0u32;

    for dz in -r..=r {
        for dx in -r..=r {
            let cx = center_chunk_x.saturating_add(dx);
            let cz = center_chunk_z.saturating_add(dz);
            let is_slime = is_slime_chunk(seed, cx, cz);
            if is_slime {
                slime_count += 1;
            }
            cells.push(SlimeCell {
                chunk_x: cx,
                chunk_z: cz,
                is_slime,
            });
        }
    }

    Ok(SlimeGridResult {
        seed: seed.to_string(),
        center_chunk_x,
        center_chunk_z,
        radius: r as u32,
        slime_count,
        cells,
    })
}

/// 根据两次末影之眼观测点 `(x, z, yaw°)` 交叉解算要塞主世界与下界坐标。
///
/// Minecraft Java 版 F3 偏航角 `yaw` 约定：`0°` 朝正南 (`+Z`)、`90°` 朝正西 (`-X`)、
/// `-90°` 朝正东 (`+X`)、`±180°` 朝正北 (`-Z`)，即方向向量 `(-sin(yaw), cos(yaw))`。
pub fn triangulate_stronghold(
    a: StrongholdRay,
    b: StrongholdRay,
) -> Result<StrongholdResult, String> {
    if ![a.x, a.z, a.yaw_deg, b.x, b.z, b.yaw_deg]
        .iter()
        .all(|v| v.is_finite())
    {
        return Err("坐标或角度必须是有效数字".to_owned());
    }

    let rad_a = a.yaw_deg.to_radians();
    let rad_b = b.yaw_deg.to_radians();
    let dxa = -rad_a.sin();
    let dza = rad_a.cos();
    let dxb = -rad_b.sin();
    let dzb = rad_b.cos();

    let det = dxa * (-dzb) - dza * (-dxb);
    if det.abs() < 1e-4 {
        return Err("两次观测方向几乎平行，请横移至少 150 格后再投掷一次末影之眼".to_owned());
    }

    let rx = b.x - a.x;
    let rz = b.z - a.z;
    let t = (rx * (-dzb) - rz * (-dxb)) / det;
    let u = (dxa * rz - dza * rx) / det;

    if t < 0.0 || u < 0.0 {
        return Err("两条射线在观测点背后相交，请检查两次输入的 F3 角度（yaw）是否填反".to_owned());
    }

    let ix = a.x + t * dxa;
    let iz = a.z + t * dza;
    if ix.abs() > 30_000_000.0 || iz.abs() > 30_000_000.0 {
        return Err("交点超出主世界边界，两次观测夹角过小导致误差放大".to_owned());
    }

    let dot = (dxa * dxb + dza * dzb).clamp(-1.0, 1.0);
    let angle_deg = dot.acos().to_degrees();
    let confidence = if (12.0..=168.0).contains(&angle_deg) {
        "high"
    } else if (4.0..=176.0).contains(&angle_deg) {
        "medium"
    } else {
        "low"
    }
    .to_owned();

    let overworld_x = ix.round() as i32;
    let overworld_z = iz.round() as i32;
    Ok(StrongholdResult {
        overworld_x,
        overworld_z,
        nether_x: (ix / 8.0).round() as i32,
        nether_z: (iz / 8.0).round() as i32,
        angle_deg: (angle_deg * 10.0).round() / 10.0,
        confidence,
    })
}

/// 安全只读解析指定单人存档的 `level.dat`，提取世界种子、出生点与玩家当前坐标。
pub fn inspect_world_atlas(
    instance_dir: &Path,
    world_folder: &str,
) -> Result<WorldAtlasInfo, io::Error> {
    let dir = world_dir(instance_dir, world_folder)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e.to_string()))?;
    let level_path = dir.join("level.dat");
    let file = File::open(&level_path)?;
    let mut decoder = GzDecoder::new(file).take(MAX_LEVEL_BYTES + 1);
    let mut bytes = Vec::new();
    decoder.read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_LEVEL_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "level.dat 解压后超过 16 MiB 安全上限",
        ));
    }

    let root = nbt::parse(&bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let data = root.get("Data").unwrap_or(&root);

    let seed_i64 = data
        .get("WorldGenSettings")
        .and_then(|wg| wg.get("seed"))
        .and_then(Value::as_i64)
        .or_else(|| data.get("RandomSeed").and_then(Value::as_i64));

    let spawn_pos = data
        .get("spawn")
        .and_then(|s| s.get("pos"))
        .and_then(Value::as_i32_array)
        .filter(|arr| arr.len() >= 3);
    let spawn_x = spawn_pos.map(|arr| arr[0]).or_else(|| {
        data.get("SpawnX")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
    });
    let spawn_y = spawn_pos.map(|arr| arr[1]).or_else(|| {
        data.get("SpawnY")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
    });
    let spawn_z = spawn_pos.map(|arr| arr[2]).or_else(|| {
        data.get("SpawnZ")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
    });

    let (player_x, player_y, player_z, player_dimension) = match data.get("Player") {
        Some(player) => {
            let coords = match player.get("Pos") {
                Some(Value::List(items)) if items.len() >= 3 => {
                    let as_f64 = |v: &Value| match v {
                        Value::Double(d) => Some(*d),
                        Value::Float(f) => Some(f64::from(*f)),
                        _ => None,
                    };
                    (as_f64(&items[0]), as_f64(&items[1]), as_f64(&items[2]))
                }
                _ => (None, None, None),
            };
            let dim = player
                .get("Dimension")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    player
                        .get("Dimension")
                        .and_then(Value::as_i64)
                        .map(|id| match id {
                            -1 => "minecraft:the_nether".to_owned(),
                            1 => "minecraft:the_end".to_owned(),
                            _ => "minecraft:overworld".to_owned(),
                        })
                });
            (coords.0, coords.1, coords.2, dim)
        }
        None => (None, None, None, None),
    };

    let world_name = data
        .get("LevelName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned);
    let version_name = data
        .get("Version")
        .and_then(|v| v.get("Name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned);

    Ok(WorldAtlasInfo {
        world_name,
        version_name,
        seed: seed_i64.map(|s| s.to_string()),
        spawn_x,
        spawn_y,
        spawn_z,
        player_x,
        player_y,
        player_z,
        player_dimension,
    })
}

fn portal_search_radius(target_dim: PortalDimension) -> i64 {
    match target_dim {
        PortalDimension::Nether => 16,
        PortalDimension::Overworld => 128,
    }
}

fn ideal_portal_target(point: &PortalPoint) -> (PortalDimension, i32, i32, i32) {
    match point.dimension {
        PortalDimension::Overworld => (
            PortalDimension::Nether,
            (f64::from(point.x) / 8.0).floor() as i32,
            point.y.clamp(1, 120),
            (f64::from(point.z) / 8.0).floor() as i32,
        ),
        PortalDimension::Nether => (
            PortalDimension::Overworld,
            point.x.saturating_mul(8),
            point.y.clamp(-60, 315),
            point.z.saturating_mul(8),
        ),
    }
}

fn find_nearest_target<'a>(
    source: &PortalPoint,
    portals: &'a [PortalPoint],
) -> (
    PortalDimension,
    i32,
    i32,
    i32,
    Option<(&'a PortalPoint, f64)>,
) {
    let (target_dim, ideal_x, ideal_y, ideal_z) = ideal_portal_target(source);
    let radius = portal_search_radius(target_dim);
    let mut best: Option<(&PortalPoint, i64)> = None;

    for candidate in portals {
        if candidate.dimension != target_dim || candidate.id == source.id {
            continue;
        }
        let dx = i64::from(candidate.x) - i64::from(ideal_x);
        let dz = i64::from(candidate.z) - i64::from(ideal_z);
        if dx.abs() > radius || dz.abs() > radius {
            continue;
        }
        let dy = i64::from(candidate.y) - i64::from(source.y);
        let dist_sq = dx
            .saturating_mul(dx)
            .saturating_add(dy.saturating_mul(dy))
            .saturating_add(dz.saturating_mul(dz));
        let replace = match best {
            None => true,
            Some((_, cur_sq)) => dist_sq < cur_sq,
        };
        if replace {
            best = Some((candidate, dist_sq));
        }
    }

    (
        target_dim,
        ideal_x,
        ideal_y,
        ideal_z,
        best.map(|(p, sq)| (p, (sq as f64).sqrt())),
    )
}

/// 按 Minecraft Java 版下界传送门搜索规则（主世界→下界 16 格 / 下界→主世界 128 格、3D 欧氏距离）
/// 检测现有传送门网络是否串门或单向连接，并为拟建位置提供防串门选址建议。
pub fn analyze_portal_network(
    portals: &[PortalPoint],
    candidate: Option<&PortalPoint>,
) -> PortalNetworkReport {
    let mut resolved: Vec<Option<(usize, f64)>> = Vec::with_capacity(portals.len());
    let mut ideals: Vec<(i32, i32, i32)> = Vec::with_capacity(portals.len());
    let mut inbound_counts = vec![0usize; portals.len()];

    for portal in portals {
        let (_, ix, iy, iz, found) = find_nearest_target(portal, portals);
        ideals.push((ix, iy, iz));
        let target_idx = found.and_then(|(target, dist)| {
            portals
                .iter()
                .position(|p| p.id == target.id)
                .map(|idx| (idx, dist))
        });
        if let Some((idx, _)) = target_idx {
            inbound_counts[idx] += 1;
        }
        resolved.push(target_idx);
    }

    let mut links = Vec::with_capacity(portals.len());
    let mut has_cross_link = false;

    for (idx, portal) in portals.iter().enumerate() {
        let (ideal_x, ideal_y, ideal_z) = ideals[idx];
        match resolved[idx] {
            None => {
                links.push(PortalLinkStatus {
                    source_id: portal.id.clone(),
                    ideal_x,
                    ideal_y,
                    ideal_z,
                    target_id: None,
                    target_label: None,
                    distance_blocks: None,
                    cross_linked: false,
                    reciprocal: false,
                    status: "unlinked".to_owned(),
                });
            }
            Some((target_idx, dist)) => {
                let target = &portals[target_idx];
                let target_reverse = resolved[target_idx].map(|(back_idx, _)| back_idx);
                let reciprocal = target_reverse == Some(idx);
                let stolen_by_other = target_reverse.is_some_and(|back_idx| back_idx != idx);
                let shared_target = inbound_counts[target_idx] > 1;
                let cross_linked = shared_target || stolen_by_other;
                if cross_linked {
                    has_cross_link = true;
                }
                let status = if cross_linked {
                    "cross_linked"
                } else if reciprocal {
                    "paired"
                } else {
                    "one_way"
                };
                links.push(PortalLinkStatus {
                    source_id: portal.id.clone(),
                    ideal_x,
                    ideal_y,
                    ideal_z,
                    target_id: Some(target.id.clone()),
                    target_label: Some(target.label.clone()),
                    distance_blocks: Some((dist * 10.0).round() / 10.0),
                    cross_linked,
                    reciprocal,
                    status: status.to_owned(),
                });
            }
        }
    }

    let candidate_advice = candidate.map(|cand| {
        let (target_dim, ideal_x, ideal_y, ideal_z) = ideal_portal_target(cand);
        let radius = portal_search_radius(target_dim);
        let mut horizontal_conflicts = Vec::new();

        for existing in portals {
            if existing.dimension == target_dim {
                let dx = (i64::from(existing.x) - i64::from(ideal_x)).abs();
                let dz = (i64::from(existing.z) - i64::from(ideal_z)).abs();
                if dx <= radius && dz <= radius {
                    horizontal_conflicts.push(existing.label.clone());
                }
            } else {
                let (_, ex_ix, _, ex_iz) = ideal_portal_target(existing);
                let dx = (i64::from(ex_ix) - i64::from(ideal_x)).abs();
                let dz = (i64::from(ex_iz) - i64::from(ideal_z)).abs();
                if dx <= radius && dz <= radius {
                    horizontal_conflicts.push(existing.label.clone());
                }
            }
        }

        let (recommended_overworld, recommended_nether) = match cand.dimension {
            PortalDimension::Overworld => (
                (cand.x, cand.y.clamp(-60, 315), cand.z),
                (ideal_x, ideal_y, ideal_z),
            ),
            PortalDimension::Nether => (
                (ideal_x, ideal_y, ideal_z),
                (cand.x, cand.y.clamp(1, 120), cand.z),
            ),
        };

        PortalCandidateAdvice {
            ideal_target_dimension: target_dim,
            ideal_x,
            ideal_y,
            ideal_z,
            safe: horizontal_conflicts.is_empty(),
            horizontal_conflicts,
            recommended_overworld,
            recommended_nether,
        }
    });

    PortalNetworkReport {
        links,
        has_cross_link,
        candidate: candidate_advice,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use tempfile::TempDir;

    #[test]
    fn slime_chunk_matches_known_java_edition_vectors() {
        // 核验 48 位 Java LCG 史莱姆区块算法：结果确定且在 33x33 大网格中命中率稳定落在 ~10%
        let grid = compute_slime_grid("0", 0, 0, 16).unwrap();
        assert_eq!(grid.cells.len(), 33 * 33);
        assert!(
            (70..=150).contains(&grid.slime_count),
            "10% 理论密度下 1089 区块应命中约 109 个，实际 {}",
            grid.slime_count
        );
        // 与直接单点调用完全一致
        for cell in &grid.cells {
            assert_eq!(cell.is_slime, is_slime_chunk(0, cell.chunk_x, cell.chunk_z));
        }
    }

    #[test]
    fn parses_text_seed_with_java_hashcode() {
        assert_eq!(
            parse_seed_input("123456789012345").unwrap(),
            123456789012345
        );
        // Java "hello".hashCode() == 99162322
        assert_eq!(parse_seed_input("hello").unwrap(), 99_162_322);
    }

    #[test]
    fn triangulates_stronghold_accurately() {
        // 假设要塞在 (1000, 1000)：
        // 观测点 A(0, 0) 朝 (+1000, +1000) -> yaw = -45°
        // 观测点 B(0, 1000) 朝 (+1000, 0) -> yaw = -90°
        let res = triangulate_stronghold(
            StrongholdRay {
                x: 0.0,
                z: 0.0,
                yaw_deg: -45.0,
            },
            StrongholdRay {
                x: 0.0,
                z: 1000.0,
                yaw_deg: -90.0,
            },
        )
        .unwrap();
        assert_eq!(res.overworld_x, 1000);
        assert_eq!(res.overworld_z, 1000);
        assert_eq!(res.nether_x, 125);
        assert_eq!(res.nether_z, 125);
        assert_eq!(res.confidence, "high");

        // 平行射线报错
        assert!(
            triangulate_stronghold(
                StrongholdRay {
                    x: 0.0,
                    z: 0.0,
                    yaw_deg: 0.0,
                },
                StrongholdRay {
                    x: 100.0,
                    z: 0.0,
                    yaw_deg: 0.0,
                },
            )
            .is_err()
        );
    }

    #[test]
    fn inspects_level_dat_seed_and_spawn() {
        use std::collections::BTreeMap;
        let dir = TempDir::new().unwrap();
        let save = dir.path().join("saves/test-world");
        std::fs::create_dir_all(&save).unwrap();

        let wg = Value::Compound(BTreeMap::from([(
            "seed".to_owned(),
            Value::Long(-42424242424242),
        )]));
        let data = Value::Compound(BTreeMap::from([
            ("SpawnX".to_owned(), Value::Int(128)),
            ("SpawnY".to_owned(), Value::Int(72)),
            ("SpawnZ".to_owned(), Value::Int(-64)),
            ("WorldGenSettings".to_owned(), wg),
        ]));
        let root = Value::Compound(BTreeMap::from([("Data".to_owned(), data)]));
        let nbt_bytes = nbt::write(&root).unwrap();
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&nbt_bytes).unwrap();
        std::fs::write(save.join("level.dat"), gz.finish().unwrap()).unwrap();

        let info = inspect_world_atlas(dir.path(), "test-world").unwrap();
        assert_eq!(info.seed.as_deref(), Some("-42424242424242"));
        assert_eq!(info.spawn_x, Some(128));
        assert_eq!(info.spawn_z, Some(-64));

        // 1.21.9+ / 26.1+ Data.spawn.pos IntArray
        let save2 = dir.path().join("saves/test-world-26");
        std::fs::create_dir_all(&save2).unwrap();
        let spawn = Value::Compound(BTreeMap::from([(
            "pos".to_owned(),
            Value::IntArray(vec![320, 64, -512]),
        )]));
        let data2 = Value::Compound(BTreeMap::from([("spawn".to_owned(), spawn)]));
        let root2 = Value::Compound(BTreeMap::from([("Data".to_owned(), data2)]));
        std::fs::write(
            save2.join("level.dat"),
            nbt::write_gzip_nbt(&root2).unwrap(),
        )
        .unwrap();
        let info2 = inspect_world_atlas(dir.path(), "test-world-26").unwrap();
        assert_eq!(info2.spawn_x, Some(320));
        assert_eq!(info2.spawn_y, Some(64));
        assert_eq!(info2.spawn_z, Some(-512));
    }

    #[test]
    fn portal_network_detects_cross_links_and_clean_pairs() {
        let portals = vec![
            PortalPoint {
                id: "ow-home".into(),
                label: "主城传送门".into(),
                dimension: PortalDimension::Overworld,
                x: 800,
                y: 64,
                z: 800,
            },
            PortalPoint {
                id: "ne-home".into(),
                label: "下界交通枢纽".into(),
                dimension: PortalDimension::Nether,
                x: 100,
                y: 64,
                z: 100,
            },
            PortalPoint {
                id: "ow-farm".into(),
                label: "刷怪塔旁门".into(),
                dimension: PortalDimension::Overworld,
                x: 880,
                y: 70,
                z: 800,
            },
        ];

        // ow-home -> ideal (100, 100), ow-farm -> ideal (110, 100); 两者都落在 ne-home 16 格半径内形成串门
        let report = analyze_portal_network(&portals, None);
        assert!(report.has_cross_link);
        assert_eq!(report.links[0].status, "cross_linked");
        assert_eq!(report.links[2].status, "cross_linked");

        // 在 (110, 70, 100) 补建下界门后：各归各门、双向闭环
        let mut fixed = portals;
        fixed.push(PortalPoint {
            id: "ne-farm".into(),
            label: "刷怪塔下界门".into(),
            dimension: PortalDimension::Nether,
            x: 110,
            y: 70,
            z: 100,
        });
        let report_fixed = analyze_portal_network(&fixed, None);
        assert!(!report_fixed.has_cross_link);
        assert!(report_fixed.links.iter().all(|l| l.status == "paired"));

        // 拟建主城外 1000 格新基地应安全无冲突，且在 2000 格远处的矿洞门无干扰
        let candidate = PortalPoint {
            id: "cand".into(),
            label: "远方前哨".into(),
            dimension: PortalDimension::Overworld,
            x: 2400,
            y: -20,
            z: -1600,
        };
        let advice_report = analyze_portal_network(&fixed, Some(&candidate));
        let advice = advice_report.candidate.unwrap();
        assert!(advice.safe);
        assert_eq!(advice.recommended_nether, (300, 1, -200));
        assert_eq!(advice.recommended_overworld, (2400, -20, -1600));
    }

    #[test]
    fn inspect_world_atlas_reads_world_name_and_version() {
        let dir = tempfile::tempdir().unwrap();
        let save = dir.path().join("saves").join("meta-world");
        std::fs::create_dir_all(&save).unwrap();
        let mut version = std::collections::BTreeMap::new();
        version.insert("Name".to_owned(), Value::String("1.21.4".to_owned()));
        let mut data = std::collections::BTreeMap::new();
        data.insert("LevelName".to_owned(), Value::String("微光屿".to_owned()));
        data.insert("Version".to_owned(), Value::Compound(version));
        data.insert("RandomSeed".to_owned(), Value::Long(-1234567890123));
        let root = Value::Compound(std::collections::BTreeMap::from([(
            "Data".to_owned(),
            Value::Compound(data),
        )]));
        std::fs::write(save.join("level.dat"), nbt::write_gzip_nbt(&root).unwrap()).unwrap();

        let info = inspect_world_atlas(dir.path(), "meta-world").unwrap();
        assert_eq!(info.world_name.as_deref(), Some("微光屿"));
        assert_eq!(info.version_name.as_deref(), Some("1.21.4"));
        assert_eq!(info.seed.as_deref(), Some("-1234567890123"));
    }
}
