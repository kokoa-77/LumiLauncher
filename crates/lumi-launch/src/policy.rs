//! JVM 和游戏参数的边界。只有版本描述可以设置加载器自己的类路径。

use lumi_foundation::config::EnvVar;

pub(super) const JAVA_OPTION_ENV: &[&str] = &[
    "JAVA_TOOL_OPTIONS",
    "_JAVA_OPTIONS",
    "JDK_JAVA_OPTIONS",
    "IBM_JAVA_OPTIONS",
    "OPENJ9_JAVA_OPTIONS",
];

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LaunchParameterError {
    #[error("自定义游戏参数不能修改登录账户或游戏会话，请检查此实例的启动设置")]
    CustomGame,
    #[error("自定义 JVM 参数会加载代理或改写启动方式，请检查此实例的启动设置")]
    CustomJvm,
    #[error("启动环境变量不能注入 JVM 参数，请检查此实例的启动设置")]
    Environment,
    #[error("此实例的版本参数与 Microsoft 登录不兼容，请检查版本或加载器")]
    Version,
}

const GAME_IDENTITY: &[(&str, &str)] = &[
    ("--username", "${auth_player_name}"),
    ("--uuid", "${auth_uuid}"),
    ("--accessToken", "${auth_access_token}"),
    ("--session", "${auth_session}"),
    ("--userType", "${user_type}"),
    ("--userProperties", "${user_properties}"),
    ("--profileProperties", "${profile_properties}"),
    ("--xuid", "${auth_xuid}"),
    ("--clientId", "${clientid}"),
];

pub(super) fn protected_game_arg(arg: &str) -> bool {
    let start = arg.trim_start();
    if !start.starts_with('-') {
        return false;
    }
    let name = start
        .trim_start_matches('-')
        .split(|c: char| c == '=' || c.is_whitespace())
        .next()
        .unwrap_or_default();
    name.is_empty()
        || name.eq_ignore_ascii_case("demo")
        || GAME_IDENTITY
            .iter()
            .any(|(key, _)| key[2..].eq_ignore_ascii_case(name))
}

pub(super) fn validate_custom_game(args: &[String]) -> Result<(), LaunchParameterError> {
    if args.iter().any(|arg| protected_game_arg(arg)) {
        Err(LaunchParameterError::CustomGame)
    } else {
        Ok(())
    }
}

/// 判断自定义游戏参数是否包含直连多人服务器或 Realms 的参数
/// （`--server`、`--quickPlayMultiplayer`、`--quickPlayRealms`，兼容单短横、大小写与 `=value`）。
pub fn has_multiplayer_game_args(args: &[String]) -> bool {
    args.iter().any(|arg| {
        let trimmed = arg.trim_start();
        if !trimmed.starts_with('-') {
            return false;
        }
        let name = trimmed
            .trim_start_matches('-')
            .split(|c: char| c == '=' || c.is_whitespace())
            .next()
            .unwrap_or_default();
        name.eq_ignore_ascii_case("server")
            || name.eq_ignore_ascii_case("quickPlayMultiplayer")
            || name.eq_ignore_ascii_case("quickPlayRealms")
    })
}

pub(super) fn validate_version_game(args: &[&str]) -> Result<(), LaunchParameterError> {
    // 1.6 以前与 Beta/Alpha 远古版本（如 b1.7.3、a1.2.6、rd-132211）使用位置认证前缀：
    // `<玩家名> <会话令牌> [--gameDir ... --assetsDir ...]`。
    // 放行时严格要求前两项恰好为 `${auth_player_name}` 与 `${auth_session}`，
    // 且后续参数不得夹带身份覆盖或额外会话占位符。
    let positional_legacy =
        args.len() >= 2 && args[0] == "${auth_player_name}" && args[1] == "${auth_session}";
    let mut seen = std::collections::HashSet::new();
    let mut iter = args
        .iter()
        .copied()
        .skip(if positional_legacy { 2 } else { 0 });
    while let Some(arg) = iter.next() {
        if !protected_game_arg(arg) {
            if contains_session_placeholder(arg)
                || (positional_legacy && contains_identity_placeholder(arg))
            {
                return Err(LaunchParameterError::Version);
            }
            continue;
        }
        if positional_legacy {
            return Err(LaunchParameterError::Version);
        }
        let (key, inline) = match arg.split_once('=') {
            Some((key, value)) => (key, Some(value)),
            None => (arg, None),
        };
        let Some((_, expected)) = GAME_IDENTITY.iter().find(|(flag, _)| *flag == key) else {
            tracing::warn!(flag = key, "版本游戏参数包含未授权的身份选项");
            return Err(LaunchParameterError::Version);
        };
        let actual = inline.or_else(|| iter.next());
        let allowed_value = actual == Some(*expected)
            || (key == "--userProperties" && actual == Some("{}"))
            || (key == "--userType"
                && actual.is_some_and(|v| matches!(v, "legacy" | "mojang" | "msa")));
        if !seen.insert(key) || !allowed_value {
            tracing::warn!(flag = key, "版本游戏参数中的身份字段重复或取值不合规");
            return Err(LaunchParameterError::Version);
        }
    }

    let valid = positional_legacy
        || (seen.contains("--username")
            && (seen.contains("--session")
                || (seen.contains("--accessToken") && seen.contains("--uuid"))));
    if valid {
        Ok(())
    } else {
        tracing::warn!("版本游戏参数缺少必需的官方登录占位符");
        Err(LaunchParameterError::Version)
    }
}

fn contains_identity_placeholder(arg: &str) -> bool {
    [
        "${auth_player_name}",
        "${auth_uuid}",
        "${auth_access_token}",
        "${auth_session}",
    ]
    .iter()
    .any(|placeholder| arg.contains(placeholder))
}

pub(super) fn validate_env(vars: &[EnvVar]) -> Result<(), LaunchParameterError> {
    if vars.iter().any(|var| {
        JAVA_OPTION_ENV
            .iter()
            .any(|key| var.name.trim().eq_ignore_ascii_case(key))
    }) {
        Err(LaunchParameterError::Environment)
    } else {
        Ok(())
    }
}

pub(super) fn validate_custom_jvm(args: &[String]) -> Result<(), LaunchParameterError> {
    validate_jvm(args.iter().map(String::as_str), false)
        .then_some(())
        .ok_or(LaunchParameterError::CustomJvm)
}

pub(super) fn validate_version_jvm(
    args: impl Iterator<Item = impl AsRef<str>>,
) -> Result<(), LaunchParameterError> {
    validate_jvm(args, true)
        .then_some(())
        .ok_or(LaunchParameterError::Version)
}

fn reject_jvm(flag: &str, version: bool, reason: &'static str) -> bool {
    let label = if contains_session_placeholder(flag) {
        "<redacted>"
    } else {
        flag.split('=').next().unwrap_or(flag)
    };
    tracing::warn!(flag = label, version, reason, "启动参数校验拒绝了 JVM 参数");
    false
}

fn validate_jvm(args: impl Iterator<Item = impl AsRef<str>>, version: bool) -> bool {
    let mut args = args;
    while let Some(arg) = args.next() {
        let arg = arg.as_ref();
        if contains_session_placeholder(arg) {
            return reject_jvm(arg, version, "session_placeholder");
        }
        if !arg.starts_with('-') || arg == "-" || arg == "--" {
            return reject_jvm(arg, version, "disallowed_positional_or_marker");
        }
        if let Some(prop) = arg.strip_prefix("-D") {
            if !safe_system_property(prop, version) {
                return reject_jvm(arg, version, "disallowed_system_property");
            }
            continue;
        }
        if let Some(flag) = arg.strip_prefix("-XX:") {
            let key = flag
                .trim_start_matches(['+', '-'])
                .split('=')
                .next()
                .unwrap_or_default();
            if matches!(
                key,
                "" | "Flags" | "VMOptionsFile" | "OnError" | "OnOutOfMemoryError"
            ) {
                return reject_jvm(arg, version, "disallowed_xx_option");
            }
            continue;
        }
        if arg.starts_with("-X") {
            if arg.starts_with("-Xbootclasspath")
                || arg.starts_with("-Xrun")
                || arg.starts_with("-Xoptionsfile")
                || arg == "-Xdebug"
            {
                return reject_jvm(arg, version, "disallowed_x_option");
            }
            continue;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (arg, None),
        };
        let lower_flag = flag.to_ascii_lowercase();
        if matches!(
            lower_flag.as_str(),
            "-javaagent"
                | "-agentlib"
                | "-agentpath"
                | "-jar"
                | "-m"
                | "--module"
                | "--patch-module"
                | "--upgrade-module-path"
                | "--system"
                | "--illegal-access-error"
        ) || lower_flag.starts_with("-javaagent:")
            || lower_flag.starts_with("-agentlib:")
            || lower_flag.starts_with("-agentpath:")
        {
            return reject_jvm(flag, version, "disallowed_flag");
        }
        let takes_required_value = matches!(
            flag,
            "--add-modules"
                | "--add-exports"
                | "--add-opens"
                | "--add-reads"
                | "--enable-native-access"
                | "--enable-final-field-mutation"
                | "--sun-misc-unsafe-memory-access"
                | "--illegal-native-access"
                | "--illegal-access"
                | "--limit-modules"
        ) || matches!(
            flag,
            "-cp" | "-classpath" | "--class-path" | "-p" | "--module-path"
        );
        if matches!(
            flag,
            "-cp" | "-classpath" | "--class-path" | "-p" | "--module-path"
        ) && !version
        {
            return reject_jvm(flag, version, "disallowed_custom_classpath");
        }
        if !takes_required_value {
            // 其余标准布尔/单 token JVM 参数（如 -showversion / -noverify / --enable-preview / -d64 等）
            // 直接放行；禁止以单独占位符或未知参数夹带下一行无 '-' 位置主类。
            continue;
        }
        let valid_value = |value: &str| {
            if value.trim().is_empty()
                || value.starts_with(['-', '@'])
                || contains_session_placeholder(value)
            {
                return false;
            }
            match flag {
                "--sun-misc-unsafe-memory-access" => {
                    matches!(value, "allow" | "warn" | "debug" | "deny")
                }
                "--illegal-native-access" => matches!(value, "allow" | "warn" | "deny"),
                "--illegal-access" => matches!(value, "permit" | "warn" | "debug" | "deny"),
                "-cp" | "-classpath" | "--class-path" => is_safe_loader_path_list(value, true),
                "-p" | "--module-path" => is_safe_loader_path_list(value, false),
                _ => true,
            }
        };
        if !inline.map_or_else(
            || args.next().is_some_and(|arg| valid_value(arg.as_ref())),
            valid_value,
        ) {
            return reject_jvm(flag, version, "invalid_value");
        }
    }
    true
}

fn is_safe_loader_path_list(value: &str, allow_classpath_var: bool) -> bool {
    !value.is_empty()
        && value.split("${classpath_separator}").all(|entry| {
            if entry.is_empty() {
                return false;
            }
            if allow_classpath_var && entry == "${classpath}" {
                return true;
            }
            let rel = entry.strip_prefix("${library_directory}/").unwrap_or(entry);
            is_safe_rel_path(rel)
        })
}

fn is_safe_rel_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with(['/', '\\'])
        && !path.contains(['\\', ';', ':'])
        && !path.contains("${")
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn contains_session_placeholder(arg: &str) -> bool {
    ["${auth_access_token}", "${auth_session}"]
        .iter()
        .any(|placeholder| arg.contains(placeholder))
}

fn is_allowed_version_class_loader(class_name: &str) -> bool {
    let valid_ident = !class_name.is_empty()
        && class_name.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
        });
    if !valid_ident {
        return false;
    }
    class_name == "com.gtnewhorizons.retrofuturabootstrap.RfbSystemClassLoader"
        || class_name.starts_with("com.cleanroommc.")
        || class_name.starts_with("top.outlands.foundation.")
}

fn safe_system_property(property: &str, version: bool) -> bool {
    if property
        .split('=')
        .next()
        .is_some_and(|key| key.eq_ignore_ascii_case("libraryDirectory"))
    {
        return version && property == "libraryDirectory=${library_directory}";
    }
    if let Some((raw_key, value)) = property.split_once('=')
        && raw_key.eq_ignore_ascii_case("java.system.class.loader")
    {
        return version && is_allowed_version_class_loader(value.trim());
    }
    let key = property
        .split_once('=')
        .map_or(property, |(key, _)| key)
        .to_ascii_lowercase();
    !key.is_empty()
        && !key.contains("${")
        && ![
            "authlib",
            "yggdrasil",
            "minecraft.api.",
            "minecraft.auth.",
            "minecraft.session.",
            "minecraft.authlib.",
            "jdk.module.",
        ]
        .iter()
        .any(|prefix| key.starts_with(prefix))
        && !matches!(
            key.as_str(),
            "java.system.class.loader"
                | "java.class.path"
                | "sun.boot.class.path"
                | "sun.boot.library.path"
                | "java.security.properties"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_game_flags_cannot_override_the_verified_session() {
        for arg in [
            "--username=Other",
            "-uuid",
            "--accessToken",
            "--userType",
            "--session",
            "--profileProperties",
            "--clientId",
            "--xuid",
            "--demo",
            "--",
        ] {
            assert_eq!(
                validate_custom_game(&[arg.to_owned()]),
                Err(LaunchParameterError::CustomGame),
                "{arg}"
            );
        }
        for allowed in [
            "--fullscreen",
            "-s",
            "-d",
            "--client",
            "--profile",
            "--width=1280",
        ] {
            assert!(
                validate_custom_game(&[allowed.to_owned()]).is_ok(),
                "{allowed} 不应被误杀"
            );
        }
    }

    #[test]
    fn custom_jvm_cannot_start_a_different_program_or_redirect_auth() {
        for args in [
            &["-javaagent:custom.jar"][..],
            &["-agentpath:custom.dll"],
            &["-Dminecraft.api.env=custom"],
            &["-Dauthlibinjector.yggdrasil.prefetched=data"],
            &["-Xbootclasspath/a:custom.jar"],
            &["--patch-module=minecraft=custom.jar"],
            &["-XX:VMOptionsFile=opts.txt"],
            &["@opts.txt"],
            &["-jar", "custom.jar"],
            &["com.example.Main"],
            &["-cp", "custom.jar"],
            &["--add-opens", "@opts.txt"],
        ] {
            let args: Vec<_> = args.iter().map(|s| (*s).to_owned()).collect();
            assert_eq!(
                validate_custom_jvm(&args),
                Err(LaunchParameterError::CustomJvm)
            );
        }
        let args = [
            "-Xss4M",
            "-XX:+UseZGC",
            "-Dcustom.key=custom value",
            "--add-opens",
            "java.base/java.io=ALL-UNNAMED",
        ]
        .map(str::to_owned);
        assert!(validate_custom_jvm(&args).is_ok());
    }

    #[test]
    fn java_option_environment_keys_use_windows_case_insensitive_names() {
        for key in ["java_tool_options", "_Java_Options", "JDK_JAVA_OPTIONS"] {
            let env = [EnvVar {
                name: key.to_owned(),
                value: "-Dauthlib=example".to_owned(),
            }];
            assert_eq!(validate_env(&env), Err(LaunchParameterError::Environment));
        }
        assert!(
            validate_env(&[EnvVar {
                name: "MY_JAVA_OPTIONS".to_owned(),
                value: "keep this".to_owned(),
            }])
            .is_ok()
        );
    }

    #[test]
    fn version_must_use_the_verified_identity_instead_of_hard_coded_values() {
        let valid = [
            "--username",
            "${auth_player_name}",
            "--uuid",
            "${auth_uuid}",
            "--accessToken",
            "${auth_access_token}",
        ];
        assert!(validate_version_game(&valid).is_ok());
        assert!(
            validate_version_game(&[
                "--username",
                "${auth_player_name}",
                "--session",
                "${auth_session}"
            ])
            .is_ok()
        );

        let mut duplicate = valid.to_vec();
        duplicate.extend(["--accessToken", "0"]);
        assert_eq!(
            validate_version_game(&duplicate),
            Err(LaunchParameterError::Version)
        );
        let spoofed = ["--username", "Other", "--session", "${auth_session}"];
        assert_eq!(
            validate_version_game(&spoofed),
            Err(LaunchParameterError::Version)
        );
        assert_eq!(
            validate_version_game(&["--fullscreen"]),
            Err(LaunchParameterError::Version)
        );
        // 官方 1.6 以前 / Beta / Alpha 位置认证参数
        assert!(
            validate_version_game(&[
                "${auth_player_name}",
                "${auth_session}",
                "--gameDir",
                "${game_directory}",
                "--assetsDir",
                "${game_assets}",
            ])
            .is_ok()
        );
        assert!(validate_version_game(&["${auth_player_name}", "${auth_session}"]).is_ok());
        assert_eq!(
            validate_version_game(&[
                "${auth_player_name}",
                "${auth_session}",
                "--accessToken",
                "evil",
            ]),
            Err(LaunchParameterError::Version)
        );
        assert_eq!(
            validate_version_game(&["OtherPlayer", "${auth_session}"]),
            Err(LaunchParameterError::Version)
        );
    }

    #[test]
    fn standard_loader_jvm_module_flags_work_but_alternate_auth_is_rejected() {
        let loader_args = [
            "-DlibraryDirectory=${library_directory}",
            "-cp",
            "${classpath}",
            "-p",
            "${library_directory}/loader.jar",
            "--add-modules",
            "ALL-MODULE-PATH",
            "--add-opens=java.base/java.lang=ALL-UNNAMED",
        ];
        assert!(validate_version_jvm(loader_args.into_iter()).is_ok());
        let blocked = loader_args
            .into_iter()
            .chain(["-javaagent:authlib-injector.jar"]);
        assert_eq!(
            validate_version_jvm(blocked),
            Err(LaunchParameterError::Version)
        );

        // GTNH 2.9+ lwjgl3ify 与 Cleanroom 仅在版本/补丁内精确放行，用户自定义 JVM 参数与其他类名仍拒绝
        let rfb = "-Djava.system.class.loader=com.gtnewhorizons.retrofuturabootstrap.RfbSystemClassLoader";
        let cleanroom = "-Djava.system.class.loader=top.outlands.foundation.boot.ActualClassLoader";
        assert!(
            validate_version_jvm([rfb, "--enable-native-access", "ALL-UNNAMED"].into_iter())
                .is_ok()
        );
        assert!(validate_version_jvm([cleanroom, "-showversion"].into_iter()).is_ok());
        assert!(
            validate_version_jvm(
                [
                    "-p",
                    "libraries/cpw/mods/bootstraplauncher/0.1.17/bootstraplauncher-0.1.17.jar",
                    "-cp",
                    "${classpath}${classpath_separator}libraries/extra/shim.jar"
                ]
                .into_iter()
            )
            .is_ok()
        );
        assert_eq!(
            validate_custom_jvm(&[rfb.to_owned()]),
            Err(LaunchParameterError::CustomJvm)
        );
        assert_eq!(
            validate_version_jvm(["-Djava.system.class.loader=com.example.EvilLoader"].into_iter()),
            Err(LaunchParameterError::Version)
        );
        assert_eq!(
            validate_version_jvm(["-Dsun.boot.library.path=/tmp/evil"].into_iter()),
            Err(LaunchParameterError::Version)
        );
        assert!(validate_custom_jvm(&["-showversion".to_owned(), "-noverify".to_owned()]).is_ok());
    }

    #[test]
    fn modern_java_25_and_legacy_access_flags_are_allowed_with_strict_values() {
        let mc_26_2_fabric = [
            "-XX:HeapDumpPath=MojangTricksIntelDriversForPerformance_javaw.exe_minecraft.exe.heapdump",
            "--sun-misc-unsafe-memory-access=allow",
            "--enable-native-access=ALL-UNNAMED",
            "-Djava.library.path=${natives_directory}/java",
            "-Djna.tmpdir=${natives_directory}/jna",
            "-Dorg.lwjgl.system.SharedLibraryExtractPath=${natives_directory}/lwjgl",
            "-Dio.netty.native.workdir=${natives_directory}/netty",
            "-Dminecraft.launcher.brand=${launcher_name}",
            "-Dminecraft.launcher.version=${launcher_version}",
            "-cp",
            "${classpath}",
            "-XX:+UnlockDiagnosticVMOptions",
            "-XX:-UseBASE64Intrinsics",
            "-DFabricMcEmu= net.minecraft.client.main.Main ",
        ];
        assert!(validate_version_jvm(mc_26_2_fabric.into_iter()).is_ok());

        let mc_26_3 = [
            "-XX:StackShadowPages=32",
            "--enable-native-access=ALL-UNNAMED",
            "--add-exports",
            "java.base/jdk.internal.misc=ALL-UNNAMED",
            "--illegal-native-access=warn",
            "--enable-final-field-mutation=ALL-UNNAMED",
            "--illegal-access=permit",
            "-cp",
            "${classpath}",
        ];
        assert!(validate_version_jvm(mc_26_3.into_iter()).is_ok());

        for bad in [
            "--sun-misc-unsafe-memory-access=evil",
            "--sun-misc-unsafe-memory-access=",
            "--illegal-native-access=permit",
            "--illegal-access=allow",
            "--enable-final-field-mutation=@opts.txt",
        ] {
            assert_eq!(
                validate_version_jvm([bad].into_iter()),
                Err(LaunchParameterError::Version),
                "{bad}"
            );
            assert_eq!(
                validate_custom_jvm(&[bad.to_owned()]),
                Err(LaunchParameterError::CustomJvm),
                "{bad}"
            );
        }
    }

    #[test]
    fn allows_legacy_1_8_9_user_type_and_empty_user_properties_while_blocking_spoofing() {
        let legacy_1_8_9 = [
            "--username",
            "${auth_player_name}",
            "--version",
            "${version_name}",
            "--gameDir",
            "${game_directory}",
            "--assetsDir",
            "${assets_root}",
            "--assetIndex",
            "${assets_index_name}",
            "--uuid",
            "${auth_uuid}",
            "--accessToken",
            "${auth_access_token}",
            "--userProperties",
            "{}",
            "--userType",
            "mojang",
            "--tweakClass",
            "net.minecraftforge.fml.common.launcher.FMLTweaker",
            "--tweakClass",
            "com.mumfrey.liteloader.launch.LiteLoaderTweaker",
        ];
        assert!(validate_version_game(&legacy_1_8_9).is_ok());

        let bad_user_type = [
            "--username",
            "${auth_player_name}",
            "--uuid",
            "${auth_uuid}",
            "--accessToken",
            "${auth_access_token}",
            "--userType",
            "offline",
        ];
        assert_eq!(
            validate_version_game(&bad_user_type),
            Err(LaunchParameterError::Version)
        );

        let bad_user_props = [
            "--username",
            "${auth_player_name}",
            "--uuid",
            "${auth_uuid}",
            "--accessToken",
            "${auth_access_token}",
            "--userProperties",
            "{\"evil\":1}",
        ];
        assert_eq!(
            validate_version_game(&bad_user_props),
            Err(LaunchParameterError::Version)
        );
    }

    #[test]
    fn detects_multiplayer_custom_game_args_in_all_flag_forms() {
        for blocked in [
            vec!["--server".to_owned(), "play.example.com".to_owned()],
            vec!["-server".to_owned(), "play.example.com".to_owned()],
            vec!["--SERVER=play.example.com".to_owned()],
            vec![
                "--quickPlayMultiplayer".to_owned(),
                "1.2.3.4:25565".to_owned(),
            ],
            vec!["--quickplaymultiplayer=play.example.com".to_owned()],
            vec!["--quickPlayRealms".to_owned(), "12345".to_owned()],
            vec!["-QUICKPLAYREALMS=12345".to_owned()],
        ] {
            assert!(has_multiplayer_game_args(&blocked), "应拦截 {blocked:?}");
        }
        for allowed in [
            vec!["--fullscreen".to_owned()],
            vec!["--quickPlaySingleplayer".to_owned(), "MyWorld".to_owned()],
            vec!["--width=1280".to_owned(), "--height=720".to_owned()],
            vec!["server".to_owned()],
        ] {
            assert!(!has_multiplayer_game_args(&allowed), "不应误杀 {allowed:?}");
        }
    }
}
