use super::*;
use lumi_meta::version::{Artifact, Extract, LibraryDownloads};

fn windows() -> Environment {
    Environment {
        os_name: "windows".into(),
        os_arch: "x86_64".into(),
        os_version: "10.0".into(),
        features: BTreeMap::new(),
    }
}

#[test]
fn old_style_natives_are_extracted_not_put_on_classpath() {
    let lwjgl_platform = Library {
        name: "org.lwjgl.lwjgl:lwjgl-platform:2.9.4-nightly-20150209".into(),
        natives: Some(BTreeMap::from([("windows".into(), "natives-windows".into())])),
        extract: Some(Extract {
            exclude: vec!["META-INF/".into()],
        }),
        downloads: Some(LibraryDownloads {
            artifact: None,
            classifiers: Some(BTreeMap::from([(
                "natives-windows".into(),
                Artifact {
                    path: Some(
                        "org/lwjgl/lwjgl/lwjgl-platform/2.9.4-nightly-20150209/lwjgl-platform-2.9.4-nightly-20150209-natives-windows.jar"
                            .into(),
                    ),
                    url: "https://libraries.minecraft.net/x.jar".into(),
                    sha1: Some("aa".into()),
                    size: Some(1),
                },
            )])),
        }),
        ..Library::default()
    };
    let version = VersionJson {
        libraries: vec![lwjgl_platform],
        ..VersionJson::default()
    };
    let files = plan_libraries(&version, &GameDir::new("D:/mc"), &windows()).unwrap();

    assert_eq!(files.len(), 1, "只有本地库、没有主 jar");
    assert!(!files[0].on_classpath);
    assert_eq!(
        files[0].extract_natives.as_deref(),
        Some(&["META-INF/".to_owned()][..])
    );
}

#[test]
fn maven_style_libraries_get_a_url_from_the_repository() {
    let fabric = Library {
        name: "net.fabricmc:fabric-loader:0.16.9".into(),
        url: Some("https://maven.fabricmc.net/".into()),
        sha1: Some("bb".into()),
        ..Library::default()
    };
    let version = VersionJson {
        libraries: vec![fabric],
        ..VersionJson::default()
    };
    let files = plan_libraries(&version, &GameDir::new("D:/mc"), &windows()).unwrap();

    let item = files[0].download.as_ref().unwrap();
    assert_eq!(
        item.urls[0],
        "https://maven.fabricmc.net/net/fabricmc/fabric-loader/0.16.9/fabric-loader-0.16.9.jar"
    );
    assert!(files[0].on_classpath);
}

#[test]
fn libraries_without_url_must_already_exist() {
    let generated = Library {
        name: "net.neoforged:neoforge:21.1.77:client".into(),
        downloads: Some(LibraryDownloads {
            artifact: Some(Artifact {
                path: Some("net/neoforged/neoforge/21.1.77/neoforge-21.1.77-client.jar".into()),
                url: String::new(),
                sha1: None,
                size: None,
            }),
            classifiers: None,
        }),
        ..Library::default()
    };
    let version = VersionJson {
        libraries: vec![generated],
        ..VersionJson::default()
    };
    let files = plan_libraries(&version, &GameDir::new("D:/mc"), &windows()).unwrap();
    assert!(
        files[0].download.is_none(),
        "没有地址就不下载，由安装器生成"
    );
}

#[test]
fn hostile_library_paths_are_rejected() {
    let evil = Library {
        name: "a:b:1".into(),
        downloads: Some(LibraryDownloads {
            artifact: Some(Artifact {
                path: Some("../../Windows/evil.dll".into()),
                url: "https://x/y".into(),
                sha1: None,
                size: None,
            }),
            classifiers: None,
        }),
        ..Library::default()
    };
    let version = VersionJson {
        libraries: vec![evil],
        ..VersionJson::default()
    };
    let result = plan_libraries(&version, &GameDir::new("D:/mc"), &windows());
    assert!(matches!(result, Err(InstallError::UnsafePath(_))));
}

#[test]
fn real_1_21_1_plan_matches_the_official_layout() {
    let version =
        VersionJson::parse("1.21.1", include_bytes!("../tests/fixtures/1.21.1.json")).unwrap();
    let files = plan_libraries(&version, &GameDir::new("D:/mc"), &windows()).unwrap();
    assert_eq!(files.len(), 70, "和实测的「当前系统需要 70 个」一致");
    assert!(
        files
            .iter()
            .all(|f| f.on_classpath && f.extract_natives.is_none()),
        "1.19 以后的本地库也放 classpath，由 LWJGL 自己解压"
    );
    assert!(files.iter().all(|f| f.download.is_some()));
}

#[test]
fn legacy_library_urls_upgrade_to_https_with_official_fallbacks() {
    let forge_lib = Library {
        name: "com.typesafe.akka:akka-actor_2.11:2.3.3".into(),
        url: Some("http://files.minecraftforge.net/maven/".into()),
        ..Library::default()
    };
    let version = VersionJson {
        libraries: vec![forge_lib],
        ..VersionJson::default()
    };
    let files = plan_libraries(&version, &GameDir::new("D:/mc"), &windows()).unwrap();
    let urls = &files[0].download.as_ref().unwrap().urls;
    assert_eq!(
        urls[0],
        "https://maven.minecraftforge.net/com/typesafe/akka/akka-actor_2.11/2.3.3/akka-actor_2.11-2.3.3.jar"
    );
    assert!(
        urls.iter()
            .any(|u| u.starts_with("https://libraries.minecraft.net/"))
    );
    assert!(
        urls.iter()
            .any(|u| u.starts_with("https://repo1.maven.org/maven2/"))
    );
}

#[test]
fn collects_26_2_natives_subdirectories_from_jvm_args() {
    let version = VersionJson {
        arguments: Some(lumi_meta::Arguments {
            game: Vec::new(),
            jvm: vec![
                lumi_meta::Argument::Plain("-Djava.library.path=${natives_directory}/java".into()),
                lumi_meta::Argument::Plain("-Djna.tmpdir=${natives_directory}/jna".into()),
                lumi_meta::Argument::Plain(
                    "-Dorg.lwjgl.system.SharedLibraryExtractPath=${natives_directory}/lwjgl".into(),
                ),
                lumi_meta::Argument::Plain(
                    "-Dio.netty.native.workdir=${natives_directory}/netty".into(),
                ),
                lumi_meta::Argument::Plain("-Dduplicate=${natives_directory}/java".into()),
            ],
        }),
        ..VersionJson::default()
    };
    assert_eq!(
        natives_subdirs(&version, &windows()),
        vec!["java", "jna", "lwjgl", "netty"]
    );
}

#[test]
fn earlier_pinned_library_order_is_preserved_over_later_duplicate() {
    let pinned = Library {
        name: "com.google.guava:guava:17.0".into(),
        ..Library::default()
    };
    let later_newer = Library {
        name: "com.google.guava:guava:32.1.2-jre".into(),
        ..Library::default()
    };
    let fabric_asm_tree = Library {
        name: "org.ow2.asm:asm-tree:9.10.1".into(),
        url: Some("https://maven.fabricmc.net/".into()),
        ..Library::default()
    };
    let version = VersionJson {
        libraries: vec![pinned, later_newer, fabric_asm_tree],
        ..VersionJson::default()
    };
    let files = plan_libraries(&version, &GameDir::new("D:/mc"), &windows()).unwrap();
    let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["com.google.guava:guava:17.0", "org.ow2.asm:asm-tree:9.10.1"]
    );
}

#[test]
fn child_newer_library_is_not_downgraded_by_later_older_parent_entry() {
    let child_asm = Library {
        name: "org.ow2.asm:asm:9.10.1".into(),
        ..Library::default()
    };
    let parent_asm = Library {
        name: "org.ow2.asm:asm:9.6".into(),
        ..Library::default()
    };
    let version = VersionJson {
        libraries: vec![child_asm, parent_asm],
        ..VersionJson::default()
    };
    let files = plan_libraries(&version, &GameDir::new("D:/mc"), &windows()).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "org.ow2.asm:asm:9.10.1");
}

#[test]
fn flat_third_party_json_upgrades_asm_9_6_to_9_10_1() {
    let mojang_asm = Library {
        name: "org.ow2.asm:asm:9.6".into(),
        ..Library::default()
    };
    let fabric_asm = Library {
        name: "org.ow2.asm:asm:9.10.1".into(),
        url: Some("https://maven.fabricmc.net/".into()),
        ..Library::default()
    };
    let version = VersionJson {
        libraries: vec![mojang_asm, fabric_asm],
        merged_from_inheritance: false,
        ..VersionJson::default()
    };
    let (files, summary) =
        plan_libraries_with_summary(&version, &GameDir::new("D:/mc"), &windows()).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].name, "org.ow2.asm:asm:9.10.1");
    assert_eq!(summary.asm_version.as_deref(), Some("9.10.1"));
    assert_eq!(summary.duplicate_resolved_count, 1);
}

#[test]
fn legacy_natives_without_downloads_do_not_emit_fake_main_jar() {
    let mut natives = BTreeMap::new();
    natives.insert("windows".into(), "natives-windows".into());
    let lwjgl_platform = Library {
        name: "org.lwjgl.lwjgl:lwjgl-platform:2.9.4-nightly-20150209".into(),
        natives: Some(natives),
        downloads: None,
        ..Library::default()
    };
    let version = VersionJson {
        libraries: vec![lwjgl_platform],
        ..VersionJson::default()
    };
    let files = plan_libraries(&version, &GameDir::new("D:/mc"), &windows()).unwrap();
    assert_eq!(
        files.len(),
        1,
        "只应规划 natives 压缩包，不应拼出不存在的主 jar"
    );
    assert!(!files[0].on_classpath);
    assert!(files[0].extract_natives.is_some());
}

#[test]
fn standalone_mixin_is_prioritized_ahead_of_liteloader_on_classpath() {
    let liteloader = Library {
        name: "com.mumfrey:liteloader:1.8.9".into(),
        ..Library::default()
    };
    let other = Library {
        name: "net.minecraft:launchwrapper:1.12".into(),
        ..Library::default()
    };
    let old_mixin = Library {
        name: "org.spongepowered:mixin:0.5.3".into(),
        ..Library::default()
    };
    let new_mixin = Library {
        name: "org.spongepowered:mixin:0.8.5".into(),
        ..Library::default()
    };
    let version = VersionJson {
        libraries: vec![liteloader, other, old_mixin, new_mixin],
        merged_from_inheritance: false,
        ..VersionJson::default()
    };
    let (files, summary) =
        plan_libraries_with_summary(&version, &GameDir::new("D:/mc"), &windows()).unwrap();
    let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "org.spongepowered:mixin:0.8.5",
            "com.mumfrey:liteloader:1.8.9",
            "net.minecraft:launchwrapper:1.12",
        ]
    );
    assert!(
        summary
            .resolved_conflicts
            .iter()
            .any(|c| c.contains("prioritized standalone Mixin ahead of LiteLoader"))
    );
}

#[test]
fn detects_unpatched_lwjgl_freetype_versions_only() {
    let ver = |name: &str| VersionJson {
        libraries: vec![Library {
            name: name.to_owned(),
            ..Library::default()
        }],
        ..VersionJson::default()
    };
    assert_eq!(
        vulnerable_lwjgl_freetype_version(&ver("org.lwjgl:lwjgl-freetype:3.3.3")),
        Some("3.3.3".to_owned())
    );
    assert_eq!(
        vulnerable_lwjgl_freetype_version(&ver("org.lwjgl:lwjgl-freetype:3.4.1")),
        Some("3.4.1".to_owned())
    );
    assert_eq!(
        vulnerable_lwjgl_freetype_version(&ver("org.lwjgl:lwjgl-freetype:3.3.3-mojang-2.15.0")),
        None
    );
    assert_eq!(
        vulnerable_lwjgl_freetype_version(&ver("org.lwjgl:lwjgl-freetype:3.4.2")),
        None
    );
    assert_eq!(
        vulnerable_lwjgl_freetype_version(&ver("org.lwjgl:lwjgl:3.3.3")),
        None
    );
}

#[test]
fn extract_natives_skips_symlinks_and_enforces_budget() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let jar = dir.path().join("natives.jar");
    {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&jar).unwrap());
        let normal = zip::write::SimpleFileOptions::default();
        zip.start_file("ok.dll", normal).unwrap();
        zip.write_all(&[b'x'; 40]).unwrap();
        zip.add_symlink("evil.dll", "/etc/passwd", normal).unwrap();
        zip.finish().unwrap();
    }
    let dest = dir.path().join("out");
    extract_natives_with_budget(&jar, &dest, &[], 128).unwrap();
    assert!(dest.join("ok.dll").is_file());
    assert!(!dest.join("evil.dll").exists());

    let dest_over = dir.path().join("over");
    let err = extract_natives_with_budget(&jar, &dest_over, &[], 16).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    assert!(!dest_over.join("ok.dll").exists());
}
