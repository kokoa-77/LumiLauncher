//! 三级安全物化与写前断链（Break-Before-Write）：
//!
//! 1. **不可变制品（`.jar` / 库 / 只读资产）**：优先同盘 CoW `reflink` → 链接数 `< 900` 时同盘只读 `hard_link`（避开 NTFS 1023 上限）→ 独立原子拷贝；
//! 2. **可变文件（`config/` / `options.txt` / `saves/` / `instance.json`）**：**绝对禁止硬链接**，仅走 `reflink` 或独立原子拷贝；
//! 3. 所有替换一律先写入目标同目录临时文件再经 `rename_with_win_retry_sync` 原子覆盖（写前断链），绝不原地覆写污染共享 inode。

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use lumi_foundation::fs::{remove_with_win_retry_sync, rename_with_win_retry_sync};

/// NTFS 单文件硬链接上限为 1023；超过 900 自动分流独立拷贝，彻底避免撞上限报错。
pub const MAX_SAFE_HARDLINKS: u32 = 900;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterializeMode {
    Reflink,
    Hardlink,
    Copy,
}

fn temp_sibling(dst: &Path) -> io::Result<PathBuf> {
    let parent = dst
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "目标路径缺少父目录"))?;
    fs::create_dir_all(parent)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = dst.file_name().and_then(|n| n.to_str()).unwrap_or("blob");
    Ok(parent.join(format!(".{name}.lumi-tmp.{pid}.{seq}")))
}

/// 设置或取消文件只读位（Windows / POSIX 通用）。
pub fn set_readonly(path: &Path, readonly: bool) -> io::Result<()> {
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_readonly(readonly);
    fs::set_permissions(path, perms)
}

/// 查询文件当前的硬链接数量（NTFS / POSIX）。无法查询时返回 `None`。
#[cfg_attr(not(any(unix, windows)), allow(unused_variables))]
pub fn hardlink_count(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(path).ok()?;
        u32::try_from(meta.nlink()).ok()
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };

        let file = File::open(path).ok()?;
        let handle = file.as_raw_handle() as HANDLE;
        // SAFETY: BY_HANDLE_FILE_INFORMATION 是纯整数/结构体 C POD，全零初始化安全合法。
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: handle 来自当前作用域内保持存活的只读 File，&mut info 指向有效栈内存。
        let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
        (ok != 0).then_some(info.nNumberOfLinks)
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

fn set_readonly_logged(path: &Path, readonly: bool, stage: &'static str) {
    if let Err(err) = set_readonly(path, readonly)
        && err.kind() != io::ErrorKind::NotFound
    {
        tracing::debug!(
            path = %path.display(),
            readonly,
            stage,
            %err,
            "failed to update readonly attribute"
        );
    }
}

fn remove_temp_logged(path: &Path, stage: &'static str) {
    if let Err(err) = fs::remove_file(path)
        && err.kind() != io::ErrorKind::NotFound
    {
        tracing::debug!(
            path = %path.display(),
            stage,
            %err,
            "failed to remove temporary file"
        );
    }
}

fn remove_retry_logged(path: &Path, stage: &'static str) {
    if let Err(err) = remove_with_win_retry_sync(path)
        && err.kind() != io::ErrorKind::NotFound
    {
        tracing::debug!(
            path = %path.display(),
            stage,
            %err,
            "failed to remove file during atomic replace"
        );
    }
}

/// Windows NTFS 上不修改共享 inode 只读位地解除单个硬链接（`FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE`）。
#[cfg(windows)]
fn unlink_preserving_shared_readonly(dst: &Path) -> bool {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, DELETE, FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FileDispositionInfoEx, OPEN_EXISTING, SetFileInformationByHandle,
    };

    const FILE_DISPOSITION_DELETE: u32 = 0x0000_0001;
    const FILE_DISPOSITION_POSIX_SEMANTICS: u32 = 0x0000_0002;
    const FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE: u32 = 0x0000_0010;

    let wide: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: wide 以 0 结尾且在调用期间存活；仅申请 DELETE 权限打开已有文件句柄，不读写内容。
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            DELETE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return false;
    }

    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_DELETE
            | FILE_DISPOSITION_POSIX_SEMANTICS
            | FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE,
    };
    let size = u32::try_from(std::mem::size_of::<FILE_DISPOSITION_INFO_EX>()).unwrap_or(4);
    // SAFETY: handle 为上方 CreateFileW 返回的有效句柄，&info 指向栈上合法的 FILE_DISPOSITION_INFO_EX。
    let ok = unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfoEx,
            (&raw const info).cast::<c_void>(),
            size,
        )
    };
    // SAFETY: handle 由本函数打开且尚未关闭，释放内核句柄。
    unsafe { CloseHandle(handle) };
    ok != 0
}

/// 写前断链式原子覆盖：先准备只读/已有目标的清理，再经 Windows 杀软退避重命名替换。
fn atomic_replace(tmp: &Path, dst: &Path) -> io::Result<()> {
    if dst.exists() {
        #[cfg(windows)]
        let unlinked = unlink_preserving_shared_readonly(dst);
        #[cfg(not(windows))]
        let unlinked = false;

        if !unlinked {
            // 非 NTFS/旧卷兜底：清除只读位后删除旧目标链接（绝不改写原文件内容）
            set_readonly_logged(dst, false, "atomic_replace_clear_readonly");
            remove_retry_logged(dst, "atomic_replace_remove_dst");
        }
    }
    if let Err(err) = rename_with_win_retry_sync(tmp, dst) {
        remove_retry_logged(tmp, "atomic_replace_cleanup_tmp");
        return Err(err);
    }
    Ok(())
}

fn copy_to_temp(src: &Path, tmp: &Path) -> io::Result<()> {
    let mut reader = File::open(src)?;
    let mut writer = File::create(tmp)?;
    io::copy(&mut reader, &mut writer)?;
    writer.sync_data()?;
    Ok(())
}

/// 三级安全物化「不可变制品」（`.jar` / 库 / 只读资产）：
/// `CoW Reflink` → `只读 Hardlink (链接数 < 900)` → `独立原子复制`。
pub fn materialize_immutable(src: &Path, dst: &Path) -> io::Result<MaterializeMode> {
    let tmp = temp_sibling(dst)?;

    // 1. 优先零开销写时复制（APFS / Btrfs / XFS / Windows ReFS）
    if reflink_copy::reflink(src, &tmp).is_ok() {
        set_readonly_logged(&tmp, true, "immutable_reflink");
        atomic_replace(&tmp, dst)?;
        return Ok(MaterializeMode::Reflink);
    }
    remove_temp_logged(&tmp, "immutable_reflink_cleanup");

    // 2. 同盘且链接数低于安全阈值时使用只读硬链接（防止旧 Mod 原地写穿与 NTFS 1023 上限）
    let links = hardlink_count(src).unwrap_or(MAX_SAFE_HARDLINKS);
    if links < MAX_SAFE_HARDLINKS {
        set_readonly_logged(src, true, "immutable_hardlink_src");
        if fs::hard_link(src, &tmp).is_ok() {
            atomic_replace(&tmp, dst)?;
            return Ok(MaterializeMode::Hardlink);
        }
        remove_temp_logged(&tmp, "immutable_hardlink_cleanup");
    }

    // 3. 跨盘或达链接上限：退回独立原子拷贝
    copy_to_temp(src, &tmp)?;
    set_readonly_logged(&tmp, true, "immutable_copy");
    atomic_replace(&tmp, dst)?;
    Ok(MaterializeMode::Copy)
}

/// 安全物化「可变文件」（`config/`、`options.txt`、`saves/`、`instance.json`）：
/// 仅允许 `CoW Reflink` 或独立原子拷贝，**绝对禁止硬链接**。
pub fn materialize_mutable(src: &Path, dst: &Path) -> io::Result<MaterializeMode> {
    let tmp = temp_sibling(dst)?;

    if reflink_copy::reflink(src, &tmp).is_ok() {
        set_readonly_logged(&tmp, false, "mutable_reflink");
        atomic_replace(&tmp, dst)?;
        return Ok(MaterializeMode::Reflink);
    }
    remove_temp_logged(&tmp, "mutable_reflink_cleanup");

    copy_to_temp(src, &tmp)?;
    set_readonly_logged(&tmp, false, "mutable_copy");
    atomic_replace(&tmp, dst)?;
    Ok(MaterializeMode::Copy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn immutable_materialize_preserves_source_when_dst_replaced() -> io::Result<()> {
        let dir = TempDir::new()?;
        let src = dir.path().join("cas-blob.jar");
        let dst_a = dir.path().join("inst-a").join("mod.jar");
        let dst_b = dir.path().join("inst-b").join("mod.jar");
        fs::write(&src, b"original-jar-bytes")?;

        let mode_a = materialize_immutable(&src, &dst_a)?;
        let mode_b = materialize_immutable(&src, &dst_b)?;
        assert!(matches!(
            mode_a,
            MaterializeMode::Reflink | MaterializeMode::Hardlink | MaterializeMode::Copy
        ));
        assert!(matches!(
            mode_b,
            MaterializeMode::Reflink | MaterializeMode::Hardlink | MaterializeMode::Copy
        ));
        assert!(fs::metadata(&dst_a)?.permissions().readonly());

        // 实例 A 经写前断链替换新版文件后，实例 B 与 CAS 源文件内容及只读位必须完好不变
        let replacement = dir.path().join("new-blob.jar");
        fs::write(&replacement, b"updated-jar-bytes-v2")?;
        materialize_immutable(&replacement, &dst_a)?;

        assert_eq!(fs::read(&dst_a)?, b"updated-jar-bytes-v2");
        assert_eq!(fs::read(&dst_b)?, b"original-jar-bytes");
        assert_eq!(fs::read(&src)?, b"original-jar-bytes");
        assert!(fs::metadata(&dst_b)?.permissions().readonly());
        Ok(())
    }

    #[test]
    fn mutable_materialize_never_creates_hardlink() -> io::Result<()> {
        let dir = TempDir::new()?;
        let src = dir.path().join("options.txt");
        let dst = dir.path().join("inst").join("options.txt");
        fs::write(&src, b"fov:0.5\n")?;

        let mode = materialize_mutable(&src, &dst)?;
        assert_ne!(mode, MaterializeMode::Hardlink);
        assert!(!fs::metadata(&dst)?.permissions().readonly());

        // 直接覆写目标文件绝不可污染源文件
        fs::write(&dst, b"fov:1.0\n")?;
        assert_eq!(fs::read(&src)?, b"fov:0.5\n");
        Ok(())
    }
}
