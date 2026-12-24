use super::*;

/// 整份换成 `settings` 并保存，返回规范化后的设置
fn replace(store: &SettingsStore, settings: Settings) -> Settings {
    store
        .update(|current| {
            *current = settings;
            Ok::<_, SettingsError>(())
        })
        .unwrap()
        .current
        .settings
}

#[test]
fn missing_file_gives_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path().join("settings.json"));
    assert_eq!(store.get(), Settings::default());
    assert!(store.get().download.doh_enabled, "DoH 默认开启");
}

#[test]
fn saves_and_reloads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let store = SettingsStore::open(&path);

    let mut changed = store.get();
    changed.appearance.theme = ThemeMode::Dark;
    changed.download.doh_enabled = false;
    replace(&store, changed.clone());

    assert_eq!(SettingsStore::open(&path).get(), changed);
}

#[test]
fn out_of_range_values_are_clamped() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path().join("settings.json"));
    let mut s = store.get();
    s.download.max_concurrency = 100_000;
    assert_eq!(replace(&store, s).download.max_concurrency, MAX_CONCURRENCY);
}

#[test]
fn missing_fields_fall_back_to_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, r#"{ "appearance": { "theme": "light" } }"#).unwrap();

    let settings = SettingsStore::open(&path).get();
    assert_eq!(settings.appearance.theme, ThemeMode::Light);
    assert_eq!(
        settings.appearance.effects,
        EffectsMode::Auto,
        "老设置文件没有画面效果，按自动"
    );
    assert_eq!(settings.download, DownloadSettings::default());
}

#[test]
fn old_download_settings_keep_their_values() {
    // 加了「补件认领后移走」并移除了旧下载源/死配置字段：以前保存的设置能正常忽略旧键并保留其余值
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{
            "download": {
                "source": "official",
                "sourcePolicy": "mirrorFirst",
                "modrinthFallbackMirror": true,
                "dohEnabled": false,
                "maxConcurrency": 8
            }
        }"#,
    )
    .unwrap();

    let loaded = SettingsStore::open(&path).get();
    let download = &loaded.download;
    assert!(!download.doh_enabled);
    assert_eq!(download.max_concurrency, 8);
    assert!(!download.move_claimed_files, "默认复制，不移走");
    assert_eq!(download.preferred_platform, Platform::Modrinth);
    assert!(download.auto_dependencies, "默认自动装前置");
    assert_eq!(download.claim_folder, None);

    // 重新序列化后不再输出已移除的死字段
    let serialized = serde_json::to_string(&loaded).unwrap();
    assert!(!serialized.contains("sourcePolicy"));
    assert!(!serialized.contains("modrinthFallbackMirror"));

    // 不经 migrate 直接反序列化（含旧快照 corpus 路径）也应无缝兼容
    let direct: DownloadSettings = serde_json::from_str(
        r#"{
            "dohEnabled": true,
            "maxConcurrency": 16,
            "preferredPlatform": "modrinth",
            "autoDependencies": true,
            "appendChineseNameOnDownload": true,
            "preserveLocalAffixesOnUpdate": true,
            "claimFolder": null,
            "proxy": { "mode": "system", "scheme": "http", "host": "127.0.0.1", "port": 7890 },
            "sourcePolicy": "auto",
            "modrinthFallbackMirror": true
        }"#,
    )
    .unwrap();
    assert_eq!(direct.max_concurrency, 16);
}

#[test]
fn accent_defaults_and_bounds() {
    // 后来加的主色：以前的设置文件没有，补成跟着世界变 + 天空蓝；越界的拉回来
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, r#"{ "appearance": { "theme": "dark" } }"#).unwrap();
    let appearance = SettingsStore::open(&path).get().appearance;
    assert!(appearance.accent_follow_world);
    assert!((appearance.accent_hue - 245.0).abs() < f64::EPSILON);

    let mut settings = Settings::default();
    settings.appearance.accent_hue = -30.0;
    settings.appearance.accent_chroma = 9.0;
    let settings = settings.normalized();
    assert!((settings.appearance.accent_hue - 330.0).abs() < 1e-9);
    assert!((settings.appearance.accent_chroma - 0.3).abs() < 1e-9);
}

#[test]
fn old_game_settings_get_the_new_launch_options() {
    // 加了垃圾回收、自定义参数、高性能显卡：以前的设置文件没有这几个字段
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{ "game": { "playerName": "Alex", "memoryAuto": false, "maxMemoryMb": 6144 } }"#,
    )
    .unwrap();

    let game = SettingsStore::open(&path).get().game;
    assert!(!game.memory_auto);
    assert_eq!(game.max_memory_mb, 6144);
    assert_eq!(game.gc_preset, GcPreset::Auto);
    assert!(game.jvm_args.is_empty() && game.game_args.is_empty());
    assert!(game.high_performance_gpu, "高性能显卡默认开");
    assert_eq!(game.window, WindowSettings::default(), "后来加的游戏窗口");
    assert!(game.env_vars.is_empty(), "后来加的环境变量");
    assert!(!game.release_webview_while_playing, "释放界面默认关");
    assert!(!game.close_to_tray, "关闭到托盘默认关");
    assert!(game.auto_open_crash_log, "崩溃自动展开日志默认开");
}

#[test]
fn env_vars_are_tidied() {
    let var = |name: &str, value: &str| EnvVar {
        name: name.to_owned(),
        value: value.to_owned(),
    };
    let cleaned = clean_env_vars(&[
        var("  JAVA_TOOL_OPTIONS ", "-Dx=1"),
        var("", "空名字"),
        var("A=B", "名字带等号"),
        var("bad\nname", "控制字符"),
        var("java_tool_options", "-Dx=2"),
        var("MESA_GL_VERSION_OVERRIDE", "4.5"),
    ]);
    assert_eq!(
        cleaned,
        vec![
            var("java_tool_options", "-Dx=2"),
            var("MESA_GL_VERSION_OVERRIDE", "4.5")
        ],
        "同名（不分大小写）留后面那个"
    );
}

#[test]
fn window_size_is_clamped() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path().join("settings.json"));
    let mut s = store.get();
    s.game.window = WindowSettings {
        mode: WindowMode::Custom,
        width: 10,
        height: 99_999,
    };
    let saved = replace(&store, s).game.window;
    assert_eq!(
        (saved.width, saved.height),
        (MIN_WINDOW_WIDTH, MAX_WINDOW_SIDE)
    );
    assert_eq!(saved.mode, WindowMode::Custom);
}

#[test]
fn custom_args_are_tidied() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path().join("settings.json"));
    let mut s = store.get();
    s.game.jvm_args = "  -XX:+UseZGC\r\n-Dfoo=bar  ".to_owned();
    s.game.game_args = "x".repeat(MAX_ARGS_CHARS + 10);
    let saved = replace(&store, s);
    assert_eq!(saved.game.jvm_args, "-XX:+UseZGC  -Dfoo=bar");
    assert_eq!(saved.game.game_args.chars().count(), MAX_ARGS_CHARS);
}

#[test]
fn corrupt_file_is_backed_up_and_reset() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, "{ broken").unwrap();

    let store = SettingsStore::open(&path);

    assert_eq!(store.get(), Settings::default());
    assert!(!path.exists(), "坏文件应该被改名");
    let backups: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("settings.json.corrupt-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
}

#[test]
fn legacy_release_webview_migrates_to_after_launch_release() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{ "game": { "releaseWebviewWhilePlaying": true } }"#,
    )
    .unwrap();

    let settings = SettingsStore::open(&path).get();
    assert_eq!(settings.game.after_launch, AfterLaunchBehavior::Release);
    assert!(settings.game.release_webview_while_playing);
    assert_eq!(settings.game.default_language, GameLanguage::FollowLauncher);
    assert!(settings.auto_check_updates);
    assert!(settings.telemetry_enabled);
}

#[test]
fn proxy_settings_validate_custom_urls() {
    let mut p = ProxySettings::default();
    assert_eq!(p.custom_url(), None);

    p.mode = ProxyMode::Custom;
    p.scheme = ProxyScheme::Http;
    p.host = " 127.0.0.1 ".to_owned();
    p.port = 7897;
    assert_eq!(
        p.clone().normalized().custom_url().as_deref(),
        Some("http://127.0.0.1:7897")
    );

    p.scheme = ProxyScheme::Socks5;
    assert_eq!(
        p.clone().normalized().custom_url().as_deref(),
        Some("socks5h://127.0.0.1:7897")
    );

    p.host = "http://bad/path".to_owned();
    assert_eq!(p.normalized().custom_url(), None);
}

#[test]
fn portable_export_strips_machine_paths_and_import_preserves_local_paths() {
    let mut local = Settings::default();
    local.game.directory = Some(r"D:\Games\MC".to_owned());
    local.download.claim_folder = Some(r"D:\Downloads".to_owned());
    local.appearance.theme = ThemeMode::Dark;
    local.game.default_language = GameLanguage::ZhCn;
    local.game.after_launch = AfterLaunchBehavior::Minimize;

    let exported = local.export_portable().unwrap();
    assert!(!exported.contains(r"D:\\Games\\MC"));
    assert!(!exported.contains(r"D:\\Downloads"));

    let mut target = Settings {
        telemetry_enabled: false,
        ..Settings::default()
    };
    target.game.directory = Some(r"E:\OtherPC\MC".to_owned());
    target.download.claim_folder = Some(r"E:\OtherDownloads".to_owned());
    target.download.proxy = ProxySettings {
        mode: ProxyMode::Custom,
        scheme: ProxyScheme::Socks5,
        host: "10.0.0.2".to_owned(),
        port: 1080,
    };
    let mut local_with_proxy = local.clone();
    local_with_proxy.download.proxy = ProxySettings {
        mode: ProxyMode::Custom,
        scheme: ProxyScheme::Http,
        host: "192.168.1.99".to_owned(),
        port: 7897,
    };
    local_with_proxy.download.max_concurrency = 256;
    let exported_proxy = local_with_proxy.export_portable().unwrap();
    assert!(!exported_proxy.contains("192.168.1.99"));
    let imported_proxy = target.import_portable(&exported_proxy).unwrap();
    assert_eq!(imported_proxy.download.proxy, target.download.proxy);
    assert_eq!(imported_proxy.download.max_concurrency, 128);

    let imported = target.import_portable(&exported).unwrap();
    assert_eq!(imported.appearance.theme, ThemeMode::Dark);
    assert_eq!(imported.game.default_language, GameLanguage::ZhCn);
    assert_eq!(imported.game.after_launch, AfterLaunchBehavior::Minimize);
    assert!(!imported.telemetry_enabled);
    assert_eq!(imported.game.directory.as_deref(), Some(r"E:\OtherPC\MC"));
    assert_eq!(
        imported.download.claim_folder.as_deref(),
        Some(r"E:\OtherDownloads")
    );
}

#[test]
fn portable_settings_never_carry_commands_or_env_vars() {
    let mut local = Settings::default();
    local.game.hooks.pre_launch = "echo local-pre".to_owned();
    local.game.hooks.post_exit = "echo local-post".to_owned();
    local.game.env_vars = vec![EnvVar {
        name: "MY_TOKEN".to_owned(),
        value: "secret-value".to_owned(),
    }];
    local.game.jvm_args = "-XX:+UseZGC".to_owned();

    // 导出：这几项不写进文件
    let exported = local.export_portable().unwrap();
    for leaked in [
        "local-pre",
        "local-post",
        "MY_TOKEN",
        "secret-value",
        "UseZGC",
    ] {
        assert!(!exported.contains(leaked), "导出的偏好里不该有 {leaked}");
    }

    // 别人分享的文件里写了命令、环境变量、Java 参数：一概不用，保留本机原来的
    let mut shared: serde_json::Value =
        serde_json::from_str(&Settings::default().export_portable().unwrap()).unwrap();
    shared["game"]["hooks"]["preLaunch"] = "calc.exe".into();
    shared["game"]["hooks"]["postExit"] = "calc.exe".into();
    shared["game"]["envVars"] =
        serde_json::json!([{ "name": "JAVA_TOOL_OPTIONS", "value": "-javaagent:x.jar" }]);
    shared["game"]["jvmArgs"] = "-XX:OnOutOfMemoryError=calc.exe".into();
    shared["appearance"]["theme"] = serde_json::to_value(ThemeMode::Dark).unwrap();
    let imported = local.import_portable(&shared.to_string()).unwrap();
    assert_eq!(imported.game.hooks, local.game.hooks);
    assert_eq!(imported.game.env_vars, local.game.env_vars);
    assert_eq!(imported.game.jvm_args, local.game.jvm_args);
    assert_eq!(
        imported.appearance.theme,
        ThemeMode::Dark,
        "其他偏好照常导入"
    );
}

#[test]
fn game_language_resolves_for_ui_locale() {
    assert_eq!(
        GameLanguage::FollowLauncher.resolve(Some("zh-CN")),
        Some("zh_cn")
    );
    assert_eq!(
        GameLanguage::FollowLauncher.resolve(Some("en")),
        Some("en_us")
    );
    assert_eq!(GameLanguage::GameDefault.resolve(Some("zh-CN")), None);
    assert_eq!(GameLanguage::JaJp.resolve(Some("zh-CN")), Some("ja_jp"));
}

#[test]
fn v1_to_v2_concurrency_migration_preserves_custom_and_auto() {
    let dir = tempfile::tempdir().unwrap();
    let path_custom = dir.path().join("custom.json");
    std::fs::write(
        &path_custom,
        r#"{ "schemaVersion": 1, "download": { "maxConcurrency": 16 } }"#,
    )
    .unwrap();
    let s_custom = SettingsStore::open(&path_custom).get();
    assert_eq!(s_custom.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(s_custom.download.concurrency_mode, ConcurrencyMode::Manual);
    assert_eq!(s_custom.download.max_concurrency, 16);

    let path_default = dir.path().join("default.json");
    std::fs::write(
        &path_default,
        r#"{ "schemaVersion": 1, "download": { "maxConcurrency": 32 } }"#,
    )
    .unwrap();
    let s_default = SettingsStore::open(&path_default).get();
    assert_eq!(s_default.download.concurrency_mode, ConcurrencyMode::Auto);
}

#[test]
fn validates_public_https_urls_and_strips_on_portable_export() {
    assert_eq!(
        validate_public_https_url("https://dns.quad9.net/dns-query/").as_deref(),
        Some("https://dns.quad9.net/dns-query")
    );
    assert_eq!(
        validate_public_https_url("https://1.1.1.1:443/dns-query").as_deref(),
        Some("https://1.1.1.1/dns-query")
    );
    for bad in [
        "http://dns.quad9.net/dns-query",
        "https://127.0.0.1/dns-query",
        "https://192.168.1.1/dns-query",
        "https://[::1]/dns-query",
        "https://[::ffff:127.0.0.1]/dns-query",
        "https://198.18.0.2/dns-query",
        "https://localhost/dns-query",
        "https://nas.local/dns-query",
        "https://user:pass@dns.quad9.net/dns-query",
        "https://dns.quad9.net:8443/dns-query",
        "https://dns.quad9.net/dns-query?a=1",
    ] {
        assert_eq!(validate_public_https_url(bad), None, "should reject {bad}");
    }

    let mut local = Settings::default();
    local.download.custom_doh_url = Some("https://dns.example.org/dns-query".to_owned());
    let exported = local.export_portable().unwrap();
    assert!(!exported.contains("dns.example.org"));

    let mut target = Settings::default();
    target.download.custom_doh_url = Some("https://local.example.org/dns-query".to_owned());
    let imported = target.import_portable(&exported).unwrap();
    assert_eq!(
        imported.download.custom_doh_url.as_deref(),
        Some("https://local.example.org/dns-query")
    );

    let mut custom = Settings::default();
    custom.download.custom_mirror_root = Some("https://127.0.0.1/mirror".to_owned());
    custom.appearance.ui_scale_percent = 112;
    let normalized = custom.normalized();
    assert_eq!(normalized.download.custom_mirror_root, None);
    assert_eq!(normalized.appearance.ui_scale_percent, 110);

    let mut public = Settings::default();
    public.download.custom_mirror_root = Some("https://mirror.example.org/mc/".to_owned());
    assert_eq!(
        public.normalized().download.custom_mirror_root.as_deref(),
        Some("https://mirror.example.org/mc")
    );
}

// —— 设置只有一个主人（整改阶段 1，问题一）——
// 样本：s1 沙盒复现时存下的两份 settings.json（tests/corpus/s1-dir-rollback/）

fn corpus(name: &str) -> serde_json::Value {
    let raw = match name {
        "settings-1-dir-changed.json" => {
            include_str!("../../../tests/corpus/s1-dir-rollback/settings-1-dir-changed.json")
        }
        "settings-2-theme-changed.json" => {
            include_str!("../../../tests/corpus/s1-dir-rollback/settings-2-theme-changed.json")
        }
        other => panic!("没有这个样本：{other}"),
    };
    serde_json::from_str(raw).unwrap()
}

/// 复现样本里换目录之前的那份设置（目录还是默认），写进临时目录打开
fn store_before_dir_change(dir: &tempfile::TempDir) -> (SettingsStore, String) {
    let mut before = corpus("settings-1-dir-changed.json");
    let new_dir = before["game"]["directory"].as_str().unwrap().to_owned();
    before["game"]["directory"] = serde_json::Value::Null;
    let path = dir.path().join("settings.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&before).unwrap()).unwrap();
    (SettingsStore::open(&path), new_dir)
}

fn choose_dir(store: &SettingsStore, dir: &str) {
    store
        .update(|s| {
            s.game.directory = Some(dir.to_owned());
            Ok::<_, SettingsError>(())
        })
        .unwrap();
}

#[test]
fn theme_patch_after_dir_change_keeps_the_new_directory() {
    let dir = tempfile::tempdir().unwrap();
    let (store, new_dir) = store_before_dir_change(&dir);
    // 进引导时界面读到的那份
    let stale = store.snapshot();
    assert_eq!(stale.settings.game.directory, None);

    // 引导第 2 步：后端换目录（专门的入口）
    choose_dir(&store, &new_dir);
    // 引导第 3 步：外观页只交改了的那一项
    let done = store
        .patch(&serde_json::json!({ "appearance": { "theme": "dark" } }))
        .unwrap();

    assert!(done.changed);
    assert_eq!(
        done.current.settings.game.directory.as_deref(),
        Some(new_dir.as_str())
    );
    assert_eq!(done.current.settings.appearance.theme, ThemeMode::Dark);
    assert!(done.current.revision > stale.revision);

    // 盘上是「换了目录 + 深色」，不是修前那份（目录被冲回 null）
    let on_disk = SettingsStore::open(store.path()).get();
    let mut expected = corpus("settings-1-dir-changed.json");
    expected["appearance"]["theme"] = "dark".into();
    assert_eq!(on_disk, with_defaults(expected).unwrap().normalized());
    let buggy = with_defaults(corpus("settings-2-theme-changed.json"))
        .unwrap()
        .normalized();
    assert_ne!(on_disk, buggy);
}

#[test]
fn whole_stale_snapshot_as_patch_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (store, new_dir) = store_before_dir_change(&dir);
    let mut stale = store.get();
    choose_dir(&store, &new_dir);
    let revision = store.snapshot().revision;

    // 界面要是还像以前那样整份交上来（带着旧的 game.directory: null），整个补丁不收、什么都不改
    stale.appearance.theme = ThemeMode::Dark;
    let error = store
        .patch(&serde_json::to_value(&stale).unwrap())
        .unwrap_err();
    assert!(matches!(error, SettingsError::Protected { .. }), "{error}");

    let now = store.snapshot();
    assert_eq!(
        now.settings.game.directory.as_deref(),
        Some(new_dir.as_str())
    );
    assert_eq!(now.settings.appearance.theme, ThemeMode::System);
    assert_eq!(now.revision, revision);
}

#[test]
fn protected_fields_are_refused_in_patches() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path().join("settings.json"));
    for patch in [
        serde_json::json!({ "game": { "directory": "D:\\Games\\.minecraft" } }),
        serde_json::json!({ "game": { "directory": null } }),
        serde_json::json!({ "download": { "claimFolder": "D:\\Downloads" } }),
        serde_json::json!({ "worlds": { "backupDir": "D:\\Backups" } }),
        // 把专管字段的上一层整个换掉也不行
        serde_json::json!({ "game": null }),
        serde_json::json!({ "worlds": 1 }),
    ] {
        let error = store.patch(&patch).unwrap_err();
        assert!(
            matches!(error, SettingsError::Protected { .. }),
            "{patch}: {error}"
        );
    }
    assert_eq!(store.snapshot().revision, 0);
    assert!(!store.path().exists(), "被拒的补丁不写文件");

    // 专门的入口照样能改
    choose_dir(&store, "D:\\Games\\.minecraft");
    assert_eq!(
        store.get().game.directory.as_deref(),
        Some("D:\\Games\\.minecraft")
    );
}

#[test]
fn concurrent_changes_keep_every_change() {
    use std::sync::{Arc, Barrier};

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SettingsStore::open(dir.path().join("settings.json")));

    // 两个补丁同时来（界面改主题、任务中心一键切直连），两个改动都在
    let barrier = Arc::new(Barrier::new(2));
    let patches = [
        serde_json::json!({ "appearance": { "theme": "dark" } }),
        serde_json::json!({ "download": { "proxy": { "mode": "direct" } } }),
    ];
    let handles: Vec<_> = patches
        .into_iter()
        .map(|patch| {
            let (store, barrier) = (store.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                store.patch(&patch).unwrap();
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    let s = store.get();
    assert_eq!(s.appearance.theme, ThemeMode::Dark);
    assert_eq!(s.download.proxy.mode, ProxyMode::Direct);

    // 读 → 改 → 存在一把锁里：8 个线程各加 50 次，一次都不丢
    store
        .update(|s| {
            s.game.max_memory_mb = 1024;
            Ok::<_, SettingsError>(())
        })
        .unwrap();
    let handles: Vec<_> = (0..8)
        .map(|_| {
            let store = store.clone();
            std::thread::spawn(move || {
                for _ in 0..50 {
                    store
                        .update(|s| {
                            s.game.max_memory_mb += 1;
                            Ok::<_, SettingsError>(())
                        })
                        .unwrap();
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(store.get().game.max_memory_mb, 1024 + 8 * 50);
    assert_eq!(
        SettingsStore::open(store.path()).get().game.max_memory_mb,
        1024 + 8 * 50
    );
}

#[test]
fn patch_with_unknown_field_or_wrong_type_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path().join("settings.json"));
    for patch in [
        serde_json::json!({ "appearance": { "thme": "dark" } }),
        serde_json::json!({ "appearance": { "theme": 5 } }),
        serde_json::json!({ "appearance": { "theme": "purple" } }),
        serde_json::json!("dark"),
    ] {
        let error = store.patch(&patch).unwrap_err();
        assert!(
            matches!(error, SettingsError::InvalidPatch(_)),
            "{patch}: {error}"
        );
    }
    assert_eq!(store.get(), Settings::default());
    assert_eq!(store.snapshot().revision, 0);
}

#[test]
fn patch_values_are_normalized_and_null_clears() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path().join("settings.json"));
    let done = store
        .patch(&serde_json::json!({
            "appearance": { "accentChroma": 5.0 },
            "download": { "customMirrorRoot": "https://mirror.example.org/mc/" },
        }))
        .unwrap();
    assert_eq!(done.current.settings.appearance.accent_chroma, 0.3);
    assert_eq!(
        done.current.settings.download.custom_mirror_root.as_deref(),
        Some("https://mirror.example.org/mc")
    );

    let cleared = store
        .patch(&serde_json::json!({ "download": { "customMirrorRoot": null } }))
        .unwrap();
    assert_eq!(cleared.current.settings.download.custom_mirror_root, None);
    // 数组整个换掉
    let vars = store
        .patch(&serde_json::json!({ "game": { "envVars": [{ "name": "A", "value": "1" }] } }))
        .unwrap();
    assert_eq!(vars.current.settings.game.env_vars.len(), 1);
}

#[test]
fn unchanged_patch_keeps_revision_and_file() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path().join("settings.json"));
    let same = store
        .patch(&serde_json::json!({ "appearance": { "theme": "system" } }))
        .unwrap();
    assert!(!same.changed);
    assert_eq!(same.current.revision, 0);
    assert!(!store.path().exists());

    let first = store
        .patch(&serde_json::json!({ "appearance": { "theme": "light" } }))
        .unwrap();
    assert!(first.changed);
    assert_eq!(first.previous.appearance.theme, ThemeMode::System);
    assert_eq!(first.current.revision, 1);
}

#[test]
fn failed_write_keeps_the_old_value_and_revision() {
    let dir = tempfile::tempdir().unwrap();
    // 设置文件的位置是个文件夹：读不了按默认，写也写不进去
    let path = dir.path().join("settings.json");
    std::fs::create_dir(&path).unwrap();
    let store = SettingsStore::open(&path);
    let error = store
        .patch(&serde_json::json!({ "appearance": { "theme": "dark" } }))
        .unwrap_err();
    assert!(matches!(error, SettingsError::Write(_)), "{error}");
    assert_eq!(store.get(), Settings::default());
    assert_eq!(store.snapshot().revision, 0);
}

#[test]
fn link_settings_defaults_normalize_and_isolate_custom_nodes_across_portable_transfer() {
    let defaults = Settings::default();
    assert!(!defaults.link.privacy_mode);
    assert!(!defaults.link.direct_only);
    assert_eq!(defaults.link.node_region, LinkNodeRegion::Auto);
    assert_eq!(defaults.link.max_players, 8);
    assert!(defaults.link.custom_nodes.is_empty());

    // 缺少 link 或缺少新增 nodeRegion 字段的老版本配置兼容补默认值
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("legacy-settings.json");
    std::fs::write(
        &legacy_path,
        r#"{ "schemaVersion": 2, "autoCheckUpdates": false }"#,
    )
    .unwrap();
    let legacy_loaded = SettingsStore::open(&legacy_path).get();
    assert!(!legacy_loaded.auto_check_updates);
    assert_eq!(legacy_loaded.link, LinkSettings::default());

    let legacy_link_path = dir.path().join("legacy-link-settings.json");
    std::fs::write(
        &legacy_link_path,
        r#"{ "schemaVersion": 2, "link": { "privacyMode": true, "maxPlayers": 6 } }"#,
    )
    .unwrap();
    let legacy_link_loaded = SettingsStore::open(&legacy_link_path).get();
    assert!(legacy_link_loaded.link.privacy_mode);
    assert_eq!(legacy_link_loaded.link.max_players, 6);
    assert_eq!(legacy_link_loaded.link.node_region, LinkNodeRegion::Auto);

    // 规范化：玩家数夹紧到 1..=16，自定义节点去重、过滤非法项并截断到 8 条
    let mut custom_inputs = vec![
        "--malicious-flag".to_owned(),
        "http://invalid.example.org:11010".to_owned(),
        "TCP://One.Example.Org:11010".to_owned(),
        "tcp://one.example.org:11010".to_owned(),
    ];
    for idx in 2..=11u8 {
        custom_inputs.push(format!("udp://n{idx}.example.org:11010"));
    }

    let mut oversized = Settings::default();
    oversized.link.max_players = 99;
    oversized.link.custom_nodes = custom_inputs.clone();
    let clamped_high = oversized.normalized();
    assert_eq!(clamped_high.link.max_players, 16);
    assert_eq!(clamped_high.link.custom_nodes.len(), 8);
    assert_eq!(
        clamped_high.link.custom_nodes[0],
        "tcp://one.example.org:11010"
    );

    let mut undersized = Settings::default();
    undersized.link.max_players = 0;
    assert_eq!(undersized.normalized().link.max_players, 1);

    // 导出不带自定义节点，导入不覆盖本机自定义节点，但同步其余联机偏好
    let mut local = Settings::default();
    local.link.privacy_mode = false;
    local.link.direct_only = false;
    local.link.max_players = 4;
    local.link.custom_nodes = vec!["tcp://local-relay.lan:11010".to_owned()];

    let mut source = Settings::default();
    source.link.privacy_mode = true;
    source.link.direct_only = true;
    source.link.node_region = LinkNodeRegion::Global;
    source.link.max_players = 12;
    source.link.custom_nodes = vec!["tcp://remote-secret.example.org:11010".to_owned()];

    let portable_json = source.export_portable().unwrap();
    assert!(
        !portable_json.contains("remote-secret.example.org"),
        "导出偏好 JSON 绝不得包含本机自定义节点：{portable_json}"
    );
    let parsed_portable: serde_json::Value = serde_json::from_str(&portable_json).unwrap();
    assert_eq!(
        parsed_portable["link"]["customNodes"],
        serde_json::json!([])
    );

    let imported = local.import_portable(&portable_json).unwrap();
    assert!(imported.link.privacy_mode);
    assert!(imported.link.direct_only);
    assert_eq!(imported.link.node_region, LinkNodeRegion::Global);
    assert_eq!(imported.link.max_players, 12);
    assert_eq!(
        imported.link.custom_nodes,
        vec!["tcp://local-relay.lan:11010".to_owned()],
        "导入他人偏好绝不能覆盖本机自定义节点"
    );

    // 通过 SettingsStore::patch 修改与规范化
    let store = SettingsStore::open(dir.path().join("settings-link.json"));
    let updated = store
        .patch(&serde_json::json!({
            "link": {
                "privacyMode": true,
                "maxPlayers": 32,
                "customNodes": ["tcp://127.0.0.1:11010", "bad://drop-me"]
            }
        }))
        .unwrap();
    assert!(updated.current.settings.link.privacy_mode);
    assert_eq!(updated.current.settings.link.max_players, 16);
    assert_eq!(
        updated.current.settings.link.custom_nodes,
        vec!["tcp://127.0.0.1:11010".to_owned()]
    );
}

#[test]
fn resource_naming_options_default_true_and_migrate_legacy_mod_prefix() {
    let defaults = Settings::default();
    assert!(defaults.download.append_chinese_name_on_download);
    assert!(defaults.download.preserve_local_affixes_on_update);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{ "appearance": { "theme": "dark", "modChinesePrefix": false }, "download": { "autoDependencies": true } }"#,
    )
    .unwrap();

    let store = SettingsStore::open(&path);
    let loaded = store.get();
    assert!(loaded.download.append_chinese_name_on_download);
    assert!(loaded.download.preserve_local_affixes_on_update);

    // 触发一次落盘后确认已清理旧键 modChinesePrefix，且合法补丁生效、旧字段补丁被拒绝
    let updated = store
        .patch(&serde_json::json!({
            "download": {
                "appendChineseNameOnDownload": false,
                "preserveLocalAffixesOnUpdate": false
            }
        }))
        .unwrap();
    assert!(
        !updated
            .current
            .settings
            .download
            .append_chinese_name_on_download
    );
    assert!(
        !updated
            .current
            .settings
            .download
            .preserve_local_affixes_on_update
    );
    let saved_raw = std::fs::read_to_string(&path).unwrap();
    assert!(!saved_raw.contains("modChinesePrefix"));

    let rejected = store
        .patch(&serde_json::json!({ "appearance": { "modChinesePrefix": true } }))
        .unwrap_err();
    assert!(matches!(rejected, SettingsError::InvalidPatch(_)));
}

#[test]
fn language_settings_defaults_patch_and_portable_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(&path, r#"{ "appearance": { "theme": "light" } }"#).unwrap();

    let store = SettingsStore::open(&path);
    let initial = store.get();
    assert!(initial.language.machine_translate_enabled);
    assert_eq!(
        initial.language.translation_provider,
        TranslationProvider::Auto
    );
    assert_eq!(
        initial.language.translation_target,
        TranslationTarget::FollowLauncher
    );
    assert_eq!(TranslationTarget::FollowLauncher.resolve("zh-CN"), "zh-CN");
    assert_eq!(TranslationTarget::FollowLauncher.resolve("zh-TW"), "zh-TW");
    assert_eq!(TranslationTarget::FollowLauncher.resolve("en"), "en");
    assert_eq!(TranslationTarget::ZhTw.resolve("zh-CN"), "zh-TW");

    let patched = store
        .patch(&serde_json::json!({
            "language": {
                "machineTranslateEnabled": false,
                "translationProvider": "bing",
                "translationTarget": "zhTw"
            }
        }))
        .unwrap();
    assert!(!patched.current.settings.language.machine_translate_enabled);
    assert_eq!(
        patched.current.settings.language.translation_provider,
        TranslationProvider::Bing
    );
    assert_eq!(
        patched.current.settings.language.translation_target,
        TranslationTarget::ZhTw
    );

    let exported = patched.current.settings.export_portable().unwrap();
    let imported = Settings::default().import_portable(&exported).unwrap();
    assert_eq!(imported.language, patched.current.settings.language);

    let bili = store
        .patch(&serde_json::json!({
            "language": {
                "translationProvider": "bilibili"
            }
        }))
        .unwrap();
    assert_eq!(
        bili.current.settings.language.translation_provider,
        TranslationProvider::Bilibili
    );
}
