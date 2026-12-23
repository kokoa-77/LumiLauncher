use tokio_util::sync::CancellationToken;

use super::*;
use crate::content::ContentSource;
use crate::instance::{InstanceConfig, LoaderKind, PackSource};
use crate::meta::patches::{InstancePatches, MetaPatch};

fn dummy_item(
    file_name: &str,
    enabled: bool,
    locked: bool,
    project_id: Option<&str>,
) -> ContentItem {
    ContentItem {
        kind: ContentKind::Mod,
        file_name: file_name.to_owned(),
        title: file_name.trim_end_matches(".jar").to_owned(),
        enabled,
        size: 1024.0,
        project_id: project_id.map(str::to_owned),
        version_id: Some("v1".to_owned()),
        version_number: Some("1.0.0".to_owned()),
        locked,
        icon_url: Some("https://cdn.modrinth.com/demo.png".to_owned()),
        source: project_id.map(|_| crate::content::IdentitySource::Modrinth),
        is_folder: false,
        author: None,
        author_url: None,
        page_url: project_id.map(|id| format!("https://modrinth.com/project/{id}")),
        modified: 0.0,
        title_zh: Some(format!("中文-{file_name}")),
        twin_id: None,
        mod_dir: None,
        from_pack: false,
    }
}

fn dummy_instance(mc: &str, loader: Option<LoaderRef>) -> Instance {
    Instance {
        id: "demo".to_owned(),
        config: InstanceConfig::new("Demo", mc, loader),
    }
}

#[test]
fn detects_mc_version_downgrade_across_classic_and_year_schemes() {
    assert!(is_version_downgrade("1.21.1", "1.20.1"));
    assert!(is_version_downgrade("1.21.11", "1.21.4"));
    assert!(is_version_downgrade("26.1", "1.21.11"));
    assert!(!is_version_downgrade("1.20.1", "1.21.1"));
    assert!(!is_version_downgrade("1.21.1", "1.21.1"));
    assert!(!is_version_downgrade("1.21.1", "26.1"));
    assert!(!is_version_downgrade("25w10a", "1.21.4"));
}

#[test]
fn classifies_mods_and_applies_per_mod_action_overrides() {
    let mut inst = dummy_instance(
        "1.21.1",
        Some(LoaderRef {
            kind: LoaderKind::NeoForge,
            version: "21.1.200".to_owned(),
        }),
    );
    inst.config.overrides.java_id = Some("custom-java".to_owned());
    inst.config.source = Some(PackSource {
        kind: "mrpack".to_owned(),
        name: "测试整合包".to_owned(),
        version: "1.0.0".to_owned(),
        project_id: None,
        version_id: None,
        cover_url: None,
    });

    let items = vec![
        dummy_item("sodium.jar", true, false, Some("AANobbMI")),
        dummy_item("waystones.jar", true, false, Some("LOpKHB2A")),
        dummy_item("old-only.jar", true, false, Some("old123")),
        dummy_item("pinned.jar", true, true, Some("pin1")),
        dummy_item("custom-local.jar", true, false, None),
        dummy_item("off.jar", false, false, Some("off1")),
    ];
    let mut updates = HashMap::new();
    updates.insert(
        "sodium.jar".to_owned(),
        UpdateInfo {
            kind: ContentKind::Mod,
            file_name: "sodium.jar".to_owned(),
            title: "Sodium".to_owned(),
            current_version: Some("1.0.0".to_owned()),
            version_id: "v2".to_owned(),
            version_number: "2.0.0".to_owned(),
            source: ContentSource::Modrinth,
            project_id: Some("AANobbMI".to_owned()),
            delivery: Delivery::Direct,
            page_url: None,
        },
    );
    let compatible = HashSet::from(["waystones.jar".to_owned()]);

    let plan = build_plan(
        &inst,
        "1.20.1".to_owned(),
        Some(LoaderRef {
            kind: LoaderKind::NeoForge,
            version: "47.1.106".to_owned(),
        }),
        false,
        true,
        false,
        false,
        false,
        true,
        vec!["Custom Patch".to_owned()],
        &items,
        &updates,
        &compatible,
    );

    assert!(plan.preview.is_downgrade);
    assert!(plan.preview.has_custom_java);
    assert!(plan.preview.has_patches);
    assert_eq!(
        plan.preview.managed_pack_name.as_deref(),
        Some("测试整合包")
    );
    assert_eq!(plan.preview.counts.upgradable, 1);
    assert_eq!(plan.preview.counts.compatible, 1);
    assert_eq!(plan.preview.counts.incompatible, 1);
    assert_eq!(plan.preview.counts.locked, 1);
    assert_eq!(plan.preview.counts.unknown, 1);
    assert_eq!(plan.preview.counts.disabled, 1);
    assert_eq!(plan.preview.mods[0].status, ModUpgradeStatus::Incompatible);
    assert!(plan.preview.mods[0].title_zh.is_some());
    assert!(plan.preview.mods[0].icon_url.is_some());

    // 覆盖单条动作：sodium 改为保留、old-only 改为保留、custom-local 改为停用
    let opts = UpgradeOptions {
        mode: UpgradeMode::Clone,
        clone_name: None,
        new_name: None,
        include_worlds: true,
        update_mods: true,
        disable_incompatible: true,
        install_dependencies: true,
        mod_actions: HashMap::from([
            ("sodium.jar".to_owned(), ModUpgradeAction::Keep),
            ("old-only.jar".to_owned(), ModUpgradeAction::Keep),
            ("custom-local.jar".to_owned(), ModUpgradeAction::Disable),
        ]),
    };
    let (to_update, to_disable) = resolve_actions(&plan, &opts);
    assert!(to_update.is_empty());
    assert_eq!(to_disable, vec!["custom-local.jar"]);
}

#[test]
fn switching_to_vanilla_marks_all_enabled_mods_incompatible() {
    let inst = dummy_instance(
        "1.21.1",
        Some(LoaderRef {
            kind: LoaderKind::Fabric,
            version: "0.16.10".to_owned(),
        }),
    );
    let items = vec![
        dummy_item("a.jar", true, false, None),
        dummy_item("b.jar", true, true, Some("p1")),
        dummy_item("c.jar", false, false, None),
    ];
    let plan = build_plan(
        &inst,
        "1.21.1".to_owned(),
        None,
        true,
        false,
        false,
        false,
        false,
        false,
        Vec::new(),
        &items,
        &HashMap::new(),
        &HashSet::new(),
    );
    assert_eq!(plan.preview.counts.incompatible, 2);
    assert_eq!(plan.preview.counts.disabled, 1);
    let (_, disables) = resolve_actions(
        &plan,
        &UpgradeOptions {
            mode: UpgradeMode::InPlace,
            clone_name: None,
            new_name: None,
            include_worlds: false,
            update_mods: true,
            disable_incompatible: true,
            install_dependencies: true,
            mod_actions: HashMap::new(),
        },
    );
    assert_eq!(disables.len(), 2);
}

#[test]
fn same_mc_loader_bump_keeps_mods_compatible_without_network() {
    let inst = dummy_instance(
        "1.21.1",
        Some(LoaderRef {
            kind: LoaderKind::NeoForge,
            version: "21.1.200".to_owned(),
        }),
    );
    let items = vec![
        dummy_item("a.jar", true, false, Some("p1")),
        dummy_item("b.jar", true, true, Some("p2")),
    ];
    let plan = build_plan(
        &inst,
        "1.21.1".to_owned(),
        Some(LoaderRef {
            kind: LoaderKind::NeoForge,
            version: "21.1.219".to_owned(),
        }),
        true,
        true,
        false,
        false,
        false,
        false,
        Vec::new(),
        &items,
        &HashMap::new(),
        &HashSet::new(),
    );
    assert_eq!(plan.preview.counts.compatible, 1);
    assert_eq!(plan.preview.counts.locked, 1);
    assert!(!plan.preview.is_downgrade);
    assert!(!plan.preview.has_custom_java);
}

#[tokio::test]
async fn execute_clone_and_in_place_upgrade_clears_stale_patches_and_reports_progress() {
    let temp = tempfile::tempdir().unwrap();
    let game = GameDir::new(temp.path());

    for ver in ["1.20.1", "1.21.1"] {
        let ver_dir = game.version_dir(ver).unwrap();
        std::fs::create_dir_all(&ver_dir).unwrap();
        std::fs::write(
            ver_dir.join(format!("{ver}.json")),
            format!(
                r#"{{"id":"{ver}","type":"release","mainClass":"net.minecraft.client.main.Main","libraries":[]}}"#
            ),
        )
        .unwrap();
        std::fs::write(ver_dir.join(format!("{ver}.jar")), b"fake-client").unwrap();
    }

    let inst_dir = game.instance_dir("srv").unwrap();
    std::fs::create_dir_all(inst_dir.join("mods")).unwrap();
    std::fs::write(inst_dir.join("mods").join("demo.jar"), b"mod-bytes").unwrap();
    // 写入自定义补丁，验证跨版本切换时克隆副本和原地目标都会清理旧补丁、原实例保持不动
    let patch = MetaPatch {
        uid: "org.example.patch".to_owned(),
        name: Some("Demo Patch".to_owned()),
        ..MetaPatch::default()
    };
    patches::save_for_instance(&inst_dir, &InstancePatches::new(vec![patch], false)).unwrap();

    let mut config = InstanceConfig::new(
        "生存服",
        "1.20.1",
        Some(LoaderRef {
            kind: LoaderKind::Fabric,
            version: "0.15.11".to_owned(),
        }),
    );
    config.source = Some(PackSource {
        kind: "mrpack".to_owned(),
        name: "原整合包".to_owned(),
        version: "1.0".to_owned(),
        project_id: None,
        version_id: None,
        cover_url: None,
    });
    let inst = instance::register(&game, "srv", &config).unwrap();

    let client = Client::new();
    let cf = CurseForge::new(client.clone(), None);
    let downloader = crate::net::Downloader::new(client.clone(), 4);
    let cancel = CancellationToken::new();
    let work_dir = temp.path().join("tmp");
    let loader_ctx = LoaderContext {
        game: &game,
        client: &client,
        downloader: &downloader,
        java: std::path::Path::new(""),
        work_dir: &work_dir,
        cancel: &cancel,
    };

    let plan = preview(
        &game,
        &inst,
        &client,
        &cf,
        "1.21.1".to_owned(),
        None,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(plan.preview.counts.incompatible, 1);
    assert!(plan.preview.has_patches);
    assert_eq!(plan.preview.patch_names, vec!["Demo Patch"]);
    assert_eq!(plan.preview.managed_pack_name.as_deref(), Some("原整合包"));

    // 1) 克隆后升级：原实例分毫未动，新实例版本切为 1.21.1 原版，旧补丁与旧包绑定已清理，且收到真实克隆进度
    let clone_events = std::sync::atomic::AtomicU32::new(0);
    let clone_outcome = execute(
        &loader_ctx,
        &cf,
        &plan,
        &UpgradeOptions {
            mode: UpgradeMode::Clone,
            clone_name: Some("生存服-1.21.1".to_owned()),
            new_name: None,
            include_worlds: true,
            update_mods: true,
            disable_incompatible: true,
            install_dependencies: true,
            mod_actions: HashMap::new(),
        },
        |p| {
            if matches!(p, UpgradeProgress::Cloning(_)) {
                clone_events.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        },
        |_, _| None,
    )
    .await
    .unwrap();
    assert!(clone_events.load(std::sync::atomic::Ordering::Relaxed) >= 1);
    assert_eq!(clone_outcome.disabled_mods, 1);

    let orig = instance::load(&game, "srv").unwrap().unwrap();
    assert_eq!(orig.config.game_version, "1.20.1");
    assert!(orig.config.source.is_some());
    assert!(patches::load_for_instance(&inst_dir).unwrap().is_some());

    let cloned = instance::load(&game, &clone_outcome.instance_id)
        .unwrap()
        .unwrap();
    assert_eq!(cloned.config.game_version, "1.21.1");
    assert!(cloned.config.loader.is_none());
    assert!(cloned.config.source.is_none());
    let cloned_dir = cloned.game_dir(&game).unwrap();
    assert!(cloned_dir.join("mods").join("demo.jar.disabled").is_file());
    assert!(patches::load_for_instance(&cloned_dir).unwrap().is_none());

    // 2) 原地升级：原实例版本切为 1.21.1 原版、重命名、旧补丁与旧包绑定已清理
    let inplace_outcome = execute(
        &loader_ctx,
        &cf,
        &plan,
        &UpgradeOptions {
            mode: UpgradeMode::InPlace,
            clone_name: None,
            new_name: Some("生存服 1.21.1".to_owned()),
            include_worlds: true,
            update_mods: true,
            disable_incompatible: true,
            install_dependencies: true,
            mod_actions: HashMap::new(),
        },
        |_| {},
        |_, _| None,
    )
    .await
    .unwrap();
    assert_eq!(inplace_outcome.instance_id, "srv");
    assert_eq!(inplace_outcome.disabled_mods, 1);
    let after = instance::load(&game, "srv").unwrap().unwrap();
    assert_eq!(after.config.name, "生存服 1.21.1");
    assert_eq!(after.config.game_version, "1.21.1");
    assert!(after.config.loader.is_none());
    assert!(after.config.source.is_none());
    assert!(patches::load_for_instance(&inst_dir).unwrap().is_none());
    assert!(inst_dir.join("mods").join("demo.jar.disabled").is_file());
}

#[tokio::test]
async fn linked_instance_supports_clone_upgrade_and_blocks_in_place() {
    let temp = tempfile::tempdir().unwrap();
    let game = GameDir::new(temp.path().join("lumi"));
    let ext_root = temp.path().join("pcl").join(".minecraft");
    let ext_ver_dir = ext_root.join("versions").join("1.20.1-Fabric");
    std::fs::create_dir_all(ext_ver_dir.join("mods")).unwrap();
    std::fs::create_dir_all(ext_ver_dir.join("saves").join("MyWorld")).unwrap();
    std::fs::write(ext_ver_dir.join("mods").join("demo.jar"), b"mod-bytes").unwrap();

    let ver_dir = game.version_dir("1.21.1").unwrap();
    std::fs::create_dir_all(&ver_dir).unwrap();
    std::fs::write(
        ver_dir.join("1.21.1.json"),
        r#"{"id":"1.21.1","type":"release","mainClass":"net.minecraft.client.main.Main","libraries":[]}"#,
    )
    .unwrap();
    std::fs::write(ver_dir.join("1.21.1.jar"), b"fake-client").unwrap();

    let mut config = InstanceConfig::new(
        "意外农场",
        "1.20.1",
        Some(LoaderRef {
            kind: LoaderKind::Fabric,
            version: "0.15.6".to_owned(),
        }),
    );
    config.link = Some(crate::instance::Link {
        root: ext_root.clone(),
        version: "1.20.1-Fabric".to_owned(),
        game_dir: ext_ver_dir.clone(),
        launcher: crate::external::Launcher::Pcl,
    });
    std::fs::create_dir_all(game.instance_dir("ext-farm").unwrap()).unwrap();
    let inst = instance::register(&game, "ext-farm", &config).unwrap();

    let client = Client::new();
    let cf = CurseForge::new(client.clone(), None);
    let downloader = crate::net::Downloader::new(client.clone(), 4);
    let cancel = CancellationToken::new();
    let work_dir = temp.path().join("tmp");
    let loader_ctx = LoaderContext {
        game: &game,
        client: &client,
        downloader: &downloader,
        java: std::path::Path::new(""),
        work_dir: &work_dir,
        cancel: &cancel,
    };

    let plan = preview(
        &game,
        &inst,
        &client,
        &cf,
        "1.21.1".to_owned(),
        None,
        &cancel,
    )
    .await
    .unwrap();
    assert!(plan.preview.is_linked);
    assert!(plan.preview.has_worlds);
    assert_eq!(plan.preview.counts.incompatible, 1);

    // 原地升级必须拒绝，保护外部启动器目录
    let err = execute(
        &loader_ctx,
        &cf,
        &plan,
        &UpgradeOptions {
            mode: UpgradeMode::InPlace,
            clone_name: None,
            new_name: None,
            include_worlds: true,
            update_mods: true,
            disable_incompatible: true,
            install_dependencies: true,
            mod_actions: HashMap::new(),
        },
        |_| {},
        |_, _| None,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, UpgradeError::LinkedInstance));

    // 复制并升级为 Lumi 实例：成功生成独立实例且原 PCL 目录分毫未动
    let outcome = execute(
        &loader_ctx,
        &cf,
        &plan,
        &UpgradeOptions {
            mode: UpgradeMode::Clone,
            clone_name: Some("意外农场 1.21.1".to_owned()),
            new_name: None,
            include_worlds: true,
            update_mods: true,
            disable_incompatible: true,
            install_dependencies: true,
            mod_actions: HashMap::new(),
        },
        |_| {},
        |_, _| None,
    )
    .await
    .unwrap();
    let cloned = instance::load(&game, &outcome.instance_id)
        .unwrap()
        .unwrap();
    assert!(!cloned.is_linked());
    assert_eq!(cloned.config.game_version, "1.21.1");
    let cloned_dir = cloned.game_dir(&game).unwrap();
    assert!(cloned_dir.join("mods").join("demo.jar.disabled").is_file());
    // 外部原目录保持原样
    assert!(ext_ver_dir.join("mods").join("demo.jar").is_file());
}

#[test]
fn partial_curseforge_failure_marks_only_cf_items_unknown_not_incompatible() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path());
    let instance = instance::register(
        &game,
        "cf-partial",
        &InstanceConfig::new(
            "CF Partial",
            "1.20.1",
            Some(LoaderRef {
                kind: LoaderKind::Fabric,
                version: "0.15.0".to_owned(),
            }),
        ),
    )
    .unwrap();

    let mut cf_item = dummy_item("cf-mod.jar", true, false, Some("12345"));
    cf_item.source = Some(crate::content::IdentitySource::CurseForge);
    let mr_item = dummy_item("mr-mod.jar", true, false, Some("AANobbMI"));

    let plan = build_plan(
        &instance,
        "1.21.1".to_owned(),
        Some(LoaderRef {
            kind: LoaderKind::Fabric,
            version: "0.16.0".to_owned(),
        }),
        false,
        true,
        false,
        false,
        true,
        false,
        Vec::new(),
        &[cf_item, mr_item],
        &HashMap::new(),
        &HashSet::new(),
    );
    let cf_res = plan
        .preview
        .mods
        .iter()
        .find(|m| m.file_name == "cf-mod.jar")
        .unwrap();
    let mr_res = plan
        .preview
        .mods
        .iter()
        .find(|m| m.file_name == "mr-mod.jar")
        .unwrap();
    assert_eq!(cf_res.status, ModUpgradeStatus::Unknown);
    assert_eq!(mr_res.status, ModUpgradeStatus::Incompatible);
}
