//! 别家启动器：挂上别家的 `.minecraft`（原地读、不挪文件），从 Prism、CurseForge、ATLauncher、
//! Modrinth App 导入实例（复制一份游戏文件）。
//!
//! 挂上的目录记在应用数据目录的 `linked-roots.json`；里面的版本同步成实例（`instance::Link`），
//! 启动时、挂上时、换游戏目录后重新扫一遍（别家新装、删掉的版本跟着变）。
//! 界面只拿编号：目录、导入候选的编号都是路径算出来的短哈希；路径只给界面显示，界面不拼路径。

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use launcher_core::external::foreign::{self, ForeignInstance};
use launcher_core::external::{Launcher, former, root};
use launcher_core::fs::{read_json, write_json_atomic};
use launcher_core::install::LoaderContext;
use launcher_core::install::loaders;
use launcher_core::install::setup::{SetupProgress, install_version};
use launcher_core::instance::{self, CopyError, LoaderRef, path_key, same_path};
use launcher_core::jobs::{JobSource, ProgressUnit};
use launcher_core::paths::GameDir;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use crate::error::AppError;
use crate::events::{InstancesChanged, emit};
use crate::game::{Pick, phase_label, pick, pick_java_for, report, report_loader};
use crate::state::AppState;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RootsFile {
    roots: Vec<StoredRoot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredRoot {
    path: PathBuf,
    added_at: f64,
    /// 用户自己从 Lumi 移除的版本（`versions/` 里的文件夹名）：重新扫的时候不加回来，「加回来」才清掉
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hidden: Vec<String>,
}

/// 挂上的目录清单，和这次运行里列给界面的候选（编号 → 路径 / 实例）
pub struct Linked {
    file: PathBuf,
    /// 读改写清单时一个一个来
    write: Mutex<()>,
    suggestions: Mutex<HashMap<String, PathBuf>>,
    foreign: Mutex<HashMap<String, ForeignInstance>>,
    loose: Mutex<HashMap<String, PathBuf>>,
}

impl Linked {
    pub fn open(file: PathBuf) -> Self {
        Self {
            file,
            write: Mutex::new(()),
            suggestions: Mutex::default(),
            foreign: Mutex::default(),
            loose: Mutex::default(),
        }
    }

    fn roots(&self) -> Vec<StoredRoot> {
        match read_json::<RootsFile>(&self.file) {
            Ok(found) => found.unwrap_or_default().roots,
            Err(error) => {
                tracing::warn!(%error, "挂上的目录清单读不了，按空的处理");
                Vec::new()
            }
        }
    }

    pub(crate) fn root_paths(&self) -> Vec<PathBuf> {
        self.roots().into_iter().map(|r| r.path).collect()
    }

    /// 改清单：读 → 改 → 原子写回
    fn change(&self, f: impl FnOnce(&mut Vec<StoredRoot>)) -> Result<(), AppError> {
        let _guard = self.write.lock().unwrap_or_else(|e| e.into_inner());
        let mut roots = self.roots();
        f(&mut roots);
        write_json_atomic(&self.file, &RootsFile { roots })
            .map_err(|e| AppError::new("linked.save_failed", "保存挂上的目录失败").with_detail(e))
    }

    /// 用户从 Lumi 移除了挂上的一个版本：记下来，重新扫时不加回来
    pub fn hide(&self, root: &Path, version: &str) -> Result<(), AppError> {
        self.change(|roots| {
            for r in roots.iter_mut().filter(|r| same_path(&r.path, root)) {
                if !r.hidden.iter().any(|h| h == version) {
                    r.hidden.push(version.to_owned());
                }
            }
        })
    }
}

/// 路径 → 给界面的编号（同一次运行里稳定就够了）
fn id_of(path: &Path) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path_key(path).hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct LinkedRootView {
    pub id: String,
    /// 只给界面显示
    pub path: String,
    /// 分组名（`PCL2`、`官方启动器`）
    pub name: String,
    pub launcher: Launcher,
    /// 有几个版本
    pub versions: u32,
    /// 找不到了（移走、删掉了，或者是拔掉的移动硬盘）
    pub missing: bool,
    /// 从 Lumi 移除过、那边还在的版本有几个（可以「加回来」）
    pub hidden: u32,
}

fn view_of(path: &Path, hidden: &[String]) -> LinkedRootView {
    let missing = !root::is_game_root(path);
    let hidden = hidden
        .iter()
        .filter(|v| path.join("versions").join(v).is_dir())
        .count();
    let launcher = if missing {
        Launcher::Other
    } else {
        root::detect_launcher(path)
    };
    LinkedRootView {
        id: id_of(path),
        path: path.display().to_string(),
        name: root::group_name(path, launcher),
        launcher,
        versions: u32::try_from(former::foreign_versions(path).len()).unwrap_or(u32::MAX),
        missing,
        hidden: u32::try_from(hidden).unwrap_or(u32::MAX),
    }
}

/// 扫一个挂上的目录、同步成实例（`hidden` 里的版本不加回来；当过 Lumi 游戏目录的，Lumi 自己的版本也不挂）。
/// 返回有没有变化
fn sync_one(game: &GameDir, path: &Path, hidden: &[String]) -> bool {
    if !root::is_game_root(path) {
        // 目录不见了：实例留着（可能只是移动硬盘没插），启动时会说找不到
        tracing::warn!(root = %path.display(), "挂上的目录找不到了，先不动");
        return false;
    }
    match root::scan(path) {
        Ok(scanned) => {
            let group = root::group_name(path, scanned.launcher);
            let mut skip = former::lumi_versions(path);
            skip.extend_from_slice(hidden);
            root::sync(game, &scanned, &group, &skip) != root::SyncReport::default()
        }
        Err(error) => {
            tracing::warn!(root = %path.display(), %error, "挂上的目录扫不了");
            false
        }
    }
}

/// 把全部挂上的目录重新扫一遍（启动时、换游戏目录后，在后台跑）。有变化就通知界面刷新实例列表
pub fn spawn_rescan(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let game = state.game();
        let started = std::time::Instant::now();
        let roots = state.linked.roots();
        // 每个都要扫，不能遇到第一个有变化的就停
        let mut changed = false;
        for r in &roots {
            changed |= sync_one(&game, &r.path, &r.hidden);
        }
        tracing::info!(
            roots = roots.len(),
            changed,
            ms = started.elapsed().as_millis() as u64,
            "重新扫了挂上的目录"
        );
        if changed {
            emit(&app, InstancesChanged);
        }
    });
}

/// 挂上的目录
#[tauri::command]
#[specta::specta]
pub fn linked_roots_list(state: State<'_, AppState>) -> Vec<LinkedRootView> {
    state
        .linked
        .roots()
        .iter()
        .map(|r| view_of(&r.path, &r.hidden))
        .collect()
}

/// 在电脑上找别家的 `.minecraft`（自己的游戏目录、已经挂上的不列）
#[tauri::command]
#[specta::specta]
pub async fn linked_roots_discover(
    state: State<'_, AppState>,
) -> Result<Vec<LinkedRootView>, AppError> {
    let mut exclude: Vec<PathBuf> = state.linked.roots().into_iter().map(|r| r.path).collect();
    exclude.push(state.game().root().to_path_buf());
    let found = tauri::async_runtime::spawn_blocking(move || root::discover(&exclude))
        .await
        .map_err(|e| AppError::new("linked.discover_failed", "找目录失败").with_detail(e))?;
    let mut suggestions = state
        .linked
        .suggestions
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    Ok(found
        .iter()
        .map(|path| {
            suggestions.insert(id_of(path), path.clone());
            view_of(path, &[])
        })
        .collect())
}

/// 散装 Minecraft 文件夹（包含 mods / saves / config / resourcepacks / shaderpacks，但不带特定启动器元数据）
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct LooseFolderView {
    pub id: String,
    /// 默认实例名（取文件夹名）
    pub name: String,
    /// 只给界面显示
    pub path: String,
    pub mod_count: u32,
    pub save_count: u32,
    pub has_config: bool,
    pub has_resourcepacks: bool,
    pub has_shaderpacks: bool,
}

/// 选到、拖进来的文件夹认出来是什么（界面只拿编号，路径只用来显示）
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum FolderFound {
    /// 别家的游戏目录（`.minecraft`）：`root.id` 交给 `linked_roots_add` 挂上；`linked` 是已经挂上了
    GameRoot { root: LinkedRootView, linked: bool },
    /// 别家启动器的实例：编号交给 `foreign_import`
    Foreign { instances: Vec<ForeignView> },
    /// 散装文件夹（含 `mods/` / `saves/` / `config/` 等）：选好版本和加载器后交给 `loose_folder_import`
    LooseFolder { folder: LooseFolderView },
}

/// 单个目录扫描的条目上限，避免异常超大目录拖慢界面
const MAX_LOOSE_SCAN_ENTRIES: usize = 10_000;

/// 认一个文件夹是不是散装 Minecraft 文件夹（至少含 `mods/`、`saves/`、`config/`、`resourcepacks/`、`shaderpacks/` 之一）
pub(crate) fn inspect_loose_folder(folder: &Path) -> Option<LooseFolderView> {
    if !folder.is_dir() {
        return None;
    }
    let mods_dir = folder.join("mods");
    let saves_dir = folder.join("saves");
    let has_mods_dir = mods_dir.is_dir();
    let has_saves_dir = saves_dir.is_dir();
    let has_config = folder.join("config").is_dir();
    let has_resourcepacks = folder.join("resourcepacks").is_dir();
    let has_shaderpacks = folder.join("shaderpacks").is_dir();
    if !(has_mods_dir || has_saves_dir || has_config || has_resourcepacks || has_shaderpacks) {
        return None;
    }
    let mod_count = if has_mods_dir {
        std::fs::read_dir(&mods_dir)
            .ok()
            .map(|rd| {
                rd.take(MAX_LOOSE_SCAN_ENTRIES)
                    .flatten()
                    .filter(|e| {
                        e.file_type().is_ok_and(|t| t.is_file())
                            && e.path()
                                .extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
                    })
                    .count()
            })
            .unwrap_or(0)
    } else {
        0
    };
    let save_count = if has_saves_dir {
        std::fs::read_dir(&saves_dir)
            .ok()
            .map(|rd| {
                rd.take(MAX_LOOSE_SCAN_ENTRIES)
                    .flatten()
                    .filter(|e| {
                        e.file_type().is_ok_and(|t| t.is_dir())
                            && e.path().join("level.dat").is_file()
                    })
                    .count()
            })
            .unwrap_or(0)
    } else {
        0
    };
    let name = folder
        .file_name()
        .map(|n| n.to_string_lossy().trim().to_owned())
        .filter(|n| !n.is_empty() && n != ".minecraft" && n != "minecraft")
        .or_else(|| {
            folder
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().trim().to_owned())
                .filter(|n| !n.is_empty())
        })
        .unwrap_or_else(|| "Minecraft 实例".to_owned());
    Some(LooseFolderView {
        id: id_of(folder),
        name,
        path: folder.display().to_string(),
        mod_count: u32::try_from(mod_count).unwrap_or(u32::MAX),
        save_count: u32::try_from(save_count).unwrap_or(u32::MAX),
        has_config,
        has_resourcepacks,
        has_shaderpacks,
    })
}

/// 认一个文件夹：别家的游戏目录、别家启动器的实例，还是散装游戏文件夹。`up`：选文件夹时选到里面一两层也往上找
/// （系统选文件夹的窗口里点中了 `versions`、`.minecraft` 再确认），拖进窗口的不往上找。
/// 是 Lumi 自己的游戏目录时报错；什么都不是时返回空
pub(crate) fn recognize(
    state: &AppState,
    folder: &Path,
    up: bool,
) -> Result<Option<FolderFound>, AppError> {
    // 选的就是游戏目录（或者它外面那层）的先认；别家实例的描述文件很明确，其次；最后才往上找游戏目录
    let mut found = root::game_root_in(folder);
    if found.is_none() {
        let instances = if up {
            foreign::inspect_any(folder)
        } else {
            foreign::inspect_here(folder)
        };
        if !instances.is_empty() {
            return Ok(Some(FolderFound::Foreign {
                instances: remember(state, instances),
            }));
        }
        if up {
            found = root::game_root_near(folder);
        }
    }
    let Some(path) = found else {
        if let Some(loose) = inspect_loose_folder(folder) {
            check_not_ours(state, folder)?;
            state
                .linked
                .loose
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(loose.id.clone(), folder.to_path_buf());
            return Ok(Some(FolderFound::LooseFolder { folder: loose }));
        }
        return Ok(None);
    };
    check_not_ours(state, &path)?;
    let stored = state
        .linked
        .roots()
        .into_iter()
        .find(|r| same_path(&r.path, &path));
    state
        .linked
        .suggestions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id_of(&path), path.clone());
    let hidden = stored
        .as_ref()
        .map(|r| r.hidden.as_slice())
        .unwrap_or_default();
    Ok(Some(FolderFound::GameRoot {
        root: view_of(&path, hidden),
        linked: stored.is_some(),
    }))
}

/// Lumi 现在的游戏目录（或其内部子目录）不挂、不二次导入；当过 Lumi 游戏目录、又没有别家版本的也不挂
fn check_not_ours(state: &AppState, path: &Path) -> Result<(), AppError> {
    check_not_ours_at(state.game().root(), path)
}

/// 同 [`check_not_ours`]，`own` 是 Lumi 现在用的游戏目录
fn check_not_ours_at(own: &Path, path: &Path) -> Result<(), AppError> {
    let own_key = path_key(own);
    let target_key = path_key(path);
    if same_path(path, own)
        || target_key.starts_with(&format!("{own_key}\\"))
        || target_key.starts_with(&format!("{own_key}/"))
    {
        return Err(AppError::new(
            "linked.own_dir",
            "这就是 Lumi 现在用的游戏目录，里面的实例已经在了",
        ));
    }
    // 当过 Lumi 游戏目录的：里面有别家装的版本才挂（只挂那些），只有 Lumi 自己的东西就去换游戏目录
    if former::was_lumi_game_dir(path) && former::foreign_versions(path).is_empty() {
        return Err(AppError::new(
            "linked.lumi_dir",
            "这是 Lumi 自己的游戏目录：想用它的话在上面的「游戏目录」里换过去",
        ));
    }
    Ok(())
}

/// 「添加文件夹」：弹出系统窗口选一个文件夹，认出来是什么（还没挂上）。用户关了窗口返回空
#[tauri::command]
#[specta::specta]
pub async fn linked_roots_pick(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<FolderFound>, AppError> {
    let Some(folder) = pick(&app, Pick::GameRoot).await? else {
        return Ok(None);
    };
    recognize(&state, &folder, true)?.map(Some).ok_or_else(|| {
        AppError::new(
            "linked.not_game_dir",
            "这个文件夹里没认出游戏内容：请选择 .minecraft 目录、其他启动器实例，或包含 mods / saves / config 的文件夹",
        )
    })
}

/// 挂上一个目录（找到的、选到的、拖进来的，都是先认出来再拿编号挂）。已经挂上的再挂一次，移除过的版本也都加回来
#[tauri::command]
#[specta::specta]
pub async fn linked_roots_add(
    state: State<'_, AppState>,
    suggestion_id: String,
) -> Result<LinkedRootView, AppError> {
    let path = state
        .linked
        .suggestions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&suggestion_id)
        .cloned()
        .ok_or_else(|| AppError::new("linked.not_found", "找不到这个目录，请重新找一下"))?;
    check_not_ours(&state, &path)?;
    let game = state.game();
    let known = state
        .linked
        .roots()
        .iter()
        .any(|r| same_path(&r.path, &path));
    if known {
        return restore(&state, &path).await;
    }
    let stored = StoredRoot {
        path: path.clone(),
        added_at: launcher_core::now_millis() as f64,
        hidden: Vec::new(),
    };
    state.linked.change(|roots| roots.push(stored))?;
    state.engine.set_external_roots(state.linked.root_paths());
    tracing::info!(root = %path.display(), "挂上了别家的目录");
    let sync_path = path.clone();
    tauri::async_runtime::spawn_blocking(move || sync_one(&game, &sync_path, &[]))
        .await
        .map_err(|e| AppError::new("linked.scan_failed", "扫描目录失败").with_detail(e))?;
    Ok(view_of(&path, &[]))
}

/// 把从 Lumi 移除过的版本加回来（只在 Lumi 这边，别家的文件本来就没动）
#[tauri::command]
#[specta::specta]
pub async fn linked_roots_restore(
    state: State<'_, AppState>,
    id: String,
) -> Result<LinkedRootView, AppError> {
    let path = state
        .linked
        .roots()
        .into_iter()
        .find(|r| id_of(&r.path) == id)
        .map(|r| r.path)
        .ok_or_else(|| AppError::new("linked.not_found", "找不到这个目录，可能已经移除了"))?;
    restore(&state, &path).await
}

/// 清掉移除过的版本，重新扫一遍
async fn restore(state: &AppState, path: &Path) -> Result<LinkedRootView, AppError> {
    let key = path_key(path);
    state.linked.change(|roots| {
        for r in roots.iter_mut().filter(|r| path_key(&r.path) == key) {
            r.hidden.clear();
        }
    })?;
    let game = state.game();
    let sync_path = path.to_path_buf();
    tauri::async_runtime::spawn_blocking(move || sync_one(&game, &sync_path, &[]))
        .await
        .map_err(|e| AppError::new("linked.scan_failed", "扫描目录失败").with_detail(e))?;
    tracing::info!(root = %path.display(), "把移除过的版本加回来了");
    Ok(view_of(path, &[]))
}

/// 移除一个挂上的目录：它的实例都从 Lumi 里移除（只删 Lumi 这边的设置，别家的文件不动）。返回移除了几个实例
#[tauri::command]
#[specta::specta]
pub fn linked_roots_remove(state: State<'_, AppState>, id: String) -> Result<u32, AppError> {
    let roots = state.linked.roots();
    let target = roots
        .iter()
        .find(|r| id_of(&r.path) == id)
        .ok_or_else(|| AppError::new("linked.not_found", "找不到这个目录，可能已经移除了"))?;
    let game = state.game();
    // 每个实例都拿到凭证才动手，一直握到移除完
    let mut ops = Vec::new();
    for linked in instance::linked_to(&game, &target.path) {
        ops.push(crate::instances::begin_op(
            &state,
            &linked.id,
            &linked.config.name,
            "移除",
            None,
        )?);
    }
    let removed = instance::unlink_root(&game, &target.path);
    let key = path_key(&target.path);
    state
        .linked
        .change(|roots| roots.retain(|r| path_key(&r.path) != key))?;
    state.engine.set_external_roots(state.linked.root_paths());
    tracing::info!(root = %target.path.display(), removed, "移除了挂上的目录");
    Ok(u32::try_from(removed).unwrap_or(u32::MAX))
}

/// 游戏目录换成了挂着的一个目录：把它从挂上的清单里去掉，原来游戏目录里挂在它上面的实例记录一并删掉
/// （只删 Lumi 这边的设置，那边的文件不动），免得同一个目录既是游戏目录又被挂上。
/// 不在清单里时什么都不做、返回空；否则返回删了几个实例记录
pub(crate) fn forget_root(
    linked: &Linked,
    old_game: &GameDir,
    root: &Path,
) -> Result<Option<usize>, AppError> {
    if !linked.roots().iter().any(|r| same_path(&r.path, root)) {
        return Ok(None);
    }
    let removed = instance::unlink_root(old_game, root);
    linked.change(|roots| roots.retain(|r| !same_path(&r.path, root)))?;
    tracing::info!(root = %root.display(), removed, "游戏目录换成了挂着的目录，从挂上的清单里去掉");
    Ok(Some(removed))
}

/// 在系统文件管理器中打开已关联的外部 `.minecraft` 目录（前端仅传不透明 ID）。
#[tauri::command]
#[specta::specta]
pub fn linked_roots_open(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), AppError> {
    use tauri_plugin_opener::OpenerExt;
    let path = state
        .linked
        .roots()
        .into_iter()
        .find(|r| id_of(&r.path) == id)
        .map(|r| r.path)
        .ok_or_else(|| AppError::new("linked.not_found", "找不到这个目录，可能已经移除了"))?;
    if !path.is_dir() {
        return Err(AppError::new(
            "linked.missing",
            "找不到这个文件夹，可能已被移动、删除或移动硬盘未连接",
        ));
    }
    tracing::info!(root = %path.display(), "打开已关联的外部游戏目录");
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|e| AppError::new("linked.open_failed", "打不开这个文件夹").with_detail(e))
}

// ---------- 从别家导入 ----------

#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ForeignView {
    pub id: String,
    pub launcher: Launcher,
    pub name: String,
    pub game_version: String,
    /// 例如「NeoForge 21.1.77」；原版为空
    pub loader: Option<String>,
    /// 本启动器现在能不能装它的加载器
    pub supported: bool,
}

fn remember(state: &AppState, found: Vec<ForeignInstance>) -> Vec<ForeignView> {
    let mut map = state
        .linked
        .foreign
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    found
        .into_iter()
        .map(|f| {
            let id = id_of(&f.folder);
            let view = ForeignView {
                id: id.clone(),
                launcher: f.launcher,
                name: f.name.clone(),
                game_version: f.game_version.clone(),
                loader: f
                    .loader
                    .as_ref()
                    .map(|l| format!("{} {}", l.kind.label(), l.version)),
                supported: f
                    .loader
                    .as_ref()
                    .is_none_or(|l| l.kind.installable_for(&f.game_version)),
            };
            map.insert(id, f);
            view
        })
        .collect()
}

/// 电脑上各家启动器默认位置里的实例（Prism、CurseForge、ATLauncher、Modrinth App）
#[tauri::command]
#[specta::specta]
pub async fn foreign_list(state: State<'_, AppState>) -> Result<Vec<ForeignView>, AppError> {
    let found = tauri::async_runtime::spawn_blocking(foreign::known_instances)
        .await
        .map_err(|e| {
            AppError::new("foreign.list_failed", "找别的启动器的实例失败").with_detail(e)
        })?;
    Ok(remember(&state, found))
}

/// 弹出系统窗口选一个文件夹（一个实例，或者放实例的文件夹），认出来是什么：别家的实例列出来导入；
/// PCL、HMCL、官方启动器的游戏目录不用导入，界面问一句直接挂上。用户关了窗口返回空
#[tauri::command]
#[specta::specta]
pub async fn foreign_pick(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<FolderFound>, AppError> {
    let Some(folder) = pick(&app, Pick::ForeignInstance).await? else {
        return Ok(None);
    };
    recognize(&state, &folder, true)?.map(Some).ok_or_else(|| {
        AppError::new(
            "foreign.not_found",
            "这个文件夹里没认出实例或游戏内容（支持 .minecraft、Prism / MultiMC / CurseForge / ATLauncher / Modrinth App，或含 mods / saves / config 的文件夹）",
        )
    })
}

/// 导入一个别家的实例（后台任务，返回任务 ID）：复制游戏文件 → 装好游戏本体和加载器
#[tauri::command]
#[specta::specta]
pub fn foreign_import(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<String, AppError> {
    let found = state
        .linked
        .foreign
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
        .ok_or_else(|| AppError::new("foreign.not_found", "找不到这个实例，请重新打开导入窗口"))?;
    if let Some(loader) = &found.loader
        && !loader.kind.installable_for(&found.game_version)
    {
        return Err(AppError::new(
            "foreign.unsupported_loader",
            format!(
                "暂时无法导入 Minecraft {} 的 {} 实例",
                found.game_version,
                loader.kind.label()
            ),
        ));
    }
    start_import_job(app, &state, format!("import:{id}"), found)
}

/// 将散装文件夹（含 `mods/`、`saves/`、`config/` 等）按用户选定的游戏版本与加载器导入为新实例。
#[tauri::command]
#[specta::specta]
pub fn loose_folder_import(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    name: String,
    game_version: String,
    loader: Option<LoaderRef>,
) -> Result<String, AppError> {
    let name = name.trim().to_owned();
    if name.is_empty() {
        return Err(AppError::new("instance.name_empty", "请给实例起个名字"));
    }
    let game_version = game_version.trim().to_owned();
    if game_version.is_empty() {
        return Err(AppError::new(
            "instance.version_empty",
            "请选择要使用的 Minecraft 版本",
        ));
    }
    if let Some(loader) = &loader {
        loaders::validate(&game_version, loader)?;
    }
    let path = state
        .linked
        .loose
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
        .ok_or_else(|| AppError::new("linked.not_found", "找不到这个文件夹，请重新选择或拖入"))?;
    check_not_ours(&state, &path)?;
    if !path.is_dir() {
        return Err(AppError::new(
            "linked.missing",
            "这个文件夹已不存在，请重新选择",
        ));
    }
    let found = ForeignInstance {
        launcher: Launcher::Other,
        name,
        game_version,
        loader,
        folder: path.clone(),
        game_dir: path,
    };
    start_import_job(app, &state, format!("loose:{id}"), found)
}

fn start_import_job(
    app: AppHandle,
    state: &AppState,
    job_suffix: String,
    found: ForeignInstance,
) -> Result<String, AppError> {
    let job = state.jobs.start_with(
        // 用 instance-create 开头：做完界面会刷新实例列表
        format!("instance-create:{job_suffix}"),
        format!("导入实例 {}", found.name),
        ProgressUnit::Bytes,
        crate::downloads::meta(JobSource::Local, None, None, None),
    )?;
    let job_id = job.id().to_owned();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let game = state.game();
        let copy_game = game.clone();
        let copied = tauri::async_runtime::spawn_blocking(move || {
            let cancel = job.cancel_token();
            let result = foreign::import(&copy_game, &found, &cancel, |p| {
                job.set_progress_detail(
                    p.done_bytes as f64,
                    Some(p.total_bytes as f64),
                    format!("复制文件 {}/{}", p.done_files, p.total_files),
                );
            });
            (job, result)
        })
        .await;
        let (job, imported) = match copied {
            Ok((job, Ok(imported))) => (job, imported),
            Ok((job, Err(CopyError::Cancelled))) => return job.cancelled(),
            Ok((job, Err(error))) => return job.fail(AppError::from(error).message),
            Err(error) => {
                // 复制的线程崩了：任务句柄跟着丢掉，会自动收尾成失败
                tracing::error!(%error, "导入实例的任务异常结束");
                return;
            }
        };
        job.set_instance(imported.id.clone());
        // 游戏本体和加载器：现在就装好，导完直接能玩（装失败也不要紧，启动时还会补）
        let installed = async {
            let downloader = crate::game::downloader_for_job(
                &state,
                launcher_core::net::DownloadPriority::Batch,
                &job,
            );
            let java =
                pick_java_for(&state, &job, &downloader, &imported.config.game_version).await?;
            let work_dir = game.root().join(".mcl-tmp").join("create");
            let cancel = job.cancel_token();
            let ctx = LoaderContext {
                game: &game,
                client: &state.http_client(),
                downloader: &downloader,
                java: &java,
                work_dir: &work_dir,
                cancel: &cancel,
            };
            install_version(
                &ctx,
                &imported.config.game_version,
                imported.config.loader.as_ref(),
                |p| match &p {
                    SetupProgress::Loader(l) => report_loader(&job, l),
                    SetupProgress::Files(phase, d) => report(&job, phase_label(*phase), d),
                },
            )
            .await
            .map_err(|e| state.capture_app_error(&job, "补全游戏文件", e))
        }
        .await;
        match installed {
            Ok(_) => job.succeed(),
            Err(_) if job.is_cancelled() => job.cancelled(),
            Err(error) => {
                tracing::warn!(instance = %imported.id, error = %error.message, "导入后装游戏本体失败，启动时再补");
                state.finish_failed_job(
                    job,
                    format!(
                        "文件已经导入，游戏本体没装完（启动时会再装）：{}",
                        error.message
                    ),
                );
            }
        }
    });
    Ok(job_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher_core::content::store::STORE_DIR;
    use launcher_core::instance::InstanceConfig;

    /// `versions/<folder>/<folder>.json`，`parent` 是 `inheritsFrom`
    fn add_version(root: &Path, folder: &str, parent: Option<&str>) {
        let dir = root.join("versions").join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let json = match parent {
            Some(parent) => format!(r#"{{"id":"{folder}","inheritsFrom":"{parent}"}}"#),
            None => format!(r#"{{"id":"{folder}","type":"release"}}"#),
        };
        std::fs::write(dir.join(format!("{folder}.json")), json).unwrap();
    }

    /// 当过 Lumi 的游戏目录：有 `.mcl-store`，`instances/` 里有一个用 Fabric 的实例
    fn lumi_was_here(root: &Path) {
        std::fs::create_dir_all(root.join(STORE_DIR)).unwrap();
        add_version(root, "1.21.1", None);
        add_version(root, "fabric-loader-0.16.10-1.21.1", Some("1.21.1"));
        let mut config = InstanceConfig::new("生存", "1.21.1", None);
        config.version_id = "fabric-loader-0.16.10-1.21.1".to_owned();
        instance::create(&GameDir::new(root), "生存", &config).unwrap();
    }

    #[test]
    fn own_game_dir_and_folders_inside_it_are_refused() {
        let temp = tempfile::tempdir().unwrap();
        let own = temp.path().join("Lumi Games");
        add_version(&own, "1.21.1", None);
        for path in [own.clone(), own.join("versions"), own.join("instances")] {
            let error = check_not_ours_at(&own, &path).unwrap_err();
            assert_eq!(error.code, "linked.own_dir", "{}", path.display());
        }
    }

    /// 群友的 `.minecraft2`：本来是别家的目录，当过一会儿 Lumi 的游戏目录（留下了 `.mcl-store`），
    /// 目录被冲回默认以后想挂回来，被当成「Lumi 自己的目录」拒了
    #[test]
    fn former_lumi_dir_with_other_launchers_versions_can_be_linked() {
        let temp = tempfile::tempdir().unwrap();
        let own = temp.path().join("Lumi Games");
        let root = temp.path().join("MCS").join(".minecraft2");
        add_version(&root, "1.20.1-Forge_47.4.28", None);
        lumi_was_here(&root);

        check_not_ours_at(&own, &root).unwrap();
    }

    /// 只挂别家的版本：Lumi 自己的实例在用的版本（连同父版本）不挂，也不算进「有几个版本」「移除过几个」
    #[test]
    fn former_lumi_dir_links_only_other_launchers_versions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".minecraft2");
        add_version(&root, "1.20.1-Forge_47.4.28", None);
        lumi_was_here(&root);

        let game = GameDir::new(temp.path().join("Lumi Games"));
        assert!(sync_one(&game, &root, &[]));
        let linked = |root: &Path| -> Vec<String> {
            let mut versions: Vec<String> = instance::linked_to(&game, root)
                .into_iter()
                .filter_map(|i| i.config.link.map(|l| l.version))
                .collect();
            versions.sort();
            versions
        };
        assert_eq!(linked(&root), vec!["1.20.1-Forge_47.4.28".to_owned()]);
        let view = view_of(&root, &[]);
        assert_eq!((view.versions, view.hidden), (1, 0));

        // 没当过 Lumi 游戏目录的别家目录：照旧全挂
        let pcl = temp.path().join("PCL2").join(".minecraft");
        add_version(&pcl, "1.21.1", None);
        add_version(&pcl, "fabric-loader-0.16.10-1.21.1", Some("1.21.1"));
        assert!(sync_one(&game, &pcl, &[]));
        assert_eq!(
            linked(&pcl),
            vec![
                "1.21.1".to_owned(),
                "fabric-loader-0.16.10-1.21.1".to_owned()
            ]
        );
        assert_eq!(view_of(&pcl, &[]).versions, 2);
    }

    /// 换游戏目录换到了挂着的目录：从挂上的清单里去掉，原来游戏目录里挂在它上面的实例记录也删掉，那边的文件不动
    #[test]
    fn switching_game_dir_onto_a_linked_root_forgets_it() {
        let temp = tempfile::tempdir().unwrap();
        let linked = Linked::open(temp.path().join("linked-roots.json"));
        let old_game = GameDir::new(temp.path().join("Lumi Games"));
        let root = temp.path().join("MCS").join(".minecraft2");
        add_version(&root, "1.20.1-Forge_47.4.28", None);
        let other = temp.path().join("PCL2").join(".minecraft");
        add_version(&other, "1.21.1", None);
        for path in [&root, &other] {
            let stored = StoredRoot {
                path: path.clone(),
                added_at: 0.0,
                hidden: Vec::new(),
            };
            linked.change(|roots| roots.push(stored)).unwrap();
            assert!(sync_one(&old_game, path, &[]));
        }

        assert_eq!(forget_root(&linked, &old_game, &root).unwrap(), Some(1));
        assert_eq!(linked.root_paths(), vec![other.clone()]);
        assert!(instance::linked_to(&old_game, &root).is_empty());
        assert_eq!(instance::linked_to(&old_game, &other).len(), 1);
        let json = root
            .join("versions")
            .join("1.20.1-Forge_47.4.28")
            .join("1.20.1-Forge_47.4.28.json");
        assert!(json.is_file(), "那边的文件不动");

        // 不在清单里的目录：什么都不做
        let elsewhere = temp.path().join("Elsewhere");
        assert_eq!(forget_root(&linked, &old_game, &elsewhere).unwrap(), None);
        assert_eq!(linked.root_paths(), vec![other]);
    }

    #[test]
    fn former_lumi_dir_with_only_lumi_instances_is_refused_as_before() {
        let temp = tempfile::tempdir().unwrap();
        let own = temp.path().join("Lumi Games");
        let root = temp.path().join("Old Lumi");
        lumi_was_here(&root);
        let error = check_not_ours_at(&own, &root).unwrap_err();
        assert_eq!(error.code, "linked.lumi_dir");
        assert_eq!(
            error.message,
            "这是 Lumi 自己的游戏目录：想用它的话在上面的「游戏目录」里换过去"
        );

        // 只剩 `.mcl-store`、一个版本都没有的也照旧拒绝
        let empty = temp.path().join("Empty Lumi");
        std::fs::create_dir_all(empty.join(STORE_DIR)).unwrap();
        std::fs::create_dir_all(empty.join("versions")).unwrap();
        assert_eq!(
            check_not_ours_at(&own, &empty).unwrap_err().code,
            "linked.lumi_dir"
        );
    }

    #[test]
    fn inspect_loose_folder_recognizes_mods_and_saves() {
        let dir = tempfile::tempdir().unwrap();
        let pack = dir.path().join("MySurvivalPack");
        std::fs::create_dir_all(pack.join("mods")).unwrap();
        std::fs::write(pack.join("mods").join("sodium.jar"), b"jar").unwrap();
        std::fs::write(pack.join("mods").join("readme.txt"), b"txt").unwrap();
        std::fs::create_dir_all(pack.join("saves").join("HomeWorld")).unwrap();
        std::fs::write(
            pack.join("saves").join("HomeWorld").join("level.dat"),
            b"nbt",
        )
        .unwrap();
        std::fs::create_dir_all(pack.join("config")).unwrap();

        let view = inspect_loose_folder(&pack).expect("应识别为散装文件夹");
        assert_eq!(view.name, "MySurvivalPack");
        assert_eq!(view.mod_count, 1);
        assert_eq!(view.save_count, 1);
        assert!(view.has_config);
        assert!(!view.has_resourcepacks);
        assert!(!view.has_shaderpacks);
    }

    #[test]
    fn inspect_loose_folder_rejects_empty_or_unrelated_dir() {
        let dir = tempfile::tempdir().unwrap();
        assert!(inspect_loose_folder(dir.path()).is_none());
        std::fs::create_dir_all(dir.path().join("photos")).unwrap();
        assert!(inspect_loose_folder(dir.path()).is_none());
    }
}
