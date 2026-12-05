use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use tokio_util::sync::CancellationToken;

use lumi_foundation::fs::safe_join;

use super::{
    BACKUP_DIR, BackupError, BackupMigrateResult, Backups, Fingerprint, INDEX_FILE, io_error,
};

pub(super) fn millis(time: std::time::SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// 世界里的一个文件：相对路径（`/` 分隔）、磁盘位置、大小、修改时间
pub(super) struct WorldFile {
    pub(super) rel: String,
    pub(super) path: PathBuf,
    pub(super) size: u64,
    modified: u64,
}

/// 世界里的所有文件（不要 `session.lock`：游戏开着时它被锁着，恢复后游戏会自己再建；不跟随符号链接）
pub(super) fn world_files(dir: &Path) -> Result<Vec<WorldFile>, BackupError> {
    let mut files = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new())];
    while let Some((current, prefix)) = stack.pop() {
        let entries = std::fs::read_dir(&current).map_err(io_error(&current))?;
        for entry in entries {
            let entry = entry.map_err(io_error(&current))?;
            let Ok(name) = entry.file_name().into_string() else {
                tracing::warn!(path = %entry.path().display(), "文件名不是有效的文字，不备份");
                continue;
            };
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let file_type = entry.file_type().map_err(io_error(&entry.path()))?;
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push((entry.path(), rel));
                continue;
            }
            if prefix.is_empty() && name.eq_ignore_ascii_case("session.lock") {
                continue;
            }
            let meta = entry.metadata().map_err(io_error(&entry.path()))?;
            files.push(WorldFile {
                rel,
                path: entry.path(),
                size: meta.len(),
                modified: meta.modified().map(millis).unwrap_or(0),
            });
        }
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(files)
}

pub(super) fn fingerprint_of(files: &[WorldFile]) -> Fingerprint {
    Fingerprint {
        files: files.len() as u64,
        bytes: files.iter().map(|f| f.size).sum(),
        newest: files.iter().map(|f| f.modified).max().unwrap_or(0),
    }
}

/// 世界现在的指纹（只读目录信息，不读文件内容，很快）
pub fn fingerprint(dir: &Path) -> Result<Fingerprint, BackupError> {
    Ok(fingerprint_of(&world_files(dir)?))
}

fn zip_error(error: zip::result::ZipError) -> BackupError {
    BackupError::BadArchive(error.to_string())
}

/// 打包成 zip，返回压缩包大小
pub(super) fn write_zip(
    target: &Path,
    folder: &str,
    files: &[WorldFile],
    total: u64,
    cancel: &CancellationToken,
    on_progress: &impl Fn(u64, u64),
) -> Result<u64, BackupError> {
    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    let out = File::create(target).map_err(io_error(target))?;
    let mut zip = zip::ZipWriter::new(BufWriter::with_capacity(1 << 20, out));
    // 区块文件本来就是压缩过的，用最快的压缩档就够了
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(1));
    zip.add_directory(format!("{folder}/"), options)
        .map_err(zip_error)?;
    let mut done = 0u64;
    let mut buffer = vec![0u8; 256 * 1024];
    for file in files {
        if cancel.is_cancelled() {
            return Err(BackupError::Cancelled);
        }
        let options = options.large_file(file.size >= u64::from(u32::MAX));
        zip.start_file(format!("{folder}/{}", file.rel), options)
            .map_err(zip_error)?;
        let mut input = File::open(&file.path).map_err(io_error(&file.path))?;
        loop {
            let n = input.read(&mut buffer).map_err(io_error(&file.path))?;
            if n == 0 {
                break;
            }
            zip.write_all(&buffer[..n]).map_err(io_error(target))?;
            done += n as u64;
        }
        on_progress(done, total);
    }
    let writer = zip.finish().map_err(zip_error)?;
    let file = writer.into_inner().map_err(|e| BackupError::Io {
        path: target.to_path_buf(),
        source: e.into_error(),
    })?;
    file.sync_all().map_err(io_error(target))?;
    Ok(file.metadata().map(|m| m.len()).unwrap_or(0))
}

/// 解压一份备份到 `dest`：去掉最外面那层世界文件夹名，每个条目都经过 [`safe_join`]，跳过符号链接
pub(super) fn extract(
    zip_path: &Path,
    dest: &Path,
    cancel: &CancellationToken,
    on_progress: &impl Fn(u64, u64),
) -> Result<(), BackupError> {
    let file = File::open(zip_path).map_err(io_error(zip_path))?;
    let mut archive = zip::ZipArchive::new(file).map_err(zip_error)?;
    let total: u64 = (0..archive.len())
        .filter_map(|i| archive.by_index_raw(i).ok().map(|e| e.size()))
        .sum();
    std::fs::create_dir_all(dest).map_err(io_error(dest))?;
    let mut done = 0u64;
    let mut buffer = vec![0u8; 256 * 1024];
    for i in 0..archive.len() {
        if cancel.is_cancelled() {
            return Err(BackupError::Cancelled);
        }
        let mut entry = archive.by_index(i).map_err(zip_error)?;
        if entry.is_symlink() {
            continue;
        }
        let name = entry
            .name()
            .map_err(|e| BackupError::BadArchive(e.to_string()))?
            .replace('\\', "/");
        // 去掉最外面的世界文件夹名
        let Some((_, relative)) = name.split_once('/') else {
            continue;
        };
        let relative = relative.trim_end_matches('/');
        if relative.is_empty() {
            continue;
        }
        let target = safe_join(dest, relative)?;
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(io_error(&target))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(io_error(parent))?;
        }
        let mut out = BufWriter::new(File::create(&target).map_err(io_error(&target))?);
        loop {
            let n = entry
                .read(&mut buffer)
                .map_err(|e| BackupError::BadArchive(e.to_string()))?;
            if n == 0 {
                break;
            }
            out.write_all(&buffer[..n]).map_err(io_error(&target))?;
            done += n as u64;
        }
        out.flush().map_err(io_error(&target))?;
        on_progress(done, total);
    }
    Ok(())
}

/// 把所有实例的世界备份与索引从旧位置安全搬移到新位置。
/// 同盘优先 `rename`，跨盘复制并校验字节数一致后再删除旧文件；绝不删动实例 `Lumi/` 里的其他文件。
pub fn migrate_backups_root(
    instance_dirs: &[PathBuf],
    from_root: Option<&Path>,
    to_root: Option<&Path>,
) -> Result<BackupMigrateResult, BackupError> {
    let mut moved_files = 0u64;
    let mut moved_bytes = 0u64;
    for dir in instance_dirs {
        let src = Backups::with_root(dir, from_root);
        let dst = Backups::with_root(dir, to_root);
        if src.storage_root == dst.storage_root {
            continue;
        }
        let src_backups = src.storage(BACKUP_DIR);
        let src_index_path = src.storage(INDEX_FILE);
        if !src_backups.exists() && !src_index_path.is_file() {
            continue;
        }
        let dst_backups = dst.storage(BACKUP_DIR);
        if let Ok(worlds) = std::fs::read_dir(&src_backups) {
            for world in worlds.flatten() {
                let world_src = world.path();
                if !world_src.is_dir() {
                    continue;
                }
                let world_dst = dst_backups.join(world.file_name());
                std::fs::create_dir_all(&world_dst).map_err(io_error(&world_dst))?;
                if let Ok(files) = std::fs::read_dir(&world_src) {
                    for file in files.flatten() {
                        let file_src = file.path();
                        let Ok(meta) = file.metadata() else {
                            continue;
                        };
                        if !meta.is_file() {
                            continue;
                        }
                        let file_dst = world_dst.join(file.file_name());
                        move_file_verified(&file_src, &file_dst, meta.len())?;
                        moved_files += 1;
                        moved_bytes = moved_bytes.saturating_add(meta.len());
                    }
                }
                let _ = std::fs::remove_dir(&world_src);
            }
            let _ = std::fs::remove_dir(&src_backups);
        }
        if src_index_path.is_file() {
            let src_index = src.load_index();
            let mut dst_index = dst.load_index();
            for (folder, world) in src_index {
                let entry = dst_index.entry(folder).or_default();
                if entry.auto_large.is_none() {
                    entry.auto_large = world.auto_large;
                }
                for item in world.entries {
                    if !entry.entries.iter().any(|existing| existing.id == item.id) {
                        entry.entries.push(item);
                    }
                }
            }
            dst.save_index(&dst_index)?;
            let _ = std::fs::remove_file(&src_index_path);
        }
        // 如果是自定义根目录里的实例空目录，顺手清理掉
        if from_root.is_some() {
            let _ = std::fs::remove_dir(&src.storage_root);
        }
    }
    Ok(BackupMigrateResult {
        moved_files: u32::try_from(moved_files).unwrap_or(u32::MAX),
        moved_bytes: moved_bytes as f64,
    })
}

fn move_file_verified(src: &Path, dst: &Path, expected_len: u64) -> Result<(), BackupError> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(io_error(parent))?;
    }
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    let copied = std::fs::copy(src, dst).map_err(io_error(dst))?;
    if copied != expected_len {
        let _ = std::fs::remove_file(dst);
        return Err(BackupError::Io {
            path: dst.to_path_buf(),
            source: io::Error::other("复制校验长度不一致"),
        });
    }
    std::fs::remove_file(src).map_err(io_error(src))?;
    Ok(())
}
