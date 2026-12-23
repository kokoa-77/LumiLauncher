use super::*;
use lumi_instance::{InstanceConfig, create};
use lumi_meta::patches::MetaPatch;

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn sample(game: &GameDir) -> Instance {
    let dir = game.instance_dir("Pack").unwrap();
    let mut config = InstanceConfig::new(
        "我的整合包",
        "1.21.1",
        Some(LoaderRef {
            kind: LoaderKind::NeoForge,
            version: "21.1.265".to_owned(),
        }),
    );
    config.recommended_memory_mb = Some(4096);
    let instance = create(game, "Pack", &config).unwrap();
    write(&dir.join("mods/on-both.jar"), b"both-mod");
    write(&dir.join("mods/only-here.jar.disabled"), b"local-disabled");
    write(&dir.join("mods/.connector/cache.bin"), b"cache");
    write(&dir.join("mods/readme.txt"), b"x");
    write(&dir.join("resourcepacks/Folder Pack/pack.mcmeta"), b"{}");
    write(&dir.join("shaderpacks/Complementary.zip"), b"shader-zip");
    write(&dir.join("shaderpacks/Complementary.zip.txt"), b"setting=1");
    write(&dir.join("config/a.toml"), b"x=1");
    write(&dir.join("config/jei/bookmarks.ini"), b"secret-bookmark");
    write(&dir.join("patchouli_data.json"), b"{\"viewed\":true}");
    write(&dir.join("options.txt"), b"lang:zh_cn");
    write(&dir.join("journeymap/data/tile.png"), b"tile");
    write(&dir.join("screenshots/shot.png"), b"png");
    write(&dir.join("command_history.txt"), b"/gamemode creative");
    write(&dir.join("servers.dat"), b"servers");
    write(&dir.join("logs/latest.log"), b"log");
    write(&dir.join("essential/account.json"), b"secret");
    write(&dir.join("saves/World/level.dat"), b"nbt");
    write(&dir.join("saves/World/session.lock"), b"lock");
    write(&dir.join("Lumi/content.json"), b"{}");
    write(&dir.join("Lumi/notes.md"), b"Pack notes line 1\nLine 2");
    write(&dir.join("Lumi/libraries/custom-patch.jar"), b"patch-lib");
    let bundle = InstancePatches::new(
        vec![MetaPatch {
            format_version: Some(1),
            uid: "org.example.custom".to_owned(),
            name: Some("Custom Patch".to_owned()),
            version: Some("1.0".to_owned()),
            main_class: None,
            minecraft_arguments: None,
            tweakers: vec!["org.example.Tweaker".to_owned()],
            jvm_args: vec!["-Dexample=true".to_owned()],
            traits: Vec::new(),
            compatible_java_majors: vec![21],
            main_jar: None,
            libraries: Vec::new(),
            maven_files: Vec::new(),
            ..Default::default()
        }],
        false,
    );
    patches::save_for_instance(&dir, &bundle).unwrap();
    instance
}

fn planned(game: &GameDir, instance: &Instance) -> ExportPlan {
    let mut plan = scan_sync(game, instance).unwrap();
    for node in &mut plan.nodes {
        if node.key == "mods/on-both.jar" {
            node.modrinth = Some(ModrinthLink {
                url: "https://cdn.modrinth.com/data/AAAA/versions/BBBB/on-both.jar".to_owned(),
                sha512: "ab".repeat(64),
            });
            node.curseforge = Some(CurseForgeLink {
                project_id: 12345,
                file_id: 67890,
                project_name: "On Both <Mod>".to_owned(),
                author: "Kokoa & Co".to_owned(),
                website_url: Some(
                    "https://www.curseforge.com/minecraft/mc-mods/on-both".to_owned(),
                ),
            });
        }
    }
    plan
}

#[test]
fn preview_applies_semantic_privacy_filter_and_hard_exclusions() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path());
    let instance = sample(&game);
    let preview = planned(&game, &instance).preview(true);

    assert_eq!(preview.name, "我的整合包");
    assert_eq!(preview.patch_count, 1);
    assert!(preview.has_notes);
    assert_eq!(preview.recommended_memory_mb, Some(4096));

    let by_key = |k: &str| preview.items.iter().find(|i| i.key == k);
    // 正常核心内容默认勾选
    assert!(by_key("mods/on-both.jar").unwrap().default_on);
    assert!(by_key("mods/on-both.jar").unwrap().modrinth_linked);
    assert!(by_key("mods/on-both.jar").unwrap().curseforge_linked);
    assert!(by_key("config/a.toml").unwrap().default_on);
    assert!(by_key("options.txt").unwrap().default_on);
    assert!(
        by_key("shaderpacks/Complementary.zip.txt")
            .unwrap()
            .default_on
    );

    // 停用模组、世界默认不勾选
    assert!(!by_key("mods/only-here.jar.disabled").unwrap().default_on);
    assert!(!by_key("saves/World").unwrap().default_on);

    // 隐私与个人缓存归入 Privacy 且默认不勾选
    for privacy_key in [
        "config/jei/bookmarks.ini",
        "patchouli_data.json",
        "journeymap",
        "screenshots",
        "command_history.txt",
        "servers.dat",
    ] {
        let item = by_key(privacy_key).expect(privacy_key);
        assert_eq!(item.group, ExportGroup::Privacy, "{privacy_key}");
        assert!(!item.default_on, "{privacy_key} 默认必须关闭");
    }

    // 硬黑名单永不出现
    for banned in [
        "Lumi/content.json",
        "logs/latest.log",
        "essential/account.json",
    ] {
        assert!(by_key(banned).is_none(), "{banned} 绝不能出现");
    }
}

#[test]
fn writes_all_four_formats_and_round_trips_through_importers() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path());
    let instance = sample(&game);
    let plan = planned(&game, &instance);
    let default_keys: Vec<String> = plan
        .nodes
        .iter()
        .filter(|n| n.default_on)
        .map(|n| n.key.clone())
        .collect();

    // 1. Modrinth (.mrpack)
    let mr_dest = dir.path().join("out.mrpack");
    let mr_sum = plan
        .write(
            &ExportOptions {
                format: ExportFormat::Modrinth,
                name: " 导出的包 ".to_owned(),
                version: "1.2.0".to_owned(),
                author: Some("Tester".to_owned()),
                summary: Some("A great pack".to_owned()),
                recommended_memory_mb: Some(6144),
                selected_keys: default_keys.clone(),
            },
            &mr_dest,
            &CancellationToken::new(),
            |_| {},
        )
        .unwrap();
    assert_eq!(mr_sum.linked, 1);
    let mr_inspected = crate::mrpack::inspect(&mr_dest).unwrap();
    assert_eq!(mr_inspected.preview.name, "导出的包");
    assert_eq!(mr_inspected.preview.version, "1.2.0");
    assert_eq!(mr_inspected.preview.file_count, 1);
    assert!(
        !mr_inspected
            .overrides
            .iter()
            .any(|(_, rel)| rel.contains("bookmarks.ini") || rel.contains("patchouli_data"))
    );

    // 2. CurseForge (.zip + modlist.html)
    let cf_dest = dir.path().join("out-cf.zip");
    let cf_sum = plan
        .write(
            &ExportOptions {
                format: ExportFormat::CurseForge,
                name: "CF Pack".to_owned(),
                version: "2.0.0".to_owned(),
                author: Some("Kokoa".to_owned()),
                summary: None,
                recommended_memory_mb: Some(6144),
                selected_keys: default_keys.clone(),
            },
            &cf_dest,
            &CancellationToken::new(),
            |_| {},
        )
        .unwrap();
    assert_eq!(cf_sum.linked, 1);
    let cf_inspected = crate::curseforge::inspect(&cf_dest).unwrap();
    assert_eq!(cf_inspected.name(), "CF Pack");
    let mut cf_zip = zip::ZipArchive::new(std::fs::File::open(&cf_dest).unwrap()).unwrap();
    let mut modlist = String::new();
    cf_zip
        .by_name(MODLIST_FILE)
        .unwrap()
        .read_to_string(&mut modlist)
        .unwrap();
    assert!(modlist.contains("On Both &lt;Mod&gt; (by Kokoa &amp; Co)"));

    // 3. MultiMC / Prism (.zip，含 patches/*.json、libraries/ 与 notes)
    let mmc_dest = dir.path().join("out-mmc.zip");
    plan.write(
        &ExportOptions {
            format: ExportFormat::MultiMc,
            name: "Prism Pack".to_owned(),
            version: "1.0.0".to_owned(),
            author: None,
            summary: None,
            recommended_memory_mb: Some(4096),
            selected_keys: default_keys.clone(),
        },
        &mmc_dest,
        &CancellationToken::new(),
        |_| {},
    )
    .unwrap();
    let mmc_inspected = crate::multimc::inspect(&mmc_dest).unwrap();
    assert_eq!(mmc_inspected.preview.name, "Prism Pack");
    assert_eq!(mmc_inspected.preview.patch_count, 1);
    assert_eq!(mmc_inspected.preview.recommended_memory_mb, Some(4096));

    // 4. 完整离线包 (.zip，无外链全量内嵌，且可被本启动器重新识别导入)
    let offline_dest = dir.path().join("out-offline.zip");
    let off_sum = plan
        .write(
            &ExportOptions {
                format: ExportFormat::FullOffline,
                name: "Offline Pack".to_owned(),
                version: "1.0.0".to_owned(),
                author: None,
                summary: None,
                recommended_memory_mb: None,
                selected_keys: default_keys,
            },
            &offline_dest,
            &CancellationToken::new(),
            |_| {},
        )
        .unwrap();
    assert_eq!(off_sum.linked, 0);
    assert_eq!(
        crate::detect(&offline_dest).unwrap(),
        crate::PackFormat::Modrinth
    );
    let off_inspected = crate::mrpack::inspect(&offline_dest).unwrap();
    assert_eq!(off_inspected.preview.file_count, 0);
    assert!(
        off_inspected
            .overrides
            .iter()
            .any(|(_, rel)| rel == "mods/on-both.jar")
    );
}

#[test]
fn cancelled_export_leaves_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path());
    let instance = sample(&game);
    let plan = planned(&game, &instance);
    let dest = dir.path().join("out.mrpack");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let options = ExportOptions {
        format: ExportFormat::Modrinth,
        name: String::new(),
        version: "2.0".to_owned(),
        author: None,
        summary: None,
        recommended_memory_mb: None,
        selected_keys: Vec::new(),
    };
    assert!(matches!(
        plan.write(&options, &dest, &cancel, |_| {}),
        Err(ModpackError::Cancelled)
    ));
    assert!(!dest.exists() && !part_path(&dest).exists());
}

#[test]
fn recognizes_content_files() {
    assert_eq!(content_name("mods", "a.jar"), Some(false));
    assert_eq!(content_name("mods", "a.JAR.disabled"), Some(true));
    assert_eq!(content_name("mods", "a.txt"), None);
    assert_eq!(content_name("shaderpacks", "s.zip"), Some(false));
    assert_eq!(content_name("shaderpacks", "s.zip.txt"), None);
    assert_eq!(content_name("resourcepacks", "r.zip.disabled"), None);
}

#[test]
fn normalizes_loader_versions_and_marks_client_packs_server_unsupported() {
    let forge = LoaderRef {
        kind: LoaderKind::Forge,
        version: "1.20.1-47.3.0".to_owned(),
    };
    assert_eq!(canonical_loader_version("1.20.1", &forge), "47.3.0");
    let nf = LoaderRef {
        kind: LoaderKind::NeoForge,
        version: "1.20.1-47.1.106".to_owned(),
    };
    assert_eq!(canonical_loader_version("1.20.1", &nf), "47.1.106");

    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path());
    let instance = sample(&game);
    let mut plan = planned(&game, &instance);
    // 给光影包和停用模组都挂上假外链：光影包应标 server=unsupported，停用模组应留在 overrides/
    for node in &mut plan.nodes {
        if node.key == "shaderpacks/Complementary.zip" || node.key == "mods/only-here.jar.disabled"
        {
            node.modrinth = Some(ModrinthLink {
                url: "https://cdn.modrinth.com/data/x/versions/y/file.zip".to_owned(),
                sha512: "b".repeat(128),
            });
            node.curseforge = Some(CurseForgeLink {
                project_id: 999,
                file_id: 888,
                project_name: "Dummy".to_owned(),
                author: "Dev".to_owned(),
                website_url: None,
            });
        }
    }
    let keys = vec![
        "mods/on-both.jar".to_owned(),
        "mods/only-here.jar.disabled".to_owned(),
        "shaderpacks/Complementary.zip".to_owned(),
        "options.txt".to_owned(),
    ];

    let mr_dest = dir.path().join("env.mrpack");
    let mr_sum = plan
        .write(
            &ExportOptions {
                format: ExportFormat::Modrinth,
                name: "EnvTest".to_owned(),
                version: "1.0.0".to_owned(),
                author: None,
                summary: None,
                recommended_memory_mb: None,
                selected_keys: keys.clone(),
            },
            &mr_dest,
            &CancellationToken::new(),
            |_| {},
        )
        .unwrap();
    // 2 个外链（on-both.jar + shaderpacks/Complementary.zip），2 个内嵌（only-here.jar.disabled + options.txt）
    assert_eq!(mr_sum.linked, 2);
    assert_eq!(mr_sum.bundled, 2);

    let mut mr_zip = zip::ZipArchive::new(std::fs::File::open(&mr_dest).unwrap()).unwrap();
    let mut index_text = String::new();
    mr_zip
        .by_name(INDEX_FILE)
        .unwrap()
        .read_to_string(&mut index_text)
        .unwrap();
    let index_val: serde_json::Value = serde_json::from_str(&index_text).unwrap();
    let files = index_val["files"].as_array().unwrap();
    let shader = files
        .iter()
        .find(|f| f["path"] == "shaderpacks/Complementary.zip")
        .unwrap();
    assert_eq!(shader["env"]["client"], "required");
    assert_eq!(shader["env"]["server"], "unsupported");
    assert!(
        !files
            .iter()
            .any(|f| f["path"] == "mods/only-here.jar.disabled"),
        "停用模组应留在 overrides/ 中保留 .disabled 后缀"
    );
    assert!(
        mr_zip
            .by_name("overrides/mods/only-here.jar.disabled")
            .is_ok()
    );
}

#[tokio::test]
async fn multimc_export_uses_neoforged_uid_and_excludes_jvm_crash_dumps() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path());
    let mut config = InstanceConfig::new(
        "NF Pack",
        "1.21.1",
        Some(LoaderRef {
            kind: LoaderKind::NeoForge,
            version: "21.1.77".to_owned(),
        }),
    );
    config.version_id = "neoforge-21.1.77".to_owned();
    let instance = lumi_instance::register(&game, "nf-pack", &config).unwrap();
    let inst_dir = instance.game_dir(&game).unwrap();
    std::fs::create_dir_all(&inst_dir).unwrap();
    std::fs::write(
        inst_dir.join("hs_err_pid1234.log"),
        b"user=C:\\Users\\secret",
    )
    .unwrap();
    std::fs::write(inst_dir.join("replay_pid56.log"), b"replay").unwrap();
    std::fs::write(inst_dir.join("crash.mdmp"), b"dump").unwrap();
    std::fs::write(inst_dir.join("options.txt"), b"fov:0.0\n").unwrap();

    let plan = scan_plan(&game, &instance).await.unwrap();
    assert!(!plan.nodes.iter().any(|n| n.key.contains("hs_err_pid")));
    assert!(!plan.nodes.iter().any(|n| n.key.contains("replay_pid")));
    assert!(!plan.nodes.iter().any(|n| n.key.ends_with(".mdmp")));

    let mmc_dest = dir.path().join("nf.zip");
    plan.write(
        &ExportOptions {
            format: ExportFormat::MultiMc,
            name: "NF Pack".to_owned(),
            version: "1.0.0".to_owned(),
            author: None,
            summary: None,
            recommended_memory_mb: None,
            selected_keys: vec!["options.txt".to_owned()],
        },
        &mmc_dest,
        &CancellationToken::new(),
        |_| {},
    )
    .unwrap();

    let reinspected = crate::multimc::inspect(&mmc_dest).unwrap();
    assert_eq!(
        reinspected.preview.loader,
        Some(LoaderRef {
            kind: LoaderKind::NeoForge,
            version: "21.1.77".to_owned(),
        })
    );
}

#[tokio::test]
async fn scan_reuses_cached_export_links_and_skips_stale_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path());
    let instance = sample(&game);
    let inst_dir = instance.game_dir(&game).unwrap();
    let both_bytes = std::fs::read(inst_dir.join("mods/on-both.jar")).unwrap();
    let both_sha1 = sha1_of(&inst_dir.join("mods/on-both.jar")).unwrap();
    let shader_bytes = std::fs::read(inst_dir.join("shaderpacks/Complementary.zip")).unwrap();
    let shader_sha1 = sha1_of(&inst_dir.join("shaderpacks/Complementary.zip")).unwrap();

    let store_root = game.root().join(STORE_DIR);
    let mut cache = IdentityCache::load(&store_root);
    cache.remember_modrinth_export_link(
        &both_sha1,
        CachedModrinthExportLink {
            url: "https://cdn.modrinth.com/data/A/versions/B/on-both.jar".to_owned(),
            sha512: "ab".repeat(64),
            size: both_bytes.len() as u64,
        },
    );
    cache.remember_curseforge_export_link(
        &both_sha1,
        CachedCurseForgeExportLink {
            project_id: 111,
            file_id: 222,
            project_name: "Cached Mod".to_owned(),
            author: "Dev".to_owned(),
            website_url: None,
            size: both_bytes.len() as u64,
        },
    );
    // 光影包故意写入错误的文件大小，扫描必须忽略过期缓存
    cache.remember_modrinth_export_link(
        &shader_sha1,
        CachedModrinthExportLink {
            url: "https://cdn.modrinth.com/data/S/versions/T/shader.zip".to_owned(),
            sha512: "cd".repeat(64),
            size: (shader_bytes.len() as u64) + 99,
        },
    );
    cache.save(&store_root).unwrap();

    let mut plan = scan_sync(&game, &instance).unwrap();
    let both_node = plan
        .nodes
        .iter()
        .find(|n| n.key == "mods/on-both.jar")
        .unwrap();
    assert!(both_node.modrinth.is_some());
    assert!(both_node.curseforge.is_some());
    let shader_node = plan
        .nodes
        .iter()
        .find(|n| n.key == "shaderpacks/Complementary.zip")
        .unwrap();
    assert!(shader_node.modrinth.is_none());

    // 将光影包也设为已命中缓存后调用 match_platforms（无 Key CurseForge 不发请求）
    for node in &mut plan.nodes {
        if node.key == "shaderpacks/Complementary.zip" {
            node.modrinth = Some(ModrinthLink {
                url: "https://cdn.modrinth.com/data/S/versions/T/shader.zip".to_owned(),
                sha512: "cd".repeat(64),
            });
        }
    }
    let client = reqwest::Client::new();
    let cf = CurseForge::new(client.clone(), None);
    let report = match_platforms(&client, &cf, &mut plan).await;
    assert_eq!(report.content_total, 2);
    assert_eq!(report.modrinth_from_cache, 2);
    assert_eq!(report.modrinth_linked.len(), 2);
    assert_eq!(report.modrinth_unmatched_on_error, 0);
    assert!(report.modrinth_error.is_none());
}

#[tokio::test]
async fn match_modrinth_batches_preserves_earlier_hits_on_partial_error() {
    let missing = vec![
        (0, "h1".to_owned()),
        (1, "h2".to_owned()),
        (2, "h3".to_owned()),
        (3, "h4".to_owned()),
    ];
    let mut calls = 0usize;
    let (found, err, unmatched) = match_modrinth_batches(&missing, 2, |batch| {
        calls += 1;
        let current = calls;
        async move {
            if current == 1 {
                let mut map = HashMap::new();
                for h in batch {
                    map.insert(
                        h.clone(),
                        modrinth::VersionFile {
                            hashes: HashMap::from([("sha512".to_owned(), "aa".repeat(64))]),
                            url: format!("https://cdn.modrinth.com/{h}.jar"),
                            filename: format!("{h}.jar"),
                            primary: true,
                            size: 100,
                        },
                    );
                }
                Ok(map)
            } else {
                Err(lumi_content::ContentError::Api("batch 2 failed".to_owned()))
            }
        }
    })
    .await;

    assert_eq!(calls, 2);
    assert_eq!(found.len(), 2);
    assert!(found.contains_key("h1") && found.contains_key("h2"));
    assert!(err.unwrap().contains("batch 2 failed"));
    assert_eq!(unmatched, 2);
}

#[tokio::test]
async fn match_curseforge_batches_preserves_earlier_hits_on_partial_error() {
    let missing = vec![(0, 100u32), (1, 200u32), (2, 300u32)];
    let mut calls = 0usize;
    let (found, err, unmatched) = match_curseforge_batches(
        &missing,
        2,
        |fps| {
            calls += 1;
            let current = calls;
            async move {
                if current == 1 {
                    let mut map = HashMap::new();
                    for fp in fps {
                        let json = serde_json::json!({
                            "id": fp + 1,
                            "modId": fp + 10,
                            "displayName": format!("Mod {fp}"),
                            "fileName": format!("mod-{fp}.jar"),
                            "fileFingerprint": fp,
                            "fileLength": 100
                        });
                        let file: lumi_content::curseforge::File =
                            serde_json::from_value(json).unwrap();
                        map.insert(fp, file);
                    }
                    Ok(map)
                } else {
                    Err(lumi_content::ContentError::Api(
                        "cf batch 2 failed".to_owned(),
                    ))
                }
            }
        },
        |_ids| async move { Ok(HashMap::new()) },
    )
    .await;

    assert_eq!(calls, 2);
    assert_eq!(found.len(), 2);
    assert_eq!(found.get(&0).map(|l| l.file_id), Some(101));
    assert_eq!(found.get(&1).map(|l| l.file_id), Some(201));
    assert!(err.unwrap().contains("cf batch 2 failed"));
    assert_eq!(unmatched, 1);
}
