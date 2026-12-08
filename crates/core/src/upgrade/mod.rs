//! 实例 Minecraft / 加载器版本切换与升级向导。
//!
//! 流程分两段：
//! 1. [`preview`]：校验目标版本与加载器，扫描当前实例模组并结合 Modrinth / CurseForge 判定每项状态
//!    （可保留 / 可自动升级 / 不兼容 / 已锁定 / 未知来源 / 已停用），同时识别四类高风险信号
//!    （自定义补丁、跨版本降级、自定义 Java 覆盖、受管整合包脱离），支持中途取消；
//! 2. [`execute`]：按用户选择的 [`UpgradeMode`]（原地升级或克隆副本后升级）与单条模组覆写动作执行：
//!    - **先安装目标加载器与补全目标游戏文件，再克隆/迁移模组（走 `journal.rs` 可恢复事务）**；
//!    - CurseForge 作者受限模组无缝接入既有补件认领会话（[`ActiveClaim`]）；
//!    - 升级模组后可选自动解析并补装新版新增的必需前置依赖；
//!    - 最后原子更新 `instance.json`（跨版本/跨加载器切换时自动清理失效旧补丁并解除旧整合包绑定）。

use std::collections::{HashMap, HashSet};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

pub use crate::content::claim::ActiveClaim;
use crate::content::claim::ManualFile;
use crate::content::curseforge::{self, CurseForge};
use crate::content::modrinth::{self, PlanItem, PlanReason};
use crate::content::{
    ContentError, ContentItem, ContentKind, ContentSource, Delivery, FileNamingOptions,
    InstanceContent, UpdateInfo, identify::IdentityCache, names::Learned, store::STORE_DIR,
};
use crate::fs::UnsafePath;
use crate::install::processors::LoaderContext;
use crate::install::{
    InstallError, InstallPhase, LoaderProgress, install_files, load_or_fetch_version, loaders,
};
use crate::instance::{
    self, CopyError, CopyOptions, CopyProgress, Instance, InstanceError, LoaderRef, META_DIR,
};
use crate::meta::{Environment, patches};
use crate::net::DownloadProgress;
use crate::paths::GameDir;

#[derive(Debug, thiserror::Error)]
pub enum UpgradeError {
    #[error("外部关联实例不能原地修改，请使用「复制并升级为 Lumi 实例」")]
    LinkedInstance,
    #[error("目标版本和加载器与当前一致，无需切换")]
    Unchanged,
    #[error("找不到这个实例，可能已经被删除")]
    NotFound,
    #[error("请给新实例起个名字")]
    EmptyCloneName,
    #[error("已取消")]
    Cancelled,
    #[error(transparent)]
    Instance(#[from] InstanceError),
    #[error(transparent)]
    Copy(#[from] CopyError),
    #[error(transparent)]
    Install(#[from] InstallError),
    #[error(transparent)]
    Content(#[from] ContentError),
    #[error(transparent)]
    UnsafePath(#[from] UnsafePath),
}

/// 升级模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum UpgradeMode {
    /// 原地切换（升级前自动打快照，模组改动进改动历史可撤销）
    InPlace,
    /// 先克隆副本再升级，原实例保持不变
    Clone,
}

/// 单个模组在目标版本/加载器下的兼容状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ModUpgradeStatus {
    /// 已兼容目标版本，保持原样
    Compatible,
    /// 平台有适配目标版本的新版，可自动升级
    Upgradable,
    /// 目标为原版或平台未找到适配版本（建议自动停用）
    Incompatible,
    /// 已锁定版本（跳过自动升级）
    Locked,
    /// 未识别来源的本地模组（建议升级后人工核对）
    Unknown,
    /// 原本即已停用
    Disabled,
}

/// 用户对单条模组的处理动作（支持在预检页逐条覆写默认策略）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ModUpgradeAction {
    /// 升级到适配目标版本的新版
    Upgrade,
    /// 保持当前文件不动
    Keep,
    /// 停用（重命名为 `.disabled`）
    Disable,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ModUpgradeItem {
    pub file_name: String,
    pub title: String,
    pub title_zh: Option<String>,
    pub icon_url: Option<String>,
    pub page_url: Option<String>,
    pub current_version: Option<String>,
    pub target_version: Option<String>,
    pub status: ModUpgradeStatus,
    pub delivery: Option<Delivery>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct UpgradeCounts {
    pub compatible: u32,
    pub upgradable: u32,
    pub incompatible: u32,
    pub locked: u32,
    pub unknown: u32,
    pub disabled: u32,
}

/// 给前端展示的兼容性预检结果。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct UpgradePreview {
    pub instance_id: String,
    pub instance_name: String,
    pub current_game_version: String,
    pub current_loader: Option<LoaderRef>,
    pub target_game_version: String,
    pub target_loader: Option<LoaderRef>,
    pub same_game_version: bool,
    pub same_loader_kind: bool,
    /// 平台查询是否失败（失败时无法准确给出可升级清单，但仍允许继续切换）
    pub lookup_failed: bool,
    /// 可升级模组中，属于 CurseForge 作者禁止第三方下载、需通过补件认领的数量
    pub manual_count: u32,
    /// 当前实例是否带有 MultiMC / Prism 自定义运行库/参数补丁（`Lumi/patches.json`）
    pub has_patches: bool,
    /// 补丁显示名列表（供风险提示展示）
    pub patch_names: Vec<String>,
    /// 目标 Minecraft 版本是否低于当前版本（存在原位打开高版本存档毁档风险）
    pub is_downgrade: bool,
    /// 当前实例是否设置了自定义 Java 覆盖且正在切换 Minecraft 版本
    pub has_custom_java: bool,
    /// 若实例来自受管整合包，给出原整合包名称（手动切版本将脱离原包更新线）
    pub managed_pack_name: Option<String>,
    /// 是否为外部启动器关联实例（仅支持复制为新 Lumi 实例后升级，绝不改动原启动器目录）
    pub is_linked: bool,
    /// 实例当前是否包含单人世界存档（跨版本升级时提示世界格式不可逆迁移）
    pub has_worlds: bool,
    pub counts: UpgradeCounts,
    pub mods: Vec<ModUpgradeItem>,
}

/// 后端暂存的完整升级计划（前端只拿一次性 token，不接触内部更新明细）。
#[derive(Debug, Clone)]
pub struct UpgradePlan {
    pub preview: UpgradePreview,
    /// 所有可升级模组的完整更新信息（含直连与 CurseForge 补件，键为小写文件名）
    pub updates_by_file: HashMap<String, UpdateInfo>,
}

fn default_true() -> bool {
    true
}

/// 执行升级时的用户选项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct UpgradeOptions {
    pub mode: UpgradeMode,
    /// 仅 `Clone` 模式使用；留空则自动生成名称
    pub clone_name: Option<String>,
    /// 仅 `InPlace` 模式使用；若非空则同步更新实例显示名（如自动把名称里的旧版本号替换为新版本）
    #[serde(default)]
    pub new_name: Option<String>,
    /// 仅 `Clone` 模式使用；是否一并复制世界存档
    pub include_worlds: bool,
    /// 是否默认将可升级模组升级至适配目标版本的最新版
    pub update_mods: bool,
    /// 是否默认停用不兼容模组
    pub disable_incompatible: bool,
    /// 升级模组后是否自动解析并补装新版模组新增的必需前置依赖
    #[serde(default = "default_true")]
    pub install_dependencies: bool,
    /// 用户在预检列表里对单条模组手动覆写的动作（键为 `file_name`）
    #[serde(default)]
    pub mod_actions: HashMap<String, ModUpgradeAction>,
}

#[derive(Debug, Clone)]
pub enum UpgradeProgress {
    Cloning(CopyProgress),
    Loader(LoaderProgress),
    Game(InstallPhase, DownloadProgress),
    UpdatingMods(DownloadProgress),
    ResolvingDependencies,
    InstallingDependencies(DownloadProgress),
    DisablingMods,
    Finalizing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct UpgradeOutcome {
    pub instance_id: String,
    pub upgraded_mods: u32,
    pub installed_deps: u32,
    pub disabled_mods: u32,
    pub skipped_manual: u32,
}

/// 粗略判断目标正式版是否低于当前正式版（用于原位降级毁档提示）。
pub fn is_version_downgrade(current: &str, target: &str) -> bool {
    match (
        lumi_foundation::parse_release_version(current),
        lumi_foundation::parse_release_version(target),
    ) {
        (Some(cur), Some(tgt)) => tgt < cur,
        _ => false,
    }
}

/// 预检实例切换到目标游戏版本与加载器后的模组兼容性与潜在风险。
#[allow(clippy::too_many_arguments)]
pub async fn preview(
    game: &GameDir,
    instance: &Instance,
    client: &Client,
    curseforge: &CurseForge,
    target_game_version: String,
    target_loader: Option<LoaderRef>,
    cancel: &CancellationToken,
) -> Result<UpgradePlan, UpgradeError> {
    if target_game_version == instance.config.game_version
        && target_loader == instance.config.loader
    {
        return Err(UpgradeError::Unchanged);
    }
    if cancel.is_cancelled() {
        return Err(UpgradeError::Cancelled);
    }
    if let Some(loader) = &target_loader {
        loaders::validate(&target_game_version, loader)?;
    }

    let same_game_version = target_game_version == instance.config.game_version;
    let same_loader_kind =
        target_loader.as_ref().map(|l| l.kind) == instance.config.loader.as_ref().map(|l| l.kind);

    let game_dir = instance.game_dir(game)?;
    let has_worlds = std::fs::read_dir(game_dir.join("saves"))
        .ok()
        .is_some_and(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_type().is_ok_and(|ft| ft.is_dir()))
        });
    let patch_names = patches::load_for_instance(&game_dir)
        .ok()
        .flatten()
        .filter(|bundle| !bundle.is_empty())
        .map(|bundle| bundle.display_names())
        .unwrap_or_default();

    let content = InstanceContent::for_game(game, game_dir);
    let items = content.list(ContentKind::Mod)?;

    // 仅升级同 MC 同类加载器的小版本（如 NeoForge 21.1.x -> 21.1.y）：现有模组天然兼容，无需联网全量扫描
    if same_game_version && same_loader_kind {
        return Ok(build_plan(
            instance,
            target_game_version,
            target_loader,
            true,
            true,
            false,
            false,
            false,
            has_worlds,
            patch_names,
            &items,
            &HashMap::new(),
            &HashSet::new(),
        ));
    }

    // 目标为原版：所有已启用模组均标记为不兼容
    let Some(loader_ref) = &target_loader else {
        return Ok(build_plan(
            instance,
            target_game_version,
            None,
            same_game_version,
            same_loader_kind,
            false,
            false,
            false,
            has_worlds,
            patch_names,
            &items,
            &HashMap::new(),
            &HashSet::new(),
        ));
    };

    let check = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(UpgradeError::Cancelled),
        res = content.check_updates(
            client,
            curseforge,
            ContentKind::Mod,
            &target_game_version,
            Some(loader_ref.kind.slug()),
        ) => res?,
    };

    if cancel.is_cancelled() {
        return Err(UpgradeError::Cancelled);
    }

    let update_map: HashMap<String, UpdateInfo> = check
        .updates
        .into_iter()
        .map(|u| (u.file_name.to_lowercase(), u))
        .collect();
    let compatible_set: HashSet<String> = check
        .compatible_files
        .into_iter()
        .map(|name| name.to_lowercase())
        .collect();

    Ok(build_plan(
        instance,
        target_game_version,
        target_loader,
        same_game_version,
        same_loader_kind,
        check.lookup_failed,
        check.modrinth_failed,
        check.curseforge_failed,
        has_worlds,
        patch_names,
        &items,
        &update_map,
        &compatible_set,
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_plan(
    instance: &Instance,
    target_game_version: String,
    target_loader: Option<LoaderRef>,
    same_game_version: bool,
    same_loader_kind: bool,
    lookup_failed: bool,
    modrinth_failed: bool,
    curseforge_failed: bool,
    has_worlds: bool,
    patch_names: Vec<String>,
    items: &[ContentItem],
    update_map: &HashMap<String, UpdateInfo>,
    compatible_set: &HashSet<String>,
) -> UpgradePlan {
    let mut counts = UpgradeCounts::default();
    let mut mods = Vec::with_capacity(items.len());
    let mut updates_by_file = HashMap::new();
    let mut manual_count = 0u32;

    for item in items {
        let key = item.file_name.to_lowercase();
        let platform_failed = lookup_failed
            || match item.source {
                Some(crate::content::IdentitySource::CurseForge) => curseforge_failed,
                Some(crate::content::IdentitySource::Modrinth) => modrinth_failed,
                Some(crate::content::IdentitySource::File) | None => {
                    modrinth_failed || curseforge_failed
                }
            };
        let (status, target_version, delivery, update_page) = if !item.enabled {
            counts.disabled += 1;
            (ModUpgradeStatus::Disabled, None, None, None)
        } else if target_loader.is_none() {
            counts.incompatible += 1;
            (ModUpgradeStatus::Incompatible, None, None, None)
        } else if same_game_version && same_loader_kind {
            if item.locked {
                counts.locked += 1;
                (ModUpgradeStatus::Locked, None, None, None)
            } else {
                counts.compatible += 1;
                (ModUpgradeStatus::Compatible, None, None, None)
            }
        } else if item.locked {
            counts.locked += 1;
            (ModUpgradeStatus::Locked, None, None, None)
        } else if let Some(update) = update_map.get(&key) {
            counts.upgradable += 1;
            if update.delivery == Delivery::Manual {
                manual_count += 1;
            }
            updates_by_file.insert(key.clone(), update.clone());
            (
                ModUpgradeStatus::Upgradable,
                Some(update.version_number.clone()),
                Some(update.delivery),
                update.page_url.clone(),
            )
        } else if compatible_set.contains(&key) {
            counts.compatible += 1;
            (ModUpgradeStatus::Compatible, None, None, None)
        } else if (item.project_id.is_none() && item.source.is_none()) || platform_failed {
            counts.unknown += 1;
            (ModUpgradeStatus::Unknown, None, None, None)
        } else {
            counts.incompatible += 1;
            (ModUpgradeStatus::Incompatible, None, None, None)
        };

        mods.push(ModUpgradeItem {
            file_name: item.file_name.clone(),
            title: item.title.clone(),
            title_zh: item.title_zh.clone(),
            icon_url: item.icon_url.clone(),
            page_url: update_page.or_else(|| item.page_url.clone()),
            current_version: item.version_number.clone(),
            target_version,
            status,
            delivery,
        });
    }

    // 排序：不兼容、可升级在前，方便用户一眼看到变化
    mods.sort_by_key(|m| match m.status {
        ModUpgradeStatus::Incompatible => 0,
        ModUpgradeStatus::Upgradable => 1,
        ModUpgradeStatus::Locked => 2,
        ModUpgradeStatus::Unknown => 3,
        ModUpgradeStatus::Compatible => 4,
        ModUpgradeStatus::Disabled => 5,
    });

    let is_downgrade = is_version_downgrade(&instance.config.game_version, &target_game_version);
    let has_custom_java = !same_game_version && instance.config.overrides.java_id.is_some();
    let has_patches = !patch_names.is_empty();
    let managed_pack_name = instance.config.source.as_ref().map(|s| s.name.clone());

    UpgradePlan {
        preview: UpgradePreview {
            instance_id: instance.id.clone(),
            instance_name: instance.config.name.clone(),
            current_game_version: instance.config.game_version.clone(),
            current_loader: instance.config.loader.clone(),
            target_game_version,
            target_loader,
            same_game_version,
            same_loader_kind,
            lookup_failed,
            manual_count,
            has_patches,
            patch_names,
            is_downgrade,
            has_custom_java,
            managed_pack_name,
            is_linked: instance.is_linked(),
            has_worlds,
            counts,
            mods,
        },
        updates_by_file,
    }
}

/// 根据全局选项与单条覆写解析出最终要升级和要停用的模组清单。
pub fn resolve_actions(
    plan: &UpgradePlan,
    options: &UpgradeOptions,
) -> (Vec<UpdateInfo>, Vec<String>) {
    let overrides: HashMap<String, ModUpgradeAction> = options
        .mod_actions
        .iter()
        .map(|(k, v)| (k.to_lowercase(), *v))
        .collect();

    let mut updates = Vec::new();
    let mut disables = Vec::new();

    for item in &plan.preview.mods {
        if item.status == ModUpgradeStatus::Disabled {
            continue;
        }
        let key = item.file_name.to_lowercase();
        let action = overrides.get(&key).copied().unwrap_or(match item.status {
            ModUpgradeStatus::Upgradable if options.update_mods => ModUpgradeAction::Upgrade,
            ModUpgradeStatus::Incompatible if options.disable_incompatible => {
                ModUpgradeAction::Disable
            }
            _ => ModUpgradeAction::Keep,
        });
        match action {
            ModUpgradeAction::Upgrade => {
                if let Some(info) = plan.updates_by_file.get(&key) {
                    updates.push(info.clone());
                }
            }
            ModUpgradeAction::Disable => disables.push(item.file_name.clone()),
            ModUpgradeAction::Keep => {}
        }
    }

    (updates, disables)
}

/// 计算克隆模式下的新实例名称（供任务开始前预分配）。
pub fn clone_target_name(preview: &UpgradePreview, custom: Option<&str>) -> String {
    if let Some(name) = custom.map(str::trim).filter(|s| !s.is_empty()) {
        return name.to_owned();
    }
    let suffix = match &preview.target_loader {
        Some(loader) => format!("{} {}", preview.target_game_version, loader.kind.label()),
        None => preview.target_game_version.clone(),
    };
    format!("{} ({suffix})", preview.instance_name)
}

/// 为刚刚升级到目标版本的模组解析新增的必需前置依赖（单条查询失败记日志跳过，不阻断整体升级）。
async fn resolve_missing_dependencies(
    content: &InstanceContent,
    client: &Client,
    curseforge: &CurseForge,
    target_game_version: &str,
    target_loader: &LoaderRef,
    upgraded: &[UpdateInfo],
    cancel: &CancellationToken,
) -> Result<Vec<PlanItem>, UpgradeError> {
    if upgraded.is_empty() {
        return Ok(Vec::new());
    }

    let mut installed_mr = content
        .installed_projects(client)
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "读取已安装 Modrinth 项目列表失败，继续解析前置");
            HashSet::new()
        });
    let mut installed_cf = if curseforge.usable() {
        content
            .installed_curseforge(curseforge)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "读取已安装 CurseForge 项目列表失败，继续解析前置");
                HashSet::new()
            })
    } else {
        HashSet::new()
    };

    for u in upgraded {
        match u.source {
            ContentSource::Modrinth => {
                if let Some(pid) = &u.project_id {
                    installed_mr.insert(pid.clone());
                }
            }
            ContentSource::CurseForge => {
                if let Some(Ok(mod_id)) = u.project_id.as_deref().map(str::parse::<u32>) {
                    installed_cf.insert(mod_id);
                }
            }
        }
    }

    let mr_target = modrinth::Target {
        game_version: target_game_version,
        loader: Some(target_loader.kind.slug()),
        installed: &installed_mr,
    };
    let cf_target = curseforge::Target {
        game_version: target_game_version,
        loader: curseforge::loader_id(target_loader.kind.slug()),
        installed: &installed_cf,
    };

    let mut deps = Vec::new();
    let mut seen: HashSet<(ContentSource, String)> = HashSet::new();

    for u in upgraded {
        if cancel.is_cancelled() {
            return Err(UpgradeError::Cancelled);
        }
        let resolved = match u.source {
            ContentSource::Modrinth => {
                let Some(pid) = &u.project_id else {
                    continue;
                };
                match modrinth::resolve_version(
                    client,
                    &mr_target,
                    pid,
                    &u.version_id,
                    ContentKind::Mod,
                )
                .await
                {
                    Ok(items) => items,
                    Err(error) => {
                        tracing::warn!(%error, mod_title = %u.title, "解析 Modrinth 模组新增前置失败，已跳过");
                        continue;
                    }
                }
            }
            ContentSource::CurseForge => {
                if !curseforge.usable() {
                    continue;
                }
                let (Some(Ok(mod_id)), Ok(file_id)) = (
                    u.project_id.as_deref().map(str::parse::<u32>),
                    u.version_id.parse::<u32>(),
                ) else {
                    continue;
                };
                match curseforge
                    .resolve_version(client, &cf_target, mod_id, file_id, ContentKind::Mod)
                    .await
                {
                    Ok(items) => items,
                    Err(error) => {
                        tracing::warn!(%error, mod_title = %u.title, "解析 CurseForge 模组新增前置失败，已跳过");
                        continue;
                    }
                }
            }
        };

        for item in resolved {
            if item.reason != PlanReason::Dependency {
                continue;
            }
            if seen.insert((item.source, item.project_id.clone())) {
                deps.push(item);
            }
        }
    }

    Ok(deps)
}

/// 执行实例版本切换或升级（使用默认文件名增强设置）。
pub async fn execute<F, C>(
    ctx: &LoaderContext<'_>,
    curseforge: &CurseForge,
    plan: &UpgradePlan,
    options: &UpgradeOptions,
    on_progress: F,
    on_claim: C,
) -> Result<UpgradeOutcome, UpgradeError>
where
    F: Fn(UpgradeProgress) + Send + Sync,
    C: Fn(String, Vec<ManualFile>) -> Option<ActiveClaim> + Send + Sync,
{
    execute_with_naming(
        ctx,
        curseforge,
        plan,
        options,
        FileNamingOptions::default(),
        on_progress,
        on_claim,
    )
    .await
}

/// 执行实例版本切换或升级，并按显式传入的 [`FileNamingOptions`] 处理模组与前置命名。
pub async fn execute_with_naming<F, C>(
    ctx: &LoaderContext<'_>,
    curseforge: &CurseForge,
    plan: &UpgradePlan,
    options: &UpgradeOptions,
    naming: FileNamingOptions,
    on_progress: F,
    on_claim: C,
) -> Result<UpgradeOutcome, UpgradeError>
where
    F: Fn(UpgradeProgress) + Send + Sync,
    C: Fn(String, Vec<ManualFile>) -> Option<ActiveClaim> + Send + Sync,
{
    let game = ctx.game;
    let source = instance::load(game, &plan.preview.instance_id)?.ok_or(UpgradeError::NotFound)?;
    if source.is_linked() && options.mode == UpgradeMode::InPlace {
        return Err(UpgradeError::LinkedInstance);
    }

    // 1. 先安装目标加载器与补全目标游戏本体（失败或取消时不碰任何实例文件与配置）
    let target_version_id = if let Some(loader) = &plan.preview.target_loader {
        loaders::install(ctx, &plan.preview.target_game_version, loader, |p| {
            on_progress(UpgradeProgress::Loader(p));
        })
        .await?
    } else {
        plan.preview.target_game_version.clone()
    };

    let version = load_or_fetch_version(game, &target_version_id, ctx.client).await?;
    install_files(
        version,
        game,
        &Environment::current(),
        ctx.downloader,
        ctx.cancel,
        |phase, p| on_progress(UpgradeProgress::Game(phase, p)),
    )
    .await?;

    if ctx.cancel.is_cancelled() {
        return Err(UpgradeError::Cancelled);
    }

    // 2. 确定目标实例（原地或先克隆；克隆过程实时回传字节进度）
    let target_instance = match options.mode {
        UpgradeMode::InPlace => source,
        UpgradeMode::Clone => {
            let clone_name = clone_target_name(&plan.preview, options.clone_name.as_deref());
            if clone_name.trim().is_empty() {
                return Err(UpgradeError::EmptyCloneName);
            }
            let clone_id = instance::unique_id(game, &clone_name);
            let copy_opts = CopyOptions {
                name: clone_name,
                id: clone_id,
                include_worlds: options.include_worlds,
            };
            let game_clone = game.clone();
            let src_id = plan.preview.instance_id.clone();
            let cancel = ctx.cancel.clone();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<CopyProgress>();
            let mut handle = tokio::task::spawn_blocking(move || {
                instance::copy(&game_clone, &src_id, &copy_opts, &cancel, |p| {
                    let _ = tx.send(p);
                })
            });
            loop {
                tokio::select! {
                    Some(p) = rx.recv() => on_progress(UpgradeProgress::Cloning(p)),
                    res = &mut handle => {
                        while let Ok(p) = rx.try_recv() {
                            on_progress(UpgradeProgress::Cloning(p));
                        }
                        break res.map_err(|e| UpgradeError::Instance(InstanceError::Io(e.to_string())))??;
                    }
                }
            }
        }
    };

    let target_dir = target_instance.game_dir(game)?;
    let content = InstanceContent::for_game(game, target_dir.clone());
    let learned = Learned::from_cache(&IdentityCache::load(&game.root().join(STORE_DIR)));

    // 3. 原地模式下在修改模组前先落永不玩坏快照与时间线内存基线
    let tl_guard = if options.mode == UpgradeMode::InPlace {
        content.snapshot_before_change().await;
        content.begin_timeline_change().await
    } else {
        None
    };

    // 4. 解析每条模组的最终动作（支持逐条覆写）
    let (updates_to_apply, files_to_disable) = resolve_actions(plan, options);

    // 4a-5 包裹在同一事务内：任一步出错或取消时自动回滚（原地模式恢复快照；克隆模式删除半成品副本）
    let tx_res: Result<(u32, u32, u32, u32, String), UpgradeError> = async {
        // 4a. 模组自动升级（支持 CurseForge 受限文件自动接入补件认领）
        let mut upgraded_mods = 0u32;
        let mut skipped_manual = 0u32;
        let mut applied_updates = Vec::new();
        if !updates_to_apply.is_empty() {
            let mut prepared = content
                .prepare_update(ctx.client, curseforge, &updates_to_apply)
                .await?;
            content
                .apply_update_naming(&mut prepared, naming, |source, id| learned.zh(source, id))
                .await;
            let claim_guard = if !prepared.manual.is_empty() {
                on_claim(
                    format!("版本切换补件 · {}", target_instance.config.name),
                    prepared.manual.clone(),
                )
            } else {
                None
            };

            if !prepared.manual.is_empty() && claim_guard.is_none() {
                // 无交互补件宿主的场景（如 CLI/测试）：仅执行可直连更新，其余计入跳过
                let direct_only: Vec<UpdateInfo> = updates_to_apply
                    .iter()
                    .filter(|u| u.delivery != Delivery::Manual)
                    .cloned()
                    .collect();
                skipped_manual =
                    u32::try_from(updates_to_apply.len().saturating_sub(direct_only.len()))
                        .unwrap_or(u32::MAX);
                if !direct_only.is_empty() {
                    let mut direct_prepared = content
                        .prepare_update(ctx.client, curseforge, &direct_only)
                        .await?;
                    content
                        .apply_update_naming(&mut direct_prepared, naming, |source, id| {
                            learned.zh(source, id)
                        })
                        .await;
                    let staged = content
                        .download_update(ctx.downloader, direct_prepared, None, ctx.cancel, |p| {
                            on_progress(UpgradeProgress::UpdatingMods(p))
                        })
                        .await?;
                    content.finish_update(staged, "切换版本升级").await?;
                    upgraded_mods = u32::try_from(direct_only.len()).unwrap_or(u32::MAX);
                    applied_updates = direct_only;
                }
            } else {
                let staged = content
                    .download_update(
                        ctx.downloader,
                        prepared,
                        claim_guard.as_ref().map(|c| c.session.as_ref()),
                        ctx.cancel,
                        |p| on_progress(UpgradeProgress::UpdatingMods(p)),
                    )
                    .await?;
                drop(claim_guard);
                content.finish_update(staged, "切换版本升级").await?;
                upgraded_mods = u32::try_from(updates_to_apply.len()).unwrap_or(u32::MAX);
                applied_updates = updates_to_apply;
            }
        }

        // 4b. 自动补装新版模组新增的必需前置依赖
        let mut installed_deps = 0u32;
        if options.install_dependencies
            && !applied_updates.is_empty()
            && let Some(target_loader) = &plan.preview.target_loader
        {
            on_progress(UpgradeProgress::ResolvingDependencies);
            let deps = resolve_missing_dependencies(
                &content,
                ctx.client,
                curseforge,
                &plan.preview.target_game_version,
                target_loader,
                &applied_updates,
                ctx.cancel,
            )
            .await?;
            if !deps.is_empty() {
                let mut prepared_deps = content
                    .prepare_install(ctx.client, curseforge, &deps)
                    .await?;
                prepared_deps.apply_naming(naming, |source, id| learned.zh(source, id));
                let dep_claim = if !prepared_deps.manual.is_empty() {
                    on_claim(
                        format!("前置依赖补件 · {}", target_instance.config.name),
                        prepared_deps.manual.clone(),
                    )
                } else {
                    None
                };
                if prepared_deps.manual.is_empty() || dep_claim.is_some() {
                    let staged_deps = content
                        .download_install(
                            ctx.downloader,
                            prepared_deps,
                            dep_claim.as_ref().map(|c| c.session.as_ref()),
                            ctx.cancel,
                            |p| on_progress(UpgradeProgress::InstallingDependencies(p)),
                        )
                        .await?;
                    drop(dep_claim);
                    content.finish_install(staged_deps).await?;
                    installed_deps = u32::try_from(deps.len()).unwrap_or(u32::MAX);
                } else {
                    skipped_manual = skipped_manual
                        .saturating_add(u32::try_from(prepared_deps.manual.len()).unwrap_or(0));
                }
            }
        }

        // 4c. 停用不兼容或用户指定停用的模组
        let mut disabled_mods = 0u32;
        if !files_to_disable.is_empty() {
            on_progress(UpgradeProgress::DisablingMods);
            let changed = content
                .set_many_enabled(ContentKind::Mod, &files_to_disable, false)
                .await?;
            disabled_mods = u32::try_from(changed.len()).unwrap_or(u32::MAX);
        }

        // 5. 跨游戏版本或跨加载器切换时：移除不再适用的旧版本补丁文件，并解除原整合包跟踪
        on_progress(UpgradeProgress::Finalizing);
        let major_switch = !plan.preview.same_game_version || !plan.preview.same_loader_kind;
        if major_switch {
            let patch_path = target_dir.join(META_DIR).join(patches::PATCHES_FILE);
            if let Err(error) = std::fs::remove_file(&patch_path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(%error, path = %patch_path.display(), "清理旧版本补丁文件失败");
            }
        }

        let rename = if options.mode == UpgradeMode::InPlace {
            options
                .new_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        } else {
            None
        };
        let updated = instance::update(game, &target_instance.id, |config| {
            if let Some(next_name) = &rename {
                config.name = next_name.clone();
            }
            config.game_version = plan.preview.target_game_version.clone();
            config.loader = plan.preview.target_loader.clone();
            config.version_id = target_version_id.clone();
            if major_switch {
                config.source = None;
            }
        })?
        .ok_or(UpgradeError::NotFound)?;

        if options.mode == UpgradeMode::InPlace {
            let loader_label = updated
                .config
                .loader
                .as_ref()
                .map(|l| format!(" · {} {}", l.kind.label(), l.version))
                .unwrap_or_default();
            content
                .finish_timeline_change(
                    tl_guard,
                    format!("切换版本至 {}{loader_label}", updated.config.game_version),
                )
                .await;
        }

        tracing::info!(
            instance = %updated.id,
            mode = ?options.mode,
            game_version = %updated.config.game_version,
            loader = ?updated.config.loader,
            upgraded_mods,
            installed_deps,
            disabled_mods,
            skipped_manual,
            "实例版本切换完成"
        );

        Ok((
            upgraded_mods,
            installed_deps,
            disabled_mods,
            skipped_manual,
            updated.id,
        ))
    }
    .await;

    let (upgraded_mods, installed_deps, disabled_mods, skipped_manual, updated_id) = match tx_res {
        Ok(ok) => ok,
        Err(err) => {
            match options.mode {
                UpgradeMode::InPlace => {
                    if let Err(rb_err) = content.restore_snapshot().await {
                        tracing::warn!(%rb_err, instance = %target_instance.id, "版本切换失败后恢复模组快照失败");
                    }
                }
                UpgradeMode::Clone => {
                    if let Err(rm_err) = std::fs::remove_dir_all(&target_dir) {
                        tracing::warn!(%rm_err, dir = %target_dir.display(), "清理半成品克隆实例失败");
                    }
                }
            }
            return Err(err);
        }
    };

    Ok(UpgradeOutcome {
        instance_id: updated_id,
        upgraded_mods,
        installed_deps,
        disabled_mods,
        skipped_manual,
    })
}

#[cfg(test)]
mod tests;
