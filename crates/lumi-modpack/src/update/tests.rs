use std::io::Write;

use zip::write::SimpleFileOptions;

use super::apply::*;
use super::*;
use crate::mrpack;
use lumi_instance::{InstanceConfig, LoaderKind, LoaderRef};

fn sha1_of(bytes: &[u8]) -> String {
    let mut h = Sha1::new();
    h.update(bytes);
    to_hex(&h.finalize())
}

fn make_mrpack(
    dir: &Path,
    filename: &str,
    version_id: &str,
    mc_version: &str,
    loader_version: &str,
    downloads: &[(&str, &[u8])],
    overrides: &[(&str, &[u8])],
) -> PathBuf {
    let path = dir.join(filename);
    let file = std::fs::File::create(&path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default();

    let files_json: Vec<serde_json::Value> = downloads
        .iter()
        .map(|(rel, content)| {
            serde_json::json!({
                "path": rel,
                "hashes": { "sha1": sha1_of(content) },
                "env": { "client": "required", "server": "required" },
                "downloads": [format!("https://cdn.modrinth.com/data/test/{rel}")],
                "fileSize": content.len(),
            })
        })
        .collect();
    let index = serde_json::json!({
        "formatVersion": 1,
        "game": "minecraft",
        "versionId": version_id,
        "name": "Lumi Test Pack",
        "files": files_json,
        "dependencies": {
            "minecraft": mc_version,
            "fabric-loader": loader_version,
        }
    });
    zip.start_file("modrinth.index.json", options).unwrap();
    zip.write_all(serde_json::to_string(&index).unwrap().as_bytes())
        .unwrap();

    for (rel, content) in overrides {
        zip.start_file(format!("overrides/{rel}"), options).unwrap();
        zip.write_all(content).unwrap();
    }
    zip.finish().unwrap();
    path
}

#[tokio::test]
async fn three_way_diff_update_and_lossless_rollback() {
    let root = tempfile::tempdir().unwrap();
    let game = GameDir::new(root.path());
    let packs_dir = root.path().join("packs");
    std::fs::create_dir_all(&packs_dir).unwrap();

    // v1 文件内容
    let mod_keep_v1 = b"mod-keep-bytes-v1";
    let mod_upgrade_v1 = b"mod-upgrade-bytes-v1";
    let mod_removed_v1 = b"mod-removed-bytes-v1";
    let cfg_auto_v1 = b"auto=1\n";
    let cfg_edited_v1 = b"theme=dark\n";

    // v2 文件内容
    let mod_upgrade_v2 = b"mod-upgrade-bytes-v2-newer";
    let mod_added_v2 = b"mod-added-bytes-v2";
    let cfg_auto_v2 = b"auto=2\n";
    let cfg_edited_v2 = b"theme=light\n";

    // 1. 构造 v1 实例 + 写入 pack-origin.json
    let mut config = InstanceConfig::new(
        "Lumi Test Pack",
        "1.21.1",
        Some(LoaderRef {
            kind: LoaderKind::Fabric,
            version: "0.16.9".to_owned(),
        }),
    );
    config.source = Some(PackSource {
        kind: "mrpack".to_owned(),
        name: "Lumi Test Pack".to_owned(),
        version: "1.0.0".to_owned(),
        project_id: Some("proj123".to_owned()),
        version_id: Some("ver1".to_owned()),
        cover_url: Some("https://cdn.modrinth.com/cover.png".to_owned()),
    });
    let inst = instance::register(&game, "test-pack", &config).unwrap();
    let inst_dir = inst.game_dir(&game).unwrap();

    let write_inst = |rel: &str, bytes: &[u8]| {
        let p = inst_dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    };
    write_inst("mods/keep.jar", mod_keep_v1);
    write_inst("mods/upgrade.jar", mod_upgrade_v1);
    write_inst("mods/removed.jar", mod_removed_v1);
    write_inst("config/auto.toml", cfg_auto_v1);
    write_inst("config/custom.toml", cfg_edited_v1);

    let v1_origin = PackOriginManifest {
        format_version: MANIFEST_FORMAT,
        kind: "mrpack".to_owned(),
        name: "Lumi Test Pack".to_owned(),
        version: "1.0.0".to_owned(),
        project_id: Some("proj123".to_owned()),
        version_id: Some("ver1".to_owned()),
        files: BTreeMap::from([
            ("mods/keep.jar".to_owned(), sha1_of(mod_keep_v1)),
            ("mods/upgrade.jar".to_owned(), sha1_of(mod_upgrade_v1)),
            ("mods/removed.jar".to_owned(), sha1_of(mod_removed_v1)),
            ("config/auto.toml".to_owned(), sha1_of(cfg_auto_v1)),
            ("config/custom.toml".to_owned(), sha1_of(cfg_edited_v1)),
        ]),
    };
    save_origin(&inst_dir, &v1_origin).unwrap();

    // 2. 玩家自己改动：自加 2 个模组、改了 config/custom.toml、建了存档 saves/World1
    let player_mod_1 = b"player-added-mod-1";
    let player_mod_2 = b"player-added-mod-2";
    let player_cfg = b"theme=lumi-custom-edited\n";
    let player_world = b"precious-world-level-dat";
    write_inst("mods/player-extra-1.jar", player_mod_1);
    write_inst("mods/player-extra-2.jar", player_mod_2);
    write_inst("config/custom.toml", player_cfg);
    write_inst("saves/World1/level.dat", player_world);

    // 3. 制作 v2 `.mrpack`（升级 1 个模组、新增 1 个模组、移除 1 个模组、更新 2 个配置、还带一个试图写 saves/ 的覆盖）
    let v2_pack = make_mrpack(
        &packs_dir,
        "pack-v2.mrpack",
        "2.0.0",
        "1.21.4",
        "0.16.10",
        &[
            ("mods/keep.jar", mod_keep_v1),
            ("mods/upgrade.jar", mod_upgrade_v2),
            ("mods/added.jar", mod_added_v2),
        ],
        &[
            ("config/auto.toml", cfg_auto_v2),
            ("config/custom.toml", cfg_edited_v2),
            ("saves/World1/level.dat", b"evil-overwrite-attempt"),
        ],
    );
    let mut target_plan = mrpack::inspect(&v2_pack).unwrap();
    target_plan.origin = Some(crate::PackOrigin {
        project_id: "proj123".to_owned(),
        version_id: "ver2".to_owned(),
    });

    // 4. 运行三方比对预览
    let update_plan = preview(
        &game,
        &inst,
        target_plan,
        Some("## 2.0.0\n- Upgraded!".to_owned()),
        BodyFormat::Markdown,
        None,
    )
    .await
    .unwrap();

    assert!(update_plan.preview.has_origin_baseline);
    assert!(update_plan.preview.has_worlds);
    assert!(update_plan.preview.mc_version_changed);
    assert!(!update_plan.preview.is_downgrade);
    assert_eq!(update_plan.preview.added_count, 1);
    assert_eq!(update_plan.preview.updated_count, 2); // mods/upgrade.jar + config/auto.toml
    assert_eq!(update_plan.preview.removed_count, 1); // mods/removed.jar
    assert_eq!(update_plan.preview.unchanged_count, 1); // mods/keep.jar
    assert_eq!(update_plan.preview.player_added_count, 2);
    assert_eq!(update_plan.preview.player_modified_count, 1); // config/custom.toml

    // 5. 模拟把目标下载/覆盖文件放到暂存目录并执行事务应用（默认不覆盖玩家改过的配置）
    let staging = tempfile::tempdir().unwrap();
    let stage_file = |rel: &str, bytes: &[u8]| {
        let p = staging.path().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, bytes).unwrap();
        p
    };
    let writes = vec![
        PreparedWrite {
            disk_path: Some("mods/upgrade.jar".to_owned()),
            rel_path: "mods/upgrade.jar".to_owned(),
            staged_file: stage_file("mods/upgrade.jar", mod_upgrade_v2),
            sha1: sha1_of(mod_upgrade_v2),
            kind: WriteKind::Updated,
        },
        PreparedWrite {
            disk_path: None,
            rel_path: "mods/added.jar".to_owned(),
            staged_file: stage_file("mods/added.jar", mod_added_v2),
            sha1: sha1_of(mod_added_v2),
            kind: WriteKind::Added,
        },
        PreparedWrite {
            disk_path: Some("config/auto.toml".to_owned()),
            rel_path: "config/auto.toml".to_owned(),
            staged_file: stage_file("config/auto.toml", cfg_auto_v2),
            sha1: sha1_of(cfg_auto_v2),
            kind: WriteKind::Updated,
        },
    ];
    let outcome = apply_staged_update(
        &game,
        &inst,
        &update_plan,
        "fabric-loader-0.16.10-1.21.4".to_owned(),
        writes,
        vec!["mods/removed.jar".to_owned()],
        1,
        0,
    )
    .await
    .unwrap();

    assert_eq!(outcome.added, 1);
    assert_eq!(outcome.updated, 2);
    assert_eq!(outcome.removed, 1);
    assert_eq!(outcome.preserved_player_added, 2);
    assert_eq!(outcome.preserved_player_modified, 1);

    // 验证更新后的磁盘状态
    assert_eq!(
        std::fs::read(inst_dir.join("mods/keep.jar")).unwrap(),
        mod_keep_v1
    );
    assert_eq!(
        std::fs::read(inst_dir.join("mods/upgrade.jar")).unwrap(),
        mod_upgrade_v2
    );
    assert_eq!(
        std::fs::read(inst_dir.join("mods/added.jar")).unwrap(),
        mod_added_v2
    );
    assert!(!inst_dir.join("mods/removed.jar").exists());
    assert_eq!(
        std::fs::read(inst_dir.join("config/auto.toml")).unwrap(),
        cfg_auto_v2
    );
    // 玩家改过的配置、自加模组、存档 100% 完整保留！
    assert_eq!(
        std::fs::read(inst_dir.join("config/custom.toml")).unwrap(),
        player_cfg
    );
    assert_eq!(
        std::fs::read(inst_dir.join("mods/player-extra-1.jar")).unwrap(),
        player_mod_1
    );
    assert_eq!(
        std::fs::read(inst_dir.join("mods/player-extra-2.jar")).unwrap(),
        player_mod_2
    );
    assert_eq!(
        std::fs::read(inst_dir.join("saves/World1/level.dat")).unwrap(),
        player_world
    );

    // 验证 instance.json 与封面 URL 保留
    let updated_inst = instance::load(&game, "test-pack").unwrap().unwrap();
    assert_eq!(updated_inst.config.game_version, "1.21.4");
    assert_eq!(
        updated_inst.config.source.as_ref().unwrap().version,
        "2.0.0"
    );
    assert_eq!(
        updated_inst
            .config
            .source
            .as_ref()
            .unwrap()
            .cover_url
            .as_deref(),
        Some("https://cdn.modrinth.com/cover.png")
    );
    assert!(rollback_summary(&inst_dir).is_some());

    // 6. 执行一键无损回滚！
    let rb = rollback(&game, "test-pack").await.unwrap();
    assert_eq!(rb.restored_version, "1.0.0");
    assert_eq!(rb.reverted_from, "2.0.0");
    assert_eq!(rb.restored_files, 3); // mods/removed.jar + mods/upgrade.jar + config/auto.toml
    assert_eq!(rb.removed_files, 1); // mods/added.jar
    assert!(rollback_summary(&inst_dir).is_none());

    // 验证回滚后的所有文件与元数据完全回到更新前状态！
    assert_eq!(
        std::fs::read(inst_dir.join("mods/keep.jar")).unwrap(),
        mod_keep_v1
    );
    assert_eq!(
        std::fs::read(inst_dir.join("mods/upgrade.jar")).unwrap(),
        mod_upgrade_v1
    );
    assert_eq!(
        std::fs::read(inst_dir.join("mods/removed.jar")).unwrap(),
        mod_removed_v1
    );
    assert!(!inst_dir.join("mods/added.jar").exists());
    assert_eq!(
        std::fs::read(inst_dir.join("config/auto.toml")).unwrap(),
        cfg_auto_v1
    );
    assert_eq!(
        std::fs::read(inst_dir.join("config/custom.toml")).unwrap(),
        player_cfg
    );
    assert_eq!(
        std::fs::read(inst_dir.join("mods/player-extra-1.jar")).unwrap(),
        player_mod_1
    );
    assert_eq!(
        std::fs::read(inst_dir.join("mods/player-extra-2.jar")).unwrap(),
        player_mod_2
    );
    assert_eq!(
        std::fs::read(inst_dir.join("saves/World1/level.dat")).unwrap(),
        player_world
    );

    let rolled_inst = instance::load(&game, "test-pack").unwrap().unwrap();
    assert_eq!(rolled_inst.config.game_version, "1.21.1");
    assert_eq!(rolled_inst.config.source.as_ref().unwrap().version, "1.0.0");
    assert_eq!(load_origin(&inst_dir).unwrap().unwrap(), v1_origin);
}

#[tokio::test]
async fn missing_origin_baseline_never_deletes_unknown_player_files() {
    let root = tempfile::tempdir().unwrap();
    let game = GameDir::new(root.path());
    let packs_dir = root.path().join("packs");
    std::fs::create_dir_all(&packs_dir).unwrap();

    let config = InstanceConfig::new("Legacy Pack", "1.21.1", None);
    let inst = instance::register(&game, "legacy-pack", &config).unwrap();
    let inst_dir = inst.game_dir(&game).unwrap();
    std::fs::create_dir_all(inst_dir.join("mods")).unwrap();
    std::fs::write(inst_dir.join("mods/unknown-existing.jar"), b"keep-me").unwrap();

    let pack = make_mrpack(
        &packs_dir,
        "new.mrpack",
        "1.1.0",
        "1.21.1",
        "0.16.10",
        &[("mods/brand-new.jar", b"new-bytes")],
        &[],
    );
    let target_plan = mrpack::inspect(&pack).unwrap();
    let update_plan = preview(&game, &inst, target_plan, None, BodyFormat::Markdown, None)
        .await
        .unwrap();

    assert!(!update_plan.preview.has_origin_baseline);
    assert_eq!(update_plan.preview.removed_count, 0);
    assert_eq!(update_plan.preview.added_count, 1);
    assert_eq!(update_plan.preview.player_added_count, 1);
}

#[test]
fn mc_downgrade_detection_works() {
    assert!(is_mc_downgrade("1.21.4", "1.21.1"));
    assert!(is_mc_downgrade("1.21.1", "1.20.4"));
    assert!(!is_mc_downgrade("1.21.1", "1.21.4"));
    assert!(!is_mc_downgrade("1.21.1", "1.21.1"));
}

#[tokio::test]
async fn interrupted_pack_update_recovers_cleanly_on_startup() {
    let root = tempfile::tempdir().unwrap();
    let game = GameDir::new(root.path());
    let mut config = InstanceConfig::new("Crash Pack", "1.21.1", None);
    config.source = Some(PackSource {
        kind: "mrpack".to_owned(),
        name: "Crash Pack".to_owned(),
        version: "1.0.0".to_owned(),
        project_id: Some("proj".to_owned()),
        version_id: Some("v1".to_owned()),
        cover_url: None,
    });
    let inst = instance::register(&game, "crash-pack", &config).unwrap();
    let inst_dir = inst.game_dir(&game).unwrap();
    std::fs::create_dir_all(inst_dir.join("mods")).unwrap();
    std::fs::create_dir_all(inst_dir.join(META_DIR)).unwrap();

    let old_mod_bytes = b"old-mod-v1";
    let old_mod_path = inst_dir.join("mods/core-1.0.jar");
    std::fs::write(&old_mod_path, old_mod_bytes).unwrap();
    let old_sha1 = sha1_file(&old_mod_path).await.unwrap();

    let store = ContentStore::new(game.root().join(STORE_DIR));
    store.add_copy(&old_mod_path, &old_sha1).await.unwrap();

    // 模拟写盘到一半崩溃：旧文件已被删除、新文件已写入、pack-rollback.json 仍标记 in_progress = true
    std::fs::remove_file(&old_mod_path).unwrap();
    std::fs::write(inst_dir.join("mods/core-2.0.jar"), b"partial-v2").unwrap();

    let record = PackRollbackRecord {
        format_version: MANIFEST_FORMAT,
        created_at: 1_700_000_000_000.0,
        from_pack_name: "Crash Pack".to_owned(),
        from_pack_version: "1.0.0".to_owned(),
        to_pack_version: "2.0.0".to_owned(),
        prev_game_version: "1.21.1".to_owned(),
        prev_loader: None,
        prev_version_id: "1.21.1".to_owned(),
        prev_source: config.source.clone(),
        prev_recommended_memory_mb: None,
        prev_origin: None,
        prev_patches: None,
        restored_files: vec![RollbackFile {
            path: "mods/core-1.0.jar".to_owned(),
            sha1: old_sha1,
        }],
        added_files: vec![RollbackFile {
            path: "mods/core-2.0.jar".to_owned(),
            sha1: "0000000000000000000000000000000000000000".to_owned(),
        }],
        in_progress: true,
    };
    write_json_atomic(&inst_dir.join(META_DIR).join(ROLLBACK_FILE), &record).unwrap();

    assert!(has_pending_update(&inst_dir));
    assert!(rollback_summary(&inst_dir).is_none());

    let recovered = recover_pending(&game, "crash-pack").await.unwrap().unwrap();
    assert_eq!(recovered.restored_version, "1.0.0");
    assert_eq!(recovered.reverted_from, "2.0.0");
    assert_eq!(recovered.restored_files, 1);
    assert_eq!(recovered.removed_files, 1);

    assert!(!has_pending_update(&inst_dir));
    assert!(!inst_dir.join("mods/core-2.0.jar").exists());
    assert_eq!(std::fs::read(&old_mod_path).unwrap(), old_mod_bytes);
}

#[tokio::test]
async fn preserves_disabled_mod_state_across_renamed_version_update() {
    let root = tempfile::tempdir().unwrap();
    let game = GameDir::new(root.path());
    let packs_dir = root.path().join("packs");
    std::fs::create_dir_all(&packs_dir).unwrap();

    let config = InstanceConfig::new("Disabled Test", "1.21.1", None);
    let inst = instance::register(&game, "disabled-test", &config).unwrap();
    let inst_dir = inst.game_dir(&game).unwrap();
    std::fs::create_dir_all(inst_dir.join("mods")).unwrap();
    let v1_bytes = b"sodium-v1-bytes";
    std::fs::write(
        inst_dir.join("mods/sodium-fabric-0.5.8.jar.disabled"),
        v1_bytes,
    )
    .unwrap();

    let mut origin_files = BTreeMap::new();
    origin_files.insert("mods/sodium-fabric-0.5.8.jar".to_owned(), sha1_of(v1_bytes));
    save_origin(
        &inst_dir,
        &PackOriginManifest {
            format_version: MANIFEST_FORMAT,
            kind: "mrpack".to_owned(),
            name: "Disabled Test".to_owned(),
            version: "1.0.0".to_owned(),
            project_id: None,
            version_id: None,
            files: origin_files,
        },
    )
    .unwrap();

    let pack = make_mrpack(
        &packs_dir,
        "v2.mrpack",
        "2.0.0",
        "1.21.1",
        "0.16.10",
        &[("mods/sodium-fabric-0.6.0.jar", b"sodium-v2-bytes")],
        &[],
    );
    let target_plan = mrpack::inspect(&pack).unwrap();
    let plan = preview(&game, &inst, target_plan, None, BodyFormat::Markdown, None)
        .await
        .unwrap();
    let install_op = plan.ops.iter().find_map(|op| match op {
        PlannedOp::Install(tf) if tf.rel_path == "mods/sodium-fabric-0.6.0.jar" => Some(tf),
        _ => None,
    });
    assert!(install_op.unwrap().keep_disabled);
}

#[tokio::test]
async fn skipped_manual_file_is_not_written_into_pack_origin() {
    let root = tempfile::tempdir().unwrap();
    let game = GameDir::new(root.path());
    let inst = instance::register(
        &game,
        "manual-skip",
        &InstanceConfig::new("Manual Skip", "1.21.1", None),
    )
    .unwrap();
    let inst_dir = inst.game_dir(&game).unwrap();
    std::fs::create_dir_all(inst_dir.join(META_DIR)).unwrap();

    let packs_dir = root.path().join("packs");
    std::fs::create_dir_all(&packs_dir).unwrap();
    let pack = make_mrpack(
        &packs_dir,
        "v2.mrpack",
        "2.0.0",
        "1.21.1",
        "0.16.10",
        &[("mods/opt.jar", b"ok")],
        &[],
    );
    let mut target_plan = mrpack::inspect(&pack).unwrap();
    target_plan.preview.manual_files.push(ManualFile {
        project_id: 7,
        file_id: 42,
        project_name: "Restricted".to_owned(),
        display_name: "Restricted".to_owned(),
        file_name: "restricted.jar".to_owned(),
        size: 128.0,
        required: false,
        kind: lumi_content::ContentKind::Mod,
        page_url: Some("https://www.curseforge.com/projects/7".to_owned()),
        icon_url: None,
        sha1: "1111111111111111111111111111111111111111".to_owned(),
        path: "mods/restricted.jar".to_owned(),
    });
    let update_plan = preview(&game, &inst, target_plan, None, BodyFormat::Markdown, None)
        .await
        .unwrap();

    let skipped = HashSet::from(["mods/restricted.jar".to_owned()]);
    apply_staged_update_with_extras(
        &game,
        &inst,
        &update_plan,
        "1.21.1".to_owned(),
        Vec::new(),
        Vec::new(),
        0,
        1,
        &skipped,
        None,
    )
    .await
    .unwrap();

    let saved_origin = load_origin(&inst_dir).unwrap().unwrap();
    assert!(!saved_origin.files.contains_key("mods/restricted.jar"));
    assert!(saved_origin.files.contains_key("mods/opt.jar"));
}

#[test]
fn normalizes_mod_stems_with_26_x_mc_suffixes() {
    assert_eq!(
        normalize_mod_stem("mods/sodium-mc26.4-0.7.0.jar").as_deref(),
        Some("sodium")
    );
    assert_eq!(
        normalize_mod_stem("mods/foo_mc26.4.1-beta.jar.disabled").as_deref(),
        Some("foo")
    );
    assert_eq!(
        normalize_mod_stem("mods/bar+MC26.4-1.0.jar").as_deref(),
        Some("bar")
    );
}
