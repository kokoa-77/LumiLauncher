//! 整合包的安全检查（Modrinth、CurseForge 两种格式共用）：
//! 路径越界、符号链接、快捷方式、同名冲突（Windows 不分大小写）、解压大小上限。

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

use serde::de::DeserializeOwned;

use super::ModpackError;
use lumi_foundation::fs::safe_join;
use lumi_foundation::zip_name::decode_entry_name;

/// 覆盖文件解压后的总大小上限（防压缩炸弹）
pub(super) const MAX_OVERRIDES_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Windows 快捷方式：可能指向任何地方，一律拒绝
const SHORTCUT_EXTENSIONS: &[&str] = &[".lnk", ".url"];
/// 高风险脚本与原生可执行后缀：允许存在于作者声明的覆盖包中，但会在预览里触发危险后缀预警雷达（`.js` 多为 KubeJS 玩法脚本，不误报）
const RISKY_OVERRIDE_EXTENSIONS: &[&str] = &[
    ".exe", ".bat", ".cmd", ".ps1", ".vbs", ".jse", ".wsf", ".hta", ".msi", ".dll", ".so",
    ".dylib", ".sh",
];

/// 扫描整合包覆盖文件中含有的高危可执行/脚本扩展名，返回最多 10 条警告，绝不静默放行。
pub(super) fn scan_override_warnings(overrides: &[(String, String)]) -> Vec<String> {
    let mut warnings = Vec::new();
    for (_, relative) in overrides {
        let lower = relative.to_ascii_lowercase();
        if let Some(ext) = RISKY_OVERRIDE_EXTENSIONS
            .iter()
            .find(|ext| lower.ends_with(**ext))
        {
            warnings.push(format!("包含可执行或脚本文件（{ext}）：{relative}"));
            if warnings.len() >= 10 {
                break;
            }
        }
    }
    warnings
}

pub(super) type Archive = zip::ZipArchive<std::fs::File>;

pub(super) fn open_archive(path: &Path) -> Result<Archive, ModpackError> {
    let file = std::fs::File::open(path).map_err(|source| ModpackError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    zip::ZipArchive::new(file).map_err(|e| ModpackError::Invalid(format!("不是有效的压缩包：{e}")))
}

/// 为无法保证 UTF-8 标志位的 ZIP 归档构建「解码后路径 → 条目下标」索引表。
pub(super) fn build_entry_index_map(archive: &mut Archive) -> HashMap<String, usize> {
    let mut map = HashMap::with_capacity(archive.len());
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index_raw(i) {
            let decoded = decode_entry_name(entry.name_raw()).replace('\\', "/");
            map.entry(decoded).or_insert(i);
        }
    }
    map
}

/// 在归档中按 UTF-8 或解码后的 GBK/CP437 条目名查找真实条目下标（后续用 `by_index` 读取）。
pub(super) fn find_entry_index(archive: &mut Archive, wanted: &str) -> Option<usize> {
    if let Some(idx) = archive.index_for_name(wanted) {
        return Some(idx);
    }
    let normalized = wanted.replace('\\', "/");
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index_raw(i)
            && decode_entry_name(entry.name_raw()).replace('\\', "/") == normalized
        {
            return Some(i);
        }
    }
    None
}

/// 读压缩包里的一个 JSON 文件。`what` 是缺这个文件时给用户看的说明（「Modrinth 整合包」）。
pub(super) fn read_json_entry<T: DeserializeOwned>(
    archive: &mut Archive,
    name: &str,
    what: &str,
) -> Result<T, ModpackError> {
    let idx = find_entry_index(archive, name)
        .ok_or_else(|| ModpackError::Invalid(format!("缺少 {name}，不是{what}")))?;
    let mut entry = archive
        .by_index(idx)
        .map_err(|_| ModpackError::Invalid(format!("缺少 {name}，不是{what}")))?;
    let mut bytes = Vec::new();
    entry
        .read_to_end(&mut bytes)
        .map_err(|e| ModpackError::Invalid(format!("{name} 读取失败：{e}")))?;
    serde_json::from_slice(&bytes)
        .map_err(|e| ModpackError::Invalid(format!("{name} 格式不对：{e}")))
}

/// 相对路径必须能安全地放进实例目录
pub(super) fn check_relative(path: &str) -> Result<(), ModpackError> {
    safe_join(Path::new("instance"), path)
        .map(|_| ())
        .map_err(|reason| ModpackError::Rejected(format!("路径不安全（{reason}）")))
}

/// 文件来自哪一层。后面的层可以覆盖前面的层（同名、同大小写）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Layer {
    /// 要下载的文件（模组等）
    Files,
    Overrides,
    ClientOverrides,
}

/// 大小写碰撞时允许逐字节比对去重的单文件上限（超过仍按冲突拒绝，防内存放大）
const MAX_IDENTICAL_DEDUP_BYTES: u64 = 16 * 1024 * 1024;

/// 同名冲突检查（Windows 不分大小写）：
/// - 同一层里两个不同内容的文件落到同一个位置 → 冲突
/// - 同一覆盖层里两个仅大小写不同、但大小/CRC32/字节内容 100% 完全一致的冗余条目（常见于 Linux 打包的 GTNH 等整合包）→ 去重跳过
/// - 不同层的同一个文件（大小写完全一样）→ 按规范后面的层覆盖前面的，允许
/// - 不同层只差大小写（`mods/A.jar` 和 `mods/a.jar`）→ 在 Windows 上会互相覆盖，几乎肯定是包做错了，按冲突处理
#[derive(Default)]
pub(super) struct ConflictChecker {
    seen: HashMap<String, SeenEntry>,
}

struct SeenEntry {
    normalized: String,
    layer: Layer,
    archive_index: Option<usize>,
    size: Option<u64>,
    crc32: Option<u32>,
}

fn normalize_conflict_path(path: &str) -> String {
    path.split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .collect::<Vec<_>>()
        .join("/")
}

fn entries_have_identical_bytes(
    archive: &mut Archive,
    first_index: usize,
    second_index: usize,
    expected_size: u64,
) -> Result<bool, ModpackError> {
    if expected_size > MAX_IDENTICAL_DEDUP_BYTES {
        return Ok(false);
    }
    let read_entry = |archive: &mut Archive, idx: usize| -> Result<Vec<u8>, ModpackError> {
        let entry = archive
            .by_index(idx)
            .map_err(|e| ModpackError::Invalid(format!("压缩包损坏：{e}")))?;
        let mut buf = Vec::with_capacity(usize::try_from(expected_size).unwrap_or(0));
        entry
            .take(MAX_IDENTICAL_DEDUP_BYTES + 1)
            .read_to_end(&mut buf)
            .map_err(|e| ModpackError::Invalid(format!("读取压缩包条目失败：{e}")))?;
        Ok(buf)
    };
    let a = read_entry(archive, first_index)?;
    let b = read_entry(archive, second_index)?;
    Ok(a == b)
}

impl ConflictChecker {
    pub(super) fn add(&mut self, path: &str, layer: Layer) -> Result<(), ModpackError> {
        let normalized = normalize_conflict_path(path);
        let key = normalized.to_lowercase();
        if let Some(existing) = self.seen.get(&key) {
            let same_layer = existing.layer == layer;
            let case_only = existing.normalized != normalized;
            if same_layer || case_only {
                return Err(ModpackError::Rejected(format!(
                    "同名冲突：{} 和 {normalized}",
                    existing.normalized
                )));
            }
        }
        self.seen.insert(
            key,
            SeenEntry {
                normalized,
                layer,
                archive_index: None,
                size: None,
                crc32: None,
            },
        );
        Ok(())
    }

    /// 检查覆盖层条目；返回 `Ok(false)` 表示与同层已收录条目字节完全一致，已去重跳过。
    fn add_override(
        &mut self,
        archive: &mut Archive,
        archive_index: usize,
        size: u64,
        crc32: u32,
        path: &str,
        layer: Layer,
    ) -> Result<bool, ModpackError> {
        let normalized = normalize_conflict_path(path);
        let key = normalized.to_lowercase();
        if let Some(existing) = self.seen.get(&key) {
            let same_layer = existing.layer == layer;
            let case_only = existing.normalized != normalized;
            if same_layer
                && existing.size == Some(size)
                && existing.crc32 == Some(crc32)
                && let Some(prev_idx) = existing.archive_index
                && entries_have_identical_bytes(archive, prev_idx, archive_index, size)?
            {
                tracing::warn!(
                    first = %existing.normalized,
                    duplicate = %normalized,
                    "整合包包含内容完全一致的同名文件，已自动去重跳过"
                );
                return Ok(false);
            }
            if same_layer || case_only {
                return Err(ModpackError::Rejected(format!(
                    "同名冲突：{} 和 {normalized}",
                    existing.normalized
                )));
            }
        }
        self.seen.insert(
            key,
            SeenEntry {
                normalized,
                layer,
                archive_index: Some(archive_index),
                size: Some(size),
                crc32: Some(crc32),
            },
        );
        Ok(true)
    }
}

/// 收集覆盖文件（配置等直接放进实例的文件），逐个做安全检查。
/// `layers` 是（压缩包里的前缀, 层），按覆盖顺序排列。返回（条目名, 实例里的相对路径）。
pub(super) fn collect_overrides(
    archive: &mut Archive,
    layers: &[(&str, Layer)],
    conflicts: &mut ConflictChecker,
) -> Result<Vec<(String, String)>, ModpackError> {
    let mut overrides = Vec::new();
    let mut total_bytes = 0u64;
    for (prefix, layer) in layers {
        for i in 0..archive.len() {
            let (name, is_dir, is_symlink, size, crc32) = {
                let entry = archive
                    .by_index(i)
                    .map_err(|e| ModpackError::Invalid(format!("压缩包损坏：{e}")))?;
                let name = decode_entry_name(entry.name_raw()).replace('\\', "/");
                (
                    name,
                    entry.is_dir(),
                    entry.is_symlink(),
                    entry.size(),
                    entry.crc32(),
                )
            };
            let normalized_name = name.trim_start_matches("./");
            let relative = if prefix.is_empty() {
                if normalized_name.eq_ignore_ascii_case("manifest.json")
                    || normalized_name.eq_ignore_ascii_case("modlist.html")
                    || normalized_name.eq_ignore_ascii_case("modrinth.index.json")
                    || layers
                        .iter()
                        .any(|(other, _)| !other.is_empty() && normalized_name.starts_with(other))
                {
                    continue;
                }
                normalized_name
            } else {
                let Some(rel) = normalized_name.strip_prefix(prefix) else {
                    continue;
                };
                rel
            };
            if is_dir || relative.is_empty() {
                continue;
            }
            if is_symlink {
                return Err(ModpackError::Rejected(format!("包含符号链接：{name}")));
            }
            let lower = relative.to_lowercase();
            if SHORTCUT_EXTENSIONS.iter().any(|ext| lower.ends_with(ext)) {
                return Err(ModpackError::Rejected(format!("包含快捷方式：{name}")));
            }
            // Lumi 自己的实例设置文件夹不从包里解压：instance.json 能写启动前后运行的命令
            if relative
                .split(['/', '\\'])
                .find(|part| !part.is_empty() && *part != ".")
                .is_some_and(lumi_instance::is_meta_dir)
            {
                tracing::warn!(entry = %name, "整合包里带了 Lumi 的实例设置文件夹，已跳过");
                continue;
            }
            check_relative(relative)?;
            if !conflicts.add_override(archive, i, size, crc32, relative, *layer)? {
                continue;
            }
            total_bytes += size;
            overrides.push((name.clone(), relative.to_owned()));
        }
    }
    if total_bytes > MAX_OVERRIDES_BYTES {
        return Err(ModpackError::Rejected(format!(
            "覆盖文件解压后有 {:.1} GB，超过上限",
            total_bytes as f64 / 1024.0 / 1024.0 / 1024.0
        )));
    }
    Ok(overrides)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn override_warning_radar_flags_executables_and_ignores_configs() {
        let safe = vec![
            (
                "overrides/config/sodium.json".to_owned(),
                "config/sodium.json".to_owned(),
            ),
            ("overrides/options.txt".to_owned(), "options.txt".to_owned()),
            (
                "overrides/kubejs/server_scripts/recipes.js".to_owned(),
                "kubejs/server_scripts/recipes.js".to_owned(),
            ),
        ];
        assert!(scan_override_warnings(&safe).is_empty());

        let risky = vec![
            ("overrides/run.bat".to_owned(), "run.bat".to_owned()),
            (
                "overrides/bin/helper.exe".to_owned(),
                "bin/helper.exe".to_owned(),
            ),
        ];
        let warnings = scan_override_warnings(&risky);
        assert_eq!(warnings.len(), 2);
        assert!(warnings[0].contains(".bat"));
        assert!(warnings[1].contains(".exe"));
    }

    #[test]
    fn deduplicates_identical_case_only_overrides_and_rejects_differing_content() {
        use std::io::Write;
        use zip::write::SimpleFileOptions;

        let dir = tempfile::tempdir().unwrap();

        let same_zip = dir.path().join("same.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&same_zip).unwrap());
            let opts = SimpleFileOptions::default();
            z.start_file("overrides/lang/ru_Ru.lang", opts).unwrap();
            z.write_all(b"tile.dirt.name=Earth").unwrap();
            z.start_file("overrides/lang/ru_RU.lang", opts).unwrap();
            z.write_all(b"tile.dirt.name=Earth").unwrap();
            z.finish().unwrap();
        }
        let mut archive = open_archive(&same_zip).unwrap();
        let mut conflicts = ConflictChecker::default();
        let overrides = collect_overrides(
            &mut archive,
            &[("overrides/", Layer::Overrides)],
            &mut conflicts,
        )
        .unwrap();
        assert_eq!(overrides.len(), 1);
        assert_eq!(overrides[0].1, "lang/ru_Ru.lang");

        let diff_zip = dir.path().join("diff.zip");
        {
            let mut z = zip::ZipWriter::new(std::fs::File::create(&diff_zip).unwrap());
            let opts = SimpleFileOptions::default();
            z.start_file("overrides/mods/Safe.jar", opts).unwrap();
            z.write_all(b"benign").unwrap();
            z.start_file("overrides/mods/safe.jar", opts).unwrap();
            z.write_all(b"evil!!").unwrap();
            z.finish().unwrap();
        }
        let mut archive = open_archive(&diff_zip).unwrap();
        let mut conflicts = ConflictChecker::default();
        let err = collect_overrides(
            &mut archive,
            &[("overrides/", Layer::Overrides)],
            &mut conflicts,
        )
        .unwrap_err();
        assert!(matches!(err, ModpackError::Rejected(_)));
    }

    #[test]
    fn unflagged_non_ascii_override_round_trips_via_by_index() {
        let dir = tempfile::tempdir().unwrap();
        let pack_zip = dir.path().join("gbk_style.zip");

        // 先写入 ASCII 占位名，再把本地头与中央目录中的通用位标志 UTF-8 bit (bit 11) 清零，
        // 写入未打 UTF-8 标记的 GBK / 原始编码条目字节，验证 decode_entry_name + by_index 完整闭环。
        let placeholder = "overrides/mods/placeholder1.jar";
        let (gbk_bytes, _, _) = encoding_rs::GBK.encode("overrides/mods/猫薄荷-1.0.2.jar");
        assert_eq!(placeholder.len(), gbk_bytes.len());

        let mut buf = std::io::Cursor::new(Vec::new());
        {
            use std::io::Write as _;
            let mut z = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file(placeholder, opts).unwrap();
            z.write_all(b"mod-payload").unwrap();
            z.finish().unwrap();
        }
        let mut raw = buf.into_inner();
        let needle = placeholder.as_bytes();
        let mut patched = 0usize;
        for pos in 0..=raw.len().saturating_sub(needle.len()) {
            if &raw[pos..pos + needle.len()] == needle {
                raw[pos..pos + needle.len()].copy_from_slice(&gbk_bytes);
                patched += 1;
            }
        }
        assert_eq!(patched, 2);
        // 清除 local header (PK\x03\x04 +6) 和 central directory (PK\x01\x02 +8) 的 UTF-8 flag (0x0800)
        for i in 0..raw.len().saturating_sub(10) {
            if &raw[i..i + 4] == b"PK\x03\x04" {
                raw[i + 7] &= !0x08;
            } else if &raw[i..i + 4] == b"PK\x01\x02" {
                raw[i + 9] &= !0x08;
            }
        }
        std::fs::write(&pack_zip, &raw).unwrap();

        let mut archive = open_archive(&pack_zip).unwrap();
        let mut conflicts = ConflictChecker::default();
        let overrides = collect_overrides(
            &mut archive,
            &[("overrides/", Layer::Overrides)],
            &mut conflicts,
        )
        .unwrap();
        assert_eq!(overrides.len(), 1);
        assert_eq!(overrides[0].1, "mods/猫薄荷-1.0.2.jar");

        let dest = dir.path().join("extracted");
        crate::plan::extract_overrides(&pack_zip, &overrides, &dest).unwrap();
        assert_eq!(
            std::fs::read(dest.join("mods").join("猫薄荷-1.0.2.jar")).unwrap(),
            b"mod-payload"
        );
    }
}
