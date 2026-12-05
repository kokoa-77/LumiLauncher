//! 内存缓冲落盘收尾、活体哈希、结构/SHA-1 校验与断点元信息。

use super::*;

pub(super) async fn finish_file(
    part: &Path,
    item: &DownloadItem,
    precomputed_sha1: Option<&str>,
    engine: Option<&DownloadEngine>,
    cancel: &CancellationToken,
) -> Result<(), AttemptError> {
    let precomputed = ComputedHashes {
        sha1: precomputed_sha1.map(str::to_owned),
        ..Default::default()
    };
    finish_file_with_hashes(part, item, &precomputed, engine, cancel).await
}

pub(super) async fn finish_file_with_hashes(
    part: &Path,
    item: &DownloadItem,
    precomputed: &ComputedHashes,
    engine: Option<&DownloadEngine>,
    cancel: &CancellationToken,
) -> Result<(), AttemptError> {
    match verify_with_precomputed_hashes(part, item, precomputed).await {
        Ok(Ok(())) => {}
        Ok(Err(mismatch)) => {
            remove_quietly(part, cancel).await;
            remove_quietly(&part_etag_path(&item.path), cancel).await;
            return Err(AttemptError::retry(mismatch));
        }
        Err(error) => return Err(AttemptError::retry(format!("无法读取下载的文件：{error}"))),
    }

    let mut disk_guard = engine.map(|e| e.metrics().begin_disk_write());
    let _disk_permit = if let Some(eng) = engine {
        Some(
            eng.acquire_disk(cancel)
                .await
                .ok_or(AttemptError::Cancelled)?,
        )
    } else {
        None
    };
    if let Some(g) = disk_guard.as_mut() {
        g.mark_active();
    }

    let started = Instant::now();
    let res = rename_with_win_retry(part, &item.path, cancel).await;
    if let Some(eng) = engine {
        eng.record_disk_write_ms(started.elapsed().as_secs_f64() * 1000.0, 0);
        if res.is_ok()
            && let Some(sha1) = &item.sha1
        {
            let size = fs::metadata(&item.path).await.map_or(0, |m| m.len());
            eng.hydrator()
                .record_file_async(item.path.clone(), sha1.clone(), size)
                .await;
        }
    }
    if res.is_ok() {
        remove_quietly(&part_etag_path(&item.path), cancel).await;
    }
    res.map_err(|e| {
        if e.kind() == io::ErrorKind::Interrupted {
            AttemptError::Cancelled
        } else {
            let diag = classify_io_error(&e);
            AttemptError::Retry {
                reason: format!("{}（{e}）", diag.summary),
                delay_override: None,
                use_spare_next: false,
                stall_bump: false,
                connect_failed: false,
                diagnosis: Some(diag),
                http_status: None,
            }
        }
    })
}

#[derive(Default)]
pub(crate) struct LiveHashers {
    pub(crate) sha1: Option<Sha1>,
    pub(crate) sha256: Option<sha2::Sha256>,
    pub(crate) sha512: Option<sha2::Sha512>,
}

#[derive(Default, Clone)]
pub(crate) struct ComputedHashes {
    pub(crate) sha1: Option<String>,
    pub(crate) sha256: Option<String>,
    pub(crate) sha512: Option<String>,
}

impl LiveHashers {
    pub(crate) fn from_item(item: &DownloadItem) -> Self {
        Self::new(
            item.sha1.is_some(),
            item.sha256.is_some(),
            item.sha512.is_some(),
        )
    }

    pub(crate) fn new(need_sha1: bool, need_sha256: bool, need_sha512: bool) -> Self {
        Self {
            sha1: need_sha1.then(Sha1::new),
            sha256: need_sha256.then(sha2_new_256),
            sha512: need_sha512.then(sha2_new_512),
        }
    }

    pub(crate) fn update(&mut self, data: &[u8]) {
        if let Some(h) = self.sha1.as_mut() {
            h.update(data);
        }
        if let Some(h) = self.sha256.as_mut() {
            sha2_update_256(h, data);
        }
        if let Some(h) = self.sha512.as_mut() {
            sha2_update_512(h, data);
        }
    }

    pub(crate) fn finalize(self) -> ComputedHashes {
        ComputedHashes {
            sha1: self.sha1.map(|h| to_hex(&h.finalize())),
            sha256: self.sha256.map(|h| to_hex(&sha2_finalize_256(h))),
            sha512: self.sha512.map(|h| to_hex(&sha2_finalize_512(h))),
        }
    }
}

impl ComputedHashes {
    pub(crate) fn verify_item(&self, item: &DownloadItem) -> Result<(), String> {
        if let Some(expected) = &item.sha1 {
            let actual = self.sha1.as_deref().unwrap_or("");
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(format!("{SHA1_MISMATCH}应为 {expected}，实际 {actual}"));
            }
        }
        if let Some(expected) = &item.sha256 {
            let actual = self.sha256.as_deref().unwrap_or("");
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(format!("{SHA256_MISMATCH}应为 {expected}，实际 {actual}"));
            }
        }
        if let Some(expected) = &item.sha512 {
            let actual = self.sha512.as_deref().unwrap_or("");
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(format!("{SHA512_MISMATCH}应为 {expected}，实际 {actual}"));
            }
        }
        Ok(())
    }
}

fn sha2_new_256() -> sha2::Sha256 {
    <sha2::Sha256 as sha2::Digest>::new()
}

fn sha2_new_512() -> sha2::Sha512 {
    <sha2::Sha512 as sha2::Digest>::new()
}

fn sha2_update_256(h: &mut sha2::Sha256, data: &[u8]) {
    sha2::Digest::update(h, data);
}

fn sha2_update_512(h: &mut sha2::Sha512, data: &[u8]) {
    sha2::Digest::update(h, data);
}

fn sha2_finalize_256(h: sha2::Sha256) -> [u8; 32] {
    sha2::Digest::finalize(h).into()
}

fn sha2_finalize_512(h: sha2::Sha512) -> [u8; 64] {
    sha2::Digest::finalize(h).into()
}

pub(super) async fn verify_with_precomputed_hashes(
    path: &Path,
    item: &DownloadItem,
    precomputed: &ComputedHashes,
) -> io::Result<Result<(), String>> {
    let len = fs::metadata(path).await?.len();
    if let Some(size) = item.size
        && len != size
    {
        return Ok(Err(format!(
            "{SIZE_MISMATCH}应为 {size} 字节，实际 {len} 字节"
        )));
    }
    if item.has_strong_hash() {
        let need_sha1 = item.sha1.is_some() && precomputed.sha1.is_none();
        let need_sha256 = item.sha256.is_some() && precomputed.sha256.is_none();
        let need_sha512 = item.sha512.is_some() && precomputed.sha512.is_none();
        let mut computed = precomputed.clone();
        if need_sha1 || need_sha256 || need_sha512 {
            let path = path.to_path_buf();
            let freshly = tokio::task::spawn_blocking(move || {
                let mut file = std::fs::File::open(&path)?;
                let mut hashers = LiveHashers::new(need_sha1, need_sha256, need_sha512);
                let mut buffer = vec![0u8; 64 * 1024];
                loop {
                    let n = file.read(&mut buffer)?;
                    if n == 0 {
                        break;
                    }
                    hashers.update(&buffer[..n]);
                }
                io::Result::Ok(hashers.finalize())
            })
            .await
            .map_err(io::Error::other)??;
            if computed.sha1.is_none() {
                computed.sha1 = freshly.sha1;
            }
            if computed.sha256.is_none() {
                computed.sha256 = freshly.sha256;
            }
            if computed.sha512.is_none() {
                computed.sha512 = freshly.sha512;
            }
        }
        return Ok(computed.verify_item(item));
    }
    if let Err(reason) = verify_structure_file(path, &item.path, len).await? {
        return Ok(Err(reason));
    }
    Ok(Ok(()))
}

pub(super) async fn verify(path: &Path, item: &DownloadItem) -> io::Result<Result<(), String>> {
    verify_with_precomputed_hashes(path, item, &ComputedHashes::default()).await
}

pub(super) async fn is_valid_existing(item: &DownloadItem, quick: bool) -> bool {
    let Ok(metadata) = fs::metadata(&item.path).await else {
        return false;
    };
    if quick && let Some(size) = item.size {
        return metadata.len() == size;
    }
    matches!(verify(&item.path, item).await, Ok(Ok(())))
}

pub(crate) fn is_binary_target(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        ext.as_deref(),
        Some(
            "jar" | "zip" | "mrpack" | "exe" | "dll" | "so" | "gz" | "xz" | "png" | "ogg" | "class"
        )
    )
}

pub(crate) fn looks_like_html_payload(bytes: &[u8]) -> bool {
    let trimmed = bytes.trim_ascii_start();
    if trimmed.is_empty() {
        return false;
    }
    let prefix = trimmed.get(..16).unwrap_or(trimmed).to_ascii_lowercase();
    prefix.starts_with(b"<!doctype html") || prefix.starts_with(b"<html")
}

/// 内存内微秒级结构验尸（仅用于无强哈希文件）。
pub(crate) fn verify_structure_bytes(bytes: &[u8], target: &Path) -> Result<(), String> {
    let ext = target
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("jar" | "zip" | "mrpack") => verify_zip_eocd(bytes, bytes.len() as u64),
        Some("json") => serde_json::from_slice::<serde::de::IgnoredAny>(bytes)
            .map(|_| ())
            .map_err(|e| format!("{STRUCTURE_MISMATCH}JSON 语法损坏：{e}")),
        Some("xml") => verify_xml_bytes(bytes),
        _ => Ok(()),
    }
}

/// 磁盘大文件微秒级结构验尸（只读头/尾 64 KiB，绝不二次全盘重读，JSON/XML 上限读 8 MiB）。
pub(super) async fn verify_structure_file(
    path: &Path,
    target: &Path,
    len: u64,
) -> io::Result<Result<(), String>> {
    let ext = target
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("jar" | "zip" | "mrpack") => {
            if len < 22 {
                return Ok(Err(format!("{STRUCTURE_MISMATCH}压缩包过短（{len} 字节）")));
            }
            let mut file = fs::File::open(path).await?;
            let mut head = [0u8; 4];
            file.read_exact(&mut head).await?;
            if &head != b"PK\x03\x04" {
                return Ok(Err(format!("{STRUCTURE_MISMATCH}缺少 ZIP PK 文件头")));
            }
            let tail_len = usize::try_from(len.min(65_557)).unwrap_or(65_557);
            file.seek(io::SeekFrom::End(-(tail_len as i64))).await?;
            let mut tail = vec![0u8; tail_len];
            file.read_exact(&mut tail).await?;
            Ok(find_and_validate_eocd(&tail, len))
        }
        Some("json") if len <= 8 * 1024 * 1024 => {
            let bytes = fs::read(path).await?;
            Ok(serde_json::from_slice::<serde::de::IgnoredAny>(&bytes)
                .map(|_| ())
                .map_err(|e| format!("{STRUCTURE_MISMATCH}JSON 语法损坏：{e}")))
        }
        Some("xml") => {
            let mut file = fs::File::open(path).await?;
            let read_len = usize::try_from(len.min(512)).unwrap_or(512);
            let mut head = vec![0u8; read_len];
            file.read_exact(&mut head).await?;
            Ok(verify_xml_bytes(&head))
        }
        _ => Ok(Ok(())),
    }
}

pub(super) fn verify_zip_eocd(bytes: &[u8], total_len: u64) -> Result<(), String> {
    if bytes.len() < 22 {
        return Err(format!(
            "{STRUCTURE_MISMATCH}压缩包过短（{} 字节）",
            bytes.len()
        ));
    }
    if !bytes.starts_with(b"PK\x03\x04") {
        return Err(format!("{STRUCTURE_MISMATCH}缺少 ZIP PK 文件头"));
    }
    let tail_start = bytes.len().saturating_sub(65_557);
    find_and_validate_eocd(&bytes[tail_start..], total_len)
}

pub(super) fn find_and_validate_eocd(tail: &[u8], total_len: u64) -> Result<(), String> {
    let sig = [0x50u8, 0x4b, 0x05, 0x06];
    let Some(pos) = tail
        .windows(4)
        .rposition(|w| w == sig)
        .filter(|&p| p + 22 <= tail.len())
    else {
        return Err(format!("{STRUCTURE_MISMATCH}缺少 ZIP 结束目录标记（EOCD）"));
    };
    let eocd = &tail[pos..];
    let cd_size = u64::from(u32::from_le_bytes([eocd[12], eocd[13], eocd[14], eocd[15]]));
    let cd_offset = u64::from(u32::from_le_bytes([eocd[16], eocd[17], eocd[18], eocd[19]]));
    if cd_offset != u64::from(u32::MAX)
        && cd_size != u64::from(u32::MAX)
        && cd_offset.saturating_add(cd_size) > total_len
    {
        return Err(format!(
            "{STRUCTURE_MISMATCH}ZIP 中央目录越界（文件被截断）"
        ));
    }
    Ok(())
}

pub(super) fn verify_xml_bytes(bytes: &[u8]) -> Result<(), String> {
    let trimmed = bytes.trim_ascii_start();
    if !trimmed.starts_with(b"<") || looks_like_html_payload(trimmed) {
        return Err(format!("{STRUCTURE_MISMATCH}XML 文件头无效或被劫持为 HTML"));
    }
    Ok(())
}

pub(crate) fn parse_retry_after(headers: &header::HeaderMap) -> Duration {
    let secs = headers
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(3)
        .clamp(1, 60);
    Duration::from_secs(secs)
}

/// 计算文件的 SHA-1（小写十六进制），在后台线程里读，不阻塞异步任务。
pub async fn sha1_file(path: &Path) -> io::Result<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut file = std::fs::File::open(&path)?;
        let mut hasher = Sha1::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        Ok(to_hex(&hasher.finalize()))
    })
    .await
    .map_err(io::Error::other)?
}

/// 计算文件的 SHA-256（小写十六进制），在后台线程里读，不阻塞异步任务。
pub async fn sha256_file(path: &Path) -> io::Result<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut file = std::fs::File::open(&path)?;
        let mut hashers = LiveHashers::new(false, true, false);
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hashers.update(&buffer[..n]);
        }
        Ok(hashers.finalize().sha256.unwrap_or_default())
    })
    .await
    .map_err(io::Error::other)?
}

/// 计算文件的 SHA-512（小写十六进制），在后台线程里读，不阻塞异步任务。
pub async fn sha512_file(path: &Path) -> io::Result<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let mut file = std::fs::File::open(&path)?;
        let mut hashers = LiveHashers::new(false, false, true);
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hashers.update(&buffer[..n]);
        }
        Ok(hashers.finalize().sha512.unwrap_or_default())
    })
    .await
    .map_err(io::Error::other)?
}

pub(super) fn part_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".part");
    path.with_file_name(name)
}

pub(super) fn part_etag_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".part.etag");
    path.with_file_name(name)
}

pub(super) fn validator_matches(
    saved_etag: Option<&str>,
    saved_lm: Option<&str>,
    resp_etag: Option<&str>,
    resp_lm: Option<&str>,
) -> bool {
    if let (Some(a), Some(b)) = (saved_etag, resp_etag) {
        return a == b;
    }
    if let (Some(a), Some(b)) = (saved_lm, resp_lm) {
        return a == b;
    }
    true
}

pub(super) async fn read_part_validators(path: &Path) -> (Option<String>, Option<String>) {
    let Ok(text) = fs::read_to_string(path).await else {
        return (None, None);
    };
    let mut lines = text.lines();
    let etag = lines
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let lm = lines
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    (etag, lm)
}

pub(super) async fn save_part_validators(path: &Path, etag: Option<&str>, lm: Option<&str>) {
    if etag.is_none() && lm.is_none() {
        return;
    }
    let content = format!("{}\n{}", etag.unwrap_or_default(), lm.unwrap_or_default());
    let _ = fs::write(path, content).await;
}

pub(super) fn is_retryable(status: StatusCode) -> bool {
    status.is_server_error()
        || matches!(
            status,
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_EARLY | StatusCode::TOO_MANY_REQUESTS
        )
}

pub(super) async fn remove_quietly(path: &Path, cancel: &CancellationToken) {
    if let Err(error) = remove_with_win_retry(path, cancel).await
        && error.kind() != io::ErrorKind::Interrupted
    {
        tracing::debug!(path = %path.display(), %error, "删除临时文件失败");
    }
}
