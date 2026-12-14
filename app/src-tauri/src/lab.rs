//! 实验室（Beta）命令入口：
//!
//! 全部仅接收不透明 `instance_id` / `world_folder` / `preset_id`，不在前后端之间暴露本机绝对路径；
//! 涉及写回 `options.txt` 或改名 `mods/*.jar` 的操作均先获取 `InstanceTurns` 写锁。

use std::collections::HashMap;
use std::path::PathBuf;

use launcher_core::content::diff::{self, ModDiffReport, ModPreset, PresetApplyReport};
use launcher_core::content::keybinds::{self, KeybindReport};
use launcher_core::content::pack_audit::{self, PackAuditReport};
use launcher_core::content::sandbox::{self, MigrationSimulationReport};
use launcher_core::fs::safe_join;
use launcher_core::install::loaders;
use launcher_core::instance::{Instance, LoaderRef};
use launcher_core::launch::bisect::{self, BisectOutcome, BisectSessionView};
use launcher_core::saves::atlas::{
    self, PortalNetworkReport, PortalPoint, SlimeGridResult, StrongholdRay, StrongholdResult,
    WorldAtlasInfo,
};
use launcher_core::saves::repair::{self, RepairOutcome, WorldHealthReport};
use launcher_core::saves::schematic::{self, InstanceSchematicEntry, SchematicSummary};
use launcher_core::saves::timemachine::{
    self, ChunkCoord, RestoreOutcome, SnapshotDiff, SnapshotSummary,
};
use launcher_core::upgrade::{self, UpgradeMode, UpgradeOptions};
use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_dialog::DialogExt;

use crate::error::AppError;
use crate::instances::{UpgradeStarted, begin_op, start_upgrade_plan};
use crate::state::AppState;
use crate::turns::busy_error;
use crate::window::MAIN_WINDOW;

fn load_lab_instance(state: &AppState, instance_id: &str) -> Result<(Instance, PathBuf), AppError> {
    let game = state.game();
    let instance = launcher_core::instance::load(&game, instance_id)?
        .ok_or_else(|| AppError::new("instance.not_found", "找不到这个实例，可能已经被删除"))?;
    let dir = instance.game_dir(&game)?;
    Ok((instance, dir))
}

/// 实例目录加实例配置：扫模组的范围（游戏版本、加载器）由配置定。
fn resolve_instance_config(
    state: &AppState,
    instance_id: &str,
) -> Result<(PathBuf, launcher_core::instance::InstanceConfig), AppError> {
    let (instance, dir) = load_lab_instance(state, instance_id)?;
    Ok((dir, instance.config))
}

fn resolve_instance(state: &AppState, instance_id: &str) -> Result<(PathBuf, String), AppError> {
    let (instance, dir) = load_lab_instance(state, instance_id)?;
    Ok((dir, instance.config.game_version))
}

/// 拿到「这个实例归我了」的凭证，和实例目录一起返回；凭证握着期间别的操作进不来。
fn ensure_lab_idle(
    state: &AppState,
    instance_id: &str,
    action: &str,
) -> Result<(PathBuf, crate::instance_gate::InstanceOp), AppError> {
    let (instance, dir) = load_lab_instance(state, instance_id)?;
    let op = begin_op(state, instance_id, &instance.config.name, action, None)?;
    Ok((dir, op))
}

/// 读取指定单人存档的 `level.dat` 种子、出生点与玩家当前坐标。
#[tauri::command]
#[specta::specta]
pub async fn lab_atlas_inspect(
    state: State<'_, AppState>,
    instance_id: String,
    world_folder: String,
) -> Result<WorldAtlasInfo, AppError> {
    let (dir, _) = resolve_instance(&state, &instance_id)?;
    tauri::async_runtime::spawn_blocking(move || atlas::inspect_world_atlas(&dir, &world_folder))
        .await
        .map_err(|e| AppError::new("lab.atlas.failed", "读取世界图谱失败").with_detail(e))?
        .map_err(|e| AppError::new("lab.atlas.failed", "无法解析该存档的 level.dat").with_detail(e))
}

/// 计算指定种子与中心区块周边的史莱姆区块网格（纯内存计算，无磁盘写入）。
#[tauri::command]
#[specta::specta]
pub fn lab_atlas_slime_grid(
    seed_input: String,
    center_chunk_x: i32,
    center_chunk_z: i32,
    radius: u32,
) -> Result<SlimeGridResult, AppError> {
    atlas::compute_slime_grid(&seed_input, center_chunk_x, center_chunk_z, radius)
        .map_err(|msg| AppError::new("lab.atlas.invalid_seed", msg))
}

/// 通过两次末影之眼观测点 `(x, z, yaw°)` 交叉解算要塞主世界与下界坐标。
#[tauri::command]
#[specta::specta]
pub fn lab_atlas_triangulate(
    a: StrongholdRay,
    b: StrongholdRay,
) -> Result<StrongholdResult, AppError> {
    atlas::triangulate_stronghold(a, b).map_err(|msg| AppError::new("lab.atlas.triangulate", msg))
}

#[tauri::command]
#[specta::specta]
pub fn lab_atlas_check_portals(
    portals: Vec<PortalPoint>,
    candidate: Option<PortalPoint>,
) -> Result<PortalNetworkReport, AppError> {
    Ok(atlas::analyze_portal_network(&portals, candidate.as_ref()))
}

/// 离线扫描实例 `options.txt` 与模组语言文件，输出键位热图与冲突簇。
#[tauri::command]
#[specta::specta]
pub async fn lab_keybinds_scan(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<KeybindReport, AppError> {
    let (dir, config) = resolve_instance_config(&state, &instance_id)?;
    tauri::async_runtime::spawn_blocking(move || keybinds::scan_keybinds(&dir, &config))
        .await
        .map_err(|e| AppError::new("lab.keybinds.failed", "扫描键位失败").with_detail(e))?
        .map_err(|e| AppError::new("lab.keybinds.failed", "读取键位配置失败").with_detail(e))
}

/// 原子改写实例 `options.txt` 中的指定键位绑定并返回刷新后的冲突报告。
#[tauri::command]
#[specta::specta]
pub async fn lab_keybinds_set(
    state: State<'_, AppState>,
    instance_id: String,
    option_key: String,
    new_raw_code: String,
) -> Result<KeybindReport, AppError> {
    let (dir, config) = resolve_instance_config(&state, &instance_id)?;
    let _turn = state.turns.try_take(&dir).ok_or_else(busy_error)?;
    tauri::async_runtime::spawn_blocking(move || {
        keybinds::set_keybind(&dir, &config, &option_key, &new_raw_code)
    })
    .await
    .map_err(|e| AppError::new("lab.keybinds.save", "保存键位失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.keybinds.save", "写入 options.txt 失败").with_detail(e))
}

/// 离线透视实例的资源包版本匹配度、纹理覆盖冲突与光影渲染前置链。
#[tauri::command]
#[specta::specta]
pub async fn lab_packs_audit(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<PackAuditReport, AppError> {
    let (instance, dir) = load_lab_instance(&state, &instance_id)?;
    let files = instance.files(&state.game());
    let config = instance.config.clone();
    let client_jar = files
        .version_jar(&config.game_version)
        .ok()
        .filter(|p| p.is_file())
        .or_else(|| {
            files
                .version_jar(&instance.version_id())
                .ok()
                .filter(|p| p.is_file())
        });
    tauri::async_runtime::spawn_blocking(move || {
        pack_audit::audit_packs_with_client_jar(&dir, &config, client_jar.as_deref())
    })
    .await
    .map_err(|e| AppError::new("lab.packs.failed", "扫描资源包与光影失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.packs.failed", "分析资源包或光影失败").with_detail(e))
}

/// 比对两个实例的 `mods/` 差异，定位缺失、多出与版本不一致的模组。
#[tauri::command]
#[specta::specta]
pub async fn lab_mod_diff(
    state: State<'_, AppState>,
    left_instance_id: String,
    right_instance_id: String,
) -> Result<ModDiffReport, AppError> {
    let (left_dir, left_config) = resolve_instance_config(&state, &left_instance_id)?;
    let (right_dir, right_config) = resolve_instance_config(&state, &right_instance_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        diff::compare_instance_mods(&left_dir, &left_config, &right_dir, &right_config)
    })
    .await
    .map_err(|e| AppError::new("lab.diff.failed", "比对模组清单失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.diff.failed", "读取模组目录失败").with_detail(e))
}

/// 列出实例保存的全部「场景模组预设」。
#[tauri::command]
#[specta::specta]
pub async fn lab_presets_list(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<Vec<ModPreset>, AppError> {
    let (dir, _) = resolve_instance(&state, &instance_id)?;
    tauri::async_runtime::spawn_blocking(move || diff::list_presets(&dir))
        .await
        .map_err(|e| AppError::new("lab.presets.list", "读取场景预设失败").with_detail(e))
}

/// 将当前已启用的模组快照保存为一个命名场景预设。
#[tauri::command]
#[specta::specta]
pub async fn lab_presets_save(
    state: State<'_, AppState>,
    instance_id: String,
    name: String,
    description: String,
) -> Result<ModPreset, AppError> {
    let (dir, config) = resolve_instance_config(&state, &instance_id)?;
    let _turn = state.turns.try_take(&dir).ok_or_else(busy_error)?;
    tauri::async_runtime::spawn_blocking(move || {
        diff::save_preset(&dir, &config, &name, &description)
    })
    .await
    .map_err(|e| AppError::new("lab.presets.save", "保存场景预设失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.presets.save", e.to_string()))
}

/// 一键应用指定场景预设（自动启用/停用对应模组）。
#[tauri::command]
#[specta::specta]
pub async fn lab_presets_apply(
    state: State<'_, AppState>,
    instance_id: String,
    preset_id: String,
) -> Result<PresetApplyReport, AppError> {
    let (dir, config) = resolve_instance_config(&state, &instance_id)?;
    let _turn = state.turns.try_take(&dir).ok_or_else(busy_error)?;
    tauri::async_runtime::spawn_blocking(move || diff::apply_preset(&dir, &config, &preset_id))
        .await
        .map_err(|e| AppError::new("lab.presets.apply", "切换场景预设失败").with_detail(e))?
        .map_err(|e| AppError::new("lab.presets.apply", e.to_string()))
}

/// 删除指定场景预设。
#[tauri::command]
#[specta::specta]
pub async fn lab_presets_delete(
    state: State<'_, AppState>,
    instance_id: String,
    preset_id: String,
) -> Result<bool, AppError> {
    let (dir, _) = resolve_instance(&state, &instance_id)?;
    let _turn = state.turns.try_take(&dir).ok_or_else(busy_error)?;
    tauri::async_runtime::spawn_blocking(move || diff::delete_preset(&dir, &preset_id))
        .await
        .map_err(|e| AppError::new("lab.presets.delete", "删除场景预设失败").with_detail(e))?
        .map_err(|e| AppError::new("lab.presets.delete", e.to_string()))
}

/// 查询实例当前是否存在进行中的「崩溃猎手」二分排错会话。
#[tauri::command]
#[specta::specta]
pub async fn lab_bisect_get(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<Option<BisectSessionView>, AppError> {
    let (dir, _) = resolve_instance(&state, &instance_id)?;
    tauri::async_runtime::spawn_blocking(move || bisect::get_session(&dir))
        .await
        .map_err(|e| AppError::new("lab.bisect.get", "读取二分排错会话失败").with_detail(e))
}

/// 启动一轮依赖感知自动二分排错，并应用第 1 轮半数测试配置。
#[tauri::command]
#[specta::specta]
pub async fn lab_bisect_start(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<BisectSessionView, AppError> {
    let (dir, config) = resolve_instance_config(&state, &instance_id)?;
    let _turn = state.turns.try_take(&dir).ok_or_else(busy_error)?;
    tauri::async_runtime::spawn_blocking(move || bisect::start_session(&dir, &config))
        .await
        .map_err(|e| AppError::new("lab.bisect.start", "启动二分排错失败").with_detail(e))?
        .map_err(|e| AppError::new("lab.bisect.start", e.to_string()))
}

/// 提交本轮测试反馈（崩溃 / 正常 / 跳过），自动折半缩小嫌疑池并切换下一轮。
#[tauri::command]
#[specta::specta]
pub async fn lab_bisect_step(
    state: State<'_, AppState>,
    instance_id: String,
    outcome: BisectOutcome,
) -> Result<BisectSessionView, AppError> {
    let (dir, config) = resolve_instance_config(&state, &instance_id)?;
    let _turn = state.turns.try_take(&dir).ok_or_else(busy_error)?;
    tauri::async_runtime::spawn_blocking(move || bisect::step_session(&dir, &config, outcome))
        .await
        .map_err(|e| AppError::new("lab.bisect.step", "推进二分排错失败").with_detail(e))?
        .map_err(|e| AppError::new("lab.bisect.step", e.to_string()))
}

/// 中止二分排错并 100% 还原所有模组到开始前的原始启停状态。
#[tauri::command]
#[specta::specta]
pub async fn lab_bisect_abort(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<(), AppError> {
    let (dir, config) = resolve_instance_config(&state, &instance_id)?;
    let _turn = state.turns.try_take(&dir).ok_or_else(busy_error)?;
    tauri::async_runtime::spawn_blocking(move || bisect::abort_session(&dir, &config))
        .await
        .map_err(|e| AppError::new("lab.bisect.abort", "中止二分排错失败").with_detail(e))?
        .map_err(|e| AppError::new("lab.bisect.abort", e.to_string()))
}

/// 锁定元凶后一键收尾：恢复其余模组、仅停用元凶模组并关闭会话。
#[tauri::command]
#[specta::specta]
pub async fn lab_bisect_disable_culprit(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<Vec<String>, AppError> {
    let (dir, config) = resolve_instance_config(&state, &instance_id)?;
    let _turn = state.turns.try_take(&dir).ok_or_else(busy_error)?;
    tauri::async_runtime::spawn_blocking(move || bisect::finish_disable_culprit(&dir, &config))
        .await
        .map_err(|e| AppError::new("lab.bisect.finish", "禁用元凶模组失败").with_detail(e))?
        .map_err(|e| AppError::new("lab.bisect.finish", e.to_string()))
}

// ---------- 微光时光机（FastCDC + Zstd 增量世界快照） ----------

/// 列出指定单人存档的全部时光机增量快照（按创建时间倒序）。
#[tauri::command]
#[specta::specta]
pub async fn lab_tm_list_snapshots(
    state: State<'_, AppState>,
    instance_id: String,
    world_folder: String,
) -> Result<Vec<SnapshotSummary>, AppError> {
    let (dir, _) = resolve_instance(&state, &instance_id)?;
    tauri::async_runtime::spawn_blocking(move || timemachine::list_snapshots(&dir, &world_folder))
        .await
        .map_err(|e| AppError::new("lab.tm.list", "读取时光机快照列表失败").with_detail(e))?
        .map_err(|e| AppError::new("lab.tm.list", e.to_string()))
}

/// 为指定单人存档创建一次 FastCDC 增量快照（运行中拒绝写盘）。
#[tauri::command]
#[specta::specta]
pub async fn lab_tm_create_snapshot(
    state: State<'_, AppState>,
    instance_id: String,
    world_folder: String,
    reason: String,
) -> Result<SnapshotSummary, AppError> {
    let (dir, _op) = ensure_lab_idle(&state, &instance_id, "创建世界快照")?;
    let packs_root = state.pack_store_root();
    tauri::async_runtime::spawn_blocking(move || {
        timemachine::create_snapshot(&dir, &packs_root, &world_folder, &reason)
    })
    .await
    .map_err(|e| AppError::new("lab.tm.create", "创建世界快照失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.tm.create", e.to_string()))
}

/// 对比当前存档与目标快照之间的文件及变化区块差异（只读）。
#[tauri::command]
#[specta::specta]
pub async fn lab_tm_diff_snapshot(
    state: State<'_, AppState>,
    instance_id: String,
    world_folder: String,
    snapshot_id: String,
) -> Result<SnapshotDiff, AppError> {
    let (dir, _) = resolve_instance(&state, &instance_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        timemachine::diff_snapshot(&dir, &world_folder, &snapshot_id)
    })
    .await
    .map_err(|e| AppError::new("lab.tm.diff", "比对快照差异失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.tm.diff", e.to_string()))
}

/// 将指定存档完整原子还原到某次历史快照（还原前强制自动创建保护点）。
#[tauri::command]
#[specta::specta]
pub async fn lab_tm_restore_snapshot(
    state: State<'_, AppState>,
    instance_id: String,
    world_folder: String,
    snapshot_id: String,
) -> Result<RestoreOutcome, AppError> {
    let (dir, _op) = ensure_lab_idle(&state, &instance_id, "还原世界快照")?;
    let packs_root = state.pack_store_root();
    tauri::async_runtime::spawn_blocking(move || {
        timemachine::restore_snapshot(&dir, &packs_root, &world_folder, &snapshot_id)
    })
    .await
    .map_err(|e| AppError::new("lab.tm.restore", "还原快照失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.tm.restore", e.to_string()))
}

/// 从历史快照中仅精准回溯指定维度的单个/多个区块或区域（自动创建保护点）。
#[tauri::command]
#[specta::specta]
pub async fn lab_tm_restore_chunks(
    state: State<'_, AppState>,
    instance_id: String,
    world_folder: String,
    snapshot_id: String,
    dimension: String,
    coords: Vec<ChunkCoord>,
) -> Result<RestoreOutcome, AppError> {
    let (dir, _op) = ensure_lab_idle(&state, &instance_id, "精准回溯区块")?;
    let packs_root = state.pack_store_root();
    tauri::async_runtime::spawn_blocking(move || {
        timemachine::restore_regions_or_chunks(
            &dir,
            &packs_root,
            &world_folder,
            &snapshot_id,
            &dimension,
            coords,
        )
    })
    .await
    .map_err(|e| AppError::new("lab.tm.restore_chunks", "精准回溯区块失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.tm.restore_chunks", e.to_string()))
}

/// 删除指定时光机快照清单。
#[tauri::command]
#[specta::specta]
pub async fn lab_tm_delete_snapshot(
    state: State<'_, AppState>,
    instance_id: String,
    world_folder: String,
    snapshot_id: String,
) -> Result<(), AppError> {
    let (dir, _op) = ensure_lab_idle(&state, &instance_id, "删除快照")?;
    tauri::async_runtime::spawn_blocking(move || {
        timemachine::delete_snapshot(&dir, &world_folder, &snapshot_id)
    })
    .await
    .map_err(|e| AppError::new("lab.tm.delete", "删除快照失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.tm.delete", e.to_string()))
}

// ---------- 世界修护台（损块扫描 / 卡死实体剔除 / 荒野修剪） ----------

/// 只读巡检指定存档与维度的 `.mca` 区块损坏、卡死实体与荒野热力图。
#[tauri::command]
#[specta::specta]
pub async fn lab_repair_scan_world(
    state: State<'_, AppState>,
    instance_id: String,
    world_folder: String,
    dimension: String,
) -> Result<WorldHealthReport, AppError> {
    let (dir, _) = resolve_instance(&state, &instance_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        repair::scan_world_health(&dir, &world_folder, &dimension)
    })
    .await
    .map_err(|e| AppError::new("lab.repair.scan", "扫描存档健康度失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.repair.scan", e.to_string()))
}

/// 精准移除指定区块内导致崩溃或卡顿的异常实体（自动先创建时光机保护快照）。
#[tauri::command]
#[specta::specta]
pub async fn lab_repair_remove_entity(
    state: State<'_, AppState>,
    instance_id: String,
    world_folder: String,
    dimension: String,
    chunk_x: i32,
    chunk_z: i32,
    entity_index: u32,
) -> Result<RepairOutcome, AppError> {
    let (dir, _op) = ensure_lab_idle(&state, &instance_id, "清理问题实体")?;
    let packs_root = state.pack_store_root();
    tauri::async_runtime::spawn_blocking(move || {
        repair::remove_entity(
            &dir,
            &packs_root,
            &world_folder,
            &dimension,
            chunk_x,
            chunk_z,
            entity_index,
        )
    })
    .await
    .map_err(|e| AppError::new("lab.repair.entity", "移除异常实体失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.repair.entity", e.to_string()))
}

/// 重置已损坏区块槽位以便游戏按种子安全重生成（自动先创建时光机保护快照）。
#[tauri::command]
#[specta::specta]
pub async fn lab_repair_reset_chunks(
    state: State<'_, AppState>,
    instance_id: String,
    world_folder: String,
    dimension: String,
    coords: Vec<ChunkCoord>,
) -> Result<RepairOutcome, AppError> {
    let (dir, _op) = ensure_lab_idle(&state, &instance_id, "重置损坏区块")?;
    let packs_root = state.pack_store_root();
    tauri::async_runtime::spawn_blocking(move || {
        repair::reset_corrupted_chunks(&dir, &packs_root, &world_folder, &dimension, coords)
    })
    .await
    .map_err(|e| AppError::new("lab.repair.reset_chunks", "重置区块失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.repair.reset_chunks", e.to_string()))
}

/// 清理出生点保护圈外停留时间极短的无人荒野区块（自动先创建时光机保护快照）。
#[tauri::command]
#[specta::specta]
pub async fn lab_repair_prune_chunks(
    state: State<'_, AppState>,
    instance_id: String,
    world_folder: String,
    dimension: String,
    max_inhabited_ticks: f64,
    spawn_protect_radius_chunks: u32,
) -> Result<RepairOutcome, AppError> {
    let (dir, _op) = ensure_lab_idle(&state, &instance_id, "修剪荒野区块")?;
    let packs_root = state.pack_store_root();
    tauri::async_runtime::spawn_blocking(move || {
        repair::prune_uninhabited_chunks(
            &dir,
            &packs_root,
            &world_folder,
            &dimension,
            max_inhabited_ticks,
            spawn_protect_radius_chunks,
        )
    })
    .await
    .map_err(|e| AppError::new("lab.repair.prune", "修剪荒野区块失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.repair.prune", e.to_string()))
}

// ---------- 投影工坊（.litematic / .schem / 原版 .nbt 蓝图解析与安全导入） ----------

/// 通过 `lab_schematic_inspect` 返回的蓝图预览与不透明导入令牌。
#[derive(Debug, Clone, PartialEq, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PickedSchematicView {
    pub token: String,
    pub rel_path: Option<String>,
    pub summary: SchematicSummary,
}

/// 列出实例 `schematics/` 与各世界 `generated/minecraft/structures/` 下现有蓝图。
#[tauri::command]
#[specta::specta]
pub async fn lab_schematic_list(
    state: State<'_, AppState>,
    instance_id: String,
) -> Result<Vec<InstanceSchematicEntry>, AppError> {
    let (dir, _) = resolve_instance(&state, &instance_id)?;
    tauri::async_runtime::spawn_blocking(move || schematic::list_instance_schematics(&dir))
        .await
        .map_err(|e| AppError::new("lab.schematic.list", "扫描蓝图目录失败").with_detail(e))
}

/// 解析实例内蓝图（传 `rel_path`）或弹窗挑选外部 `.litematic` / `.schem` / `.nbt` 文件（安全限流 `32 MiB`）。
#[tauri::command]
#[specta::specta]
pub async fn lab_schematic_inspect(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    rel_path: Option<String>,
) -> Result<Option<PickedSchematicView>, AppError> {
    let (dir, _) = resolve_instance(&state, &instance_id)?;

    let (target_path, stored_rel) = if let Some(rel) = rel_path.filter(|s| !s.trim().is_empty()) {
        let joined = safe_join(&dir, &rel)
            .map_err(|e| AppError::new("lab.schematic.invalid_path", e.to_string()))?;
        (joined, Some(rel))
    } else {
        let app_dialog = app.clone();
        let picked = tauri::async_runtime::spawn_blocking(move || {
            let mut dialog = app_dialog
                .dialog()
                .file()
                .set_title("选择投影蓝图文件")
                .add_filter("Minecraft 建筑蓝图", &["litematic", "schem", "nbt"]);
            if let Some(window) = app_dialog.get_webview_window(MAIN_WINDOW) {
                dialog = dialog.set_parent(&window);
            }
            dialog.blocking_pick_file()
        })
        .await
        .map_err(|e| AppError::new("dialog.failed", "打开文件选择框失败").with_detail(e))?;

        let Some(file) = picked else {
            return Ok(None);
        };
        let path = file.into_path().map_err(|e| {
            AppError::new("lab.schematic.pick_failed", "无法读取所选蓝图路径").with_detail(e)
        })?;
        (path, None)
    };

    let inspect_path = target_path.clone();
    let summary =
        tauri::async_runtime::spawn_blocking(move || schematic::inspect_schematic(&inspect_path))
            .await
            .map_err(|e| AppError::new("lab.schematic.inspect", "解析蓝图失败").with_detail(e))?
            .map_err(|e| AppError::new("lab.schematic.inspect", e.to_string()))?;

    let token = uuid::Uuid::new_v4().simple().to_string();
    {
        let mut guard = state
            .picked_schematics
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.len() >= 16 {
            guard.clear();
        }
        guard.insert(token.clone(), target_path);
    }

    Ok(Some(PickedSchematicView {
        token,
        rel_path: stored_rel,
        summary,
    }))
}

/// 将已解析的蓝图按不透明令牌安全导入实例 `schematics/` 或指定世界结构目录。
#[tauri::command]
#[specta::specta]
pub async fn lab_schematic_import(
    state: State<'_, AppState>,
    instance_id: String,
    token: String,
    target_world_folder: Option<String>,
) -> Result<InstanceSchematicEntry, AppError> {
    let (dir, _op) = ensure_lab_idle(&state, &instance_id, "导入蓝图")?;
    let source_path = {
        let guard = state
            .picked_schematics
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.get(&token).cloned()
    }
    .ok_or_else(|| {
        AppError::new(
            "lab.schematic.expired",
            "蓝图预览令牌已失效，请重新选择文件",
        )
    })?;

    tauri::async_runtime::spawn_blocking(move || {
        schematic::import_schematic_to_instance(&source_path, &dir, target_world_folder.as_deref())
    })
    .await
    .map_err(|e| AppError::new("lab.schematic.import", "导入蓝图失败").with_detail(e))?
    .map_err(|e| AppError::new("lab.schematic.import", e.to_string()))
}

// ---------- 穿越沙盒（零写盘跨版本/跨加载器推演 + 克隆升级分身） ----------

/// 零写盘推演当前实例模组迁徙到目标游戏版本与加载器的兼容分类、生态平替与冲突解释树。
#[tauri::command]
#[specta::specta]
pub async fn lab_sandbox_simulate(
    state: State<'_, AppState>,
    instance_id: String,
    target_game_version: String,
    target_loader: String,
) -> Result<MigrationSimulationReport, AppError> {
    let (instance, dir) = load_lab_instance(&state, &instance_id)?;
    let store_root = state
        .game()
        .root()
        .join(launcher_core::content::store::STORE_DIR);
    let cur_loader = instance
        .config
        .loader
        .as_ref()
        .map(|l| l.kind.slug().to_owned());
    let cur_ver = instance.config.game_version.clone();
    let client = state.http_client();

    sandbox::simulate_migration(
        &dir,
        &instance.config,
        &store_root,
        &client,
        &state.curseforge,
        &cur_ver,
        cur_loader.as_deref(),
        &target_game_version,
        &target_loader,
    )
    .await
    .map_err(|e| AppError::new("lab.sandbox.simulate", e.to_string()))
}

/// 基于推演目标一键克隆副本实例并后台完成加载器与兼容模组升级（绝不动原实例）。
#[tauri::command]
#[specta::specta]
pub async fn lab_sandbox_clone_upgraded(
    app: AppHandle,
    state: State<'_, AppState>,
    instance_id: String,
    target_game_version: String,
    mut target_loader: LoaderRef,
    clone_name: Option<String>,
    include_worlds: bool,
) -> Result<UpgradeStarted, AppError> {
    let (instance, _) = load_lab_instance(&state, &instance_id)?;
    let client = state.http_client();
    if target_loader.version.trim().is_empty() {
        let versions = loaders::fetch_versions(&client, &target_game_version, target_loader.kind)
            .await
            .map_err(|e| AppError::new("lab.sandbox.loader", e.to_string()))?;
        let picked = versions
            .iter()
            .find(|v| v.stable)
            .or_else(|| versions.first())
            .ok_or_else(|| {
                AppError::new(
                    "lab.sandbox.loader",
                    format!(
                        "Minecraft {} 暂未找到可用的 {} 构建",
                        target_game_version,
                        target_loader.kind.label()
                    ),
                )
            })?;
        target_loader.version = picked.version.clone();
    }

    let cancel = tokio_util::sync::CancellationToken::new();
    let plan = upgrade::preview(
        &state.game(),
        &instance,
        &client,
        &state.curseforge,
        target_game_version,
        Some(target_loader),
        &cancel,
    )
    .await?;

    let options = UpgradeOptions {
        mode: UpgradeMode::Clone,
        clone_name,
        new_name: None,
        include_worlds,
        update_mods: true,
        disable_incompatible: true,
        install_dependencies: true,
        mod_actions: HashMap::new(),
    };
    start_upgrade_plan(&app, &state, &plan, &options)
}
