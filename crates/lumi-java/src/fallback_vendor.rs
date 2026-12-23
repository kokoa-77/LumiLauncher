//! 官方第三方 JDK 回退下载器：当 Mojang `all.json` 缺少当前 `(os, arch, major)` 运行时
//! （例如 Apple Silicon 原生 Java 8 或 Linux ARM64）时，依次直连：
//! 1. Eclipse Adoptium (Temurin) API v3（官方 HTTPS + SHA-256 强校验）
//! 2. Azul Zulu Metadata API（官方 HTTPS + SHA-256 强校验，覆盖 Apple Silicon Java 8 等场景）
//!
//! 严禁使用任何非官方镜像域名；解包强制执行路径遍历校验与解压配额限制。

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Component, Path};

use flate2::read::GzDecoder;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::runtime::{JavaContext, JavaError, JavaRequest, write_vendor_marker};
use super::{JavaInstall, JavaOrigin, inspect};
use lumi_foundation::config::validate_public_https_url;
use lumi_foundation::fs::safe_join;
use lumi_net::{DownloadItem, DownloadProgress, get_json, to_hex};

/// 单个归档最大解压字节上限（1 GiB）与最大条目数上限（50,000）
const MAX_EXTRACT_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_EXTRACT_ENTRIES: usize = 50_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VendorPackage {
    pub vendor_slug: &'static str,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub is_tar_gz: bool,
}

pub(crate) async fn install_vendor_runtime<F>(
    ctx: &JavaContext<'_>,
    request: &JavaRequest,
    on_progress: &F,
) -> Result<JavaInstall, JavaError>
where
    F: Fn(DownloadProgress) + Send + Sync,
{
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;

    let pkg = match resolve_adoptium(ctx, request.major, os, arch).await {
        Ok(Some(pkg)) => pkg,
        Ok(None) => match resolve_azul(ctx, request.major, os, arch).await? {
            Some(pkg) => pkg,
            None => {
                return Err(JavaError::NotOffered {
                    major: request.major,
                });
            }
        },
        Err(err) => {
            tracing::warn!(%err, major = request.major, "Adoptium 官方 API 查询失败，尝试回退 Azul Zulu");
            match resolve_azul(ctx, request.major, os, arch).await? {
                Some(pkg) => pkg,
                None => {
                    return Err(JavaError::NotOffered {
                        major: request.major,
                    });
                }
            }
        }
    };

    if validate_public_https_url(&pkg.url).is_none() {
        return Err(JavaError::Manifest(format!(
            "Java 回退下载地址未通过 HTTPS 安全校验：{}",
            pkg.url
        )));
    }

    let folder_name = format!("vendor-{}-{}-{}", pkg.vendor_slug, request.major, arch);
    let home = safe_join(&ctx.locator.managed_root, &folder_name)?;
    let ext = if pkg.is_tar_gz { "tar.gz" } else { "zip" };
    let archive_path = safe_join(
        &ctx.locator.managed_root,
        &format!(".tmp-{folder_name}.{ext}"),
    )?;

    if let Some(parent) = archive_path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| JavaError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    tracing::info!(
        vendor = pkg.vendor_slug,
        version = %pkg.version,
        major = request.major,
        "Mojang 清单无对应平台运行时，改由官方发行商 HTTPS 源下载 Java"
    );

    let item = DownloadItem {
        urls: vec![pkg.url.clone()],
        path: archive_path.clone(),
        sha256: Some(pkg.sha256.clone()),
        ..Default::default()
    };
    ctx.downloader
        .download_all(&[item], ctx.cancel, on_progress)
        .await?;

    let verify_path = archive_path.clone();
    let expected_sha256 = pkg.sha256.clone();
    let is_tar_gz = pkg.is_tar_gz;
    let extract_home = home.clone();

    let extract_result = tokio::task::spawn_blocking(move || -> Result<(), JavaError> {
        let actual = sha256_file(&verify_path).map_err(|source| JavaError::Io {
            path: verify_path.clone(),
            source,
        })?;
        if !actual.eq_ignore_ascii_case(&expected_sha256) {
            let _ = std::fs::remove_file(&verify_path);
            return Err(JavaError::Manifest(format!(
                "Java 安装包 SHA-256 校验失败（期望 {expected_sha256}，实际 {actual}）"
            )));
        }

        if extract_home.exists() {
            std::fs::remove_dir_all(&extract_home).map_err(|source| JavaError::Io {
                path: extract_home.clone(),
                source,
            })?;
        }
        std::fs::create_dir_all(&extract_home).map_err(|source| JavaError::Io {
            path: extract_home.clone(),
            source,
        })?;

        if is_tar_gz {
            extract_tar_gz_safe(&verify_path, &extract_home)?;
        } else {
            extract_zip_safe(&verify_path, &extract_home)?;
        }
        let _ = std::fs::remove_file(&verify_path);
        Ok(())
    })
    .await
    .map_err(|e| JavaError::Manifest(format!("解压官方 Java 任务异常：{e}")))?;

    if let Err(err) = extract_result {
        let _ = std::fs::remove_file(&archive_path);
        return Err(err);
    }

    let install = inspect(&home, JavaOrigin::Downloaded).ok_or(JavaError::Broken {
        major: request.major,
    })?;
    write_vendor_marker(&home, &folder_name, &pkg.version, &pkg.sha256)?;
    Ok(install)
}

async fn resolve_adoptium(
    ctx: &JavaContext<'_>,
    major: u32,
    os: &str,
    arch: &str,
) -> Result<Option<VendorPackage>, JavaError> {
    let Some(ad_os) = adoptium_os(os) else {
        return Ok(None);
    };
    let Some(ad_arch) = adoptium_arch(arch) else {
        return Ok(None);
    };
    for image_type in ["jre", "jdk"] {
        let url = format!(
            "https://api.adoptium.net/v3/assets/latest/{major}/hotspot?os={ad_os}&architecture={ad_arch}&image_type={image_type}"
        );
        let assets: Vec<AdoptiumAsset> = match get_json(ctx.client, &[url]).await {
            Ok(v) => v,
            Err(_) => continue,
        };
        if let Some(pkg) = parse_adoptium_assets(&assets) {
            return Ok(Some(pkg));
        }
    }
    Ok(None)
}

async fn resolve_azul(
    ctx: &JavaContext<'_>,
    major: u32,
    os: &str,
    arch: &str,
) -> Result<Option<VendorPackage>, JavaError> {
    let Some((az_os, ext)) = azul_os_and_ext(os) else {
        return Ok(None);
    };
    let Some(az_arch) = azul_arch(arch) else {
        return Ok(None);
    };
    for pkg_type in ["jre", "jdk"] {
        let url = format!(
            "https://api.azul.com/metadata/v1/zulu/packages/?java_version={major}&os={az_os}&arch={az_arch}&archive_type={ext}&java_package_type={pkg_type}&javafx_bundled=false&release_status=ga&availability_types=CA&latest=true"
        );
        let entries: Vec<AzulPackage> = match get_json(ctx.client, &[url]).await {
            Ok(v) => v,
            Err(_) => continue,
        };
        if let Some(pkg) = parse_azul_packages(&entries) {
            return Ok(Some(pkg));
        }
    }
    Ok(None)
}

fn adoptium_os(os: &str) -> Option<&'static str> {
    match os {
        "windows" => Some("windows"),
        "macos" => Some("mac"),
        "linux" => Some("linux"),
        _ => None,
    }
}

fn adoptium_arch(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some("x64"),
        "aarch64" => Some("aarch64"),
        "x86" => Some("x32"),
        _ => None,
    }
}

fn azul_os_and_ext(os: &str) -> Option<(&'static str, &'static str)> {
    match os {
        "windows" => Some(("windows", "zip")),
        "macos" => Some(("macos", "zip")),
        "linux" => Some(("linux", "tar.gz")),
        _ => None,
    }
}

fn azul_arch(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some("x64"),
        "aarch64" => Some("arm64"),
        "x86" => Some("x86"),
        _ => None,
    }
}

pub(crate) fn parse_adoptium_assets(assets: &[AdoptiumAsset]) -> Option<VendorPackage> {
    for asset in assets {
        let Some(pkg) = asset.binary.as_ref().and_then(|b| b.package.as_ref()) else {
            continue;
        };
        let url = pkg.link.trim();
        let sha256 = pkg.checksum.trim();
        if url.is_empty() || sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let is_tar_gz = url.ends_with(".tar.gz") || url.ends_with(".tgz");
        let is_zip = url.ends_with(".zip");
        if !is_tar_gz && !is_zip {
            continue;
        }
        let version = asset
            .version
            .as_ref()
            .and_then(|v| v.semver.as_deref())
            .filter(|s| !s.is_empty())
            .unwrap_or("temurin")
            .to_owned();
        return Some(VendorPackage {
            vendor_slug: "temurin",
            version,
            url: url.to_owned(),
            sha256: sha256.to_ascii_lowercase(),
            is_tar_gz,
        });
    }
    None
}

pub(crate) fn parse_azul_packages(packages: &[AzulPackage]) -> Option<VendorPackage> {
    for entry in packages {
        let url = entry.download_url.trim();
        let sha256 = entry.sha256_hash.trim();
        if url.is_empty() || sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let is_tar_gz = url.ends_with(".tar.gz") || url.ends_with(".tgz");
        let is_zip = url.ends_with(".zip");
        if !is_tar_gz && !is_zip {
            continue;
        }
        let version = if entry.java_version.is_empty() {
            "zulu".to_owned()
        } else {
            entry
                .java_version
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(".")
        };
        return Some(VendorPackage {
            vendor_slug: "zulu",
            version,
            url: url.to_owned(),
            sha256: sha256.to_ascii_lowercase(),
            is_tar_gz,
        });
    }
    None
}

pub(crate) fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(to_hex(&hasher.finalize()))
}

fn strip_single_top_dir(rel: &str) -> Option<String> {
    let normalized = rel.replace('\\', "/");
    let mut parts = normalized.split('/').filter(|p| !p.is_empty() && *p != ".");
    let _top = parts.next()?;
    let rest: Vec<&str> = parts.collect();
    if rest.is_empty() {
        None
    } else {
        Some(rest.join("/"))
    }
}

fn extract_zip_safe(archive_path: &Path, dest: &Path) -> Result<(), JavaError> {
    let file = File::open(archive_path).map_err(|source| JavaError::Io {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| JavaError::Manifest(format!("Java ZIP 归档损坏：{e}")))?;
    if zip.len() > MAX_EXTRACT_ENTRIES {
        return Err(JavaError::Manifest(
            "Java 归档条目数超出安全配额".to_owned(),
        ));
    }

    let mut common_top: Option<String> = None;
    let mut has_common_top = true;
    for idx in 0..zip.len() {
        let entry = zip
            .by_index(idx)
            .map_err(|e| JavaError::Manifest(format!("读取 Java ZIP 条目失败：{e}")))?;
        let name = entry
            .name()
            .map_err(|e| JavaError::Manifest(format!("读取 Java ZIP 条目名失败：{e}")))?
            .replace('\\', "/");
        let first = name.split('/').find(|s| !s.is_empty() && *s != ".");
        match (first, &common_top) {
            (Some(top), None) => common_top = Some(top.to_owned()),
            (Some(top), Some(prev)) if top == prev => {}
            _ => {
                has_common_top = false;
                break;
            }
        }
    }

    let mut total_bytes = 0u64;
    for idx in 0..zip.len() {
        let mut entry = zip
            .by_index(idx)
            .map_err(|e| JavaError::Manifest(format!("读取 Java ZIP 条目失败：{e}")))?;
        let raw_name = entry
            .name()
            .map_err(|e| JavaError::Manifest(format!("读取 Java ZIP 条目名失败：{e}")))?
            .into_owned();
        let rel = if has_common_top {
            let Some(stripped) = strip_single_top_dir(&raw_name) else {
                continue;
            };
            stripped
        } else {
            raw_name.clone()
        };
        let target = safe_join(dest, &rel)?;
        if entry.is_symlink() {
            return Err(JavaError::Manifest(format!(
                "Java 归档包含不安全的符号链接：{raw_name}"
            )));
        }
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|source| JavaError::Io {
                path: target,
                source,
            })?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|source| JavaError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let mut out = File::create(&target).map_err(|source| JavaError::Io {
            path: target.clone(),
            source,
        })?;
        let mut buf = [0u8; 32 * 1024];
        loop {
            let n = entry.read(&mut buf).map_err(|source| JavaError::Io {
                path: archive_path.to_path_buf(),
                source,
            })?;
            if n == 0 {
                break;
            }
            total_bytes = total_bytes.saturating_add(n as u64);
            if total_bytes > MAX_EXTRACT_BYTES {
                return Err(JavaError::Manifest(
                    "Java 归档解压体积超出安全配额".to_owned(),
                ));
            }
            out.write_all(&buf[..n]).map_err(|source| JavaError::Io {
                path: target.clone(),
                source,
            })?;
        }
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            let perm = std::fs::Permissions::from_mode(mode & 0o777);
            let _ = std::fs::set_permissions(&target, perm);
        }
    }
    Ok(())
}

fn extract_tar_gz_safe(archive_path: &Path, dest: &Path) -> Result<(), JavaError> {
    let file = File::open(archive_path).map_err(|source| JavaError::Io {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let gz = GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);

    let mut entries_count = 0usize;
    let mut total_bytes = 0u64;
    let entries = archive
        .entries()
        .map_err(|e| JavaError::Manifest(format!("读取 Java tar.gz 失败：{e}")))?;

    for item in entries {
        entries_count += 1;
        if entries_count > MAX_EXTRACT_ENTRIES {
            return Err(JavaError::Manifest(
                "Java 归档条目数超出安全配额".to_owned(),
            ));
        }
        let mut entry =
            item.map_err(|e| JavaError::Manifest(format!("读取 Java tar 条目失败：{e}")))?;
        let path = entry
            .path()
            .map_err(|e| JavaError::Manifest(format!("解析 Java tar 路径失败：{e}")))?
            .into_owned();
        if path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err(JavaError::Manifest(format!(
                "Java 归档包含非法路径：{}",
                path.display()
            )));
        }
        let raw_name = path.to_string_lossy().replace('\\', "/");
        let Some(rel) = strip_single_top_dir(&raw_name) else {
            continue;
        };
        let target = safe_join(dest, &rel)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            std::fs::create_dir_all(&target).map_err(|source| JavaError::Io {
                path: target,
                source,
            })?;
            continue;
        }
        if kind.is_file() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|source| JavaError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            let mut out = File::create(&target).map_err(|source| JavaError::Io {
                path: target.clone(),
                source,
            })?;
            let mut buf = [0u8; 32 * 1024];
            loop {
                let n = entry.read(&mut buf).map_err(|source| JavaError::Io {
                    path: archive_path.to_path_buf(),
                    source,
                })?;
                if n == 0 {
                    break;
                }
                total_bytes = total_bytes.saturating_add(n as u64);
                if total_bytes > MAX_EXTRACT_BYTES {
                    return Err(JavaError::Manifest(
                        "Java 归档解压体积超出安全配额".to_owned(),
                    ));
                }
                out.write_all(&buf[..n]).map_err(|source| JavaError::Io {
                    path: target.clone(),
                    source,
                })?;
            }
            #[cfg(unix)]
            if let Ok(mode) = entry.header().mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    &target,
                    std::fs::Permissions::from_mode(mode & 0o777),
                );
            }
        }
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub(crate) struct AdoptiumAsset {
    #[serde(default)]
    binary: Option<AdoptiumBinary>,
    #[serde(default)]
    version: Option<AdoptiumVersion>,
}

#[derive(Debug, Deserialize)]
struct AdoptiumBinary {
    #[serde(default)]
    package: Option<AdoptiumPackage>,
}

#[derive(Debug, Deserialize)]
struct AdoptiumPackage {
    #[serde(default)]
    link: String,
    #[serde(default)]
    checksum: String,
}

#[derive(Debug, Deserialize)]
struct AdoptiumVersion {
    #[serde(default)]
    semver: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct AzulPackage {
    #[serde(default)]
    download_url: String,
    #[serde(default)]
    sha256_hash: String,
    #[serde(default)]
    java_version: Vec<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_adoptium_v3_response_and_rejects_bad_checksum() {
        let valid: Vec<AdoptiumAsset> = serde_json::from_str(
            r#"[{
              "binary": {
                "package": {
                  "link": "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.7/OpenJDK21U-jre_x64_windows.zip",
                  "checksum": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                }
              },
              "version": { "semver": "21.0.7+6" }
            }]"#,
        )
        .unwrap();
        let pkg = parse_adoptium_assets(&valid).unwrap();
        assert_eq!(pkg.vendor_slug, "temurin");
        assert_eq!(pkg.version, "21.0.7+6");
        assert!(!pkg.is_tar_gz);

        let invalid: Vec<AdoptiumAsset> = serde_json::from_str(
            r#"[{
              "binary": {
                "package": {
                  "link": "https://github.com/adoptium/foo.zip",
                  "checksum": "not-a-sha256"
                }
              }
            }]"#,
        )
        .unwrap();
        assert!(parse_adoptium_assets(&invalid).is_none());
    }

    #[test]
    fn parses_azul_zulu_metadata_for_macos_arm64_java8() {
        let valid: Vec<AzulPackage> = serde_json::from_str(
            r#"[{
              "download_url": "https://cdn.azul.com/zulu/bin/zulu8.84.0.15-ca-jre8.0.442-macosx_aarch64.zip",
              "sha256_hash": "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
              "java_version": [8, 0, 442]
            }]"#,
        )
        .unwrap();
        let pkg = parse_azul_packages(&valid).unwrap();
        assert_eq!(pkg.vendor_slug, "zulu");
        assert_eq!(pkg.version, "8.0.442");
        assert!(!pkg.is_tar_gz);
    }

    #[test]
    fn computes_sha256_and_detects_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sample.bin");
        std::fs::write(&p, b"lumi-java-verify").unwrap();
        let digest = sha256_file(&p).unwrap();
        assert_eq!(digest.len(), 64);
        assert_ne!(
            digest,
            "0000000000000000000000000000000000000000000000000000000000000000"
        );
    }

    #[test]
    fn extract_zip_safe_rejects_symlink_entries() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("jdk.zip");
        {
            let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
            zip.add_symlink(
                "jdk/bin/java",
                "/bin/sh",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.finish().unwrap();
        }
        let dest = dir.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let err = extract_zip_safe(&archive, &dest).unwrap_err();
        assert!(matches!(err, JavaError::Manifest(_)), "got {err:?}");
    }
}
