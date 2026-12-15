use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use lumi_foundation::config::{ProxyMode, ProxySettings};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use super::*;

fn sha256_hex(bytes: &[u8]) -> String {
    to_hex(&Sha256::digest(bytes))
}

fn leak_str(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn direct_test_client() -> HttpClient {
    let doh = Arc::new(lumi_net::Doh::new(false).unwrap());
    lumi_net::build_client_with_proxy(
        doh,
        &ProxySettings {
            mode: ProxyMode::Direct,
            ..Default::default()
        },
    )
    .unwrap()
}

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default();
        for (name, data) in entries {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    buf.into_inner()
}

fn test_spec_for(
    url: String,
    zip_bytes: &[u8],
    core_bytes: &[u8],
    cli_bytes: &[u8],
    dll_bytes: &[u8],
) -> &'static ComponentPackageSpec {
    let retained: &'static [RetainedFileSpec] = Box::leak(Box::new([
        RetainedFileSpec {
            file_name: "easytier-core",
            size: core_bytes.len() as u64,
            sha256: leak_str(sha256_hex(core_bytes)),
            executable: true,
        },
        RetainedFileSpec {
            file_name: "easytier-cli",
            size: cli_bytes.len() as u64,
            sha256: leak_str(sha256_hex(cli_bytes)),
            executable: true,
        },
        RetainedFileSpec {
            file_name: "Packet.dll",
            size: dll_bytes.len() as u64,
            sha256: leak_str(sha256_hex(dll_bytes)),
            executable: false,
        },
    ]));
    let ignored: &'static [&'static str] = Box::leak(Box::new(["easytier-web"]));

    Box::leak(Box::new(ComponentPackageSpec {
        platform: TargetPlatform::LinuxX86_64,
        url: leak_str(url),
        archive_size: zip_bytes.len() as u64,
        archive_sha256: leak_str(sha256_hex(zip_bytes)),
        retained_files: retained,
        ignored_files: ignored,
        core_file_name: "easytier-core",
        cli_file_name: "easytier-cli",
    }))
}

fn with_archive(
    base: &ComponentPackageSpec,
    archive_bytes: &[u8],
) -> &'static ComponentPackageSpec {
    Box::leak(Box::new(ComponentPackageSpec {
        archive_size: archive_bytes.len() as u64,
        archive_sha256: leak_str(sha256_hex(archive_bytes)),
        ..*base
    }))
}

async fn mock_zip_server(responses: Vec<Vec<u8>>) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_w = hits.clone();
    let responses = Arc::new(responses);

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let hits_c = hits_w.clone();
            let resp_c = responses.clone();
            tokio::spawn(async move {
                let mut req_buf = [0u8; 4096];
                let _ = stream.read(&mut req_buf).await;
                let idx = hits_c.fetch_add(1, Ordering::SeqCst);
                let body = resp_c.get(idx).unwrap_or_else(|| resp_c.last().unwrap());
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(body).await;
            });
        }
    });
    (format!("http://{addr}/easytier.zip"), hits)
}

#[test]
fn all_five_platform_specs_have_valid_official_urls_and_hashes() {
    for spec in ALL_PLATFORM_SPECS {
        assert!(
            spec.url
                .starts_with("https://github.com/EasyTier/EasyTier/releases/download/v2.6.4/")
        );
        assert!(spec.archive_size > 1_000_000);
        assert_eq!(spec.archive_sha256.len(), 64);
        assert!(spec.archive_sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(
            spec.retained_files
                .iter()
                .any(|f| f.file_name == spec.core_file_name)
        );
        assert!(
            spec.retained_files
                .iter()
                .any(|f| f.file_name == spec.cli_file_name)
        );
        for f in spec.retained_files {
            assert!(f.size > 0);
            assert_eq!(f.sha256.len(), 64);
            assert!(f.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        }
    }
}

#[tokio::test]
async fn downloads_verifies_retries_corrupt_archive_and_extracts_retained_only() {
    let dir = tempfile::tempdir().unwrap();
    let core = b"fake-core-binary-v2.6.4";
    let cli = b"fake-cli-binary-v2.6.4";
    let dll = b"fake-packet-dll";
    let good_zip = build_zip(&[
        ("easytier-pkg/easytier-core", core),
        ("easytier-pkg/easytier-cli", cli),
        ("easytier-pkg/Packet.dll", dll),
        ("easytier-pkg/easytier-web", b"ignored-web-binary"),
    ]);
    let bad_zip = vec![0x50u8, 0x4b, 0x03, 0x04, 0xFF, 0xEE, 0xDD];

    // 第一次给损坏包，第二次给正确包：Downloader 会删掉损坏包并重下
    let (url, hits) = mock_zip_server(vec![bad_zip, good_zip.clone()]).await;
    let spec = test_spec_for(url, &good_zip, core, cli, dll);
    let client = direct_test_client();
    let cancel = CancellationToken::new();

    let installed = install_component_with_spec(&client, dir.path(), spec, &cancel, |_| {})
        .await
        .expect("第一次损坏后应当自动删掉重下并成功");

    assert!(hits.load(Ordering::SeqCst) >= 2);
    assert_eq!(fs::read(&installed.core_path).unwrap(), core);
    assert_eq!(fs::read(&installed.cli_path).unwrap(), cli);
    assert_eq!(fs::read(dir.path().join("Packet.dll")).unwrap(), dll);
    assert!(!dir.path().join("easytier-web").exists());

    // 目录里不应残留临时 zip 或 staging 目录
    let entries: Vec<String> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries.len(), 3, "只应保留白名单文件：{entries:?}");

    // 启动前复核应通过
    let verified = verify_component_with_spec(dir.path(), spec).await.unwrap();
    assert_eq!(verified, installed);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let core_mode = fs::metadata(&installed.core_path)
            .unwrap()
            .permissions()
            .mode();
        let cli_mode = fs::metadata(&installed.cli_path)
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(core_mode & 0o111, 0);
        assert_ne!(cli_mode & 0o111, 0);
    }
}

#[tokio::test]
async fn rejects_always_corrupt_download_without_leaving_garbage() {
    let dir = tempfile::tempdir().unwrap();
    let core = b"core";
    let cli = b"cli";
    let dll = b"dll";
    let good_zip = build_zip(&[
        ("easytier-core", core),
        ("easytier-cli", cli),
        ("Packet.dll", dll),
    ]);
    let bad_zip = b"corrupted-payload-not-matching-sha256".to_vec();

    let (url, hits) = mock_zip_server(vec![bad_zip]).await;
    let spec = test_spec_for(url, &good_zip, core, cli, dll);
    let client = direct_test_client();
    let cancel = CancellationToken::new();

    let err = install_component_with_spec(&client, dir.path(), spec, &cancel, |_| {})
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        ComponentError::Download(_) | ComponentError::Corrupt(_)
    ));
    assert!(hits.load(Ordering::SeqCst) >= 2);
    assert!(fs::read_dir(dir.path()).unwrap().next().is_none());
}

#[tokio::test]
async fn rejects_archive_with_parent_traversal_and_unexpected_or_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let core = b"core-payload";
    let cli = b"cli-payload";
    let dll = b"dll-payload";
    let base_spec = test_spec_for("http://127.0.0.1/a.zip".to_owned(), b"", core, cli, dll);

    // 1) 包含 .. 路径穿越
    let traversal_zip = build_zip(&[
        ("../evil.exe", b"bad"),
        ("easytier-core", core),
        ("easytier-cli", cli),
        ("Packet.dll", dll),
    ]);
    let traversal_path = dir.path().join("traversal.zip");
    fs::write(&traversal_path, &traversal_zip).unwrap();
    let err = install_from_archive(
        &traversal_path,
        &dir.path().join("out-a"),
        with_archive(base_spec, &traversal_zip),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, ComponentError::UnsafeArchivePath(_)), "{err}");

    // 2) 文件少了（缺少 Packet.dll）
    let missing_zip = build_zip(&[("easytier-core", core), ("easytier-cli", cli)]);
    let missing_path = dir.path().join("missing.zip");
    fs::write(&missing_path, &missing_zip).unwrap();
    let err = install_from_archive(
        &missing_path,
        &dir.path().join("out-b"),
        with_archive(base_spec, &missing_zip),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, ComponentError::UnexpectedArchiveEntry(_)),
        "{err}"
    );

    // 3) 文件多了（未知文件）
    let extra_zip = build_zip(&[
        ("easytier-core", core),
        ("easytier-cli", cli),
        ("Packet.dll", dll),
        ("surprise.dll", b"unexpected"),
    ]);
    let extra_path = dir.path().join("extra.zip");
    fs::write(&extra_path, &extra_zip).unwrap();
    let err = install_from_archive(
        &extra_path,
        &dir.path().join("out-c"),
        with_archive(base_spec, &extra_zip),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, ComponentError::UnexpectedArchiveEntry(_)),
        "{err}"
    );

    // 4) 归一化后重名的重复文件（`./easytier-core` 与 `easytier-core`）
    let dup_zip = build_zip(&[
        ("./easytier-core", core),
        ("easytier-core", core),
        ("easytier-cli", cli),
        ("Packet.dll", dll),
    ]);
    let dup_path = dir.path().join("dup.zip");
    fs::write(&dup_path, &dup_zip).unwrap();
    let err = install_from_archive(
        &dup_path,
        &dir.path().join("out-dup"),
        with_archive(base_spec, &dup_zip),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, ComponentError::UnexpectedArchiveEntry(_)),
        "{err}"
    );

    // 5) 内部文件大小或哈希不对，不破坏原有文件
    let tampered_zip = build_zip(&[
        ("easytier-core", b"tampered-core"),
        ("easytier-cli", cli),
        ("Packet.dll", dll),
    ]);
    let tampered_path = dir.path().join("tampered.zip");
    fs::write(&tampered_path, &tampered_zip).unwrap();
    let out_d = dir.path().join("out-d");
    fs::create_dir_all(&out_d).unwrap();
    fs::write(out_d.join("easytier-core"), core).unwrap();
    let err = install_from_archive(
        &tampered_path,
        &out_d,
        with_archive(base_spec, &tampered_zip),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, ComponentError::Corrupt(_)), "{err}");
    assert_eq!(fs::read(out_d.join("easytier-core")).unwrap(), core);
}

#[tokio::test]
async fn pre_launch_verify_detects_missing_and_tampered_files() {
    let dir = tempfile::tempdir().unwrap();
    let core = b"verified-core";
    let cli = b"verified-cli";
    let dll = b"verified-dll";
    let zip = build_zip(&[
        ("easytier-core", core),
        ("easytier-cli", cli),
        ("Packet.dll", dll),
    ]);
    let spec = test_spec_for("http://127.0.0.1/v.zip".to_owned(), &zip, core, cli, dll);
    let zip_path = dir.path().join("pkg.zip");
    fs::write(&zip_path, &zip).unwrap();
    let target = dir.path().join("installed");
    install_from_archive(&zip_path, &target, spec)
        .await
        .unwrap();

    assert!(verify_component_with_spec(&target, spec).await.is_ok());

    // 同长度篡改 1 个字节 -> Corrupt
    let mut altered = core.to_vec();
    altered[0] ^= 0x01;
    fs::write(target.join("easytier-core"), &altered).unwrap();
    assert!(matches!(
        verify_component_with_spec(&target, spec).await,
        Err(ComponentError::Corrupt(_))
    ));

    // 截断大小不符 -> Corrupt
    fs::write(target.join("easytier-core"), &core[..4]).unwrap();
    assert!(matches!(
        verify_component_with_spec(&target, spec).await,
        Err(ComponentError::Corrupt(_))
    ));

    // 恢复后删掉 Packet.dll -> Missing
    fs::write(target.join("easytier-core"), core).unwrap();
    fs::remove_file(target.join("Packet.dll")).unwrap();
    assert!(matches!(
        verify_component_with_spec(&target, spec).await,
        Err(ComponentError::Missing(_))
    ));
}

#[test]
fn component_download_urls_prioritize_website_mirror_before_github() {
    let urls = component_download_urls(&WINDOWS_X86_64_SPEC);
    assert_eq!(
        urls,
        vec![
            "https://lumilauncher.org/download/components/easytier/v2.6.4/easytier-windows-x86_64-v2.6.4.zip",
            WINDOWS_X86_64_SPEC.url,
        ]
    );

    let local = test_spec_for(
        "http://127.0.0.1:8080/mock.zip".to_owned(),
        b"zip",
        b"c",
        b"l",
        b"d",
    );
    assert_eq!(
        component_download_urls(local),
        vec!["http://127.0.0.1:8080/mock.zip"]
    );
}
