//! 手动下载官方 EasyTier 组件压缩包后的目录轮询识别与认领辅助（纯大小 + SHA-256 核验）。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use super::component::{ComponentPackageSpec, verify_archive_integrity_sync};

/// 自动盯下载目录的轮询周期（1.5 秒）。
pub const COMPONENT_WATCH_POLL_INTERVAL: Duration = Duration::from_millis(1500);

/// 自动盯下载目录的最长等待时间（10 分钟）。
pub const COMPONENT_WATCH_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// 记录已经验过哈希但不匹配的 `(文件大小, 修改时间)`，避免每次轮询重复计算 SHA-256。
#[derive(Debug, Default)]
pub struct ComponentWatchState {
    seen: HashMap<PathBuf, (u64, SystemTime)>,
}

impl ComponentWatchState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn seen_count(&self) -> usize {
        self.seen.len()
    }
}

/// 扫描单个目录顶层 `.zip` 文件，寻找大小与 SHA-256 完全匹配官方组件的压缩包。
pub fn scan_dir_for_component_archive(
    dir: &Path,
    spec: &ComponentPackageSpec,
    state: &mut ComponentWatchState,
) -> Option<PathBuf> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            tracing::debug!(dir = %dir.display(), error = %err, "读取组件扫描目录失败");
            return None;
        }
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            continue;
        }

        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }

        let len = meta.len();
        if len != spec.archive_size {
            continue;
        }
        let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if state.seen.get(&path) == Some(&(len, modified)) {
            continue;
        }

        match verify_archive_integrity_sync(&path, spec) {
            Ok(()) => return Some(path),
            Err(err) => {
                tracing::debug!(path = %path.display(), error = %err, "目录里的压缩包与官方 EasyTier 校验不符，已忽略");
                state.seen.insert(path, (len, modified));
            }
        }
    }

    None
}

/// 在阻塞线程池中异步扫描目标目录以寻找匹配的官方组件压缩包。
pub async fn find_component_archive_in_dir(
    dir: PathBuf,
    spec: &'static ComponentPackageSpec,
    state: Arc<Mutex<ComponentWatchState>>,
) -> Option<PathBuf> {
    tokio::task::spawn_blocking(move || {
        let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
        scan_dir_for_component_archive(&dir, spec, &mut guard)
    })
    .await
    .unwrap_or_else(|err| {
        tracing::warn!(%err, "扫描组件压缩包任务异常中止");
        None
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Cursor, Write};

    use lumi_foundation::hex::to_hex;
    use sha2::{Digest, Sha256};
    use tempfile::tempdir;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::super::component::{
        ComponentPackageSpec, RetainedFileSpec, TargetPlatform, install_from_archive,
        verify_component_sync,
    };
    use super::*;

    fn sha256_hex(bytes: &[u8]) -> String {
        to_hex(&Sha256::digest(bytes))
    }

    fn leak_str(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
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

    fn make_spec(
        zip_bytes: &[u8],
        core_bytes: &[u8],
        cli_bytes: &[u8],
        dll_bytes: &[u8],
    ) -> &'static ComponentPackageSpec {
        let retained: &'static [RetainedFileSpec] = Box::leak(Box::new([
            RetainedFileSpec {
                file_name: "easytier-core.exe",
                size: core_bytes.len() as u64,
                sha256: leak_str(sha256_hex(core_bytes)),
                executable: true,
            },
            RetainedFileSpec {
                file_name: "easytier-cli.exe",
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
        Box::leak(Box::new(ComponentPackageSpec {
            platform: TargetPlatform::WindowsX86_64,
            url: "https://example.invalid/easytier-windows-x86_64-v2.6.4.zip",
            archive_size: zip_bytes.len() as u64,
            archive_sha256: leak_str(sha256_hex(zip_bytes)),
            retained_files: retained,
            ignored_files: &["wintun.dll"],
            core_file_name: "easytier-core.exe",
            cli_file_name: "easytier-cli.exe",
        }))
    }

    #[test]
    fn ignores_wrong_size_in_progress_and_bad_hash_and_caches_seen() {
        let core = b"core-bin-v1";
        let cli = b"cli-bin-v1";
        let dll = b"packet-dll-v1";
        let good_zip = build_zip(&[
            ("easytier-windows-x86_64/easytier-core.exe", core),
            ("easytier-windows-x86_64/easytier-cli.exe", cli),
            ("easytier-windows-x86_64/Packet.dll", dll),
        ]);
        let spec = make_spec(&good_zip, core, cli, dll);

        let dir = tempdir().unwrap();
        let mut state = ComponentWatchState::new();

        // 1. 大小不符或未完成后缀的文件直接跳过且不写入 seen
        fs::write(dir.path().join("other.zip"), b"tiny").unwrap();
        fs::write(
            dir.path().join("easytier.zip.crdownload"),
            good_zip.as_slice(),
        )
        .unwrap();
        fs::write(dir.path().join("easytier.zip.part"), good_zip.as_slice()).unwrap();
        assert!(scan_dir_for_component_archive(dir.path(), spec, &mut state).is_none());
        assert_eq!(state.seen_count(), 0);

        // 2. 大小恰好一致但哈希不对的 .zip 会记录 seen，防止下次重复计算 SHA-256
        let bad_same_size = vec![0x5Au8; good_zip.len()];
        let candidate = dir.path().join("downloaded.zip");
        fs::write(&candidate, &bad_same_size).unwrap();
        assert!(scan_dir_for_component_archive(dir.path(), spec, &mut state).is_none());
        assert_eq!(state.seen_count(), 1);

        // 再次扫描仍跳过
        assert!(scan_dir_for_component_archive(dir.path(), spec, &mut state).is_none());
        assert_eq!(state.seen_count(), 1);
    }

    #[tokio::test]
    async fn picks_up_updated_file_when_mtime_changes_and_installs_archive() {
        let core = b"core-bin-v2";
        let cli = b"cli-bin-v2";
        let dll = b"packet-dll-v2";
        let good_zip = build_zip(&[
            ("easytier-windows-x86_64/easytier-core.exe", core),
            ("easytier-windows-x86_64/easytier-cli.exe", cli),
            ("easytier-windows-x86_64/Packet.dll", dll),
        ]);
        let spec = make_spec(&good_zip, core, cli, dll);

        let downloads = tempdir().unwrap();
        let dest = tempdir().unwrap();
        let archive_path = downloads.path().join("easytier-windows-x86_64-v2.6.4.zip");

        let state = Arc::new(Mutex::new(ComponentWatchState::new()));

        // 先放同大小的错内容进入 seen
        let bad = vec![0x33u8; good_zip.len()];
        fs::write(&archive_path, &bad).unwrap();
        assert!(
            find_component_archive_in_dir(downloads.path().to_path_buf(), spec, state.clone())
                .await
                .is_none()
        );
        assert_eq!(state.lock().unwrap().seen_count(), 1);

        // 覆盖为正确压缩包并确保文件时间戳更新，重新扫描立即命中并成功解压安装
        std::thread::sleep(Duration::from_millis(25));
        fs::write(&archive_path, &good_zip).unwrap();

        let matched =
            find_component_archive_in_dir(downloads.path().to_path_buf(), spec, state.clone())
                .await
                .expect("更新内容后应命中正确的官方压缩包");
        assert_eq!(matched, archive_path);

        let installed = install_from_archive(&matched, dest.path(), spec)
            .await
            .expect("命中压缩包后应安全解压安装");
        assert_eq!(installed.dir, dest.path());
        verify_component_sync(dest.path(), spec).expect("安装后组件校验应通过");
    }
}
