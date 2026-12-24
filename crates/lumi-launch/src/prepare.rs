//! 启动前准备：从「实例 ID」到「可以执行的 Java 命令」。
//!
//! 读实例 → 加载器装好了没有（回执检查，缺了自动重装）→ 补全文件（只比大小）→ 选 Java（没有就下载）→ 定内存 →
//! 拼参数（垃圾回收预设、用户自定义的参数也在这一步加上）。
//! 命令行和界面共用这一个流程。

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use reqwest::Client;
use tokio_util::sync::CancellationToken;

use super::args::{LaunchArguments, LaunchSpec, QuickPlay, build_args, validate_version};
use super::jvm::{extra_jvm_args, split_args};
use super::memory::MemoryChoice;
use super::policy::{
    JAVA_OPTION_ENV, LaunchParameterError, has_multiplayer_game_args, validate_custom_game,
    validate_custom_jvm, validate_env,
};
use super::session_pipe;
use lumi_auth::{LaunchAccount, LaunchAuthorizationError};
use lumi_foundation::config::{EnvVar, GcPreset, WindowMode, WindowSettings};
use lumi_foundation::fs::UnsafePath;
use lumi_foundation::paths::GameDir;
use lumi_foundation::redact::{MASK, Secret, redact};
use lumi_install::processors::LoaderContext;
use lumi_install::{
    InstallError, InstallPhase, LoaderProgress, install_files, load_or_fetch_version, loaders,
    neoforge,
};
use lumi_instance::{self as instance, InstanceError, LoaderKind, LoaderRef, Resolved};
use lumi_java::{self as java, JavaContext, JavaError, JavaInstall, JavaLocator, JavaRequest};
use lumi_meta::Environment;
use lumi_net::{DownloadProgress, Downloader};
use lumi_platform::process::hidden_command;

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error(transparent)]
    Authorization(#[from] LaunchAuthorizationError),
    #[error(transparent)]
    Parameters(#[from] LaunchParameterError),
    #[error("启动或跟踪 Java 游戏进程失败")]
    Process(#[from] std::io::Error),
    #[error(transparent)]
    Install(#[from] InstallError),
    #[error(transparent)]
    Instance(#[from] InstanceError),
    #[error(transparent)]
    UnsafePath(#[from] UnsafePath),
    #[error(transparent)]
    Java(#[from] JavaError),
    /// 挂上的别家目录不见了（移动、删除了，或者是拔掉的移动硬盘）
    #[error("找不到挂上的目录：{0}")]
    LinkedRootMissing(String),
}

pub struct PrepareContext<'a> {
    pub game: &'a GameDir,
    pub client: &'a Client,
    pub downloader: &'a Downloader,
    /// 放临时文件的地方（加载器重装时用），要和游戏目录在同一个盘
    pub temp_root: &'a Path,
    pub cancel: &'a CancellationToken,
    /// 启动用的身份（由联网验过 Java 游玩权的会话派生）
    pub account: &'a LaunchAccount,
    /// 去哪里找 Java、下载的 Java 放哪里
    pub java: &'a JavaLocator,
    pub memory: MemoryChoice,
    /// 垃圾回收预设和用户自定义的参数
    pub options: &'a LaunchOptions,
    pub launcher_name: &'a str,
    pub launcher_version: &'a str,
    /// 启动前预检时建好的模组清单：文件一个都没变就直接拿它已经打开过的 jar 元数据，不再打开
    pub prior_mod_inventory: Option<&'a lumi_content::mod_scan::ModInventory>,
}

/// 用户在设置里调的启动参数（全局设置和实例单独设置合起来的结果）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchOptions {
    pub gc: GcPreset,
    /// 自定义 JVM 参数（用户输入的原文，这里按空白和引号拆成数组）
    pub jvm_args: String,
    /// 自定义游戏参数（同上）
    pub game_args: String,
    /// 实例固定用的 Java（ID）；找不到就按通常的规则挑
    pub java_id: Option<String>,
    pub window: WindowSettings,
    /// 启动时额外加的环境变量
    pub env_vars: Vec<EnvVar>,
    /// 实例首次启动时默认写入 `options.txt` 的语言代码（如 `zh_cn`）；`None` 表示不预设
    pub default_language: Option<String>,
    /// 是否注入 `-Djava.net.preferIPv4Stack=true`
    pub prefer_ipv4: bool,
}

impl LaunchOptions {
    pub fn from_resolved(resolved: &Resolved) -> Self {
        Self {
            gc: resolved.gc_preset,
            jvm_args: resolved.jvm_args.clone(),
            game_args: resolved.game_args.clone(),
            java_id: resolved.java_id.clone(),
            window: resolved.window,
            env_vars: resolved.env_vars.clone(),
            default_language: None,
            prefer_ipv4: resolved.prefer_ipv4,
        }
    }
}

impl MemoryChoice {
    pub fn from_resolved(resolved: &Resolved) -> Self {
        if resolved.memory_auto {
            MemoryChoice::Auto
        } else {
            MemoryChoice::Manual(resolved.max_memory_mb)
        }
    }
}

/// 窗口设置 → 启动参数里的宽高、要不要加 `--fullscreen`（用户自己在游戏参数里写了就不重复加）
fn window_args(window: &WindowSettings, extra_game: &mut Vec<String>) -> Option<(u32, u32)> {
    match window.mode {
        WindowMode::Default | WindowMode::Maximized => None,
        WindowMode::Custom => Some((window.width, window.height)),
        WindowMode::Fullscreen => {
            if !extra_game.iter().any(|a| a == "--fullscreen") {
                extra_game.push("--fullscreen".to_owned());
            }
            None
        }
    }
}

#[derive(Debug, Clone)]
pub enum PrepareProgress {
    Loader(LoaderProgress),
    Files(InstallPhase, DownloadProgress),
    /// 电脑上没有合适的 Java，正在下载
    Java(DownloadProgress),
}

#[derive(Debug, Clone)]
enum PreparedCommand {
    Game(LaunchArguments),
    #[cfg(test)]
    Fixture(Secret<Vec<String>>),
}

pub(super) struct SpawnedGame {
    pub child: tokio::process::Child,
    pub input: Option<Secret<Vec<u8>>>,
    /// 进程退出前保留 Java 入口类文件。
    pub bootstrap: Option<tempfile::TempDir>,
}

/// 准备好的启动命令。
#[derive(Debug, Clone)]
pub struct PreparedLaunch {
    java: PathBuf,
    java_version: String,
    memory_mb: u32,
    auxiliary_loaders: Vec<String>,
    redacted_jvm_args: Vec<String>,
    classpath_summary: Option<lumi_install::ClasspathDiagSummary>,
    command: PreparedCommand,
    game_dir: PathBuf,
    env: Secret<Vec<(String, String)>>,
    account: LaunchAccount,
    default_language: Option<String>,
}

impl PreparedLaunch {
    pub fn java(&self) -> &Path {
        &self.java
    }

    pub fn java_version(&self) -> &str {
        &self.java_version
    }

    pub fn memory_mb(&self) -> u32 {
        self.memory_mb
    }

    pub fn auxiliary_loaders(&self) -> &[String] {
        &self.auxiliary_loaders
    }

    pub fn redacted_jvm_args(&self) -> &[String] {
        &self.redacted_jvm_args
    }

    pub fn classpath_summary(&self) -> Option<&lumi_install::ClasspathDiagSummary> {
        self.classpath_summary.as_ref()
    }

    pub fn game_dir(&self) -> &Path {
        &self.game_dir
    }

    pub(super) fn spawn(&self, stop: &CancellationToken) -> Result<SpawnedGame, LaunchError> {
        self.account.ensure_current(stop)?;
        std::fs::create_dir_all(&self.game_dir)?;
        if let Some(lang) = self.default_language.as_deref()
            && let Err(error) = ensure_default_game_language(&self.game_dir, lang)
        {
            tracing::warn!(%error, lang, "写入默认游戏语言失败，继续启动");
        }
        let mut command = hidden_command(&self.java);
        let (bootstrap, payload) = match &self.command {
            PreparedCommand::Game(arguments) => {
                let payload = session_pipe::payload(arguments)?;
                let bootstrap = session_pipe::stage()?;
                command
                    .args(session_pipe::jvm_args(arguments, bootstrap.path()))
                    .stdin(Stdio::piped());
                (Some(bootstrap), Some(payload))
            }
            #[cfg(test)]
            PreparedCommand::Fixture(args) => {
                command.args(args.expose()).stdin(Stdio::null());
                (None, None)
            }
        };
        command
            .envs(self.env.expose().iter().map(|(k, v)| (k, v)))
            .current_dir(&self.game_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false);
        for key in JAVA_OPTION_ENV {
            command.env_remove(key);
        }
        let child = self.account.use_for_spawn(stop, || command.spawn())??;
        Ok(SpawnedGame {
            child,
            input: payload,
            bootstrap,
        })
    }

    pub(super) fn redact_output<'a>(&self, text: &'a str) -> Cow<'a, str> {
        // JVM 崩溃和模组日志可能把令牌写在没有字段名的地方。
        // 离线宽限使用公开占位令牌 `"0"`，不做字面全文本替换以免破坏日志时间戳、版本号和端口号。
        let token = self.account.token();
        if !self.account.is_offline_grace() && !token.is_empty() && text.contains(token) {
            redact(&text.replace(token, MASK)).into_owned().into()
        } else {
            redact(text)
        }
    }

    #[cfg(test)]
    pub(super) fn fixture_game(
        account: LaunchAccount,
        program: PathBuf,
        arguments: LaunchArguments,
        game_dir: PathBuf,
    ) -> Self {
        let mut fixture = Self::fixture(account, program, Vec::new(), game_dir, Vec::new());
        fixture.command = PreparedCommand::Game(arguments);
        fixture
    }

    #[cfg(test)]
    pub(super) fn fixture(
        account: LaunchAccount,
        program: PathBuf,
        args: Vec<String>,
        game_dir: PathBuf,
        env: Vec<(String, String)>,
    ) -> Self {
        Self {
            java: program,
            java_version: "test".to_owned(),
            memory_mb: 1024,
            auxiliary_loaders: Vec::new(),
            redacted_jvm_args: Vec::new(),
            classpath_summary: None,
            command: PreparedCommand::Fixture(Secret::new(args)),
            game_dir,
            env: Secret::new(env),
            account,
            default_language: None,
        }
    }
}
/// 准备启动。`world` 是要直接进入的存档文件夹名（Quick Play）。
pub async fn prepare<F>(
    ctx: &PrepareContext<'_>,
    id: &str,
    quick_play: Option<QuickPlay>,
    on_progress: F,
) -> Result<PreparedLaunch, LaunchError>
where
    F: Fn(PrepareProgress) + Send + Sync,
{
    ctx.account.ensure_current(ctx.cancel)?;
    let custom_jvm = split_args(&ctx.options.jvm_args);
    let mut extra_game = split_args(&ctx.options.game_args);
    if ctx.account.is_offline_grace()
        && (matches!(quick_play, Some(QuickPlay::Server(_)))
            || has_multiplayer_game_args(&extra_game))
    {
        return Err(LaunchError::Authorization(
            LaunchAuthorizationError::Revoked,
        ));
    }
    validate_custom_jvm(&custom_jvm)?;
    validate_custom_game(&extra_game)?;
    validate_env(&ctx.options.env_vars)?;
    let resolution = window_args(&ctx.options.window, &mut extra_game);

    // `id` 是实例 ID；不是实例时当成 versions/ 里的版本号（命令行工具直接启动某个版本）
    let instance = instance::load(ctx.game, id)?;
    let version_id = instance
        .as_ref()
        .map_or_else(|| id.to_owned(), instance::Instance::version_id);
    // 版本、依赖库、资源在哪：挂上的别家版本在别家的 .minecraft 里原地读
    let files = instance
        .as_ref()
        .map_or_else(|| ctx.game.clone(), |i| i.files(ctx.game));
    let linked = instance.as_ref().is_some_and(instance::Instance::is_linked);
    if linked && !files.root().is_dir() {
        return Err(LaunchError::LinkedRootMissing(
            files.root().display().to_string(),
        ));
    }
    // 实例的游戏目录是实例文件夹本身；直接启动某个版本时用游戏目录根
    let game_dir = match &instance {
        Some(instance) => instance.game_dir(&files)?,
        None => files.root().to_path_buf(),
    };
    let instance_patches = if !linked && instance.is_some() {
        lumi_meta::patches::load_for_instance(&game_dir).map_err(InstallError::from)?
    } else {
        None
    };
    let loader_from_patches = instance_patches.is_some()
        && instance
            .as_ref()
            .is_some_and(|i| i.version_id() == i.config.game_version);
    // 挂上的版本或由补丁自带加载器的实例（如 1.7.10 GTNH）不走标准加载器安装器
    let loader = (!linked && !loader_from_patches)
        .then(|| {
            instance
                .as_ref()
                .and_then(|i| {
                    i.config
                        .loader
                        .clone()
                        .map(|loader| (i.config.game_version.clone(), loader))
                })
                .or_else(|| {
                    // 命令行允许直接启动已知的 NeoForge 版本 ID。
                    let version = neoforge::loader_version_of(&version_id)?;
                    let mc = neoforge::game_version_of(version)?;
                    Some((
                        mc,
                        LoaderRef {
                            kind: LoaderKind::NeoForge,
                            version: version.to_owned(),
                        },
                    ))
                })
        })
        .flatten();
    // 实例的设置（instance.json）在本启动器自己的游戏目录里
    let own_game = ctx.game;
    let ctx = &PrepareContext {
        game: &files,
        ..*ctx
    };

    if let Some((mc, loader)) = &loader {
        loaders::validate(mc, loader)?;
    }
    if let Some((mc, loader)) = &loader
        && (!loader.kind.uses_processor() || !loaders::is_installed(ctx.game, mc, loader))
    {
        let java = if loader.kind.uses_processor() {
            let vanilla = load_or_fetch_version(ctx.game, mc, ctx.client).await?;
            Some(pick_java(ctx, &JavaRequest::of(&vanilla), &on_progress).await?)
        } else {
            None
        };
        let loader_ctx = LoaderContext {
            game: ctx.game,
            client: ctx.client,
            downloader: ctx.downloader,
            java: java
                .as_ref()
                .map_or_else(|| Path::new(""), |java| java.executable.as_path()),
            work_dir: ctx.temp_root,
            cancel: ctx.cancel,
        };
        loaders::install(&loader_ctx, mc, loader, |p| {
            on_progress(PrepareProgress::Loader(p))
        })
        .await?;
    }

    let mut version = load_or_fetch_version(ctx.game, &version_id, ctx.client).await?;
    if !linked
        && !ctx.account.is_offline_grace()
        && let Some(refreshed) = lumi_install::refresh_if_vulnerable_freetype(
            ctx.game,
            &version_id,
            &version,
            ctx.client,
        )
        .await
    {
        version = refreshed;
    }
    if let Some(bundle) = &instance_patches {
        version =
            lumi_meta::patches::apply(version, bundle, &game_dir).map_err(InstallError::from)?;
    }

    let instance_loader_kind = instance
        .as_ref()
        .and_then(|i| i.config.loader.as_ref())
        .map(|l| l.kind);

    // 这一次启动的模组清单：列一次目录，jar 只在第一次要元数据时打开一遍，
    // 选 Java、认附加加载器、估内存都读它（预检时建好的、文件没变的直接复用）
    let inventory = {
        let scan_dir = game_dir.clone();
        let config = instance.as_ref().map(|i| i.config.clone());
        let prior = ctx.prior_mod_inventory.cloned();
        std::sync::Arc::new(
            tokio::task::spawn_blocking(move || {
                lumi_content::mod_scan::ModInventory::scan_reusing(
                    &scan_dir,
                    config.as_ref(),
                    prior.as_ref(),
                )
            })
            .await
            .map_err(|e| LaunchError::Process(std::io::Error::other(e)))?,
        )
    };

    // 先确定本次启动实际使用的 Java，并按其真实可执行架构构造 Environment，
    // 确保 Apple Silicon Rosetta x64 Java / Windows on ARM64 x64 Java 精准拉取对应架构的 natives 与库。
    let java_request = java_request_for(
        &version,
        instance_patches.as_ref(),
        &game_dir,
        ctx.java,
        &inventory,
        instance_loader_kind,
    )
    .await;
    let java = pick_game_java(ctx, &java_request, &on_progress).await?;
    let env = Environment::current().with_arch(java.arch.as_mojang_arch());

    ctx.account.ensure_selected(ctx.cancel)?;
    validate_version(&version, &env, resolution, quick_play.as_ref())?;
    let installed = install_files(
        version,
        ctx.game,
        &env,
        ctx.downloader,
        ctx.cancel,
        |phase, p| on_progress(PrepareProgress::Files(phase, p)),
    )
    .await?;
    if installed.map_to_resources
        && game_dir != ctx.game.root()
        && let Some(shared_resources) = installed.legacy_assets_dir.as_deref()
    {
        let instance_resources = game_dir.join("resources");
        let src = shared_resources.to_path_buf();
        tokio::task::spawn_blocking(move || sync_instance_resources(&src, &instance_resources))
            .await
            .map_err(|e| LaunchError::Process(std::io::Error::other(e)))??;
    }

    let recommended = instance
        .as_ref()
        .and_then(|i| i.config.recommended_memory_mb);
    let mut auxiliary_loaders = installed.version.detect_auxiliary_loaders();
    let from_mods = {
        let inventory = inventory.clone();
        tokio::task::spawn_blocking(move || inventory.auxiliary_loaders())
            .await
            .map_err(|e| LaunchError::Process(std::io::Error::other(e)))?
    };
    for aux in from_mods {
        if !auxiliary_loaders.iter().any(|existing| existing == &aux) {
            auxiliary_loaders.push(aux);
        }
    }
    let classpath_summary = Some(installed.classpath_summary.clone());
    let memory_mb = ctx
        .memory
        .resolve_for_inventory(&inventory, &game_dir, recommended);
    tracing::info!(
        files = inventory.files.len(),
        opened_jars = inventory.opened_jars(),
        "模组清单：{} 个文件，探测 {} 个 jar",
        inventory.files.len(),
        inventory.opened_jars()
    );
    let mut extra_jvm = extra_jvm_args(ctx.options.gc, java.major, &ctx.options.jvm_args);
    let version_jvm_tokens: Vec<String> = installed
        .version
        .arguments
        .as_ref()
        .map(|a| {
            a.jvm
                .iter()
                .flat_map(|arg| match arg {
                    lumi_meta::Argument::Plain(s) => vec![s.clone()],
                    lumi_meta::Argument::Conditional { value, .. } => value.values().to_vec(),
                })
                .collect()
        })
        .unwrap_or_default();
    if super::jvm::append_java4shell_mitigation(&mut extra_jvm, &java, &version_jvm_tokens) {
        tracing::info!(
            java_version = %java.version,
            "检测到受 CVE-2026-114938 (Java4Shell) 影响的 Java 运行时，已自动注入 -XX:-UseBASE64Intrinsics 缓解参数"
        );
    }
    if super::jvm::append_prefer_ipv4(&mut extra_jvm, ctx.options.prefer_ipv4, &version_jvm_tokens)
    {
        tracing::info!(
            "实例已启用优先 IPv4，已注入 {}",
            super::jvm::PREFER_IPV4_FLAG
        );
    }
    if lumi_platform::hal::needs_start_on_first_thread()
        && instance_patches.as_ref().is_some_and(|bundle| {
            bundle.patches.iter().any(|p| {
                p.traits
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case("FirstThreadOnMacOS"))
            })
        })
        && !extra_jvm.iter().any(|a| a == "-XstartOnFirstThread")
    {
        extra_jvm.push("-XstartOnFirstThread".to_owned());
    }
    ctx.account.ensure_current(ctx.cancel)?;
    let spec = LaunchSpec {
        installed: &installed,
        game: ctx.game,
        game_directory: game_dir.clone(),
        account: ctx.account,
        max_memory_mb: memory_mb,
        launcher_name: ctx.launcher_name,
        launcher_version: ctx.launcher_version,
        resolution,
        quick_play,
        extra_jvm_args: extra_jvm,
        extra_game_args: extra_game,
    };
    let args = build_args(&spec, &env)?;
    let home_dir = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    let redacted_jvm_args =
        lumi_foundation::redact::redact_jvm_args(&args.jvm, Some(&game_dir), home_dir.as_deref());
    if instance.is_some()
        && let Err(error) = instance::touch_last_played(own_game, id)
    {
        tracing::warn!(%error, "记录上次游玩时间失败");
    }
    Ok(PreparedLaunch {
        java: java.executable,
        java_version: java.version,
        memory_mb,
        auxiliary_loaders,
        redacted_jvm_args,
        classpath_summary,
        command: PreparedCommand::Game(args),
        game_dir,
        env: Secret::new(
            ctx.options
                .env_vars
                .iter()
                .map(|v| (v.name.clone(), v.value.clone()))
                .collect(),
        ),
        account: ctx.account.clone(),
        default_language: ctx.options.default_language.clone(),
    })
}

/// 结合实例补丁声明的 `compatibleJavaMajors` 以及已启用模组声明的 `depends.java` 生成 Java 需求：
/// - 若有补丁兼容列表且本机已安装其中主版本，优先使用以避免重复下载；
/// - 若已启用模组（含 Fabric 嵌套 JiJ）声明了更高的最低 Java 主版本（如 `java >= 25`），自动抬升需求并清除旧组件名。
async fn java_request_for(
    version: &lumi_meta::VersionJson,
    patches: Option<&lumi_meta::patches::InstancePatches>,
    game_dir: &Path,
    locator: &JavaLocator,
    inventory: &std::sync::Arc<lumi_content::mod_scan::ModInventory>,
    loader: Option<LoaderKind>,
) -> JavaRequest {
    let mut request = JavaRequest::of(version);
    if let Some(eff_min) = version.effective_java_range().min_major()
        && eff_min > request.major
    {
        request.major = eff_min;
        request.component = None;
    }
    if let Some(bundle) = patches {
        let majors = bundle.compatible_java_majors();
        if !majors.is_empty() {
            let scan_locator = locator.clone();
            let installs = tokio::task::spawn_blocking(move || scan_locator.scan())
                .await
                .unwrap_or_default();
            let mut matched = None;
            for preferred in [21, 17, 8] {
                if majors.contains(&preferred) && java::select(&installs, preferred).is_some() {
                    matched = Some(preferred);
                    break;
                }
            }
            if matched.is_none() {
                matched = majors
                    .iter()
                    .copied()
                    .find(|&m| java::select(&installs, m).is_some());
            }
            if let Some(found) = matched {
                request.major = found;
                request.component = None;
            }
        }
    }

    let dir = game_dir.to_path_buf();
    let inventory = inventory.clone();
    let mod_major = tokio::task::spawn_blocking(move || {
        super::preflight::mods_required_java_in(&dir, &inventory, loader)
    })
    .await
    .ok()
    .flatten();
    if let Some(required) = mod_major
        && required > request.major
    {
        tracing::info!(
            base_major = request.major,
            mod_required_major = required,
            "检测到已启用模组要求更高版本 Java，自动抬升运行环境需求"
        );
        request.major = required;
        request.component = None;
    }
    request
}

/// 游戏用的 Java：实例固定了一个就用它（找不到了记一行日志、照常挑）；没固定就照常挑
async fn pick_game_java<F>(
    ctx: &PrepareContext<'_>,
    request: &JavaRequest,
    on_progress: &F,
) -> Result<JavaInstall, LaunchError>
where
    F: Fn(PrepareProgress) + Send + Sync,
{
    if let Some(id) = &ctx.options.java_id {
        let locator = ctx.java.clone();
        let installs = match tokio::task::spawn_blocking(move || locator.scan()).await {
            Ok(installs) => installs,
            Err(error) => {
                tracing::warn!(%error, "扫描 Java 的任务异常结束");
                Vec::new()
            }
        };
        match installs.into_iter().find(|j| &j.id() == id) {
            Some(found) => {
                if found.major < request.major {
                    tracing::warn!(
                        chosen = found.major,
                        required = request.major,
                        "实例固定的 Java 比这个版本要求的旧，照用户选的启动"
                    );
                }
                tracing::info!(java = %found.version, "用实例固定的 Java");
                return Ok(found);
            }
            None => tracing::warn!(java_id = %id, "实例固定的 Java 找不到了，改为自动挑选"),
        }
    }
    pick_java(ctx, request, on_progress).await
}

async fn pick_java<F>(
    ctx: &PrepareContext<'_>,
    request: &JavaRequest,
    on_progress: &F,
) -> Result<JavaInstall, LaunchError>
where
    F: Fn(PrepareProgress) + Send + Sync,
{
    let java_ctx = JavaContext {
        locator: ctx.java,
        client: ctx.client,
        downloader: ctx.downloader,
        cancel: ctx.cancel,
    };
    Ok(java::find_or_install(&java_ctx, request, |p| {
        on_progress(PrepareProgress::Java(p))
    })
    .await?)
}

/// 首次启动时把默认游戏语言写入实例的 `options.txt`。
/// - `options.txt` 不存在：新建并写入 `lang:<lang>\n`；
/// - `options.txt` 已存在且包含 `lang:` 行：绝不覆写，尊重玩家游戏内已选语言；
/// - `options.txt` 已存在但没有 `lang:` 行：在末尾追加 `lang:<lang>\n`。
pub fn ensure_default_game_language(game_dir: &Path, lang: &str) -> std::io::Result<bool> {
    let lang = lang.trim();
    if lang.is_empty()
        || !lang
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Ok(false);
    }
    let path = game_dir.join("options.txt");
    if path.exists() {
        let content = std::fs::read_to_string(&path)?;
        if content.lines().any(|line| {
            line.trim_start()
                .strip_prefix("lang:")
                .is_some_and(|v| !v.trim().is_empty())
        }) {
            return Ok(false);
        }
        let mut next = content;
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(&format!("lang:{lang}\n"));
        lumi_foundation::fs::write_atomic(&path, next.as_bytes()).map_err(std::io::Error::other)?;
        return Ok(true);
    }
    lumi_foundation::fs::write_atomic(&path, format!("lang:{lang}\n").as_bytes())
        .map_err(std::io::Error::other)?;
    Ok(true)
}

/// 将共享 `resources/` 映射到隔离实例的 `<game_dir>/resources/`，保证 pre-1.6 / Beta / Alpha 音效正常读取。
/// 优先创建硬链接节省磁盘空间，跨分区失败时自动回退复制。
fn sync_instance_resources(shared: &Path, target: &Path) -> Result<(), LaunchError> {
    if !shared.is_dir() {
        return Ok(());
    }
    let mut stack = vec![(shared.to_path_buf(), target.to_path_buf())];
    while let Some((src_dir, dst_dir)) = stack.pop() {
        std::fs::create_dir_all(&dst_dir)?;
        for entry in std::fs::read_dir(&src_dir)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_symlink() {
                continue;
            }
            let src = entry.path();
            let dst = dst_dir.join(entry.file_name());
            if ty.is_dir() {
                stack.push((src, dst));
            } else if ty.is_file() {
                let src_len = entry.metadata()?.len();
                let same = std::fs::metadata(&dst)
                    .map(|m| m.is_file() && m.len() == src_len)
                    .unwrap_or(false);
                if same {
                    continue;
                }
                if dst.exists() {
                    let _ = std::fs::remove_file(&dst);
                }
                if std::fs::hard_link(&src, &dst).is_err() {
                    std::fs::copy(&src, &dst)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod default_language_tests {
    use super::*;

    #[test]
    fn writes_options_txt_for_fresh_instance() {
        let dir = tempfile::tempdir().unwrap();
        assert!(ensure_default_game_language(dir.path(), "zh_cn").unwrap());
        let text = std::fs::read_to_string(dir.path().join("options.txt")).unwrap();
        assert_eq!(text, "lang:zh_cn\n");
    }

    #[test]
    fn preserves_existing_language_in_options_txt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("options.txt");
        std::fs::write(&path, "fov:0.5\nlang:en_us\nsoundCategory_master:0.8\n").unwrap();
        assert!(!ensure_default_game_language(dir.path(), "zh_cn").unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("lang:en_us"));
        assert!(!text.contains("zh_cn"));
    }

    #[test]
    fn appends_language_when_options_txt_has_no_lang_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("options.txt");
        std::fs::write(&path, "fov:0.5\nrenderDistance:12").unwrap();
        assert!(ensure_default_game_language(dir.path(), "zh_cn").unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "fov:0.5\nrenderDistance:12\nlang:zh_cn\n");
    }

    #[test]
    fn syncs_legacy_resources_into_isolated_instance_dir() {
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("resources");
        let inst = dir.path().join("instances/beta/resources");
        std::fs::create_dir_all(shared.join("sound3/step")).unwrap();
        std::fs::write(shared.join("sound3/step/grass1.ogg"), b"ogg-bytes").unwrap();
        sync_instance_resources(&shared, &inst).unwrap();
        assert_eq!(
            std::fs::read(inst.join("sound3/step/grass1.ogg")).unwrap(),
            b"ogg-bytes"
        );
    }

    #[test]
    fn offline_grace_redact_output_preserves_zeroes_in_logs() {
        let authority = lumi_auth::LaunchAuthority::default();
        let uuid = uuid::Uuid::parse_str("54f2906a-88dd-444e-bcb3-c68132a30a57").unwrap();
        let account = authority
            .authorize_offline_grace(authority.generation(), "Kokoa77".to_owned(), uuid)
            .unwrap();
        let prepared = PreparedLaunch::fixture(
            account,
            PathBuf::from("java"),
            Vec::new(),
            PathBuf::from("game"),
            Vec::new(),
        );
        let line = "[20:10:00] [Server thread/INFO]: Local game hosted on port 50120 (MC 1.20.4)";
        assert_eq!(prepared.redact_output(line), line);
    }

    #[tokio::test]
    async fn offline_grace_prepare_rejects_custom_multiplayer_game_args() {
        let dir = tempfile::tempdir().unwrap();
        let game = GameDir::new(dir.path());
        let client = lumi_net::build_client().unwrap();
        let downloader = Downloader::new(client.clone(), 1);
        let cancel = CancellationToken::new();
        let authority = lumi_auth::LaunchAuthority::default();
        let uuid = uuid::Uuid::parse_str("54f2906a-88dd-444e-bcb3-c68132a30a57").unwrap();
        let account = authority
            .authorize_offline_grace(authority.generation(), "Kokoa77".to_owned(), uuid)
            .unwrap();
        let locator = JavaLocator::for_game(game.root());

        for raw_args in [
            "--server play.example.com --port 25565",
            "--quickPlayMultiplayer=play.example.com:25565",
            "--quickPlayRealms 12345",
        ] {
            let options = LaunchOptions {
                game_args: raw_args.to_owned(),
                ..LaunchOptions::default()
            };
            let ctx = PrepareContext {
                game: &game,
                client: &client,
                downloader: &downloader,
                temp_root: dir.path(),
                cancel: &cancel,
                account: &account,
                java: &locator,
                memory: MemoryChoice::Manual(2048),
                options: &options,
                launcher_name: "Lumi",
                launcher_version: "0.13.1",
                prior_mod_inventory: None,
            };
            let err = prepare(&ctx, "1.21.1", None, |_| {}).await.unwrap_err();
            assert!(
                matches!(
                    err,
                    LaunchError::Authorization(LaunchAuthorizationError::Revoked)
                ),
                "prepare 在离线宽限下必须拦截 {raw_args}，实际：{err:?}"
            );
        }
    }
}
