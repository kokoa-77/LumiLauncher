//! 启动参数拼装（纯函数，方便测试）。
//!
//! 顺序：内存 → 编码 → version json 的 JVM 参数（或旧版本的默认参数）→ 日志配置 →
//! 用户自定义 JVM 参数 → 主类 → 游戏参数（新格式或旧格式）→ 用户自定义游戏参数。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::policy::{
    LaunchParameterError, has_multiplayer_game_args, validate_custom_game, validate_custom_jvm,
    validate_version_game, validate_version_jvm,
};
use lumi_auth::LaunchAccount;
use lumi_foundation::paths::GameDir;
use lumi_foundation::redact::Secret;
use lumi_install::InstalledVersion;
use lumi_meta::{ArgValue, Argument, Environment, VersionJson, rules_allow};

/// 拼参数需要的全部输入。
#[derive(Debug, Clone)]
pub(super) struct LaunchSpec<'a> {
    pub installed: &'a InstalledVersion,
    pub game: &'a GameDir,
    /// 游戏工作目录：不隔离时是游戏根目录，版本隔离时是 `versions/<版本号>`
    pub game_directory: PathBuf,
    /// 通过官方在线核验的游戏身份
    pub account: &'a LaunchAccount,
    pub max_memory_mb: u32,
    pub launcher_name: &'a str,
    pub launcher_version: &'a str,
    /// 自定义窗口大小，`None` 用游戏默认
    pub resolution: Option<(u32, u32)>,
    /// 启动后直接进到哪里（Quick Play，1.20 起支持）：单人存档或者多人服务器
    pub quick_play: Option<QuickPlay>,
    pub extra_jvm_args: Vec<String>,
    pub extra_game_args: Vec<String>,
}

/// 启动后直接进到哪里（Quick Play，1.20 起支持）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuickPlay {
    /// 单人存档（存档文件夹名）
    World(String),
    /// 多人服务器（地址，可以带端口）
    Server(String),
}

impl QuickPlay {
    fn world(&self) -> Option<&str> {
        match self {
            QuickPlay::World(folder) => Some(folder),
            QuickPlay::Server(_) => None,
        }
    }

    fn server(&self) -> Option<&str> {
        match self {
            QuickPlay::Server(address) => Some(address),
            QuickPlay::World(_) => None,
        }
    }
}

/// JVM 选项与游戏入口参数分开。只有 JVM 选项进入进程命令行。
#[derive(Debug, Clone)]
pub(super) struct LaunchArguments {
    pub jvm: Vec<String>,
    pub main: String,
    pub game: Secret<Vec<String>>,
}

pub(super) fn build_args(
    spec: &LaunchSpec<'_>,
    base_env: &Environment,
) -> Result<LaunchArguments, LaunchParameterError> {
    let version = &spec.installed.version;
    if spec.account.is_offline_grace()
        && (matches!(spec.quick_play, Some(QuickPlay::Server(_)))
            || has_multiplayer_game_args(&spec.extra_game_args))
    {
        return Err(LaunchParameterError::CustomGame);
    }
    validate_custom_game(&spec.extra_game_args)?;
    validate_custom_jvm(&spec.extra_jvm_args)?;
    validate_version(version, base_env, spec.resolution, spec.quick_play.as_ref())?;
    let env = launch_environment(base_env, spec.resolution, spec.quick_play.as_ref());
    let values = placeholder_values(spec);

    let mut args = vec![format!("-Xmx{}M", spec.max_memory_mb)];
    // 让游戏日志用 UTF-8 输出，避免中文 Windows 上乱码（Java 18 以前会忽略这几个参数）
    args.extend(
        [
            "-Dfile.encoding=UTF-8",
            "-Dstdout.encoding=UTF-8",
            "-Dstderr.encoding=UTF-8",
        ]
        .map(str::to_owned),
    );

    match version.arguments.as_ref().filter(|a| !a.jvm.is_empty()) {
        Some(arguments) => {
            let jar_name = spec
                .installed
                .client_jar
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            args.extend(
                expand(&arguments.jvm, &env, &values)
                    .into_iter()
                    .map(|arg| ensure_jar_ignored(arg, &jar_name)),
            );
            // 1.8.9–1.12.2 外部/第三方版本清单有时只在 `arguments.jvm` 中追加少量参数
            // （如 `-Dfml.ignoreInvalidMinecraftCertificates=true`），未写 `-Djava.library.path`
            // 或 `-cp ${classpath}`；此处自动补齐，防止 LWJGL 2 本地库与类路径缺失。
            if !args
                .iter()
                .any(|arg| arg.starts_with("-Djava.library.path="))
            {
                args.push(substitute(
                    "-Djava.library.path=${natives_directory}",
                    &values,
                ));
            }
            let has_classpath = args.iter().any(|arg| {
                matches!(arg.as_str(), "-cp" | "-classpath" | "--class-path")
                    || arg.starts_with("--class-path=")
            });
            if !has_classpath {
                args.push("-cp".to_owned());
                args.push(substitute("${classpath}", &values));
            }
        }
        None => {
            // 1.12.2 及以前的版本没有 JVM 参数列表，用官方启动器的默认值
            for token in [
                "-Djava.library.path=${natives_directory}",
                "-cp",
                "${classpath}",
            ] {
                args.push(substitute(token, &values));
            }
        }
    }

    if let (Some(logging), Some(path)) = (
        version.logging.as_ref().and_then(|l| l.client.as_ref()),
        spec.installed.log_config.as_ref(),
    ) {
        let mut log_values = values.clone();
        log_values.insert("path", path.to_string_lossy().into_owned());
        args.push(substitute(&logging.argument, &log_values));
    }

    args.extend(spec.extra_jvm_args.iter().cloned());
    // macOS 运行 LWJGL / GLFW 强制要求主线程启动，老版本或自定义加载器清单缺失时自动补全
    if base_env.os_name == "osx" && !args.iter().any(|arg| arg == "-XstartOnFirstThread") {
        args.push("-XstartOnFirstThread".to_owned());
    }
    // Windows 规避 Intel 核显驱动历史崩溃（MCL-767）：仅在用户与版本清单均未指定 HeapDumpPath 时补全
    if base_env.os_name == "windows" && !args.iter().any(|arg| arg.starts_with("-XX:HeapDumpPath="))
    {
        args.push(
            "-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance_javaw.exe_minecraft.exe.heapdump"
                .to_owned(),
        );
    }
    // Linux 运行 LWJGL 2 老版本且缺少 xrandr 时禁用 xrandr 查询，避免 Wayland / 精简环境黑屏闪退
    if base_env.os_name == "linux"
        && version
            .libraries
            .iter()
            .any(|lib| lib.name.starts_with("org.lwjgl.lwjgl:"))
        && !args
            .iter()
            .any(|arg| arg.starts_with("-DLWJGL_DISABLE_XRANDR="))
        && !has_executable_in_path("xrandr")
    {
        args.push("-DLWJGL_DISABLE_XRANDR=true".to_owned());
    }
    let token = spec.account.token();
    // 离线宽限使用不含敏感凭据的占位令牌 `"0"`，避免与 `-Xmx4096M` / 版本号等正常 JVM 参数中的字符 `'0'` 误撞；
    // `policy::validate_version_jvm` 依然严格禁止 JVM 参数出现 `${auth_access_token}` / `${auth_session}`。
    if token.is_empty()
        || (!spec.account.is_offline_grace() && args.iter().any(|arg| arg.contains(token)))
    {
        return Err(LaunchParameterError::Version);
    }

    let mut game = Vec::new();
    for raw in version_game_args(version, &env) {
        let expanded = substitute(raw, &values);
        if super::policy::protected_game_arg(&expanded) && !super::policy::protected_game_arg(raw) {
            return Err(LaunchParameterError::Version);
        }
        game.push(expanded);
    }
    let legacy = version.arguments.as_ref().is_none_or(|a| a.game.is_empty());
    if legacy && let Some((width, height)) = spec.resolution {
        game.extend([
            "--width".into(),
            width.to_string(),
            "--height".into(),
            height.to_string(),
        ]);
    }
    // 1.7.2–1.19.4（含仅含现代 arguments.game 但无 Quick Play 规则的 1.13–1.19.4）改走 `--server` + `--port`
    if let Some(QuickPlay::Server(address)) = &spec.quick_play
        && !game
            .iter()
            .any(|arg| arg == "--quickPlayMultiplayer" || arg == "--server")
        && let Some((host, port)) = parse_server_host_port(address)
    {
        game.extend(["--server".into(), host, "--port".into(), port.to_string()]);
    }

    game.extend(spec.extra_game_args.iter().cloned());
    Ok(LaunchArguments {
        jvm: args,
        main: version.main_class.clone().unwrap_or_default(),
        game: Secret::new(game),
    })
}

/// 在安装文件前检查实际启用的版本参数，防止挂入版本带入自定义认证配置。
pub(super) fn validate_version(
    version: &VersionJson,
    base_env: &Environment,
    resolution: Option<(u32, u32)>,
    quick_play: Option<&QuickPlay>,
) -> Result<(), LaunchParameterError> {
    let valid_main_class = version.main_class.as_deref().is_some_and(|name| {
        name.split('.').all(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        })
    });
    if !valid_main_class {
        return Err(LaunchParameterError::Version);
    }
    let env = launch_environment(base_env, resolution, quick_play);
    if let Some(arguments) = &version.arguments {
        validate_version_jvm(active_args(&arguments.jvm, &env).into_iter())?;
    }
    if let Some(logging) = version.logging.as_ref().and_then(|l| l.client.as_ref()) {
        validate_version_jvm(std::iter::once(logging.argument.as_str()))?;
    }
    validate_version_game(&version_game_args(version, &env))
}

fn version_game_args<'a>(version: &'a VersionJson, env: &Environment) -> Vec<&'a str> {
    let modern = version
        .arguments
        .as_ref()
        .filter(|a| !a.game.is_empty())
        .map(|arguments| active_args(&arguments.game, env));
    let legacy: Vec<&'a str> = version
        .minecraft_arguments
        .as_deref()
        .map(|raw| raw.split_whitespace().collect())
        .unwrap_or_default();

    match modern {
        Some(args) => {
            // 1.8.9–1.12.2 组合加载器（如 Forge + LiteLoader + OptiFine）可能同时保留旧版
            // `minecraftArguments` 与只追加 `--tweakClass` 等附加项的 `arguments.game`。
            let has_identity = args.iter().any(|arg| {
                *arg == "--username"
                    || arg.starts_with("--username=")
                    || *arg == "${auth_player_name}"
            });
            if !has_identity && !legacy.is_empty() {
                let mut combined = legacy;
                combined.extend(args);
                combined
            } else {
                args
            }
        }
        None => legacy,
    }
}

/// NeoForge / 新版 Forge 用 `-DignoreList=` 让引导器跳过原版 jar（按文件名匹配）。
/// 它写的是 `${version_name}.jar`，前提是原版 jar 被复制成了 `versions/<加载器版本>/<加载器版本>.jar`；
/// 我们直接用 `versions/1.21.1/1.21.1.jar`，不复制，所以要把真实文件名补进去，否则原版类会被重复加载。
fn ensure_jar_ignored(arg: String, jar_name: &str) -> String {
    match arg.strip_prefix("-DignoreList=") {
        Some(list) if !jar_name.is_empty() && !list.split(',').any(|item| item == jar_name) => {
            format!("{arg},{jar_name}")
        }
        _ => arg,
    }
}

/// 规则判定用的环境：在系统信息上加上启动器开启的功能。
fn launch_environment(
    base: &Environment,
    resolution: Option<(u32, u32)>,
    quick_play: Option<&QuickPlay>,
) -> Environment {
    base.clone()
        .with_feature("is_demo_user", false)
        .with_feature("has_custom_resolution", resolution.is_some())
        .with_feature("has_quick_plays_support", false)
        .with_feature(
            "is_quick_play_singleplayer",
            quick_play.and_then(QuickPlay::world).is_some(),
        )
        .with_feature(
            "is_quick_play_multiplayer",
            quick_play.and_then(QuickPlay::server).is_some(),
        )
        .with_feature("is_quick_play_realms", false)
}

fn expand(
    arguments: &[Argument],
    env: &Environment,
    values: &HashMap<&str, String>,
) -> Vec<String> {
    active_args(arguments, env)
        .into_iter()
        .map(|token| substitute(token, values))
        .collect()
}

fn active_args<'a>(arguments: &'a [Argument], env: &Environment) -> Vec<&'a str> {
    let mut out = Vec::new();
    for argument in arguments {
        match argument {
            Argument::Plain(token) => out.push(token.as_str()),
            Argument::Conditional { rules, value } => {
                if rules_allow(Some(rules), env) {
                    out.extend(value_tokens(value).map(String::as_str));
                }
            }
        }
    }
    out
}

fn value_tokens(value: &ArgValue) -> impl Iterator<Item = &String> {
    value.values().iter()
}

/// 将服务器地址解析为 `(主机名, 端口)`；默认 25565，拒绝空白、控制字符、`-` 开头和 0 端口。
fn parse_server_host_port(address: &str) -> Option<(String, u16)> {
    let trimmed = address.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    if let Some(after_open) = trimmed.strip_prefix('[') {
        let (host, rest) = after_open.split_once(']')?;
        host.parse::<std::net::Ipv6Addr>().ok()?;
        let port = match rest {
            "" => 25565,
            tail => tail
                .strip_prefix(':')?
                .parse::<u16>()
                .ok()
                .filter(|&p| p > 0)?,
        };
        return Some((host.to_owned(), port));
    }
    if trimmed.parse::<std::net::Ipv6Addr>().is_ok() {
        return Some((trimmed.to_owned(), 25565));
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        if host.is_empty() || host.contains(':') || host.starts_with('-') {
            return None;
        }
        let port = port_str.parse::<u16>().ok().filter(|&p| p > 0)?;
        return Some((host.to_owned(), port));
    }
    Some((trimmed.to_owned(), 25565))
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn has_executable_in_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

fn placeholder_values(spec: &LaunchSpec<'_>) -> HashMap<&'static str, String> {
    let installed = spec.installed;
    let separator = if cfg!(windows) { ";" } else { ":" };
    let classpath = installed
        .classpath
        .iter()
        .map(|p| path_string(p))
        .collect::<Vec<_>>()
        .join(separator);
    let uuid = spec.account.uuid().simple().to_string();
    let assets_root = path_string(&spec.game.assets());
    let game_assets = installed
        .legacy_assets_dir
        .as_ref()
        .map_or_else(|| assets_root.clone(), |p| path_string(p));
    let (width, height) = spec.resolution.unwrap_or((854, 480));

    HashMap::from([
        ("auth_player_name", spec.account.name().to_owned()),
        ("auth_uuid", uuid.clone()),
        ("auth_access_token", spec.account.token().to_owned()),
        (
            "auth_session",
            format!("token:{}:{uuid}", spec.account.token()),
        ),
        ("auth_xuid", "0".to_owned()),
        ("clientid", String::new()),
        ("user_type", "msa".to_owned()),
        ("user_properties", "{}".to_owned()),
        ("profile_properties", "{}".to_owned()),
        ("version_name", installed.version.id.clone()),
        ("version_type", spec.launcher_name.to_owned()),
        ("game_directory", path_string(&spec.game_directory)),
        ("assets_root", assets_root),
        (
            "assets_index_name",
            installed.asset_index_id.clone().unwrap_or_default(),
        ),
        ("game_assets", game_assets),
        ("natives_directory", path_string(&installed.natives_dir)),
        ("library_directory", path_string(&spec.game.libraries())),
        ("classpath_separator", separator.to_owned()),
        ("classpath", classpath),
        ("primary_jar", path_string(&installed.client_jar)),
        ("launcher_name", spec.launcher_name.to_owned()),
        ("launcher_version", spec.launcher_version.to_owned()),
        ("resolution_width", width.to_string()),
        ("resolution_height", height.to_string()),
        ("quickPlayPath", String::new()),
        (
            "quickPlaySingleplayer",
            spec.quick_play
                .as_ref()
                .and_then(QuickPlay::world)
                .unwrap_or_default()
                .to_owned(),
        ),
        (
            "quickPlayMultiplayer",
            spec.quick_play
                .as_ref()
                .and_then(QuickPlay::server)
                .unwrap_or_default()
                .to_owned(),
        ),
        ("quickPlayRealms", String::new()),
    ])
}

/// 把 `${名字}` 替换成对应的值；不认识的占位符原样保留并记日志。
fn substitute(token: &str, values: &HashMap<&str, String>) -> String {
    let mut out = String::with_capacity(token.len());
    let mut rest = token;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find('}') {
            Some(end) => {
                let key = &after[..end];
                match values.get(key) {
                    Some(value) => out.push_str(value),
                    None => {
                        tracing::warn!(placeholder = key, "启动参数里有不认识的占位符");
                        out.push_str(&rest[start..start + 2 + end + 1]);
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use std::time::{Duration, Instant};

    use lumi_auth::LaunchAuthority;
    use lumi_meta::VersionJson;

    fn windows() -> Environment {
        Environment {
            os_name: "windows".into(),
            os_arch: "x86_64".into(),
            os_version: "10.0".into(),
            features: BTreeMap::new(),
        }
    }

    fn installed() -> InstalledVersion {
        let version =
            VersionJson::parse("1.21.1", include_bytes!("../tests/fixtures/1.21.1.json")).unwrap();
        InstalledVersion {
            asset_index_id: Some("17".into()),
            version,
            classpath: vec![
                PathBuf::from("D:/mc/libraries/a.jar"),
                PathBuf::from("D:/mc/versions/1.21.1/1.21.1.jar"),
            ],
            client_jar: PathBuf::from("D:/mc/versions/1.21.1/1.21.1.jar"),
            natives_dir: PathBuf::from("D:/mc/versions/1.21.1/natives-windows-x86_64"),
            legacy_assets_dir: None,
            map_to_resources: false,
            log_config: Some(PathBuf::from("D:/mc/assets/log_configs/client-1.12.xml")),
            classpath_summary: Default::default(),
        }
    }

    fn build(world: Option<&str>, resolution: Option<(u32, u32)>) -> Vec<String> {
        build_quick(world.map(|w| QuickPlay::World(w.to_owned())), resolution)
    }

    fn build_quick(quick_play: Option<QuickPlay>, resolution: Option<(u32, u32)>) -> Vec<String> {
        let installed = installed();
        let game = GameDir::new("D:/mc");
        let account = LaunchAccount::for_test(
            &LaunchAuthority::default(),
            Instant::now() + Duration::from_secs(60),
        );
        let spec = LaunchSpec {
            installed: &installed,
            game: &game,
            game_directory: PathBuf::from("D:/mc"),
            account: &account,
            max_memory_mb: 2048,
            launcher_name: "Lumi",
            launcher_version: "0.1.0",
            resolution,
            quick_play,
            extra_jvm_args: vec![],
            extra_game_args: vec![],
        };
        let LaunchArguments {
            mut jvm,
            main,
            game,
        } = build_args(&spec, &windows()).unwrap();
        jvm.push(main);
        jvm.extend(game.expose().iter().cloned());
        jvm
    }

    fn value_after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    }

    #[test]
    fn real_1_21_1_arguments_are_complete() {
        let args = build(None, None);
        let unresolved: Vec<&String> = args.iter().filter(|a| a.contains("${")).collect();
        assert!(
            unresolved.is_empty(),
            "不能留下没替换的占位符：{unresolved:?}"
        );

        assert_eq!(args[0], "-Xmx2048M");
        let main = args
            .iter()
            .position(|a| a == "net.minecraft.client.main.Main")
            .expect("要有主类");
        let cp = args.iter().position(|a| a == "-cp").expect("要有 -cp");
        assert!(cp < main, "classpath 必须在主类之前");
        assert!(args[cp + 1].contains("a.jar;") && args[cp + 1].ends_with("1.21.1.jar"));

        assert_eq!(value_after(&args, "--username"), Some("Steve"));
        assert_eq!(value_after(&args, "--version"), Some("1.21.1"));
        assert_eq!(value_after(&args, "--assetIndex"), Some("17"));
        assert_eq!(
            value_after(&args, "--uuid"),
            Some("00000000000000000000000000000007")
        );
        assert_eq!(value_after(&args, "--userType"), Some("msa"));
        assert!(
            args.iter()
                .any(|a| a == "-Dlog4j.configurationFile=D:/mc/assets/log_configs/client-1.12.xml")
        );
        assert!(
            args.iter()
                .any(|a| a.starts_with("-Djava.library.path=")
                    && a.contains("natives-windows-x86_64"))
        );
    }

    #[test]
    fn rejects_custom_duplicate_identity_and_replacement_jvm() {
        let installed = installed();
        let game = GameDir::new("D:/mc");
        let account = LaunchAccount::for_test(
            &LaunchAuthority::default(),
            Instant::now() + Duration::from_secs(60),
        );
        let mut spec = LaunchSpec {
            installed: &installed,
            game: &game,
            game_directory: PathBuf::from("D:/mc"),
            account: &account,
            max_memory_mb: 2048,
            launcher_name: "Lumi",
            launcher_version: "0.1.0",
            resolution: None,
            quick_play: None,
            extra_jvm_args: vec![],
            extra_game_args: vec!["--username=Other".to_owned()],
        };
        assert_eq!(
            build_args(&spec, &windows()).unwrap_err(),
            LaunchParameterError::CustomGame
        );
        spec.extra_game_args.clear();
        spec.extra_jvm_args
            .push("-javaagent:alternate.jar".to_owned());
        assert_eq!(
            build_args(&spec, &windows()).unwrap_err(),
            LaunchParameterError::CustomJvm
        );
    }

    #[test]
    fn actual_game_args_use_the_verified_token() {
        let args = build(None, None);
        assert_eq!(
            value_after(&args, "--accessToken"),
            Some("fixture-game-token")
        );
        assert_eq!(value_after(&args, "--userType"), Some("msa"));
    }
    #[test]
    fn older_game_uses_a_legacy_session_derived_from_the_verified_token() {
        let mut installed = installed();
        installed.version.arguments = None;
        installed.version.minecraft_arguments = Some(
            "--username ${auth_player_name} --session ${auth_session} --version ${version_name}"
                .into(),
        );
        let game = GameDir::new("D:/mc");
        let account = LaunchAccount::for_test(
            &LaunchAuthority::default(),
            Instant::now() + Duration::from_secs(60),
        );
        let spec = LaunchSpec {
            installed: &installed,
            game: &game,
            game_directory: game.root().into(),
            account: &account,
            max_memory_mb: 2048,
            launcher_name: "Lumi",
            launcher_version: "0.1.0",
            resolution: None,
            quick_play: None,
            extra_jvm_args: vec![],
            extra_game_args: vec![],
        };
        let launch = build_args(&spec, &windows()).unwrap();
        let args = launch.game.expose();
        assert_eq!(value_after(args, "--username"), Some("Steve"));
        assert_eq!(
            value_after(args, "--session"),
            Some("token:fixture-game-token:00000000000000000000000000000007"),
        );
    }
    #[test]
    fn os_specific_and_optional_arguments_are_filtered() {
        let args = build(None, None);
        assert!(
            !args.iter().any(|a| a == "-XstartOnFirstThread"),
            "这是 macOS 专用的"
        );
        assert!(
            args.iter().any(|a| a.starts_with("-XX:HeapDumpPath=")),
            "这是 Windows 专用的，应该有"
        );
        assert!(!args.iter().any(|a| a == "--demo"));
        assert!(!args.iter().any(|a| a == "--width"), "没设窗口大小就不加");
        assert!(!args.iter().any(|a| a.starts_with("--quickPlay")));
    }

    #[test]
    fn quick_play_and_resolution_are_added_when_requested() {
        let args = build(Some("新的世界"), Some((1280, 720)));
        assert_eq!(
            value_after(&args, "--quickPlaySingleplayer"),
            Some("新的世界")
        );
        assert_eq!(value_after(&args, "--width"), Some("1280"));
        assert_eq!(value_after(&args, "--height"), Some("720"));
    }

    #[test]
    fn quick_play_can_join_a_server_instead() {
        let args = build_quick(
            Some(QuickPlay::Server("play.example.com:25566".into())),
            None,
        );
        assert_eq!(
            value_after(&args, "--quickPlayMultiplayer"),
            Some("play.example.com:25566")
        );
        assert!(!args.iter().any(|a| a == "--quickPlaySingleplayer"));
        // 不直达时两个都不带
        let plain = build(None, None);
        assert!(!plain.iter().any(|a| a.starts_with("--quickPlay")));
    }

    #[test]
    fn neoforge_ignore_list_gets_the_real_client_jar_name() {
        let arg = "-DignoreList=client-extra,neoforge-21.1.265.jar".to_owned();
        assert_eq!(
            ensure_jar_ignored(arg, "1.21.1.jar"),
            "-DignoreList=client-extra,neoforge-21.1.265.jar,1.21.1.jar"
        );
        let already = "-DignoreList=client-extra,1.21.1.jar".to_owned();
        assert_eq!(ensure_jar_ignored(already.clone(), "1.21.1.jar"), already);
        assert_eq!(
            ensure_jar_ignored("-Xss2M".to_owned(), "1.21.1.jar"),
            "-Xss2M"
        );
    }

    #[test]
    fn macos_always_receives_start_on_first_thread() {
        let mut installed = installed();
        if let Some(args) = installed.version.arguments.as_mut() {
            args.jvm.clear();
        }
        let game = GameDir::new("D:/mc");
        let account = LaunchAccount::for_test(
            &LaunchAuthority::default(),
            Instant::now() + Duration::from_secs(60),
        );
        let spec = LaunchSpec {
            installed: &installed,
            game: &game,
            game_directory: PathBuf::from("D:/mc/instances/mac"),
            account: &account,
            max_memory_mb: 2048,
            launcher_name: "Lumi",
            launcher_version: "1.0.0",
            resolution: None,
            quick_play: None,
            extra_jvm_args: Vec::new(),
            extra_game_args: Vec::new(),
        };
        let mac_env = Environment {
            os_name: "osx".into(),
            os_arch: "arm64".into(),
            os_version: "15.0".into(),
            features: BTreeMap::new(),
        };
        let built = build_args(&spec, &mac_env).unwrap();
        assert!(built.jvm.iter().any(|a| a == "-XstartOnFirstThread"));
    }

    #[test]
    fn partial_jvm_arguments_still_include_natives_and_classpath() {
        let mut installed = installed();
        installed.version.arguments = Some(lumi_meta::Arguments {
            game: vec![
                Argument::Plain("--username".into()),
                Argument::Plain("${auth_player_name}".into()),
                Argument::Plain("--uuid".into()),
                Argument::Plain("${auth_uuid}".into()),
                Argument::Plain("--accessToken".into()),
                Argument::Plain("${auth_access_token}".into()),
            ],
            jvm: vec![Argument::Plain(
                "-Dfml.ignoreInvalidMinecraftCertificates=true".into(),
            )],
        });
        let game = GameDir::new("D:/mc");
        let account = LaunchAccount::for_test(
            &LaunchAuthority::default(),
            Instant::now() + Duration::from_secs(60),
        );
        let spec = LaunchSpec {
            installed: &installed,
            game: &game,
            game_directory: PathBuf::from("D:/mc/instances/legacy-1.8.9"),
            account: &account,
            max_memory_mb: 2048,
            launcher_name: "Lumi",
            launcher_version: "0.10.2",
            resolution: None,
            quick_play: None,
            extra_jvm_args: Vec::new(),
            extra_game_args: Vec::new(),
        };
        let built = build_args(&spec, &windows()).unwrap();
        assert!(
            built
                .jvm
                .iter()
                .any(|a| a == "-Dfml.ignoreInvalidMinecraftCertificates=true")
        );
        assert!(
            built
                .jvm
                .iter()
                .any(|a| a.starts_with("-Djava.library.path=")),
            "部分 arguments.jvm 缺少 java.library.path 时应自动补齐"
        );
        assert!(
            built.jvm.iter().any(|a| a == "-cp"),
            "部分 arguments.jvm 缺少 -cp 时应自动补齐"
        );
    }

    #[test]
    fn substitutes_multiple_and_unknown_placeholders() {
        let values = HashMap::from([("a", "1".to_owned()), ("b", "2".to_owned())]);
        assert_eq!(substitute("x${a}-${b}y", &values), "x1-2y");
        assert_eq!(substitute("${unknown}", &values), "${unknown}");
        assert_eq!(substitute("broken ${a", &values), "broken ${a");
        assert_eq!(substitute("plain", &values), "plain");
    }

    #[test]
    fn legacy_and_pre_1_20_server_quick_play_injects_server_and_port() {
        // 1.12.2 旧版 minecraftArguments 注入 `--server` + `--port`
        let mut legacy = installed();
        legacy.version.arguments = None;
        legacy.version.minecraft_arguments =
            Some("--username ${auth_player_name} --session ${auth_session}".into());
        let game = GameDir::new("D:/mc");
        let account = LaunchAccount::for_test(
            &LaunchAuthority::default(),
            Instant::now() + Duration::from_secs(60),
        );
        let spec_legacy = LaunchSpec {
            installed: &legacy,
            game: &game,
            game_directory: PathBuf::from("D:/mc/instances/1.12.2"),
            account: &account,
            max_memory_mb: 2048,
            launcher_name: "Lumi",
            launcher_version: "0.10.2",
            resolution: None,
            quick_play: Some(QuickPlay::Server("127.0.0.1:45678".into())),
            extra_jvm_args: vec![],
            extra_game_args: vec![],
        };
        let built_legacy = build_args(&spec_legacy, &windows()).unwrap();
        let legacy_game = built_legacy.game.expose();
        assert_eq!(value_after(legacy_game, "--server"), Some("127.0.0.1"));
        assert_eq!(value_after(legacy_game, "--port"), Some("45678"));
        assert!(!legacy_game.iter().any(|a| a == "--quickPlayMultiplayer"));

        // 1.16.5 / 1.19.4 现代 arguments.game 但无 is_quick_play_multiplayer 规则同样走 `--server/--port`
        let mut mid = installed();
        mid.version.arguments = Some(lumi_meta::Arguments {
            game: vec![
                Argument::Plain("--username".into()),
                Argument::Plain("${auth_player_name}".into()),
                Argument::Plain("--uuid".into()),
                Argument::Plain("${auth_uuid}".into()),
                Argument::Plain("--accessToken".into()),
                Argument::Plain("${auth_access_token}".into()),
            ],
            jvm: vec![],
        });
        let spec_mid = LaunchSpec {
            installed: &mid,
            quick_play: Some(QuickPlay::Server("play.example.com".into())),
            ..spec_legacy.clone()
        };
        let built_mid = build_args(&spec_mid, &windows()).unwrap();
        let mid_game = built_mid.game.expose();
        assert_eq!(value_after(mid_game, "--server"), Some("play.example.com"));
        assert_eq!(value_after(mid_game, "--port"), Some("25565"));

        // 1.20+ 已有 `--quickPlayMultiplayer` 时绝不重复追加 `--server`
        let modern_args = build_quick(Some(QuickPlay::Server("[::1]:25570".into())), None);
        assert_eq!(
            value_after(&modern_args, "--quickPlayMultiplayer"),
            Some("[::1]:25570")
        );
        assert!(!modern_args.iter().any(|a| a == "--server"));
    }

    #[test]
    fn parse_server_host_port_handles_ipv6_and_rejects_malformed() {
        assert_eq!(
            parse_server_host_port("[::1]:25570"),
            Some(("::1".to_owned(), 25570))
        );
        assert_eq!(
            parse_server_host_port("  [::1] "),
            Some(("::1".to_owned(), 25565))
        );
        assert_eq!(
            parse_server_host_port("::1"),
            Some(("::1".to_owned(), 25565))
        );
        for bad in [
            "",
            "   ",
            "-evil.example.com",
            "127.0.0.1 --username=Bob",
            "127.0.0.1:0",
            "127.0.0.1:99999",
            ":25565",
        ] {
            assert_eq!(parse_server_host_port(bad), None, "{bad}");
        }
    }

    #[test]
    fn offline_grace_builds_valid_args_and_preserves_security_boundaries() {
        let installed = installed();
        let game = GameDir::new("D:/mc");
        let authority = LaunchAuthority::default();
        let uuid = uuid::Uuid::parse_str("54f2906a-88dd-444e-bcb3-c68132a30a57").unwrap();
        let account = authority
            .authorize_offline_grace(authority.generation(), "Kokoa77".to_owned(), uuid)
            .unwrap();

        // 单人启动正常生成参数，使用已验证的 name/uuid 与占位 token "0"（不被 -Xmx4096M 中的 '0' 误拒）
        let spec = LaunchSpec {
            installed: &installed,
            game: &game,
            game_directory: PathBuf::from("D:/mc"),
            account: &account,
            max_memory_mb: 4096,
            launcher_name: "Lumi",
            launcher_version: "0.13.1",
            resolution: None,
            quick_play: Some(QuickPlay::World("SingleWorld".to_owned())),
            extra_jvm_args: vec![],
            extra_game_args: vec![],
        };
        let built = build_args(&spec, &windows()).unwrap();
        let game_args = built.game.expose();
        assert_eq!(value_after(game_args, "--username"), Some("Kokoa77"));
        assert_eq!(
            value_after(game_args, "--uuid"),
            Some("54f2906a88dd444ebcb3c68132a30a57")
        );
        assert_eq!(value_after(game_args, "--accessToken"), Some("0"));
        assert_eq!(
            value_after(game_args, "--quickPlaySingleplayer"),
            Some("SingleWorld")
        );

        // 离线宽限绝不允许直连多人服务器（含 QuickPlay::Server 与自定义游戏参数 --server/--quickPlayMultiplayer/--quickPlayRealms）
        let mut server_spec = spec.clone();
        server_spec.quick_play = Some(QuickPlay::Server("play.example.com".to_owned()));
        assert_eq!(
            build_args(&server_spec, &windows()).unwrap_err(),
            LaunchParameterError::CustomGame
        );
        for custom_mp in [
            vec!["--server".to_owned(), "play.example.com".to_owned()],
            vec!["--server=play.example.com".to_owned()],
            vec![
                "--quickPlayMultiplayer".to_owned(),
                "1.2.3.4:25565".to_owned(),
            ],
            vec!["-quickplaymultiplayer=play.example.com".to_owned()],
            vec!["--quickPlayRealms".to_owned(), "12345".to_owned()],
            vec!["--quickplayrealms=12345".to_owned()],
        ] {
            let mut mp_spec = spec.clone();
            mp_spec.quick_play = None;
            mp_spec.extra_game_args = custom_mp.clone();
            assert_eq!(
                build_args(&mp_spec, &windows()).unwrap_err(),
                LaunchParameterError::CustomGame,
                "离线宽限必须拦截自定义多人参数 {custom_mp:?}"
            );
        }

        // 依然严格拦截自定义身份覆盖与自定义认证 JVM 参数
        let mut spoof_spec = spec.clone();
        spoof_spec.extra_game_args = vec!["--username=Fake".to_owned()];
        assert_eq!(
            build_args(&spoof_spec, &windows()).unwrap_err(),
            LaunchParameterError::CustomGame
        );
        let mut authlib_spec = spec;
        authlib_spec.extra_jvm_args = vec!["-javaagent:authlib-injector.jar".to_owned()];
        assert_eq!(
            build_args(&authlib_spec, &windows()).unwrap_err(),
            LaunchParameterError::CustomJvm
        );
    }
}
