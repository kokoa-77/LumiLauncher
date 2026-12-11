use super::*;

/// 真实接口返回的一个「作者禁止第三方下载」的文件（字段有删减）
const BLOCKED_FILE: &str = r#"{"id":8240430,"gameId":432,"modId":580036,"isAvailable":true,
    "displayName":"[1.6] Enhanced Boss Bars.zip","fileName":"[1.6] Enhanced Boss Bars.zip","releaseType":1,
    "fileStatus":4,"hashes":[{"value":"A6B76044420DEB0FDA21EE8748D4079DDF7A1F9F","algo":1},
    {"value":"60c460e7ec4b6f11b72642f16519f8fc","algo":2}],"fileLength":123242,"downloadUrl":null,
    "gameVersions":["1.21","1.21.1"],"dependencies":[],"fileFingerprint":3259473498}"#;

#[test]
fn parses_a_blocked_file() {
    let file: File = serde_json::from_str(BLOCKED_FILE).unwrap();
    assert_eq!(file.id, 8_240_430);
    assert_eq!(
        file.sha1().as_deref(),
        Some("a6b76044420deb0fda21ee8748d4079ddf7a1f9f"),
        "统一成小写"
    );
    assert_eq!(file.usable_download_url(), None);
    assert_eq!(
        file.file_fingerprint, 3_259_473_498,
        "指纹超过 i32 也能装下"
    );
    assert!(file.is_release());
}

#[test]
fn only_curseforge_cdn_counts_as_a_download_url() {
    let mut file: File = serde_json::from_str(BLOCKED_FILE).unwrap();
    file.download_url = Some("https://edge.forgecdn.net/files/8240/430/a.zip".to_owned());
    assert!(file.usable_download_url().is_some());
    for bad in [
        "http://edge.forgecdn.net/files/a.zip",
        "https://edge.forgecdn.net.evil.com/a.zip",
        "https://evil.com/files/a.zip",
    ] {
        file.download_url = Some(bad.to_owned());
        assert_eq!(file.usable_download_url(), None, "{bad}");
    }
}

#[test]
fn download_page_points_at_the_exact_file() {
    assert_eq!(
        download_page(
            Some("https://www.curseforge.com/minecraft/mc-mods/entityculling/"),
            9_100_286
        )
        .as_deref(),
        Some("https://www.curseforge.com/minecraft/mc-mods/entityculling/download/9100286")
    );
    assert_eq!(download_page(Some("https://evil.com/x"), 1), None);
    assert_eq!(download_page(None, 1), None);
}

#[test]
fn file_compat_tags_extracts_loaders_and_versions() {
    let json = r#"{"id":999,"gameId":432,"modId":123,"displayName":"demo.jar","fileName":"demo.jar",
        "releaseType":1,"hashes":[],"fileLength":100,"gameVersions":["NeoForge","Fabric","26.4","26.4-pre-1","Client"],
        "dependencies":[],"fileFingerprint":1}"#;
    let file: File = serde_json::from_str(json).unwrap();
    let (loaders, versions) = file.compat_tags();
    assert_eq!(loaders, ["neoforge", "fabric"]);
    assert_eq!(versions, ["26.4", "26.4-pre-1"]);
}

#[test]
fn host_header_constants_never_include_neoforge_cdn() {
    assert!(!KEY_HOSTS.contains(&"neoforged.forgecdn.net"));
    assert!(!DOWNLOAD_HOSTS.contains(&"neoforged.forgecdn.net"));
}

#[test]
fn search_hits_reuse_the_common_shape() {
    let json = r#"{"id":238222,"name":"Just Enough Items (JEI)","summary":"View Items",
        "classId":6,"links":{"websiteUrl":"https://www.curseforge.com/minecraft/mc-mods/jei"},
        "logo":{"thumbnailUrl":"https://media.forgecdn.net/avatars/thumbnails/1/2/64/64/x.png"},
        "authors":[{"name":"mezz"}],"downloadCount":1.5e8,"allowModDistribution":true,
        "categories":[{"name":"API and Library"}]}"#;
    let hit = serde_json::from_str::<Mod>(json).unwrap().into_hit();
    assert_eq!(hit.project_id, "238222");
    assert_eq!(hit.author, "mezz");
    assert!(
        hit.icon_url
            .unwrap()
            .starts_with("https://media.forgecdn.net/")
    );
    assert_eq!(hit.display_categories, ["API and Library"]);
    assert_eq!(
        hit.page_url.as_deref(),
        Some("https://www.curseforge.com/minecraft/mc-mods/jei")
    );
    assert!(!hit.manual_only);
}

#[test]
fn hits_whose_author_blocks_launchers_are_manual_only() {
    // 地图常见：作者关了第三方下载，文件没有下载地址，只能去网页上下
    let json = r#"{"id":1059850,"name":"Mini Parkour Paradise","summary":"跑酷",
        "classId":17,"allowModDistribution":false}"#;
    let hit = serde_json::from_str::<Mod>(json).unwrap().into_hit();
    assert!(hit.manual_only);
    // 平台没说的时候不当成禁止
    let unknown = r#"{"id":2,"name":"X","summary":""}"#;
    assert!(
        !serde_json::from_str::<Mod>(unknown)
            .unwrap()
            .into_hit()
            .manual_only
    );
}

#[test]
fn detail_uses_screenshots_author_page_and_falls_back_to_summary() {
    let json = r#"{"id":1,"name":"X","summary":"一句话简介",
        "links":{"websiteUrl":"https://www.curseforge.com/minecraft/mc-mods/x",
                 "sourceUrl":"https://github.com/a/x","issuesUrl":"http://bad.example"},
        "authors":[{"name":"a","url":"https://www.curseforge.com/members/a"}],
        "screenshots":[{"title":"","thumbnailUrl":"https://media.forgecdn.net/t.png","url":"https://media.forgecdn.net/b.png"},
                       {"title":"坏的","url":"ftp://x"}],
        "dateCreated":"2020-01-01T00:00:00Z","dateModified":"2026-11-10T00:00:00Z",
        "latestFilesIndexes":[{"gameVersion":"1.21.1","modLoader":6},{"gameVersion":"1.20.1","modLoader":1},
                              {"gameVersion":"1.21.1","modLoader":4},{"gameVersion":"1.21.1"}]}"#;
    let detail = serde_json::from_str::<Mod>(json)
        .unwrap()
        .into_detail(String::new());
    assert_eq!(detail.body, "一句话简介");
    assert_eq!(detail.body_format, BodyFormat::Html);
    assert_eq!(detail.gallery.len(), 1);
    assert_eq!(
        detail.gallery[0].thumb_url,
        "https://media.forgecdn.net/t.png"
    );
    assert_eq!(detail.gallery[0].title, None);
    assert_eq!(
        detail.hit.gallery_url.as_deref(),
        Some("https://media.forgecdn.net/t.png")
    );
    assert_eq!(
        detail.hit.author_url.as_deref(),
        Some("https://www.curseforge.com/members/a")
    );
    assert_eq!(detail.hit.updated.as_deref(), Some("2026-11-10T00:00:00Z"));
    assert_eq!(detail.published.as_deref(), Some("2020-01-01T00:00:00Z"));
    assert_eq!(detail.links.len(), 1, "http 的问题反馈地址被去掉了");
    assert_eq!(detail.game_versions, ["1.21.1", "1.20.1"]);
    assert_eq!(detail.loaders, ["neoforge", "forge", "fabric"]);
    assert_eq!(detail.members.len(), 1);
    assert_eq!(
        detail.members[0].url.as_deref(),
        Some("https://www.curseforge.com/members/a")
    );
}

#[test]
fn picks_the_newest_release_and_skips_server_packs() {
    let file = |id: u32, release_type: u32, server: bool| {
        let mut f: File = serde_json::from_str(BLOCKED_FILE).unwrap();
        f.id = id;
        f.release_type = release_type;
        f.is_server_pack = server;
        f
    };
    let picked = best_file(vec![file(5, 2, false), file(4, 1, true), file(3, 1, false)]);
    assert_eq!(picked.unwrap().id, 3, "跳过测试版和服务端包");
    let only_beta = best_file(vec![file(5, 2, false), file(4, 3, false)]);
    assert_eq!(only_beta.unwrap().id, 5, "没有正式版就取最新的");
    assert!(best_file(Vec::new()).is_none());
    assert_eq!(
        kind_of_class(Some(class::SHADER)),
        Some(ContentKind::Shader)
    );
    assert_eq!(kind_of_class(Some(class::MODPACK)), None);
    assert_eq!(class_for(ContentKind::ResourcePack), class::RESOURCE_PACK);
}

#[tokio::test]
async fn refuses_to_call_without_a_key() {
    let cf = CurseForge::new(Client::new(), None);
    assert!(!cf.usable());
    assert!(!cf.has_key());
    assert!(cf.download_header().is_none());
    assert!(matches!(
        cf.files(&[1]).await,
        Err(ContentError::NoCurseForgeKey)
    ));
}

/// 真实环境检查（要联网和 `MCL_CURSEFORGE_KEY`，默认不跑）：
/// `cargo test -p launcher-core real_resolve -- --ignored --nocapture`
#[tokio::test]
#[ignore = "要联网和 MCL_CURSEFORGE_KEY"]
async fn real_resolve_marks_how_each_file_is_delivered() {
    let client = lumi_net::build_client().unwrap();
    let cf = CurseForge::from_env(client.clone());
    assert!(cf.has_key(), "没有设置 MCL_CURSEFORGE_KEY");
    let installed = HashSet::new();
    let target = Target {
        game_version: "1.21.1",
        loader: Some(LOADER_NEOFORGE),
        installed: &installed,
    };
    let show = |plan: &[PlanItem]| {
        for item in plan {
            println!(
                "  {:?} {} {} → {:?} {}",
                item.reason,
                item.title,
                item.version_number,
                item.delivery,
                item.page_url.as_deref().unwrap_or("")
            );
        }
    };

    // JEI：允许第三方下载
    let jei = cf
        .resolve(&client, &target, 238_222, ContentKind::Mod)
        .await
        .unwrap();
    show(&jei);
    assert_eq!(jei[0].delivery, Delivery::Direct);

    // Better Fog：作者禁止第三方下载（项目编号从整合包里的文件查）
    let better_fog = cf.files(&[8_938_115]).await.unwrap()[0].mod_id;
    let plan = cf
        .resolve(&client, &target, better_fog, ContentKind::Mod)
        .await
        .unwrap();
    show(&plan);
    assert_ne!(plan[0].delivery, Delivery::Direct);
    if plan[0].delivery == Delivery::Manual {
        let page = plan[0].page_url.as_deref().unwrap();
        assert!(page.starts_with("https://www.curseforge.com/") && page.contains("/download/"));
    }

    // 装光影自动补上 Iris 和它的前置 Sodium
    let shader = cf
        .resolve(&client, &target, 627_557, ContentKind::Shader)
        .await
        .unwrap();
    show(&shader);
    assert!(
        shader
            .iter()
            .any(|p| p.project_id == IRIS_PROJECT.to_string())
    );
    assert!(
        shader.iter().any(|p| p.project_id == "394468"),
        "Iris 的前置 Sodium"
    );
}

#[test]
fn picks_latest_release_file_from_indexes() {
    let indexes = vec![
        FileIndex {
            game_version: "1.21.1".into(),
            file_id: 100,
            release_type: 1,
            mod_loader: Some(LOADER_NEOFORGE),
        },
        FileIndex {
            game_version: "1.21.1".into(),
            file_id: 150,
            release_type: 2,
            mod_loader: Some(LOADER_NEOFORGE),
        },
        FileIndex {
            game_version: "1.21.1".into(),
            file_id: 120,
            release_type: 1,
            mod_loader: Some(LOADER_NEOFORGE),
        },
        FileIndex {
            game_version: "1.21.1".into(),
            file_id: 200,
            release_type: 1,
            mod_loader: Some(LOADER_FABRIC),
        },
    ];
    assert_eq!(
        pick_latest_index(&indexes, "1.21.1", Some(LOADER_NEOFORGE)),
        Some(120)
    );
    assert_eq!(
        pick_latest_index(&indexes, "1.21.1", Some(LOADER_FABRIC)),
        Some(200)
    );
    assert_eq!(
        pick_latest_index(&indexes, "1.20.1", Some(LOADER_NEOFORGE)),
        None
    );
}

#[test]
fn custom_curseforge_key_beats_builtin_and_restores_status() {
    let (key, status) = resolve_startup_key(
        Some(Secret::new("user-key-123".to_owned())),
        Some(Secret::new("builtin-key-456".to_owned())),
    );
    assert_eq!(key.unwrap().expose(), "user-key-123");
    assert_eq!(status.source, CurseForgeKeySource::Custom);

    let cf = CurseForge::new(Client::new(), Some(Secret::new("builtin-key".to_owned())));
    assert_eq!(cf.key_status().source, CurseForgeKeySource::BuiltIn);
    let custom_status = cf.set_custom_key(Some(Secret::new("override-key".to_owned())), true);
    assert_eq!(custom_status.source, CurseForgeKeySource::Custom);
    assert!(custom_status.in_memory_only);
    let cleared = cf.set_custom_key(None, false);
    assert!(!cleared.in_memory_only);
}

#[test]
fn formats_nested_error_chain_and_redacts_secrets() {
    #[derive(Debug)]
    struct Inner(&'static str);
    impl std::fmt::Display for Inner {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }
    impl std::error::Error for Inner {}

    #[derive(Debug)]
    struct Outer(Inner);
    impl std::fmt::Display for Outer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("error sending request")
        }
    }
    impl std::error::Error for Outer {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    let err = Outer(Inner("connect failed x-api-key: SECRET_KEY"));
    let formatted = format_error_chain(&err);
    assert!(formatted.contains("error sending request ← "));
    assert!(!formatted.contains("SECRET_KEY"));
    assert!(formatted.contains("<redacted>"));
}
