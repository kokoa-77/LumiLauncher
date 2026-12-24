//! 统一 JAR / `.litemod` 模组归档探针（替代全仓多处手写 Manifest/JSON/TOML 解析）。
//!
//! 单遍打开 ZIP 归档完成元数据与特征嗅探，支持：
//! - RFC 822 / JAR 72 字节折行 `META-INF/MANIFEST.MF` 展开
//! - `META-INF/neoforge.mods.toml`、`META-INF/mods.toml`（含 `${file.jarVersion}` 与 NeoForge `type`）
//! - `fabric.mod.json`、`quilt.mod.json`、`mcmod.info`、`litemod.json`（均经 JSONC 宽容解析）
//! - `META-INF/jarjar/metadata.json`、`META-INF/services/*`、`FMLModType` 语言提供器/库识别
//! - OptiFine Tweaker (`TweakClass: optifine.*` / `optifine/` 类目)、零解压 Mixin 嗅探与有限深度 JiJ 嵌套探索

#[path = "jar_probe_formats.rs"]
mod formats;

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{self, Cursor, Read, Seek};
use std::path::Path;

use lumi_foundation::jsonc::parse_lenient_json;
use lumi_foundation::zip_name::decode_entry_name;
use lumi_meta::range::JavaVersionSet;
use zip::ZipArchive;

use formats::{
    finalize_fallbacks, parse_fabric_mod_json, parse_litemod_json, parse_mcmod_info,
    parse_mods_toml, parse_quilt_mod_json, push_unique_lower,
};

/// 单个归档元数据文件读取上限（4 MiB），防止 ZIP 炸弹耗尽内存。
const MAX_META_ENTRY_BYTES: u64 = 4 * 1024 * 1024;
/// 嵌套 Jar-in-Jar 单文件读取上限（16 MiB）。
const MAX_NESTED_JAR_BYTES: u64 = 16 * 1024 * 1024;
/// 最多检查的嵌套 Jar-in-Jar 数量。
const MAX_NESTED_JARS: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JarDependency {
    pub id: String,
    pub range: Option<String>,
    pub side: Option<String>,
    pub optional: bool,
    /// 该依赖条目源自哪一份清单格式（`neoforge` / `forge` / `forge_legacy` / `fabric` / `quilt` / `liteloader`）。
    pub source_loader: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct JarProbe {
    pub mod_id: Option<String>,
    pub name: Option<String>,
    pub version: Option<String>,
    pub authors: Vec<String>,
    pub description: Option<String>,
    /// 主要元数据来源：`neoforge` / `forge` / `fabric` / `quilt` / `liteloader` / `optifine` / `library`
    pub loader: Option<String>,
    pub loader_ids: Vec<String>,
    pub fml_mod_type: Option<String>,
    pub tweak_class: Option<String>,
    pub automatic_module_name: Option<String>,
    pub is_optifine: bool,
    pub is_language_provider_or_library: bool,
    pub has_mixin_config: bool,
    pub has_mcmod_info: bool,
    pub mixin_configs: Vec<String>,
    pub depends: Vec<JarDependency>,
    pub optional_depends: Vec<JarDependency>,
    pub breaks: Vec<JarDependency>,
    pub minecraft_range: Option<String>,
    /// 各清单格式分别声明的 `minecraft` 版本范围（按加载器格式隔离，互不覆盖）。
    pub loader_minecraft_ranges: BTreeMap<String, String>,
    pub java_range: Option<JavaVersionSet>,
    /// 各清单格式分别声明的 `java` 版本范围（按加载器格式隔离，防止 `-all.jar` 的 Fabric 条目污染 Forge）。
    pub loader_java_ranges: BTreeMap<String, JavaVersionSet>,
    pub embedded_ids: Vec<String>,
    pub provides: Vec<String>,
    pub environment: Option<String>,
    pub service_providers: Vec<String>,
    pub manifest_entries: BTreeMap<String, String>,
    pub embedded_probes: Vec<JarProbe>,
    /// 当本探针源自外层 JAR 的嵌套 Jar-in-Jar 时，记录其在外层压缩包内的相对路径。
    pub archive_entry: Option<String>,
    /// 各清单格式声明的图标路径（键：`neoforge` / `forge` / `mcmod` / `quilt` / `fabric`），读图标字节用。
    pub icon_paths: BTreeMap<String, String>,
}

impl JarProbe {
    /// 模组自带图标在压缩包里的路径。顺序和旧的列表页一致：先 `mods.toml`，再 `mcmod.info`、Quilt、Fabric。
    pub fn icon_path(&self) -> Option<&str> {
        ["neoforge", "forge", "mcmod", "quilt", "fabric"]
            .iter()
            .find_map(|key| self.icon_paths.get(*key))
            .map(String::as_str)
    }

    /// 按大小写不敏感键名读取 `META-INF/MANIFEST.MF` 条目。
    pub fn manifest_value(&self, key: &str) -> Option<&str> {
        let wanted = key.to_ascii_lowercase();
        self.manifest_entries
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == wanted)
            .map(|(_, v)| v.as_str())
    }

    /// 模组、别名（Fabric `provides`）或内嵌 JiJ 是否匹配目标 mod id。
    pub fn matches_id(&self, id: &str) -> bool {
        if self
            .mod_id
            .as_deref()
            .is_some_and(|m| m.eq_ignore_ascii_case(id))
        {
            return true;
        }
        if self.provides.iter().any(|p| p.eq_ignore_ascii_case(id)) {
            return true;
        }
        if self.embedded_ids.iter().any(|e| e.eq_ignore_ascii_case(id)) {
            return true;
        }
        self.embedded_probes.iter().any(|sub| sub.matches_id(id))
    }

    /// 是否可视为已有有效模组/库/扩展标识（不报“未知损坏包”）。
    pub fn has_recognized_identity(&self) -> bool {
        self.mod_id.is_some()
            || self.is_optifine
            || self.is_language_provider_or_library
            || !self.embedded_ids.is_empty()
            || !self.embedded_probes.is_empty()
            || !self.service_providers.is_empty()
            || self.tweak_class.is_some()
    }

    /// 按当前实例的加载器与 Minecraft 版本世代，精准选取对应的 `minecraft` 约束区间与解析风格 `(range_raw, is_maven)`。
    pub fn minecraft_range_for(
        &self,
        instance_loader: Option<&str>,
        legacy_mc: bool,
        has_connector: bool,
    ) -> Option<(&str, bool)> {
        let pick_valid = |key: &str| -> Option<&str> {
            self.loader_minecraft_ranges
                .get(key)
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.contains("${"))
        };

        if self.loader.as_deref() == Some("liteloader") {
            return pick_valid("liteloader").map(|r| (r, false));
        }

        match instance_loader {
            Some("forge") if legacy_mc => {
                pick_valid("forge_legacy").map(|r| (r, r.contains('[') || r.contains('(')))
            }
            Some("forge") => pick_valid("forge").map(|r| (r, true)).or_else(|| {
                pick_valid("forge_legacy").map(|r| (r, r.contains('[') || r.contains('(')))
            }),
            Some("neoforge") => pick_valid("neoforge")
                .map(|r| (r, true))
                .or_else(|| pick_valid("forge").map(|r| (r, true)))
                .or_else(|| {
                    has_connector
                        .then(|| pick_valid("fabric"))
                        .flatten()
                        .map(|r| (r, false))
                }),
            Some("fabric" | "legacyfabric" | "babric") => pick_valid("fabric").map(|r| (r, false)),
            Some("quilt") => pick_valid("quilt")
                .or_else(|| pick_valid("fabric"))
                .map(|r| (r, false)),
            _ => self
                .minecraft_range
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.contains("${"))
                .map(|r| {
                    let is_maven = matches!(self.loader.as_deref(), Some("forge" | "neoforge"))
                        && !self.has_mcmod_info;
                    (r, is_maven)
                }),
        }
    }

    /// 按当前实例加载器精确选取对应的 `java` 版本约束；
    /// 当多端通用包（`-all.jar`）仅在某单一加载器清单（如 `fabric.mod.json`）声明 `java` 约束时，
    /// 绝不越界污染另一个加载器（如 Forge）实例的选 Java 与预检。
    pub fn java_range_for(&self, instance_loader: Option<&str>) -> Option<&JavaVersionSet> {
        let fallback_unscoped = || {
            self.loader_java_ranges
                .is_empty()
                .then_some(self.java_range.as_ref())
                .flatten()
        };
        match instance_loader {
            Some("forge") => self
                .loader_java_ranges
                .get("forge")
                .or_else(|| self.loader_java_ranges.get("forge_legacy"))
                .or_else(fallback_unscoped),
            Some("neoforge") => self
                .loader_java_ranges
                .get("neoforge")
                .or_else(|| self.loader_java_ranges.get("forge"))
                .or_else(fallback_unscoped),
            Some("fabric" | "legacyfabric" | "babric") => self
                .loader_java_ranges
                .get("fabric")
                .or_else(fallback_unscoped),
            Some("quilt") => self
                .loader_java_ranges
                .get("quilt")
                .or_else(|| self.loader_java_ranges.get("fabric"))
                .or_else(fallback_unscoped),
            _ => self.java_range.as_ref(),
        }
    }
}

/// 到现在为止 `probe_jar` 打开过多少个 jar（启动日志统计「每个 jar 只开一遍」用，测试里也用）。
pub fn probe_open_count() -> usize {
    PROBE_OPENS.load(std::sync::atomic::Ordering::Relaxed)
}

static PROBE_OPENS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 从磁盘路径探测 JAR / `.litemod` 归档元数据。
pub fn probe_jar(path: &Path) -> io::Result<JarProbe> {
    PROBE_OPENS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file = File::open(path)?;
    probe_reader(file, 0)
}

/// 从内存字节探测 JAR / `.litemod` 归档元数据。
pub fn probe_jar_bytes(bytes: &[u8]) -> io::Result<JarProbe> {
    probe_reader(Cursor::new(bytes), 0)
}

/// 从已打开的 ZIP 归档探测模组元数据（复用当前游标，探测后仍可继续读取语言等条目）。
pub fn probe_zip_archive<R: Read + Seek>(archive: &mut ZipArchive<R>) -> io::Result<JarProbe> {
    probe_archive_with_depth(archive, 0)
}

/// 按 RFC 822 / JAR Manifest 规范解析并展开 72 字节续行（`\r\n ` / `\n `）。
pub fn parse_manifest(text: &str) -> BTreeMap<String, String> {
    let normalized = text.replace("\r\n", "\n");
    let mut logical_lines: Vec<String> = Vec::new();
    for raw in normalized.split('\n') {
        if let Some(cont) = raw.strip_prefix(' ') {
            if let Some(last) = logical_lines.last_mut() {
                last.push_str(cont);
            }
            continue;
        }
        let trimmed = raw.trim_end();
        if !trimmed.is_empty() {
            logical_lines.push(trimmed.to_owned());
        }
    }

    let mut map = BTreeMap::new();
    for line in logical_lines {
        if let Some((key, value)) = line.split_once(':') {
            let k = key.trim();
            let v = value.trim();
            if !k.is_empty() && !v.is_empty() {
                map.entry(k.to_owned()).or_insert_with(|| v.to_owned());
            }
        }
    }
    map
}

fn read_capped<R: Read>(reader: &mut R, limit: u64) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    reader.take(limit.saturating_add(1)).read_to_end(&mut buf)?;
    if buf.len() as u64 > limit {
        buf.truncate(limit as usize);
    }
    Ok(buf)
}

fn probe_reader<R: Read + Seek>(reader: R, depth: u8) -> io::Result<JarProbe> {
    let mut archive = ZipArchive::new(reader).map_err(io::Error::other)?;
    probe_archive_with_depth(&mut archive, depth)
}

fn probe_archive_with_depth<R: Read + Seek>(
    archive: &mut ZipArchive<R>,
    depth: u8,
) -> io::Result<JarProbe> {
    let mut probe = JarProbe::default();

    let mut manifest_idx = None;
    let mut neoforge_toml_idx = None;
    let mut forge_toml_idx = None;
    let mut fabric_idx = None;
    let mut quilt_idx = None;
    let mut mcmod_idx = None;
    let mut litemod_idx = None;
    let mut jarjar_meta_idx = None;
    let mut nested_jar_indices: Vec<(usize, String)> = Vec::new();
    let mut nested_paths_from_meta: Vec<String> = Vec::new();

    for idx in 0..archive.len() {
        let Ok(entry) = archive.by_index(idx) else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        let raw_name = decode_entry_name(entry.name_raw());
        let name = raw_name.trim_start_matches('/').replace('\\', "/");
        let lower = name.to_ascii_lowercase();

        if lower == "meta-inf/manifest.mf" {
            manifest_idx = Some(idx);
        } else if lower == "meta-inf/neoforge.mods.toml" {
            neoforge_toml_idx = Some(idx);
        } else if lower == "meta-inf/mods.toml" {
            forge_toml_idx = Some(idx);
        } else if lower == "fabric.mod.json" {
            fabric_idx = Some(idx);
        } else if lower == "quilt.mod.json" {
            quilt_idx = Some(idx);
        } else if lower == "mcmod.info" {
            mcmod_idx = Some(idx);
        } else if lower == "litemod.json" {
            litemod_idx = Some(idx);
        } else if lower == "meta-inf/jarjar/metadata.json" {
            jarjar_meta_idx = Some(idx);
        } else if let Some(service) = name.strip_prefix("META-INF/services/")
            && !service.is_empty()
            && !service.contains('/')
        {
            probe.service_providers.push(service.to_owned());
        } else if (lower.starts_with("meta-inf/jarjar/") || lower.starts_with("meta-inf/jars/"))
            && lower.ends_with(".jar")
            && depth == 0
            && nested_jar_indices.len() < MAX_NESTED_JARS
        {
            nested_jar_indices.push((idx, name.clone()));
        }

        // 零解压嗅探：Mixin 配置 / Tweaker 类 / OptiFine 类目录
        let file_part = name
            .rsplit('/')
            .next()
            .unwrap_or(&lower)
            .to_ascii_lowercase();
        if (file_part.ends_with(".mixins.json")
            || (file_part.starts_with("mixins.") && file_part.ends_with(".json")))
            && !probe.mixin_configs.iter().any(|c| c == &name)
        {
            probe.has_mixin_config = true;
            probe.mixin_configs.push(name.clone());
        }
        if lower == "org/spongepowered/asm/launch/mixintweaker.class" {
            probe.has_mixin_config = true;
        }
        if lower.starts_with("optifine/") && lower.ends_with(".class") {
            probe.is_optifine = true;
        }
    }

    if let Some(idx) = manifest_idx
        && let Ok(mut entry) = archive.by_index(idx)
        && let Ok(bytes) = read_capped(&mut entry, MAX_META_ENTRY_BYTES)
    {
        let text = String::from_utf8_lossy(&bytes);
        apply_manifest(&mut probe, &text);
    }

    if let Some(idx) = jarjar_meta_idx
        && let Ok(mut entry) = archive.by_index(idx)
        && let Ok(bytes) = read_capped(&mut entry, MAX_META_ENTRY_BYTES)
    {
        parse_jarjar_metadata(&bytes, &mut probe, &mut nested_paths_from_meta);
    }

    if let Some(idx) = neoforge_toml_idx
        && let Ok(mut entry) = archive.by_index(idx)
        && let Ok(bytes) = read_capped(&mut entry, MAX_META_ENTRY_BYTES)
    {
        parse_mods_toml(&bytes, true, &mut probe);
    }
    if let Some(idx) = forge_toml_idx
        && let Ok(mut entry) = archive.by_index(idx)
        && let Ok(bytes) = read_capped(&mut entry, MAX_META_ENTRY_BYTES)
    {
        parse_mods_toml(&bytes, false, &mut probe);
    }

    if let Some(idx) = quilt_idx
        && let Ok(mut entry) = archive.by_index(idx)
        && let Ok(bytes) = read_capped(&mut entry, MAX_META_ENTRY_BYTES)
    {
        parse_quilt_mod_json(&bytes, &mut probe, &mut nested_paths_from_meta);
    }

    if let Some(idx) = fabric_idx
        && let Ok(mut entry) = archive.by_index(idx)
        && let Ok(bytes) = read_capped(&mut entry, MAX_META_ENTRY_BYTES)
    {
        parse_fabric_mod_json(&bytes, &mut probe, &mut nested_paths_from_meta);
    }

    if let Some(idx) = litemod_idx
        && let Ok(mut entry) = archive.by_index(idx)
        && let Ok(bytes) = read_capped(&mut entry, MAX_META_ENTRY_BYTES)
    {
        parse_litemod_json(&bytes, &mut probe);
    }

    if let Some(idx) = mcmod_idx
        && let Ok(mut entry) = archive.by_index(idx)
        && let Ok(bytes) = read_capped(&mut entry, MAX_META_ENTRY_BYTES)
    {
        parse_mcmod_info(&bytes, &mut probe);
    }

    // 检查 META-INF/services 中的 Forge/NeoForge 定位器或语言提供器标识
    if probe.service_providers.iter().any(|s| {
        s.contains("IModLocator")
            || s.contains("ITransformationService")
            || s.contains("FMLServiceProvider")
            || s.contains("IModLanguageProvider")
    }) {
        probe.is_language_provider_or_library = true;
    }
    for sp in &probe.service_providers {
        if sp.starts_with("net.neoforged.") {
            push_unique_lower(&mut probe.loader_ids, "neoforge");
        } else if sp.starts_with("net.minecraftforge.") {
            push_unique_lower(&mut probe.loader_ids, "forge");
        }
    }

    // 有限深度探索 JiJ 嵌套 JAR（比如 Fabric `jars` 或 Forge/NeoForge `jarjar`）
    if depth == 0 {
        let mut extra_indices: Vec<(usize, String)> = nested_jar_indices;
        if !nested_paths_from_meta.is_empty() {
            let wanted: HashSet<String> = nested_paths_from_meta
                .iter()
                .map(|p| p.trim_start_matches('/').to_ascii_lowercase())
                .collect();
            for idx in 0..archive.len() {
                if extra_indices.len() >= MAX_NESTED_JARS {
                    break;
                }
                if extra_indices.iter().any(|(i, _)| *i == idx) {
                    continue;
                }
                if let Ok(entry) = archive.by_index(idx) {
                    let display_path = decode_entry_name(entry.name_raw())
                        .trim_start_matches('/')
                        .replace('\\', "/");
                    let norm = display_path.to_ascii_lowercase();
                    if wanted.contains(&norm) {
                        extra_indices.push((idx, display_path));
                    }
                }
            }
        }

        for (idx, entry_path) in extra_indices {
            if let Ok(mut entry) = archive.by_index(idx)
                && let Ok(bytes) = read_capped(&mut entry, MAX_NESTED_JAR_BYTES)
                && let Ok(mut sub) = probe_reader(Cursor::new(bytes), depth + 1)
            {
                sub.archive_entry = Some(entry_path);
                if let Some(sub_id) = &sub.mod_id
                    && !probe
                        .embedded_ids
                        .iter()
                        .any(|e| e.eq_ignore_ascii_case(sub_id))
                {
                    probe.embedded_ids.push(sub_id.clone());
                }
                for alias in &sub.provides {
                    if !probe.provides.iter().any(|p| p.eq_ignore_ascii_case(alias)) {
                        probe.provides.push(alias.clone());
                    }
                }
                probe.embedded_probes.push(sub);
            }
        }
    }

    finalize_fallbacks(&mut probe);
    Ok(probe)
}

fn apply_manifest(probe: &mut JarProbe, text: &str) {
    let entries = parse_manifest(text);
    probe.manifest_entries = entries;

    if let Some(fml_type) = probe.manifest_value("FMLModType").map(str::to_owned) {
        let upper = fml_type.to_ascii_uppercase();
        if matches!(upper.as_str(), "LIBRARY" | "GAMELIBRARY" | "LANGPROVIDER") {
            probe.is_language_provider_or_library = true;
        }
        probe.fml_mod_type = Some(fml_type);
    }

    if probe.manifest_value("FMLCorePlugin").is_some() {
        push_unique_lower(&mut probe.loader_ids, "forge");
    }

    if let Some(tweak) = probe.manifest_value("TweakClass").map(str::to_owned) {
        let lower = tweak.to_ascii_lowercase();
        if lower.contains("optifine") {
            probe.is_optifine = true;
            push_unique_lower(&mut probe.loader_ids, "optifine");
        }
        if lower.contains("mixin") {
            probe.has_mixin_config = true;
        }
        if lower.contains("fmltweaker") {
            push_unique_lower(&mut probe.loader_ids, "forge");
        }
        probe.tweak_class = Some(tweak);
    }

    if let Some(configs) = probe.manifest_value("MixinConfigs").map(str::to_owned) {
        for part in configs.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            probe.has_mixin_config = true;
            if !probe.mixin_configs.iter().any(|c| c == part) {
                probe.mixin_configs.push(part.to_owned());
            }
        }
    }

    if let Some(amn) = probe
        .manifest_value("Automatic-Module-Name")
        .map(str::to_owned)
    {
        probe.automatic_module_name = Some(amn);
    }

    if probe.version.is_none() {
        probe.version = probe
            .manifest_value("Implementation-Version")
            .or_else(|| probe.manifest_value("Specification-Version"))
            .map(str::to_owned);
    }
    if probe.name.is_none() {
        probe.name = probe
            .manifest_value("Implementation-Title")
            .or_else(|| probe.manifest_value("Specification-Title"))
            .map(str::to_owned);
    }
}

fn parse_jarjar_metadata(bytes: &[u8], probe: &mut JarProbe, nested_paths: &mut Vec<String>) {
    let Some(root) = parse_lenient_json(bytes) else {
        return;
    };
    let Some(jars) = root.get("jars").and_then(|v| v.as_array()) else {
        return;
    };
    for item in jars {
        if let Some(path) = item.get("path").and_then(|v| v.as_str())
            && !path.is_empty()
        {
            nested_paths.push(path.to_owned());
        }
        let group = item
            .get("identifier")
            .and_then(|i| i.get("group"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if let Some(artifact) = item
            .get("identifier")
            .and_then(|i| i.get("artifact"))
            .and_then(|v| v.as_str())
            && !artifact.is_empty()
            && !probe
                .embedded_ids
                .iter()
                .any(|e| e.eq_ignore_ascii_case(artifact))
        {
            probe.embedded_ids.push(artifact.to_owned());
        }
        if group.contains("org.sinytra")
            && item
                .get("identifier")
                .and_then(|i| i.get("artifact"))
                .and_then(|v| v.as_str())
                .is_some_and(|a| a.contains("connector"))
            && !probe.embedded_ids.iter().any(|e| e == "sinytra-connector")
        {
            probe.embedded_ids.push("sinytra-connector".to_owned());
        }
    }
}

#[cfg(test)]
#[path = "jar_probe_tests.rs"]
mod tests;
