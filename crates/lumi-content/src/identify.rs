//! 识别实例里的文件是什么。
//!
//! 顺序：本启动器装的（有来源记录）→ 缓存 → 按 SHA-1 问 Modrinth → 按指纹问 CurseForge
//! → 读文件里自带的说明（NeoForge / Forge 的 `mods.toml`、Fabric 的 `fabric.mod.json`、材质包的 `pack.mcmeta`）。
//! 结果按哈希缓存在内容仓库里；「文件名 + 大小 + 修改时间 → 哈希」也缓存，打开列表不用重新算哈希。

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use base64::Engine as _;
use lumi_foundation::fs::{read_json, write_atomic, write_json_atomic};

pub(crate) const CACHE_FILE: &str = "identity.json";
const CACHE_FORMAT: u32 = 3;
/// 平台未命中（否定缓存）有效时长：6 小时后自动重查，避免新上传模组长期被误判为「只有本地说明」。
pub const NEGATIVE_TTL_MS: u64 = 6 * 60 * 60 * 1000;
/// 图标超过这个大小就不存（界面里图标只有 36 像素，大图没必要）
const MAX_ICON_BYTES: usize = 256 * 1024;

/// 识别出来的身份
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub title: String,
    pub version: Option<String>,
    /// Modrinth 的图标地址
    pub icon_url: Option<String>,
    /// 从文件里取出的图标（存在仓库的 icons/ 下，文件名是内容的 SHA-1）
    pub icon_file: Option<String>,
    pub project_id: Option<String>,
    pub version_id: Option<String>,
    pub source: IdentitySource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum IdentitySource {
    /// 在 Modrinth 上找到了
    Modrinth,
    /// Modrinth 上没有，在 CurseForge 上按指纹找到了
    CurseForge,
    /// 两个平台上都没有，从文件自带的说明里读的
    File,
}

/// 导出的 Modrinth 外链缓存项（按 SHA-1 + 文件大小校验，避免重复联网查询）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedModrinthExportLink {
    pub url: String,
    pub sha512: String,
    pub size: u64,
}

/// 导出的 CurseForge 外链缓存项（按 SHA-1 + 文件大小校验，避免重复联网查询）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedCurseForgeExportLink {
    pub project_id: u32,
    pub file_id: u32,
    pub project_name: String,
    pub author: String,
    pub website_url: Option<String>,
    pub size: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityCache {
    #[serde(default)]
    format: u32,
    /// 哈希 → 身份
    #[serde(default)]
    by_hash: BTreeMap<String, Identity>,
    /// 「文件夹/文件名|大小|修改时间」→ 哈希
    #[serde(default)]
    file_hashes: BTreeMap<String, String>,
    /// 问过 Modrinth 但没找到的哈希 → 查询时间戳（超过 [`NEGATIVE_TTL_MS`] 后自动重查）
    #[serde(default)]
    not_on_modrinth: BTreeMap<String, u64>,
    /// 问过 CurseForge 但没找到的哈希 → 查询时间戳
    #[serde(default)]
    not_on_curseforge: BTreeMap<String, u64>,
    /// 项目作者：「modrinth:编号」「curseforge:编号」→ 作者名（内容页显示用，刷新时补）
    #[serde(default)]
    authors: BTreeMap<String, String>,
    /// 哈希 → CurseForge 项目编号（按指纹认出来的；同一个文件从 Modrinth 装的也算）
    #[serde(default)]
    curseforge_projects: BTreeMap<String, u32>,
    /// 哈希 → 模组自带语言文件里认出的中文名；认过但没认出是空字符串
    #[serde(default)]
    zh_names: BTreeMap<String, String>,
    /// 哈希 → 平台返回的原工件文件名（即使手工重命名也可按 SHA-1 找回原工件名）
    #[serde(default)]
    upstream_file_names: BTreeMap<String, String>,
    /// 哈希（小写 SHA-1）→ 导出用的 Modrinth 外链元数据
    #[serde(default)]
    modrinth_export_links: BTreeMap<String, CachedModrinthExportLink>,
    /// 哈希（小写 SHA-1）→ 导出用的 CurseForge 外链元数据
    #[serde(default)]
    curseforge_export_links: BTreeMap<String, CachedCurseForgeExportLink>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum NegativeField {
    Map(BTreeMap<String, u64>),
    #[allow(dead_code)]
    LegacyVec(Vec<String>),
}

impl Default for NegativeField {
    fn default() -> Self {
        Self::Map(BTreeMap::new())
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawIdentityCache {
    #[serde(default)]
    format: u32,
    #[serde(default)]
    by_hash: BTreeMap<String, Identity>,
    #[serde(default)]
    file_hashes: BTreeMap<String, String>,
    #[serde(default)]
    not_on_modrinth: NegativeField,
    #[serde(default)]
    not_on_curseforge: NegativeField,
    #[serde(default)]
    authors: BTreeMap<String, String>,
    #[serde(default)]
    curseforge_projects: BTreeMap<String, u32>,
    #[serde(default)]
    zh_names: BTreeMap<String, String>,
    #[serde(default)]
    upstream_file_names: BTreeMap<String, String>,
    #[serde(default)]
    modrinth_export_links: BTreeMap<String, CachedModrinthExportLink>,
    #[serde(default)]
    curseforge_export_links: BTreeMap<String, CachedCurseForgeExportLink>,
}

fn negative_fresh(map: &BTreeMap<String, u64>, sha1: &str, now_ms: u64) -> bool {
    map.get(sha1)
        .is_some_and(|&checked_at| now_ms.saturating_sub(checked_at) < NEGATIVE_TTL_MS)
}

impl IdentityCache {
    pub fn load(store_root: &Path) -> Self {
        match read_json::<RawIdentityCache>(&store_root.join(CACHE_FILE)) {
            Ok(Some(raw)) if matches!(raw.format, 1 | 2 | CACHE_FORMAT) => {
                let is_current = raw.format == CACHE_FORMAT;
                let take_map = |field: NegativeField| match field {
                    NegativeField::Map(map) if is_current => map,
                    _ => BTreeMap::new(),
                };
                Self {
                    format: CACHE_FORMAT,
                    by_hash: raw.by_hash,
                    file_hashes: raw.file_hashes,
                    // v1/v2 永久否定缓存升级到 v3 时清空，让历史漏识模组自动重查一次
                    not_on_modrinth: take_map(raw.not_on_modrinth),
                    not_on_curseforge: take_map(raw.not_on_curseforge),
                    authors: raw.authors,
                    curseforge_projects: raw.curseforge_projects,
                    zh_names: raw.zh_names,
                    upstream_file_names: raw.upstream_file_names,
                    modrinth_export_links: raw.modrinth_export_links,
                    curseforge_export_links: raw.curseforge_export_links,
                }
            }
            Ok(_) => Self::default(),
            Err(error) => {
                tracing::warn!(%error, "识别缓存损坏，重新开始");
                Self::default()
            }
        }
    }

    pub fn save(&mut self, store_root: &Path) -> Result<(), lumi_foundation::fs::AtomicWriteError> {
        self.format = CACHE_FORMAT;
        write_json_atomic(&store_root.join(CACHE_FILE), self)
    }

    /// 作者缓存的键
    pub fn author_key(source: super::ContentSource, project_id: &str) -> String {
        match source {
            super::ContentSource::Modrinth => format!("modrinth:{project_id}"),
            super::ContentSource::CurseForge => format!("curseforge:{project_id}"),
        }
    }

    pub fn author(&self, key: &str) -> Option<&String> {
        self.authors.get(key).filter(|a| !a.is_empty())
    }

    /// 这个项目的作者问过没有（问过但平台没给也算问过）
    pub fn knows_author(&self, key: &str) -> bool {
        self.authors.contains_key(key)
    }

    pub fn remember_author(&mut self, key: String, author: String) {
        self.authors.insert(key, author.trim().to_owned());
    }

    pub fn hash_of(&self, key: &str) -> Option<&String> {
        self.file_hashes.get(key)
    }

    pub fn hash_count(&self) -> usize {
        self.file_hashes.len()
    }

    pub fn remember_hash(&mut self, key: String, sha1: String) {
        self.file_hashes.insert(key, sha1);
    }

    pub fn identity(&self, sha1: &str) -> Option<&Identity> {
        self.by_hash.get(sha1)
    }

    pub fn remember(&mut self, sha1: String, identity: Identity) {
        if identity.source == IdentitySource::Modrinth {
            self.not_on_modrinth.remove(&sha1);
        }
        self.by_hash.insert(sha1, identity);
    }

    pub fn asked_modrinth(&self, sha1: &str) -> bool {
        self.asked_modrinth_at(sha1, lumi_foundation::now_millis())
    }

    pub fn asked_modrinth_at(&self, sha1: &str, now_ms: u64) -> bool {
        self.by_hash
            .get(sha1)
            .is_some_and(|i| i.source == IdentitySource::Modrinth)
            || negative_fresh(&self.not_on_modrinth, sha1, now_ms)
    }

    pub fn should_query_modrinth(&self, sha1: &str, force: bool) -> bool {
        self.should_query_modrinth_at(sha1, force, lumi_foundation::now_millis())
    }

    pub fn should_query_modrinth_at(&self, sha1: &str, force: bool, now_ms: u64) -> bool {
        if self
            .by_hash
            .get(sha1)
            .is_some_and(|i| i.source == IdentitySource::Modrinth)
        {
            return false;
        }
        if force {
            return self
                .by_hash
                .get(sha1)
                .is_none_or(|i| i.source == IdentitySource::File);
        }
        !self.asked_modrinth_at(sha1, now_ms)
    }

    pub fn mark_not_on_modrinth(&mut self, sha1: &str) {
        self.mark_not_on_modrinth_at(sha1, lumi_foundation::now_millis());
    }

    pub fn mark_not_on_modrinth_at(&mut self, sha1: &str, now_ms: u64) {
        self.not_on_modrinth.insert(sha1.to_owned(), now_ms);
    }

    /// 还要不要问 CurseForge：没认出来，或者只是从文件里读到的说明，而且否定缓存已过期/未问过
    pub fn should_ask_curseforge(&self, sha1: &str) -> bool {
        self.should_ask_curseforge_at(sha1, lumi_foundation::now_millis())
    }

    pub fn should_ask_curseforge_at(&self, sha1: &str, now_ms: u64) -> bool {
        let identified = self
            .by_hash
            .get(sha1)
            .is_some_and(|i| i.source != IdentitySource::File);
        !identified && !negative_fresh(&self.not_on_curseforge, sha1, now_ms)
    }

    pub fn should_query_curseforge(&self, sha1: &str, force: bool) -> bool {
        self.should_query_curseforge_at(sha1, force, lumi_foundation::now_millis())
    }

    pub fn should_query_curseforge_at(&self, sha1: &str, force: bool, now_ms: u64) -> bool {
        let identified = self
            .by_hash
            .get(sha1)
            .is_some_and(|i| i.source != IdentitySource::File);
        if identified {
            return false;
        }
        if force {
            return true;
        }
        !negative_fresh(&self.not_on_curseforge, sha1, now_ms)
    }

    pub fn curseforge_project(&self, sha1: &str) -> Option<u32> {
        self.curseforge_projects.get(sha1).copied()
    }

    /// 问过 CurseForge 这个文件（找到了或者确认在有效期内的否定缓存中）
    pub fn knows_curseforge(&self, sha1: &str) -> bool {
        self.knows_curseforge_at(sha1, lumi_foundation::now_millis())
    }

    pub fn knows_curseforge_at(&self, sha1: &str, now_ms: u64) -> bool {
        self.curseforge_projects.contains_key(sha1)
            || negative_fresh(&self.not_on_curseforge, sha1, now_ms)
    }

    pub fn remember_curseforge_project(&mut self, sha1: &str, project: u32) {
        self.not_on_curseforge.remove(sha1);
        self.curseforge_projects.insert(sha1.to_owned(), project);
    }

    /// 全部认出来的文件：哈希 → 身份
    pub fn identities(&self) -> impl Iterator<Item = (&String, &Identity)> {
        self.by_hash.iter()
    }

    /// 文件自带的中文名（认过但没有时也是 `None`）
    pub fn zh_name(&self, sha1: &str) -> Option<&str> {
        self.zh_names
            .get(sha1)
            .map(String::as_str)
            .filter(|n| !n.is_empty())
    }

    /// 这个文件的中文名认过没有
    pub fn knows_zh(&self, sha1: &str) -> bool {
        self.zh_names.contains_key(sha1)
    }

    pub fn remember_zh(&mut self, sha1: &str, name: Option<String>) {
        self.zh_names
            .insert(sha1.to_owned(), name.unwrap_or_default());
    }

    pub fn mark_not_on_curseforge(&mut self, sha1: &str) {
        self.mark_not_on_curseforge_at(sha1, lumi_foundation::now_millis());
    }

    pub fn mark_not_on_curseforge_at(&mut self, sha1: &str, now_ms: u64) {
        self.not_on_curseforge.insert(sha1.to_owned(), now_ms);
    }

    /// 读取哈希对应的平台原工件名（兼容历史大小写哈希键）
    pub fn upstream_file_name(&self, sha1: &str) -> Option<&str> {
        let lower = sha1.to_ascii_lowercase();
        self.upstream_file_names
            .get(&lower)
            .or_else(|| self.upstream_file_names.get(sha1))
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }

    /// 记录哈希对应的平台原工件名（仅接收安全单文件名）
    pub fn remember_upstream_file_name(&mut self, sha1: &str, file_name: &str) {
        if let Ok(valid) = lumi_foundation::fs::safe_file_name(file_name) {
            self.upstream_file_names
                .insert(sha1.to_ascii_lowercase(), valid.to_owned());
        }
    }

    /// 读取哈希对应的 Modrinth 导出外链（校验大小、SHA-512 与 `https://`）。
    pub fn modrinth_export_link(
        &self,
        sha1: &str,
        expected_size: u64,
    ) -> Option<&CachedModrinthExportLink> {
        let lower = sha1.to_ascii_lowercase();
        let entry = self.modrinth_export_links.get(&lower)?;
        if entry.size == expected_size
            && !entry.sha512.is_empty()
            && entry.url.starts_with("https://")
        {
            Some(entry)
        } else {
            None
        }
    }

    /// 记录哈希对应的 Modrinth 导出外链。
    pub fn remember_modrinth_export_link(&mut self, sha1: &str, link: CachedModrinthExportLink) {
        if !link.sha512.is_empty() && link.url.starts_with("https://") {
            self.modrinth_export_links
                .insert(sha1.to_ascii_lowercase(), link);
        }
    }

    /// 读取哈希对应的 CurseForge 导出外链（校验文件大小）。
    pub fn curseforge_export_link(
        &self,
        sha1: &str,
        expected_size: u64,
    ) -> Option<&CachedCurseForgeExportLink> {
        let lower = sha1.to_ascii_lowercase();
        let entry = self.curseforge_export_links.get(&lower)?;
        (entry.size == expected_size).then_some(entry)
    }

    /// 记录哈希对应的 CurseForge 导出外链。
    pub fn remember_curseforge_export_link(
        &mut self,
        sha1: &str,
        link: CachedCurseForgeExportLink,
    ) {
        self.curseforge_export_links
            .insert(sha1.to_ascii_lowercase(), link);
    }
}

/// 缓存键：同一个文件没改过（名字、大小、修改时间都一样）就不用重新算哈希
pub fn file_key(folder: &str, disk_name: &str, metadata: &std::fs::Metadata) -> String {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis());
    format!("{folder}/{disk_name}|{}|{modified}", metadata.len())
}

/// 文件自带的说明（读不到的项为空）
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LocalMeta {
    pub title: Option<String>,
    pub version: Option<String>,
    pub icon: Option<Vec<u8>>,
}

/// 读模组 / 材质包 / 光影包里自带的说明。读不了（不是压缩包、格式不认识）返回默认值。
pub fn read_local_meta(file: &Path) -> LocalMeta {
    let probe = crate::jar_probe::probe_jar(file).ok();
    local_meta_from_probe(file, probe.as_ref())
}

/// 同上，但模组元数据直接用已经探测好的结果，只再打开压缩包读图标字节。
/// 探针不是模组（或没探测）时按材质包处理。
pub fn local_meta_from_probe(file: &Path, probe: Option<&crate::jar_probe::JarProbe>) -> LocalMeta {
    let Ok(handle) = std::fs::File::open(file) else {
        return LocalMeta::default();
    };
    let Ok(mut archive) = zip::ZipArchive::new(handle) else {
        return LocalMeta::default();
    };
    let mut read = |name: &str| -> Option<Vec<u8>> {
        let mut entry = archive.by_name(name).ok()?;
        if entry.size() > 8 * 1024 * 1024 {
            return None;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).ok()?;
        Some(bytes)
    };

    if let Some(probe) = probe
        && (probe.mod_id.is_some()
            || probe.is_optifine
            || probe.is_language_provider_or_library
            || probe.loader.is_some())
    {
        let icon = probe
            .icon_path()
            .and_then(|p| read(p.trim_start_matches('/')))
            .filter(|i| i.len() <= MAX_ICON_BYTES);
        return LocalMeta {
            title: probe.name.clone().or_else(|| probe.mod_id.clone()),
            version: probe.version.clone(),
            icon,
        };
    }

    // 材质包
    if read("pack.mcmeta").is_some() {
        return LocalMeta {
            title: None,
            version: None,
            icon: read("pack.png").filter(|i| i.len() <= MAX_ICON_BYTES),
        };
    }
    LocalMeta::default()
}

/// 把图标存进仓库的 icons/ 下，返回文件名
pub fn save_icon(store_root: &Path, bytes: &[u8]) -> Option<String> {
    use sha1::{Digest, Sha1};
    let name = format!("{}.png", lumi_net::to_hex(&Sha1::digest(bytes)));
    let path = icon_path(store_root, &name)?;
    if !path.exists()
        && let Err(error) = write_atomic(&path, bytes)
    {
        tracing::warn!(%error, "保存图标失败");
        return None;
    }
    Some(name)
}

fn icon_path(store_root: &Path, name: &str) -> Option<PathBuf> {
    lumi_foundation::fs::safe_join(&store_root.join("icons"), name).ok()
}

/// 图标转成 `data:` 地址给界面用（界面不碰路径）
pub fn icon_data_url(store_root: &Path, name: &str) -> Option<String> {
    let bytes = std::fs::read(icon_path(store_root, name)?).ok()?;
    let mime = if bytes.starts_with(b"\x89PNG") {
        "image/png"
    } else {
        "image/jpeg"
    };
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    ))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;

    use super::*;

    fn jar(entries: &[(&str, &[u8])]) -> tempfile::NamedTempFile {
        let out = tempfile::NamedTempFile::new().unwrap();
        let mut zip = zip::ZipWriter::new(out.reopen().unwrap());
        for (name, body) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(body).unwrap();
        }
        zip.finish().unwrap();
        out
    }

    fn identity(source: IdentitySource) -> Identity {
        Identity {
            title: "Mod".to_owned(),
            version: None,
            icon_url: None,
            icon_file: None,
            project_id: None,
            version_id: None,
            source,
        }
    }

    #[test]
    fn asks_curseforge_only_when_still_unknown() {
        let mut cache = IdentityCache::default();
        let (unknown, from_file, on_modrinth, on_cf) = (
            "a".repeat(40),
            "b".repeat(40),
            "c".repeat(40),
            "d".repeat(40),
        );
        cache.remember(from_file.clone(), identity(IdentitySource::File));
        cache.remember(on_modrinth.clone(), identity(IdentitySource::Modrinth));
        cache.remember(on_cf.clone(), identity(IdentitySource::CurseForge));
        assert!(cache.should_ask_curseforge(&unknown));
        assert!(
            cache.should_ask_curseforge(&from_file),
            "只从文件里读到说明的也再问一次"
        );
        assert!(!cache.should_ask_curseforge(&on_modrinth));
        assert!(!cache.should_ask_curseforge(&on_cf));
        cache.mark_not_on_curseforge(&unknown);
        cache.mark_not_on_curseforge(&unknown);
        assert!(!cache.should_ask_curseforge(&unknown), "问过没有就别再问");
        assert_eq!(cache.not_on_curseforge.len(), 1);
    }

    #[test]
    fn reads_neoforge_mods_toml() {
        let toml = br#"modLoader="javafml"
[[mods]]
modId="waystones"
version="21.1.46"
displayName="Waystones"
logoFile="waystones.png"
description='''Teleport back'''
[[dependencies.waystones]]
modId="balm"
"#;
        let file = jar(&[
            ("META-INF/neoforge.mods.toml", toml),
            ("waystones.png", b"\x89PNGicon"),
        ]);
        let meta = read_local_meta(file.path());
        assert_eq!(meta.title.as_deref(), Some("Waystones"));
        assert_eq!(meta.version.as_deref(), Some("21.1.46"));
        assert_eq!(meta.icon.as_deref(), Some(&b"\x89PNGicon"[..]));
    }

    #[test]
    fn mods_toml_values_can_have_trailing_comments() {
        // 官方模板的写法：表头和值后面都带注释
        let toml =
            "[[mods]] #mandatory\nmodId=\"antarchy\" #mandatory\ndisplayName = 'Antarchy' # 名字\n";
        let meta = meta_of(&[("META-INF/mods.toml", toml.as_bytes())]);
        assert_eq!(meta.title.as_deref(), Some("Antarchy"));
    }

    #[test]
    fn version_placeholder_falls_back_to_the_manifest() {
        let toml = b"[[mods]]\nmodId=\"examplemod\"\nversion=\"${file.jarVersion}\"\n";
        let file = jar(&[
            ("META-INF/mods.toml", toml),
            (
                "META-INF/MANIFEST.MF",
                b"Manifest-Version: 1.0\r\nImplementation-Version: 2.3.4\r\n",
            ),
        ]);
        let meta = read_local_meta(file.path());
        assert_eq!(
            meta.title.as_deref(),
            Some("examplemod"),
            "没有显示名时用 modId"
        );
        assert_eq!(meta.version.as_deref(), Some("2.3.4"));
    }

    #[test]
    fn reads_fabric_mod_json_with_sized_icons() {
        let json = br#"{"id":"sodium","name":"Sodium","version":"0.6.0","icon":{"16":"s.png","128":"l.png"}}"#;
        let file = jar(&[
            ("fabric.mod.json", json),
            ("l.png", b"large"),
            ("s.png", b"small"),
        ]);
        let meta = read_local_meta(file.path());
        assert_eq!(meta.title.as_deref(), Some("Sodium"));
        assert_eq!(meta.icon.as_deref(), Some(&b"large"[..]));
    }

    fn meta_of(entries: &[(&str, &[u8])]) -> LocalMeta {
        let file = jar(entries);
        let from_path = read_local_meta(file.path());
        let probe = crate::jar_probe::probe_jar(file.path()).ok();
        assert_eq!(
            from_path,
            local_meta_from_probe(file.path(), probe.as_ref())
        );
        from_path
    }

    #[test]
    fn icons_and_titles_come_from_every_manifest_format() {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/corpus/universal-all-jars");
        let kff = std::fs::read(corpus.join("kotlinforforge-4.12.0-kffmod-mods.toml")).unwrap();
        let fabric = std::fs::read(corpus.join("i18nupdatemod-3.7.0-fabric.mod.json")).unwrap();
        // 真实元数据：Forge 一份、Fabric 一份、同一个 jar 里两份都有（`-all` 通用包）
        let forge_only = meta_of(&[("META-INF/mods.toml", &kff)]);
        let fabric_only = meta_of(&[("fabric.mod.json", &fabric)]);
        assert_eq!(forge_only.title.as_deref(), Some("Kotlin For Forge"));
        assert_eq!(fabric_only.title.as_deref(), Some("I18nUpdateMod"));
        assert_eq!(
            meta_of(&[("META-INF/mods.toml", &kff), ("fabric.mod.json", &fabric)]).title,
            forge_only.title
        );

        let toml = br#"[[mods]]
modId="m"
displayName="M"
version="1"
logoFile="/logo.png"
"#;
        let png: &[u8] = b"\x89PNGx";
        for name in ["META-INF/neoforge.mods.toml", "META-INF/mods.toml"] {
            let meta = meta_of(&[(name, toml), ("logo.png", png)]);
            assert_eq!(meta.title.as_deref(), Some("M"), "{name}");
            assert_eq!(meta.icon.as_deref(), Some(png), "{name}");
        }
        let legacy = meta_of(&[
            (
                "mcmod.info",
                br#"[{"modid":"l","name":"L","version":"1","logoFile":"a.png"}]"#,
            ),
            ("a.png", b"icon"),
        ]);
        assert_eq!(legacy.icon.as_deref(), Some(&b"icon"[..]));
        let wrapped = meta_of(&[
            (
                "mcmod.info",
                br#"{"modList":[{"modid":"l","name":"L","logoFile":"a.png"}]}"#,
            ),
            ("a.png", b"icon"),
        ]);
        assert_eq!(wrapped.icon.as_deref(), Some(&b"icon"[..]));
        let quilt = meta_of(&[
            (
                "quilt.mod.json",
                br#"{"quilt_loader":{"id":"q","version":"1","metadata":{"name":"Q","icon":"q.png"}}}"#,
            ),
            ("q.png", b"qicon"),
        ]);
        assert_eq!(quilt.icon.as_deref(), Some(&b"qicon"[..]));
        let single = meta_of(&[
            (
                "fabric.mod.json",
                br#"{"id":"f","name":"F","version":"1","icon":"f.png"}"#,
            ),
            ("f.png", b"ficon"),
        ]);
        assert_eq!(single.icon.as_deref(), Some(&b"ficon"[..]));
        let pack = meta_of(&[("pack.mcmeta", b"{}"), ("pack.png", b"pk")]);
        assert_eq!(pack.icon.as_deref(), Some(&b"pk"[..]));
        assert_eq!(meta_of(&[("readme.txt", b"x")]), LocalMeta::default());
    }

    #[test]
    fn non_archives_have_no_metadata() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), b"not a zip").unwrap();
        assert_eq!(read_local_meta(file.path()), LocalMeta::default());
    }

    #[test]
    fn base64_matches_the_standard() {
        let enc = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        assert_eq!(enc(b""), "");
        assert_eq!(enc(b"f"), "Zg==");
        assert_eq!(enc(b"fo"), "Zm8=");
        assert_eq!(enc(b"foo"), "Zm9v");
        assert_eq!(enc(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn icons_round_trip_as_data_urls() {
        let dir = tempfile::tempdir().unwrap();
        let name = save_icon(dir.path(), b"\x89PNG....").unwrap();
        let url = icon_data_url(dir.path(), &name).unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn reads_multiline_mods_toml_and_legacy_mcmod_info() {
        let toml = "[[mods]]\nmodId=\"coolmod\"\ndisplayName=\"Cool # Mod\"\ndescription='''\nLine 1\nLine 2\n'''\n";
        let meta = meta_of(&[("META-INF/mods.toml", toml.as_bytes())]);
        assert_eq!(meta.title.as_deref(), Some("Cool # Mod"));

        let mcmod = br#"[{"modid":"legacycraft","name":"Legacy Craft","version":"1.7.10-1.0"}]"#;
        let file = jar(&[("mcmod.info", mcmod)]);
        let meta = read_local_meta(file.path());
        assert_eq!(meta.title.as_deref(), Some("Legacy Craft"));
        assert_eq!(meta.version.as_deref(), Some("1.7.10-1.0"));
    }

    #[test]
    fn migrates_legacy_cache_and_clears_permanent_negatives() {
        let dir = tempfile::tempdir().unwrap();
        let known = "1".repeat(40);
        let neg_mr = "2".repeat(40);
        let neg_cf = "3".repeat(40);

        for legacy_format in [1u32, 2u32] {
            let legacy = serde_json::json!({
                "format": legacy_format,
                "byHash": {
                    &known: {
                        "title": "Sodium",
                        "version": "0.6.0",
                        "iconUrl": null,
                        "iconFile": null,
                        "projectId": "AANobbMI",
                        "versionId": "v1",
                        "source": "modrinth"
                    }
                },
                "fileHashes": {
                    "mods/sodium.jar|100|200": &known
                },
                "notOnModrinth": [&neg_mr],
                "notOnCurseforge": [&neg_cf],
                "authors": { "modrinth:AANobbMI": "jellysquid3" },
                "curseforgeProjects": { &known: 394468u32 },
                "zhNames": { &known: "钠" },
                "upstreamFileNames": { &known: "sodium-0.6.0.jar" }
            });
            std::fs::write(
                dir.path().join(CACHE_FILE),
                serde_json::to_vec(&legacy).unwrap(),
            )
            .unwrap();

            let loaded = IdentityCache::load(dir.path());
            assert_eq!(
                loaded.identity(&known).map(|i| i.title.as_str()),
                Some("Sodium"),
                "format={legacy_format} 迁移应保留 by_hash"
            );
            assert_eq!(
                loaded
                    .hash_of("mods/sodium.jar|100|200")
                    .map(String::as_str),
                Some(known.as_str())
            );
            assert_eq!(loaded.curseforge_project(&known), Some(394_468));
            assert_eq!(loaded.zh_name(&known), Some("钠"));
            assert_eq!(
                loaded.author("modrinth:AANobbMI").map(String::as_str),
                Some("jellysquid3")
            );
            assert_eq!(loaded.upstream_file_name(&known), Some("sodium-0.6.0.jar"));
            assert!(
                !loaded.asked_modrinth(&neg_mr),
                "迁移应清空旧版永久 Modrinth 否定缓存"
            );
            assert!(
                loaded.should_ask_curseforge(&neg_cf),
                "迁移应清空旧版永久 CurseForge 否定缓存"
            );
        }
    }

    #[test]
    fn negative_cache_expires_after_ttl_and_force_bypasses_file_identity() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = IdentityCache::default();
        let fresh_unknown = "a".repeat(40);
        let file_only = "b".repeat(40);
        let on_mr = "c".repeat(40);
        let t0 = 1_700_000_000_000u64;

        cache.remember(on_mr.clone(), identity(IdentitySource::Modrinth));
        cache.remember(file_only.clone(), identity(IdentitySource::File));
        cache.mark_not_on_modrinth_at(&fresh_unknown, t0);
        cache.mark_not_on_curseforge_at(&fresh_unknown, t0);
        cache.mark_not_on_modrinth_at(&file_only, t0);
        cache.mark_not_on_curseforge_at(&file_only, t0);

        // TTL 内：非强制刷新跳过，强制刷新只跳过未过期否定缓存并重查 File/未命中项
        let before_expiry = t0 + NEGATIVE_TTL_MS - 1;
        assert!(cache.asked_modrinth_at(&fresh_unknown, before_expiry));
        assert!(!cache.should_query_modrinth_at(&fresh_unknown, false, before_expiry));
        assert!(cache.should_query_modrinth_at(&fresh_unknown, true, before_expiry));
        assert!(!cache.should_query_modrinth_at(&file_only, false, before_expiry));
        assert!(cache.should_query_modrinth_at(&file_only, true, before_expiry));
        assert!(!cache.should_query_modrinth_at(&on_mr, true, before_expiry));

        assert!(!cache.should_query_curseforge_at(&fresh_unknown, false, before_expiry));
        assert!(cache.should_query_curseforge_at(&fresh_unknown, true, before_expiry));
        assert!(!cache.should_query_curseforge_at(&file_only, false, before_expiry));
        assert!(cache.should_query_curseforge_at(&file_only, true, before_expiry));

        // 超过 6 小时 TTL：自动过期，非强制也会重新询问
        let after_expiry = t0 + NEGATIVE_TTL_MS;
        assert!(!cache.asked_modrinth_at(&fresh_unknown, after_expiry));
        assert!(cache.should_query_modrinth_at(&fresh_unknown, false, after_expiry));
        assert!(cache.should_query_curseforge_at(&fresh_unknown, false, after_expiry));

        // 落盘 v3 再读取应保留否定缓存时间戳
        cache.save(dir.path()).unwrap();
        let reloaded = IdentityCache::load(dir.path());
        assert!(reloaded.asked_modrinth_at(&fresh_unknown, before_expiry));
        assert!(!reloaded.asked_modrinth_at(&fresh_unknown, after_expiry));
    }

    #[test]
    fn export_links_round_trip_validate_size_and_keep_v3_compat() {
        let dir = tempfile::tempdir().unwrap();
        let sha1 = "AbCd".repeat(10);

        // 旧版 v3 缓存不含导出外链字段也必须兼容读取
        let legacy_v3 = serde_json::json!({
            "format": CACHE_FORMAT,
            "byHash": {},
            "fileHashes": {},
            "notOnModrinth": {},
            "notOnCurseforge": {}
        });
        std::fs::write(
            dir.path().join(CACHE_FILE),
            serde_json::to_vec(&legacy_v3).unwrap(),
        )
        .unwrap();
        let mut cache = IdentityCache::load(dir.path());
        assert!(cache.modrinth_export_link(&sha1, 1024).is_none());
        assert!(cache.curseforge_export_link(&sha1, 1024).is_none());

        cache.remember_modrinth_export_link(
            &sha1,
            CachedModrinthExportLink {
                url: "https://cdn.modrinth.com/data/a/versions/b/mod.jar".to_owned(),
                sha512: "f".repeat(128),
                size: 1024,
            },
        );
        // 非 HTTPS 或空 sha512 不会被写入
        cache.remember_modrinth_export_link(
            &"9".repeat(40),
            CachedModrinthExportLink {
                url: "http://cdn.modrinth.com/insecure.jar".to_owned(),
                sha512: "f".repeat(128),
                size: 1024,
            },
        );
        cache.remember_curseforge_export_link(
            &sha1,
            CachedCurseForgeExportLink {
                project_id: 123,
                file_id: 456,
                project_name: "Demo".to_owned(),
                author: "Author".to_owned(),
                website_url: Some("https://www.curseforge.com/minecraft/mc-mods/demo".to_owned()),
                size: 1024,
            },
        );
        cache.save(dir.path()).unwrap();

        let reloaded = IdentityCache::load(dir.path());
        assert!(
            reloaded
                .modrinth_export_link(&sha1.to_ascii_lowercase(), 1024)
                .is_some()
        );
        assert!(reloaded.modrinth_export_link(&sha1, 2048).is_none());
        assert!(
            reloaded
                .modrinth_export_link(&"9".repeat(40), 1024)
                .is_none()
        );
        assert_eq!(
            reloaded
                .curseforge_export_link(&sha1, 1024)
                .map(|l| l.file_id),
            Some(456)
        );
        assert!(reloaded.curseforge_export_link(&sha1, 999).is_none());
    }
}
