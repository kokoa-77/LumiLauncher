//! EasyTier 官方组件包下载、整包及保留文件 SHA-256 校验、安全解压与启动前复核。

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use lumi_foundation::fs::{rename_with_win_retry_sync, safe_file_name, safe_join};
use lumi_foundation::hex::to_hex;
use lumi_net::{
    DownloadError, DownloadItem, DownloadProgress, Downloader, FileFailure, HttpClient,
};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

/// 联机隧道唯一支持的 EasyTier 官方版本。
pub const EASYTIER_VERSION: &str = "2.6.4";

/// EasyTier 官方发布页地址（供手动下载认领跳转使用）。
pub const EASYTIER_RELEASE_URL: &str = "https://github.com/EasyTier/EasyTier/releases/tag/v2.6.4";

/// 官网内置镜像分流前缀（优先尝试，404/不可达时自动回退 GitHub 官方原包，仍强制校验整包与单文件 SHA-256）。
pub const EASYTIER_WEBSITE_MIRROR_BASE: &str =
    "https://lumilauncher.org/download/components/easytier";

const EASYTIER_GITHUB_RELEASE_PREFIX: &str =
    "https://github.com/EasyTier/EasyTier/releases/download/";

/// 单个归档最大允许条目数。
pub const MAX_ARCHIVE_ENTRIES: usize = 64;

/// 单次安装最大允许解压字节总数（256 MiB）。
pub const MAX_EXTRACT_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetPlatform {
    WindowsX86_64,
    MacosAarch64,
    MacosX86_64,
    LinuxX86_64,
    LinuxAarch64,
}

impl TargetPlatform {
    pub fn current() -> Result<Self, ComponentError> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("windows", "x86_64") => Ok(Self::WindowsX86_64),
            ("macos", "aarch64") => Ok(Self::MacosAarch64),
            ("macos", "x86_64") => Ok(Self::MacosX86_64),
            ("linux", "x86_64") => Ok(Self::LinuxX86_64),
            ("linux", "aarch64") => Ok(Self::LinuxAarch64),
            (os, arch) => Err(ComponentError::UnsupportedPlatform { os, arch }),
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::WindowsX86_64 => "windows-x86_64",
            Self::MacosAarch64 => "macos-aarch64",
            Self::MacosX86_64 => "macos-x86_64",
            Self::LinuxX86_64 => "linux-x86_64",
            Self::LinuxAarch64 => "linux-aarch64",
        }
    }
}

/// 解压后保留到组件根目录的单个文件元数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetainedFileSpec {
    pub file_name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub executable: bool,
}

/// 某一平台对应的官方 EasyTier v2.6.4 压缩包与内部白名单规格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentPackageSpec {
    pub platform: TargetPlatform,
    pub url: &'static str,
    pub archive_size: u64,
    pub archive_sha256: &'static str,
    pub retained_files: &'static [RetainedFileSpec],
    pub ignored_files: &'static [&'static str],
    pub core_file_name: &'static str,
    pub cli_file_name: &'static str,
}

pub const WINDOWS_X86_64_SPEC: ComponentPackageSpec = ComponentPackageSpec {
    platform: TargetPlatform::WindowsX86_64,
    url: "https://github.com/EasyTier/EasyTier/releases/download/v2.6.4/easytier-windows-x86_64-v2.6.4.zip",
    archive_size: 32_657_720,
    archive_sha256: "27af91e270e554709b048bd32327fefd2dfce5062ae1e8701af7550c6f525f84",
    retained_files: &[
        RetainedFileSpec {
            file_name: "easytier-core.exe",
            size: 24_395_776,
            sha256: "da7eb2d24b5416f3d3407636949e964a0750e3f9dc53a828cb6799a57ead445d",
            executable: true,
        },
        RetainedFileSpec {
            file_name: "easytier-cli.exe",
            size: 9_973_248,
            sha256: "d8783e851e944b44a9b71b39fd02f227ec0a2a82b3165c55ead5dd32dcde53a1",
            executable: true,
        },
        RetainedFileSpec {
            file_name: "Packet.dll",
            size: 220_032,
            sha256: "c7c03a87eac7243ccbe331554624b18803010b740e311fc8cfddb573096eacac",
            executable: false,
        },
    ],
    ignored_files: &[
        "wintun.dll",
        "WinDivert64.sys",
        "easytier-web.exe",
        "easytier-web-embed.exe",
    ],
    core_file_name: "easytier-core.exe",
    cli_file_name: "easytier-cli.exe",
};

pub const MACOS_AARCH64_SPEC: ComponentPackageSpec = ComponentPackageSpec {
    platform: TargetPlatform::MacosAarch64,
    url: "https://github.com/EasyTier/EasyTier/releases/download/v2.6.4/easytier-macos-aarch64-v2.6.4.zip",
    archive_size: 30_174_017,
    archive_sha256: "4be1882d1aa36d31c1d6ba0596f2cf8a097e371f8da124212324b2e0f8df7e4b",
    retained_files: &[
        RetainedFileSpec {
            file_name: "easytier-core",
            size: 21_215_152,
            sha256: "6478a522b8637e2bd2ad3adad66ed04a71b35f832bd9889bffaf1863262f6ddf",
            executable: true,
        },
        RetainedFileSpec {
            file_name: "easytier-cli",
            size: 9_277_152,
            sha256: "c700c4fee1a7f35fcc1a048520d40cea477b6cf7bf6d75f423fe1642c1ebc75d",
            executable: true,
        },
    ],
    ignored_files: &["easytier-web", "easytier-web-embed"],
    core_file_name: "easytier-core",
    cli_file_name: "easytier-cli",
};

pub const MACOS_X86_64_SPEC: ComponentPackageSpec = ComponentPackageSpec {
    platform: TargetPlatform::MacosX86_64,
    url: "https://github.com/EasyTier/EasyTier/releases/download/v2.6.4/easytier-macos-x86_64-v2.6.4.zip",
    archive_size: 33_733_545,
    archive_sha256: "89fc28a6e6995259d76ce3f11775220e8a21c760e94df91a6a9db30a69b6982e",
    retained_files: &[
        RetainedFileSpec {
            file_name: "easytier-core",
            size: 24_909_860,
            sha256: "ddf95a012599e424a632105fc3dc87d15c0a2daaf30a20b71aa95c8f896f9a2f",
            executable: true,
        },
        RetainedFileSpec {
            file_name: "easytier-cli",
            size: 10_701_348,
            sha256: "1e3353fab30614bfb0277b05c8ff5f478394448e678e5a868ac09af3ef9ccf8b",
            executable: true,
        },
    ],
    ignored_files: &["easytier-web", "easytier-web-embed"],
    core_file_name: "easytier-core",
    cli_file_name: "easytier-cli",
};

pub const LINUX_X86_64_SPEC: ComponentPackageSpec = ComponentPackageSpec {
    platform: TargetPlatform::LinuxX86_64,
    url: "https://github.com/EasyTier/EasyTier/releases/download/v2.6.4/easytier-linux-x86_64-v2.6.4.zip",
    archive_size: 25_506_523,
    archive_sha256: "61b659eaedba658fa66fe47d17e1426cdd77e5d02fa15fed447bb4357c09dfd6",
    retained_files: &[
        RetainedFileSpec {
            file_name: "easytier-core",
            size: 7_558_408,
            sha256: "35b854e0c5853c02733870488c977200f6aa06d09c08d5dc7f9f9e150e7be8d5",
            executable: true,
        },
        RetainedFileSpec {
            file_name: "easytier-cli",
            size: 3_095_200,
            sha256: "8da66644ec50dcf618fccf76780991f52dfbe2939797abc0efe0ef4d4c4d3383",
            executable: true,
        },
    ],
    ignored_files: &["easytier-web", "easytier-web-embed"],
    core_file_name: "easytier-core",
    cli_file_name: "easytier-cli",
};

pub const LINUX_AARCH64_SPEC: ComponentPackageSpec = ComponentPackageSpec {
    platform: TargetPlatform::LinuxAarch64,
    url: "https://github.com/EasyTier/EasyTier/releases/download/v2.6.4/easytier-linux-aarch64-v2.6.4.zip",
    archive_size: 20_487_230,
    archive_sha256: "f533ec25a7ea714e09f645615012200278058525795cc3bb690ff011aec1a70f",
    retained_files: &[
        RetainedFileSpec {
            file_name: "easytier-core",
            size: 5_910_252,
            sha256: "7bd504e87cad52edacb9ea84ece7397d0afb911101de623a3dfc4a4dbd9e6bb6",
            executable: true,
        },
        RetainedFileSpec {
            file_name: "easytier-cli",
            size: 2_421_856,
            sha256: "11cd0c957e41057a49e2580ce6490d7bef8bde0a04602e5bd80a4b17cb30b984",
            executable: true,
        },
    ],
    ignored_files: &["easytier-web", "easytier-web-embed"],
    core_file_name: "easytier-core",
    cli_file_name: "easytier-cli",
};

pub const ALL_PLATFORM_SPECS: [ComponentPackageSpec; 5] = [
    WINDOWS_X86_64_SPEC,
    MACOS_AARCH64_SPEC,
    MACOS_X86_64_SPEC,
    LINUX_X86_64_SPEC,
    LINUX_AARCH64_SPEC,
];

/// 按目标平台返回对应官方组件规格。
pub const fn package_spec_for(platform: TargetPlatform) -> &'static ComponentPackageSpec {
    match platform {
        TargetPlatform::WindowsX86_64 => &WINDOWS_X86_64_SPEC,
        TargetPlatform::MacosAarch64 => &MACOS_AARCH64_SPEC,
        TargetPlatform::MacosX86_64 => &MACOS_X86_64_SPEC,
        TargetPlatform::LinuxX86_64 => &LINUX_X86_64_SPEC,
        TargetPlatform::LinuxAarch64 => &LINUX_AARCH64_SPEC,
    }
}

/// 返回组件存放目录：`<data_dir>/components/easytier`。
pub fn component_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("components").join("easytier")
}

/// 从官方下载 URL 提取压缩包文件名。
pub fn archive_file_name(spec: &ComponentPackageSpec) -> &str {
    spec.url.rsplit('/').next().unwrap_or(spec.url)
}

/// 生成组件包候选下载地址列表（官方镜像分流优先、GitHub 原包兜底；测试用的本地自定义地址保持单源不变）。
pub fn component_download_urls(spec: &ComponentPackageSpec) -> Vec<String> {
    if spec.url.starts_with(EASYTIER_GITHUB_RELEASE_PREFIX) {
        vec![
            format!(
                "{EASYTIER_WEBSITE_MIRROR_BASE}/v{EASYTIER_VERSION}/{}",
                archive_file_name(spec)
            ),
            spec.url.to_owned(),
        ]
    } else {
        vec![spec.url.to_owned()]
    }
}

/// 已通过完整大小与 SHA-256 校验的本地组件路径。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledComponent {
    pub dir: PathBuf,
    pub core_path: PathBuf,
    pub cli_path: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum ComponentError {
    #[error("当前系统暂不支持内置联机组件（{os}/{arch}）")]
    UnsupportedPlatform {
        os: &'static str,
        arch: &'static str,
    },
    #[error("联机组件尚未安装或缺少必需文件：{0}")]
    Missing(String),
    #[error("联机组件校验失败（{0}），请重新下载")]
    Corrupt(String),
    #[error("下载联机组件已取消")]
    Cancelled,
    #[error("下载联机组件失败：{0}")]
    Download(String),
    #[error("联机组件压缩包包含不安全路径：{0}")]
    UnsafeArchivePath(#[from] lumi_foundation::fs::UnsafePath),
    #[error("联机组件压缩包条目不符合预期：{0}")]
    UnexpectedArchiveEntry(String),
    #[error("联机组件压缩包格式损坏：{0}")]
    ArchiveFormat(String),
    #[error("读写联机组件文件失败：{path}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// 下载并校验当前平台官方 EasyTier 组件包，提取白名单文件后原子替换到组件目录。
pub async fn install_component<F>(
    client: &HttpClient,
    data_dir: &Path,
    cancel: &CancellationToken,
    on_progress: F,
) -> Result<InstalledComponent, ComponentError>
where
    F: Fn(DownloadProgress) + Send + Sync,
{
    let spec = package_spec_for(TargetPlatform::current()?);
    let dir = component_dir(data_dir);
    install_component_with_spec(client, &dir, spec, cancel, on_progress).await
}

/// 使用显式组件规格下载并安装（供测试指向本地假服务器与临时目录）。
pub async fn install_component_with_spec<F>(
    client: &HttpClient,
    dest_dir: &Path,
    spec: &'static ComponentPackageSpec,
    cancel: &CancellationToken,
    on_progress: F,
) -> Result<InstalledComponent, ComponentError>
where
    F: Fn(DownloadProgress) + Send + Sync,
{
    tokio::fs::create_dir_all(dest_dir)
        .await
        .map_err(|source| ComponentError::Io {
            path: dest_dir.to_path_buf(),
            source,
        })?;

    let archive_name = format!(".easytier-v{EASYTIER_VERSION}-{}.zip", uuid::Uuid::new_v4());
    let archive_path = safe_join(dest_dir, &archive_name)?;

    let item = DownloadItem {
        urls: component_download_urls(spec),
        path: archive_path.clone(),
        sha256: Some(spec.archive_sha256.to_owned()),
        size: Some(spec.archive_size),
        ..Default::default()
    };

    let dl_result = Downloader::new(client.clone(), 1)
        .download_all(&[item], cancel, on_progress)
        .await;

    if let Err(err) = dl_result {
        cleanup_archive_artifacts(&archive_path);
        return Err(match err {
            DownloadError::Cancelled => ComponentError::Cancelled,
            DownloadError::Failed(failures) => {
                if failures.iter().any(FileFailure::is_integrity_mismatch) {
                    let reasons = failures
                        .iter()
                        .map(|f| f.reason.as_str())
                        .collect::<Vec<_>>()
                        .join("；");
                    ComponentError::Corrupt(reasons)
                } else {
                    let reasons = failures
                        .iter()
                        .map(|f| f.reason.as_str())
                        .collect::<Vec<_>>()
                        .join("；");
                    ComponentError::Download(reasons)
                }
            }
        });
    }

    let extract_res = install_from_archive(&archive_path, dest_dir, spec).await;
    cleanup_archive_artifacts(&archive_path);
    extract_res
}

/// 从已落盘的官方压缩包校验整包哈希、安全解压白名单文件并原子替换到 `dest_dir`。
pub async fn install_from_archive(
    archive_path: &Path,
    dest_dir: &Path,
    spec: &'static ComponentPackageSpec,
) -> Result<InstalledComponent, ComponentError> {
    let archive_buf = archive_path.to_path_buf();
    let dest_buf = dest_dir.to_path_buf();
    tokio::task::spawn_blocking(move || install_from_archive_sync(&archive_buf, &dest_buf, spec))
        .await
        .map_err(|err| ComponentError::ArchiveFormat(format!("解压组件任务异常中止：{err}")))?
}

/// 启动前同步复核组件目录中的全部保留文件（存在性、精确大小与 SHA-256）。
pub fn verify_component_sync(
    dest_dir: &Path,
    spec: &ComponentPackageSpec,
) -> Result<InstalledComponent, ComponentError> {
    for retained in spec.retained_files {
        let target = safe_join(dest_dir, retained.file_name)?;
        verify_existing_file_sync(&target, retained)?;
    }

    Ok(InstalledComponent {
        dir: dest_dir.to_path_buf(),
        core_path: safe_join(dest_dir, spec.core_file_name)?,
        cli_path: safe_join(dest_dir, spec.cli_file_name)?,
    })
}

/// 启动前异步复核当前平台组件（缺失返回 [`ComponentError::Missing`]，被篡改返回 [`ComponentError::Corrupt`]）。
pub async fn verify_component(data_dir: &Path) -> Result<InstalledComponent, ComponentError> {
    let spec = package_spec_for(TargetPlatform::current()?);
    let dir = component_dir(data_dir);
    verify_component_with_spec(&dir, spec).await
}

/// 按显式规格异步复核指定目录的组件完整性。
pub async fn verify_component_with_spec(
    dest_dir: &Path,
    spec: &'static ComponentPackageSpec,
) -> Result<InstalledComponent, ComponentError> {
    let dir_buf = dest_dir.to_path_buf();
    tokio::task::spawn_blocking(move || verify_component_sync(&dir_buf, spec))
        .await
        .map_err(|err| ComponentError::Corrupt(format!("校验组件任务异常中止：{err}")))?
}

struct StagingCleanup(PathBuf);

impl Drop for StagingCleanup {
    fn drop(&mut self) {
        if self.0.exists()
            && let Err(err) = remove_dir_with_retry_sync(&self.0)
        {
            tracing::warn!(path = %self.0.display(), error = %err, "清理联机组件临时目录失败");
        }
    }
}

fn cleanup_archive_artifacts(archive_path: &Path) {
    remove_file_if_exists_logged(archive_path, "删除临时组件压缩包");
    if let Some(name) = archive_path.file_name().map(|n| n.to_string_lossy()) {
        let part = archive_path.with_file_name(format!("{name}.part"));
        let etag = archive_path.with_file_name(format!("{name}.part.etag"));
        remove_file_if_exists_logged(&part, "删除临时下载分片文件");
        remove_file_if_exists_logged(&etag, "删除临时校验标记文件");
    }
}

fn remove_file_if_exists_logged(path: &Path, action: &str) {
    if let Err(err) = fs::remove_file(path)
        && err.kind() != io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), error = %err, "{action}失败");
    }
}

fn remove_dir_with_retry_sync(dir: &Path) -> io::Result<()> {
    const DELAYS_MS: &[u64] = &[30, 80, 180];
    let mut attempt = 0usize;
    loop {
        match fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err)
                if attempt < DELAYS_MS.len() && lumi_foundation::fs::is_win_lock_error(&err) =>
            {
                std::thread::sleep(Duration::from_millis(DELAYS_MS[attempt]));
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

fn verify_existing_file_sync(
    path: &Path,
    expected: &RetainedFileSpec,
) -> Result<(), ComponentError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(ComponentError::Missing(expected.file_name.to_owned()));
        }
        Err(source) => {
            return Err(ComponentError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    if !meta.is_file() {
        return Err(ComponentError::Corrupt(format!(
            "{} 不是常规文件",
            expected.file_name
        )));
    }
    if meta.len() != expected.size {
        return Err(ComponentError::Corrupt(format!(
            "{} 大小不符（应为 {} 字节，实际 {} 字节）",
            expected.file_name,
            expected.size,
            meta.len()
        )));
    }
    let actual_sha = sha256_file_sync(path).map_err(|source| ComponentError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !actual_sha.eq_ignore_ascii_case(expected.sha256) {
        return Err(ComponentError::Corrupt(format!(
            "{} SHA-256 校验失败",
            expected.file_name
        )));
    }
    Ok(())
}

pub(crate) fn verify_archive_integrity_sync(
    archive_path: &Path,
    spec: &ComponentPackageSpec,
) -> Result<(), ComponentError> {
    let meta = fs::symlink_metadata(archive_path).map_err(|source| ComponentError::Io {
        path: archive_path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() {
        return Err(ComponentError::Corrupt(
            "下载的组件压缩包不是常规文件".to_owned(),
        ));
    }
    if meta.len() != spec.archive_size {
        return Err(ComponentError::Corrupt(format!(
            "压缩包大小不符（应为 {} 字节，实际 {} 字节）",
            spec.archive_size,
            meta.len()
        )));
    }
    let actual_sha = sha256_file_sync(archive_path).map_err(|source| ComponentError::Io {
        path: archive_path.to_path_buf(),
        source,
    })?;
    if !actual_sha.eq_ignore_ascii_case(spec.archive_sha256) {
        return Err(ComponentError::Corrupt(format!(
            "压缩包 SHA-256 校验失败（期望 {}，实际 {}）",
            spec.archive_sha256, actual_sha
        )));
    }
    Ok(())
}

fn install_from_archive_sync(
    archive_path: &Path,
    dest_dir: &Path,
    spec: &'static ComponentPackageSpec,
) -> Result<InstalledComponent, ComponentError> {
    verify_archive_integrity_sync(archive_path, spec)?;

    fs::create_dir_all(dest_dir).map_err(|source| ComponentError::Io {
        path: dest_dir.to_path_buf(),
        source,
    })?;
    let staging_dir = safe_join(dest_dir, &format!(".staging-{}", uuid::Uuid::new_v4()))?;
    fs::create_dir_all(&staging_dir).map_err(|source| ComponentError::Io {
        path: staging_dir.clone(),
        source,
    })?;
    let _staging_guard = StagingCleanup(staging_dir.clone());

    let file = File::open(archive_path).map_err(|source| ComponentError::Io {
        path: archive_path.to_path_buf(),
        source,
    })?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|err| ComponentError::ArchiveFormat(format!("无法读取 ZIP 归档：{err}")))?;
    if zip.len() > MAX_ARCHIVE_ENTRIES {
        return Err(ComponentError::UnexpectedArchiveEntry(format!(
            "压缩包条目数（{}）超出安全上限 {MAX_ARCHIVE_ENTRIES}",
            zip.len()
        )));
    }

    let strip_prefix = detect_common_top_dir(&mut zip)?;
    let plan = plan_retained_entries(&mut zip, &staging_dir, strip_prefix.as_deref(), spec)?;

    let mut staged_pairs: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(plan.len());
    let mut total_extracted = 0u64;

    for (entry_idx, retained) in plan {
        let staged_path = safe_join(&staging_dir, retained.file_name)?;
        let final_path = safe_join(dest_dir, retained.file_name)?;
        extract_and_verify_entry(
            &mut zip,
            entry_idx,
            &staged_path,
            retained,
            &mut total_extracted,
        )?;
        staged_pairs.push((staged_path, final_path));
    }

    for (staged_path, final_path) in staged_pairs {
        rename_with_win_retry_sync(&staged_path, &final_path).map_err(|source| {
            ComponentError::Io {
                path: final_path,
                source,
            }
        })?;
    }

    verify_component_sync(dest_dir, spec)
}

fn detect_common_top_dir<R: Read + io::Seek>(
    zip: &mut zip::ZipArchive<R>,
) -> Result<Option<String>, ComponentError> {
    let mut common_top: Option<String> = None;
    let mut has_nested_file = false;

    for idx in 0..zip.len() {
        let entry = zip
            .by_index(idx)
            .map_err(|err| ComponentError::ArchiveFormat(format!("读取压缩包条目失败：{err}")))?;
        let raw_name = entry
            .name()
            .map_err(|err| ComponentError::ArchiveFormat(format!("读取压缩包条目名失败：{err}")))?
            .replace('\\', "/");
        let parts: Vec<&str> = raw_name
            .split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .collect();
        let Some(&first) = parts.first() else {
            continue;
        };
        if !entry.is_dir() {
            if parts.len() < 2 {
                return Ok(None);
            }
            has_nested_file = true;
        }
        match &common_top {
            None => common_top = Some(first.to_owned()),
            Some(prev) if prev == first => {}
            Some(_) => return Ok(None),
        }
    }

    Ok(if has_nested_file { common_top } else { None })
}

fn strip_top_dir(raw_name: &str, common_top: Option<&str>) -> Option<String> {
    let normalized = raw_name.replace('\\', "/");
    let parts: Vec<&str> = normalized
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if let Some(top) = common_top {
        let first = parts.first()?;
        if *first != top {
            return Some(parts.join("/"));
        }
        let rest = &parts[1..];
        if rest.is_empty() {
            None
        } else {
            Some(rest.join("/"))
        }
    } else if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn plan_retained_entries<R: Read + io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    staging_dir: &Path,
    common_top: Option<&str>,
    spec: &'static ComponentPackageSpec,
) -> Result<Vec<(usize, &'static RetainedFileSpec)>, ComponentError> {
    let mut planned: Vec<(usize, &'static RetainedFileSpec)> = Vec::new();
    let mut seen_retained: HashSet<&'static str> = HashSet::new();
    let mut seen_ignored: HashSet<&'static str> = HashSet::new();

    for idx in 0..zip.len() {
        let entry = zip
            .by_index(idx)
            .map_err(|err| ComponentError::ArchiveFormat(format!("读取压缩包条目失败：{err}")))?;
        let raw_name = entry
            .name()
            .map_err(|err| ComponentError::ArchiveFormat(format!("读取压缩包条目名失败：{err}")))?
            .into_owned();
        if entry.is_symlink() {
            return Err(ComponentError::UnexpectedArchiveEntry(format!(
                "压缩包不允许包含符号链接：{raw_name}"
            )));
        }

        let is_dir = entry.is_dir();
        if is_dir && raw_name.trim_matches(['/', '\\']).is_empty() {
            continue;
        }
        // 先校验原始条目路径，防止 `../pkg/easytier-core` 在剥离前缀后绕过检查
        let _raw_checked = safe_join(staging_dir, &raw_name)?;

        let Some(rel) = strip_top_dir(&raw_name, common_top) else {
            continue;
        };
        let _rel_checked = safe_join(staging_dir, &rel)?;
        if is_dir {
            return Err(ComponentError::UnexpectedArchiveEntry(format!(
                "压缩包包含未预期的子目录：{rel}"
            )));
        }

        safe_file_name(&rel)?;

        if let Some(retained) = spec.retained_files.iter().find(|r| r.file_name == rel) {
            if !seen_retained.insert(retained.file_name) {
                return Err(ComponentError::UnexpectedArchiveEntry(format!(
                    "压缩包包含重复的必需文件：{rel}"
                )));
            }
            planned.push((idx, retained));
        } else if let Some(&ignored) = spec.ignored_files.iter().find(|&&name| name == rel) {
            if !seen_ignored.insert(ignored) {
                return Err(ComponentError::UnexpectedArchiveEntry(format!(
                    "压缩包包含重复的附带文件：{rel}"
                )));
            }
        } else {
            return Err(ComponentError::UnexpectedArchiveEntry(format!(
                "压缩包包含未预期的文件：{rel}"
            )));
        }
    }

    for retained in spec.retained_files {
        if !seen_retained.contains(retained.file_name) {
            return Err(ComponentError::UnexpectedArchiveEntry(format!(
                "压缩包缺少必需文件：{}",
                retained.file_name
            )));
        }
    }

    Ok(planned)
}

fn extract_and_verify_entry<R: Read + io::Seek>(
    zip: &mut zip::ZipArchive<R>,
    entry_idx: usize,
    staged_path: &Path,
    expected: &RetainedFileSpec,
    total_extracted: &mut u64,
) -> Result<(), ComponentError> {
    let mut entry = zip
        .by_index(entry_idx)
        .map_err(|err| ComponentError::ArchiveFormat(format!("读取压缩包条目失败：{err}")))?;
    let mut out = File::create(staged_path).map_err(|source| ComponentError::Io {
        path: staged_path.to_path_buf(),
        source,
    })?;

    let mut hasher = Sha256::new();
    let mut written = 0u64;
    let mut buf = [0u8; 32 * 1024];

    loop {
        let n = entry
            .read(&mut buf)
            .map_err(|err| ComponentError::ArchiveFormat(format!("解压组件文件失败：{err}")))?;
        if n == 0 {
            break;
        }
        let chunk_len = n as u64;
        *total_extracted = total_extracted.saturating_add(chunk_len);
        if *total_extracted > MAX_EXTRACT_BYTES {
            return Err(ComponentError::Corrupt(
                "压缩包解压总体积超出安全配额".to_owned(),
            ));
        }
        written = written.saturating_add(chunk_len);
        if written > expected.size {
            return Err(ComponentError::Corrupt(format!(
                "{} 大小超出预期（应为 {} 字节）",
                expected.file_name, expected.size
            )));
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|source| ComponentError::Io {
                path: staged_path.to_path_buf(),
                source,
            })?;
    }

    out.flush().map_err(|source| ComponentError::Io {
        path: staged_path.to_path_buf(),
        source,
    })?;

    if written != expected.size {
        return Err(ComponentError::Corrupt(format!(
            "{} 大小不符（应为 {} 字节，实际 {} 字节）",
            expected.file_name, expected.size, written
        )));
    }
    let actual_sha = to_hex(&hasher.finalize());
    if !actual_sha.eq_ignore_ascii_case(expected.sha256) {
        return Err(ComponentError::Corrupt(format!(
            "{} SHA-256 校验失败（期望 {}，实际 {}）",
            expected.file_name, expected.sha256, actual_sha
        )));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if expected.executable { 0o755 } else { 0o644 };
        let perm = fs::Permissions::from_mode(mode);
        fs::set_permissions(staged_path, perm).map_err(|source| ComponentError::Io {
            path: staged_path.to_path_buf(),
            source,
        })?;
    }

    Ok(())
}

fn sha256_file_sync(path: &Path) -> io::Result<String> {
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

#[cfg(test)]
#[path = "component_tests.rs"]
mod tests;
