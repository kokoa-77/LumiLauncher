use super::*;

fn version(id: &str, kind: &str) -> Version {
    Version {
        id: id.to_owned(),
        project_id: "p".to_owned(),
        name: String::new(),
        version_number: id.to_owned(),
        version_type: kind.to_owned(),
        date_published: None,
        downloads: None,
        changelog: None,
        loaders: Vec::new(),
        game_versions: Vec::new(),
        files: Vec::new(),
        dependencies: Vec::new(),
    }
}

#[test]
fn project_detail_keeps_featured_image_first_and_drops_unsafe_links() {
    let json = r#"{"id":"AANobbMI","slug":"sodium","title":"Sodium","description":"快",
        "body":"Sodium 很快","icon_url":"https://cdn.modrinth.com/i.png","downloads":10,
        "followers":5,"categories":["optimization"],"client_side":"required","server_side":"unsupported",
        "project_type":"mod","published":"2020-01-01T00:00:00Z","updated":"2026-11-01T00:00:00Z",
        "license":{"id":"LicenseRef-Polyform-Shield-1.0.0","name":""},
        "source_url":"https://github.com/CaffeineMC/sodium","issues_url":"http://bad.example",
        "discord_url":"","donation_urls":[{"url":"https://ko-fi.com/x"}],
        "gallery":[{"url":"https://cdn.modrinth.com/b.webp","featured":false,"ordering":0},
                   {"url":"https://cdn.modrinth.com/a.webp","featured":true,"title":"主图","ordering":5},
                   {"url":"javascript:1","featured":false,"ordering":1}]}"#;
    let raw: RawProject = serde_json::from_str(json).unwrap();
    let detail = raw.into_detail(vec![ProjectMember {
        name: "jellysquid3".into(),
        role: Some("Owner".into()),
        avatar_url: None,
        url: Some("https://modrinth.com/user/jellysquid3".into()),
    }]);
    assert_eq!(detail.gallery.len(), 2);
    assert_eq!(detail.gallery[0].url, "https://cdn.modrinth.com/a.webp");
    assert_eq!(detail.gallery[0].title.as_deref(), Some("主图"));
    assert_eq!(
        detail.hit.gallery_url.as_deref(),
        Some("https://cdn.modrinth.com/a.webp")
    );
    assert_eq!(
        detail.hit.author_url.as_deref(),
        Some("https://modrinth.com/user/jellysquid3")
    );
    assert_eq!(detail.hit.side, Some(Side::Client));
    assert_eq!(detail.body_format, BodyFormat::Markdown);
    assert_eq!(detail.license.as_deref(), Some("Polyform Shield 1.0.0"));
    let urls: Vec<&str> = detail.links.iter().map(|l| l.url.as_str()).collect();
    assert_eq!(
        urls,
        [
            "https://github.com/CaffeineMC/sodium",
            "https://ko-fi.com/x"
        ]
    );
}

#[test]
fn server_hits_keep_address_players_and_modpack() {
    let json = r#"{"project_id":"OgcNPs6n","slug":"aero-server","name":"Aero SMP","summary":"Create",
        "author":"printer","game_versions":["1.21.1","26.1"],"gallery":["https://cdn.modrinth.com/a.webp"],
        "minecraft_java_server":{"address":" play.aerosmp.com ","content":{"kind":"modpack","version_id":"GDELFL7Y","project_id":"rVuIYVBN"},
        "ping":{"data":{"players_online":12,"players_max":300}}}}"#;
    let hit = serde_json::from_str::<RawServerHit>(json)
        .unwrap()
        .into_hit()
        .unwrap();
    let server = hit.server.unwrap();
    assert_eq!(server.address, "play.aerosmp.com");
    assert_eq!(server.players_online, Some(12.0));
    assert_eq!(server.modpack_version.as_deref(), Some("GDELFL7Y"));
    // 整合包可以是另一个项目（Modrinth 上 40 个热门服务器里有 3 个这样）
    assert_eq!(server.modpack_project.as_deref(), Some("rVuIYVBN"));
    assert_eq!(server.game_versions, ["26.1", "1.21.1"]);
    assert_eq!(
        hit.page_url.as_deref(),
        Some("https://modrinth.com/project/OgcNPs6n")
    );

    // 没有地址的服务器不要
    let no_address = r#"{"project_id":"x","name":"X","minecraft_java_server":{"address":""}}"#;
    assert!(
        serde_json::from_str::<RawServerHit>(no_address)
            .unwrap()
            .into_hit()
            .is_none()
    );
}

#[test]
fn owner_is_preferred_over_other_members() {
    let members: Vec<RawMember> = serde_json::from_str(
        r#"[{"user":{"username":"helper"},"role":"Member","ordering":0},
            {"user":{"username":"boss"},"role":"Owner","ordering":3}]"#,
    )
    .unwrap();
    let members = members_of(members);
    assert_eq!(members[0].name, "boss");
    assert_eq!(members[0].role.as_deref(), Some("Owner"));
    assert_eq!(
        members[0].url.as_deref(),
        Some("https://modrinth.com/user/boss")
    );
    assert_eq!(members.len(), 2);
    assert!(members_of(Vec::new()).is_empty());
    // 组织的项目没有所有者：项目负责人排在维护者前面（Sodium 就是这样）
    let org: Vec<RawMember> = serde_json::from_str(
        r#"[{"user":{"username":"IMS"},"role":"Maintainer","ordering":0},
            {"user":{"username":"jellysquid3"},"role":"Project Lead","ordering":1}]"#,
    )
    .unwrap();
    assert_eq!(members_of(org)[0].name, "jellysquid3");
}

#[test]
fn search_hit_takes_featured_gallery_and_author_page() {
    let json = r#"{"project_id":"x","slug":"x","title":"X","author":"bad name",
        "featured_gallery":"","gallery":["https://cdn.modrinth.com/g.png"],"date_modified":"2026-11-11T00:00:00Z"}"#;
    let hit: ProjectHit = serde_json::from_str::<RawHit>(json).unwrap().into();
    assert_eq!(
        hit.gallery_url.as_deref(),
        Some("https://cdn.modrinth.com/g.png")
    );
    // 用户名里有空格：不像正常值，不给主页地址
    assert_eq!(hit.author_url, None);
    assert_eq!(hit.updated.as_deref(), Some("2026-11-11T00:00:00Z"));
}

#[test]
fn prefers_the_newest_release() {
    let picked = best_version(vec![
        version("3-beta", "beta"),
        version("2", "release"),
        version("1", "release"),
    ]);
    assert_eq!(picked.unwrap().id, "2");
    let only_beta = best_version(vec![version("3-beta", "beta"), version("2-alpha", "alpha")]);
    assert_eq!(only_beta.unwrap().id, "3-beta");
    assert!(best_version(Vec::new()).is_none());
}

#[test]
fn tells_which_side_a_project_belongs_to() {
    assert_eq!(
        side_of("required", "unsupported"),
        Some(Side::Client),
        "Sodium"
    );
    assert_eq!(side_of("unsupported", "required"), Some(Side::Server));
    assert_eq!(
        side_of("required", "required"),
        Some(Side::Both),
        "Fabric API"
    );
    assert_eq!(
        side_of("optional", "optional"),
        Some(Side::Either),
        "FerriteCore"
    );
    assert_eq!(side_of("required", "optional"), Some(Side::Either));
    assert_eq!(side_of("unknown", "unknown"), None);
    assert_eq!(side_of("", ""), None, "字段缺了不乱猜");
}

#[test]
fn builds_project_pages_only_from_sane_values() {
    assert_eq!(
        modrinth_page("mod", "sodium").as_deref(),
        Some("https://modrinth.com/mod/sodium")
    );
    assert_eq!(
        modrinth_page("shader", "complementary-reimagined").as_deref(),
        Some("https://modrinth.com/shader/complementary-reimagined")
    );
    assert_eq!(modrinth_page("mod", "../evil"), None);
    assert_eq!(modrinth_page("mod", "a?b=c"), None);
    assert_eq!(modrinth_page("unknown", "sodium"), None);
    assert_eq!(modrinth_page("mod", ""), None);
}

#[test]
fn encodes_query_parameters() {
    assert_eq!(encode("sodium extra"), "sodium%20extra");
    assert_eq!(encode("[\"a\"]"), "%5B%22a%22%5D");
    assert_eq!(encode("光影"), "%E5%85%89%E5%BD%B1");
}

#[test]
fn search_url_carries_sort_and_category() {
    let decode = |url: String| {
        url.replace("%5B", "[")
            .replace("%5D", "]")
            .replace("%22", "\"")
            .replace("%3A", ":")
            .replace("%2C", ",")
    };
    let mut facets = vec![vec!["project_type:mod".to_owned()]];
    push_category(&mut facets, Some("technology"));
    push_category(&mut facets, Some("bad\" category"));
    let url =
        decode(search_url("https://x/search", &facets, "", SearchSort::Updated, 40, 20).unwrap());
    assert!(url.contains("index=updated"), "{url}");
    assert!(url.contains("offset=40"), "{url}");
    assert!(
        url.contains(r#"[["project_type:mod"],["categories:technology"]]"#),
        "分类是单独一组（并且），不像分类名的不要：{url}"
    );
    // 「相关性」没有关键词时按下载量，有关键词时按相关度
    let empty = search_url("https://x", &facets, " ", SearchSort::Relevance, 0, 20).unwrap();
    assert!(empty.contains("index=downloads"));
    let text = search_url("https://x", &facets, "jei", SearchSort::Relevance, 0, 20).unwrap();
    assert!(text.contains("index=relevance"));
    assert!(modrinth_category("512x+").is_some());
    assert!(modrinth_category("8x-").is_some());
    assert!(modrinth_category("Tech").is_none());
}

#[test]
fn curseforge_sort_fields_match_the_website() {
    assert_eq!(SearchSort::Relevance.curseforge_field(""), 6);
    assert_eq!(SearchSort::Relevance.curseforge_field("create"), 1);
    assert_eq!(SearchSort::Downloads.curseforge_field("x"), 6);
    assert_eq!(SearchSort::Updated.curseforge_field(""), 3);
    assert_eq!(SearchSort::Newest.curseforge_field(""), 11);
}

#[test]
fn parses_real_search_hits() {
    let json = r#"{"hits":[{"project_id":"AANobbMI","project_type":"mod","slug":"sodium","author":"jellysquid3",
        "title":"Sodium","description":"fast","categories":["fabric"],"display_categories":["optimization"],
        "versions":["1.21.1"],"downloads":100,"follows":5,"icon_url":"https://cdn.modrinth.com/i.png"}],
        "offset":0,"limit":20,"total_hits":1}"#;
    let response: SearchResponse = serde_json::from_str(json).unwrap();
    assert_eq!(response.hits[0].project_id, "AANobbMI");
    assert_eq!(
        response.hits[0].icon_url.as_deref(),
        Some("https://cdn.modrinth.com/i.png")
    );
    assert_eq!(response.total_hits, 1);
}

#[test]
fn primary_file_falls_back_to_the_first() {
    let file = |name: &str, primary: bool| VersionFile {
        url: String::new(),
        filename: name.to_owned(),
        primary,
        size: 0,
        hashes: HashMap::new(),
    };
    let mut v = version("1", "release");
    v.files = vec![file("a.jar", false), file("b.jar", true)];
    assert_eq!(v.primary_file().unwrap().filename, "b.jar");
    v.files = vec![file("a.jar", false)];
    assert_eq!(v.primary_file().unwrap().filename, "a.jar");
}

#[test]
fn quilt_mod_loader_includes_fabric_fallback() {
    assert_eq!(
        loaders_for(ContentKind::Mod, Some("quilt")),
        vec!["quilt", "fabric"]
    );
    assert_eq!(
        loaders_for(ContentKind::Mod, Some("fabric")),
        vec!["fabric"]
    );
}

#[test]
fn modpack_search_quilt_facets_and_pack_versions_url_support_unfiltered_and_vanilla() {
    // 未选加载器搜整合包不强加 PACK_LOADERS 过滤（防止过滤掉 26.4 / Vanilla / 自定义加载器整合包）
    assert_eq!(
        modpack_search_facets(None, None),
        vec![vec!["project_type:modpack".to_owned()]]
    );
    assert_eq!(
        modpack_search_facets(Some("26.4"), Some("neoforge")),
        vec![
            vec!["project_type:modpack".to_owned()],
            vec!["versions:26.4".to_owned()],
            vec!["categories:neoforge".to_owned()],
        ]
    );

    // 搜 Quilt 模组时同步并入 Fabric 模组
    let quilt_facets = mod_search_facets(ContentKind::Mod, None, Some("quilt"), false);
    assert!(quilt_facets.iter().any(|group| group
        == &vec![
            "categories:quilt".to_owned(),
            "categories:fabric".to_owned()
        ]));

    // pack_versions 允许原版数据包/纯数据包整合包 ("minecraft")
    assert!(PACK_LOADERS.contains(&"minecraft"));
    let url = pack_versions_url("test-pack").unwrap();
    assert!(url.contains("minecraft"));
}
