use super::*;

fn sample_data(game: &GameDir) -> HashMap<String, DataValue> {
    HashMap::from([
        (
            "PATCHED".to_owned(),
            DataValue::Library(
                library_path(game, "net.neoforged:neoforge:21.1.265:client").unwrap(),
            ),
        ),
        (
            "MCP_VERSION".to_owned(),
            DataValue::Literal("1.21.1-20240808.144430".to_owned()),
        ),
        ("SIDE".to_owned(), DataValue::Literal("client".to_owned())),
    ])
}

#[test]
fn expands_processor_arguments_like_the_official_installer() {
    let game = GameDir::new("D:/mc");
    let data = sample_data(&game);
    let patched = expand_arg("{PATCHED}", &data, &game).unwrap();
    assert!(
        patched
            .replace('\\', "/")
            .ends_with("libraries/net/neoforged/neoforge/21.1.265/neoforge-21.1.265-client.jar")
    );
    assert_eq!(
        expand_arg("--side={SIDE}", &data, &game).unwrap(),
        "--side=client"
    );
    assert_eq!(
        expand_arg("'{literal}'", &data, &game).unwrap(),
        "{literal}"
    );
    assert_eq!(expand_arg("a\\{b", &data, &game).unwrap(), "a{b");
    let zip = expand_arg(
        "[net.neoforged:neoform:1.21.1-20240808.144430@zip]",
        &data,
        &game,
    )
    .unwrap();
    assert!(
        zip.replace('\\', "/")
            .ends_with("neoform-1.21.1-20240808.144430.zip")
    );
    assert!(expand_arg("{MISSING}", &data, &game).is_err());
    assert!(expand_arg("trailing\\", &data, &game).is_err());
}

#[test]
fn hostile_coordinates_cannot_escape_the_library_directory() {
    let game = GameDir::new("D:/mc");
    assert!(library_path(&game, "..:..:..").is_err());
    assert!(library_path(&game, "a:b").is_err());
}

#[test]
fn reads_folded_manifest_lines() {
    let manifest = "Manifest-Version: 1.0\r\nMain-Class: net.neoforged.installertools.Insta\r\n llerTools\r\nCreated-By: x\r\n";
    assert_eq!(
        parse_main_class(manifest).as_deref(),
        Some("net.neoforged.installertools.InstallerTools")
    );
    assert_eq!(parse_main_class("Manifest-Version: 1.0\n"), None);
}

#[test]
fn finds_outputs_referenced_by_client_processors() {
    let game = GameDir::new("D:/mc");
    let data = sample_data(&game);
    let processor = Processor {
        jar: "x:y:1".to_owned(),
        sides: None,
        classpath: Vec::new(),
        args: vec![
            "--output".to_owned(),
            "{PATCHED}".to_owned(),
            "{SIDE}".to_owned(),
        ],
        outputs: HashMap::new(),
    };
    let outputs = referenced_library_outputs(&[&processor], &data);
    assert_eq!(outputs.len(), 1);
    assert!(outputs[0].ends_with("neoforge-21.1.265-client.jar"));
}

#[test]
fn processor_sides_and_task_names() {
    let p = |sides: Option<Vec<&str>>, args: Vec<&str>| Processor {
        jar: "net.neoforged.installertools:jarsplitter:2.1.2".to_owned(),
        sides: sides.map(|s| s.into_iter().map(str::to_owned).collect()),
        classpath: Vec::new(),
        args: args.into_iter().map(str::to_owned).collect(),
        outputs: HashMap::new(),
    };
    assert!(p(None, vec![]).runs_on_client());
    assert!(p(Some(vec!["client"]), vec![]).runs_on_client());
    assert!(!p(Some(vec!["server"]), vec![]).runs_on_client());
    assert_eq!(p(None, vec!["--task", "MCP_DATA"]).task_name(), "MCP_DATA");
    assert_eq!(p(None, vec!["--input", "x"]).task_name(), "jarsplitter");
}

#[test]
fn missing_receipt_means_not_installed() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path());
    assert!(!is_installed(&game, "neoforge-21.1.265"));
    std::fs::create_dir_all(game.version_dir("neoforge-21.1.265").unwrap()).unwrap();
    std::fs::write(game.version_json("neoforge-21.1.265").unwrap(), b"{}").unwrap();
    assert!(
        !is_installed(&game, "neoforge-21.1.265"),
        "有版本描述但没有回执"
    );
}

#[test]
fn receipt_detects_missing_or_changed_files() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path());
    let id = "neoforge-21.1.265";
    std::fs::create_dir_all(game.version_dir(id).unwrap()).unwrap();
    std::fs::write(game.version_json(id).unwrap(), b"{}").unwrap();
    let lib = game.library("a/b/c.jar").unwrap();
    std::fs::create_dir_all(lib.parent().unwrap()).unwrap();
    std::fs::write(&lib, b"12345").unwrap();
    let receipt = InstallReceipt {
        format: RECEIPT_FORMAT,
        installer_sha1: String::new(),
        files: vec![ReceiptFile {
            path: "libraries/a/b/c.jar".to_owned(),
            size: 5,
            sha1: String::new(),
        }],
    };
    write_json_atomic(&receipt_path(&game, id).unwrap(), &receipt).unwrap();
    assert!(is_installed(&game, id));
    std::fs::write(&lib, b"123").unwrap();
    assert!(!is_installed(&game, id), "大小变了");
    std::fs::remove_file(&lib).unwrap();
    assert!(!is_installed(&game, id), "文件没了");
}

#[test]
fn normalizes_legacy_neoforge_1201_version_id() {
    let raw = br#"{"id":"1.20.1-forge-47.1.106","inheritsFrom":"1.20.1","mainClass":"cpw.mods.bootstraplauncher.BootstrapLauncher","libraries":[]}"#.to_vec();
    let rewritten =
        normalize_version_json_id("neoforge-47.1.106", Some("1.20.1-forge-47.1.106"), raw).unwrap();
    let parsed = VersionJson::parse("neoforge-47.1.106", &rewritten).unwrap();
    assert_eq!(parsed.id, "neoforge-47.1.106");

    let mismatched = br#"{"id":"1.20.1-forge-47.1.99","inheritsFrom":"1.20.1","mainClass":"cpw.mods.bootstraplauncher.BootstrapLauncher","libraries":[]}"#.to_vec();
    assert!(
        normalize_version_json_id(
            "neoforge-47.1.106",
            Some("1.20.1-forge-47.1.106"),
            mismatched
        )
        .is_err()
    );
}

#[test]
fn parses_and_normalizes_legacy_forge_v1_installer() {
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    let dir = tempfile::tempdir().unwrap();
    let installer_path = dir.path().join("forge-1.7.10-installer.jar");
    let file = std::fs::File::create(&installer_path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default();

    let profile_json = serde_json::json!({
        "install": {
            "minecraft": "1.7.10",
            "path": "net.minecraftforge:forge:1.7.10-10.13.4.1614-1.7.10",
            "filePath": "forge-1.7.10-10.13.4.1614-1.7.10-universal.jar"
        },
        "versionInfo": {
            "id": "1.7.10-Forge10.13.4.1614-1.7.10",
            "mainClass": "net.minecraft.launchwrapper.Launch",
            "minecraftArguments": "--username ${auth_player_name} --session ${auth_session}",
            "libraries": [
                {
                    "name": "net.minecraftforge:forge:1.7.10-10.13.4.1614-1.7.10",
                    "url": "http://files.minecraftforge.net/maven/"
                },
                {
                    "name": "com.typesafe.akka:akka-actor_2.11:2.3.3",
                    "url": "http://files.minecraftforge.net/maven/",
                    "checksums": ["deadbeef"],
                    "clientreq": true
                },
                {
                    "name": "org.server:only:1.0",
                    "clientreq": false
                }
            ]
        }
    });
    zip.start_file("install_profile.json", opts).unwrap();
    zip.write_all(&serde_json::to_vec(&profile_json).unwrap())
        .unwrap();
    zip.start_file("forge-1.7.10-10.13.4.1614-1.7.10-universal.jar", opts)
        .unwrap();
    zip.write_all(b"universal-jar-bytes").unwrap();
    zip.finish().unwrap();

    let ParsedInstaller::Legacy(legacy) = read_installer(&installer_path).unwrap() else {
        panic!("应识别为旧版 Forge v1 安装器");
    };
    assert_eq!(legacy.install.minecraft, "1.7.10");

    let (normalized, probes) = build_legacy_version_json_skeleton(
        "1.7.10-forge-10.13.4.1614",
        "1.7.10",
        &legacy.install.path,
        "net/minecraftforge/forge/1.7.10-10.13.4.1614-1.7.10/forge-1.7.10-10.13.4.1614-1.7.10.jar",
        "0123456789abcdef0123456789abcdef01234567",
        19,
        legacy.version_info,
    )
    .unwrap();

    assert_eq!(normalized["id"], "1.7.10-forge-10.13.4.1614");
    assert_eq!(normalized["inheritsFrom"], "1.7.10");
    let libs = normalized["libraries"].as_array().unwrap();
    assert_eq!(libs.len(), 2, "clientreq=false 的服务端库应被剔除");
    assert_eq!(libs[0]["downloads"]["artifact"]["url"], "");
    assert_eq!(libs[0]["downloads"]["artifact"]["size"], 19);
    assert_eq!(libs[1]["url"], "https://maven.minecraftforge.net");
    assert!(
        libs[1]["downloads"].is_null(),
        "探测确认前保留顶层 HTTPS url 以保留多源回退"
    );
    assert_eq!(probes.len(), 1);
    assert!(probes[0].rel.ends_with("akka-actor_2.11-2.3.3.jar"));
    assert!(probes[0].candidates[0].starts_with("https://maven.minecraftforge.net/"));

    let parsed = VersionJson::parse(
        "1.7.10-forge-10.13.4.1614",
        &serde_json::to_vec(&normalized).unwrap(),
    )
    .unwrap();
    assert_eq!(parsed.inherits_from.as_deref(), Some("1.7.10"));
    assert_eq!(parsed.libraries.len(), 2);
}

/// `.sha1` 是官方哈希的来源：只请求官方地址旁边的那一个 `.sha1`，不经过下载引擎（也就不会走自填端点）。
#[tokio::test]
async fn maven_sha1_is_fetched_from_the_official_url_only() {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                log.lock()
                    .unwrap()
                    .push(req.split_whitespace().nth(1).unwrap_or("").to_owned());
                let body = "AAF4C61DDCC5E8A2DABEDE0F3B482CD9AEA9434D  forge-installer.jar";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let hash = fetch_maven_sha1(
        &client,
        &format!("{base}/net/minecraftforge/forge/forge-installer.jar"),
        None,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(hash, "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d");
    assert_eq!(
        *seen.lock().unwrap(),
        ["/net/minecraftforge/forge/forge-installer.jar.sha1"]
    );
}
