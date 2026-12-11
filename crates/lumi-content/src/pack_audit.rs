//! 光影与资源包兼容性透视（零新依赖离线审计）：
//!
//! - 检查资源包 `pack.mcmeta` 的 `pack_format` / `supported_formats` 是否匹配当前实例游戏版本；
//! - 按 `options.txt` 启用顺序计算精确的 `assets/` 纹理/模型/语言覆盖冲突链；
//! - 扫描 `shaderpacks/` 与已启用模组，提前预警 OptiFine / Iris / Sodium 渲染链冲突或缺失前置。

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use lumi_foundation::zip_name::decode_entry_name;
use lumi_instance::InstanceConfig;
use lumi_meta::range::{
    PackFormatSpec, PackFormatVersion, expected_resource_pack_format as meta_pack_format,
    parse_resource_pack_format_from_version_json,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_MCMETA_BYTES: u64 = 512 * 1024;
const MAX_OPTIONS_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PACK_ENTRIES: usize = 20_000;
const MAX_CONFLICTS_RETURNED: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PackAuditItem {
    pub file_name: String,
    pub kind: String,
    pub enabled: bool,
    pub pack_format: Option<u32>,
    /// `compatible` | `mismatch` | `unknown`
    pub format_status: String,
    pub description: Option<String>,
    pub asset_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PackOverrideConflict {
    pub asset_path: String,
    pub winner: String,
    pub shadowed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct ShaderChainAdvice {
    /// `info` | `warning` | `danger`
    pub severity: String,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct PackAuditReport {
    pub game_version: Option<String>,
    pub expected_pack_format: Option<u32>,
    pub resource_packs: Vec<PackAuditItem>,
    pub shader_packs: Vec<PackAuditItem>,
    pub override_conflicts: Vec<PackOverrideConflict>,
    pub shader_advice: Vec<ShaderChainAdvice>,
}

/// 常见 MC Java 版对应的资源包主 `pack_format` 基准值（仅离线回退用，优先从客户端 JAR 读取）。
pub fn expected_resource_pack_format(game_version: &str) -> Option<u32> {
    meta_pack_format(game_version).map(|v| v.0)
}

/// 从原版客户端 JAR 内的 `version.json` 动态解析资源包 `pack_format`（不依赖硬编码版本号映射表）。
pub fn read_resource_pack_format_from_client_jar(jar_path: &Path) -> Option<PackFormatVersion> {
    let file = File::open(jar_path).ok()?;
    let mut zip = zip::ZipArchive::new(file).ok()?;
    let entry = zip.by_name("version.json").ok()?;
    let mut buf = Vec::new();
    entry.take(1024 * 1024).read_to_end(&mut buf).ok()?;
    parse_resource_pack_format_from_version_json(&buf)
}

fn parse_enabled_resource_packs(instance_dir: &Path) -> Vec<String> {
    let options = instance_dir.join("options.txt");
    let Ok(file) = File::open(&options) else {
        return Vec::new();
    };
    let mut text = String::new();
    if file
        .take(MAX_OPTIONS_BYTES)
        .read_to_string(&mut text)
        .is_err()
    {
        return Vec::new();
    }
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("resourcePacks:")
            && let Ok(list) = serde_json::from_str::<Vec<String>>(rest)
        {
            return list
                .into_iter()
                .filter_map(|item| item.strip_prefix("file/").map(str::to_owned))
                .collect();
        }
    }
    Vec::new()
}

fn parse_mcmeta(bytes: &[u8]) -> (Option<u32>, Option<PackFormatSpec>, Option<String>) {
    let Ok(val) = lumi_foundation::jsonc::parse_lenient_json(bytes).ok_or(()) else {
        return (None, None, None);
    };
    let Some(pack) = val.get("pack") else {
        return (None, None, None);
    };
    let spec = PackFormatSpec::parse_mcmeta(pack);
    let fmt = spec.as_ref().and_then(|s| s.primary_major());
    let desc = pack.get("description").and_then(|d| {
        d.as_str()
            .map(str::to_owned)
            .or_else(|| d.get("text").and_then(Value::as_str).map(str::to_owned))
    });
    (fmt, spec, desc)
}

fn format_status(expected: Option<PackFormatVersion>, spec: Option<&PackFormatSpec>) -> String {
    let Some(expected) = expected else {
        return "unknown".to_owned();
    };
    let Some(spec) = spec else {
        return "unknown".to_owned();
    };
    if spec.matches(expected) {
        "compatible".to_owned()
    } else {
        "mismatch".to_owned()
    }
}

type InspectedPack = (
    Option<u32>,
    Option<PackFormatSpec>,
    Option<String>,
    Vec<String>,
);

fn inspect_resource_pack(path: &Path) -> InspectedPack {
    let mut assets = Vec::new();
    if path.is_file() {
        let Ok(file) = File::open(path) else {
            return (None, None, None, assets);
        };
        let Ok(mut zip) = zip::ZipArchive::new(file) else {
            return (None, None, None, assets);
        };
        let mut mcmeta = (None, None, None);
        if let Ok(entry) = zip.by_name("pack.mcmeta") {
            let mut buf = Vec::new();
            if entry.take(MAX_MCMETA_BYTES).read_to_end(&mut buf).is_ok() {
                mcmeta = parse_mcmeta(&buf);
            }
        }
        for i in 0..zip.len().min(MAX_PACK_ENTRIES) {
            if let Ok(entry) = zip.by_index(i)
                && !entry.is_dir()
            {
                let name = decode_entry_name(entry.name_raw());
                if name.starts_with("assets/") {
                    assets.push(name);
                }
            }
        }
        return (mcmeta.0, mcmeta.1, mcmeta.2, assets);
    }

    if path.is_dir() {
        let mcmeta = fs::read(path.join("pack.mcmeta"))
            .ok()
            .map(|b| parse_mcmeta(&b))
            .unwrap_or((None, None, None));
        let assets_root = path.join("assets");
        if assets_root.is_dir() {
            collect_dir_assets(&assets_root, path, &mut assets);
        }
        return (mcmeta.0, mcmeta.1, mcmeta.2, assets);
    }

    (None, None, None, assets)
}

fn collect_dir_assets(dir: &Path, pack_root: &Path, out: &mut Vec<String>) {
    if out.len() >= MAX_PACK_ENTRIES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_PACK_ENTRIES {
            break;
        }
        let p = entry.path();
        if p.is_dir() {
            collect_dir_assets(&p, pack_root, out);
        } else if let Ok(rel) = p.strip_prefix(pack_root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn audit_shader_chain(
    instance_dir: &Path,
    config: &InstanceConfig,
    shader_count: usize,
) -> Vec<ShaderChainAdvice> {
    let mut advice = Vec::new();
    let mut has_iris_or_oculus = false;
    let mut has_sodium_or_embeddium = false;
    let mut has_optifine = false;

    for mod_file in crate::mod_scan::ModInventory::scan(instance_dir, config)
        .files
        .into_iter()
        .filter(|m| m.enabled)
    {
        let lower = mod_file.file_name.to_ascii_lowercase();
        let probe = crate::jar_probe::probe_jar(&mod_file.path).ok();
        let mod_id = probe
            .as_ref()
            .and_then(|p| p.mod_id.as_deref())
            .unwrap_or("")
            .to_ascii_lowercase();
        if mod_id == "iris"
            || mod_id == "oculus"
            || lower.contains("iris")
            || lower.contains("oculus")
        {
            has_iris_or_oculus = true;
        }
        if mod_id == "sodium"
            || mod_id == "embeddium"
            || mod_id == "rubidium"
            || lower.contains("sodium")
            || lower.contains("embeddium")
            || lower.contains("rubidium")
        {
            has_sodium_or_embeddium = true;
        }
        if probe.as_ref().is_some_and(|p| p.is_optifine)
            || mod_id == "optifine"
            || mod_id == "optifabric"
            || lower.contains("optifine")
            || lower.contains("optifabric")
        {
            has_optifine = true;
        }
    }

    if has_optifine && (has_sodium_or_embeddium || has_iris_or_oculus) {
        advice.push(ShaderChainAdvice {
            severity: "danger".to_owned(),
            title: "检测到 OptiFine 与 Sodium / Iris 渲染引擎冲突".to_owned(),
            detail: "OptiFine 与 Sodium / Embeddium / Iris 无法共存，会导致启动直接崩溃或花屏。建议保留 Sodium + Iris（或 Embeddium + Oculus）并禁用 OptiFine。".to_owned(),
        });
    }
    if shader_count > 0 && !has_iris_or_oculus && !has_optifine {
        advice.push(ShaderChainAdvice {
            severity: "warning".to_owned(),
            title: "已安装光影包，但缺少光影加载前置".to_owned(),
            detail: format!("当前实例包含 {shader_count} 个光影包，但 mods/ 中未检测到 Iris 或 Oculus，进游戏后将无法开启光影。"),
        });
    }
    if has_iris_or_oculus && !has_sodium_or_embeddium {
        advice.push(ShaderChainAdvice {
            severity: "warning".to_owned(),
            title: "缺少对应的渲染加速前置（Sodium / Embeddium）".to_owned(),
            detail:
                "检测到 Iris / Oculus 但未发现 Sodium / Embeddium，高版本下可能触发启动缺前置报错。"
                    .to_owned(),
        });
    }
    if advice.is_empty() && shader_count > 0 {
        advice.push(ShaderChainAdvice {
            severity: "info".to_owned(),
            title: "光影渲染前置链状态正常".to_owned(),
            detail: "未发现渲染引擎冲突，可放心切换与调试光影。".to_owned(),
        });
    }

    advice
}

/// 离线透视实例的资源包版本匹配度、纹理覆盖冲突与光影渲染链状态。
pub fn audit_packs(
    instance_dir: &Path,
    config: &InstanceConfig,
) -> Result<PackAuditReport, io::Error> {
    audit_packs_with_client_jar(instance_dir, config, None)
}

/// 离线透视实例的资源包版本匹配度：优先读取 `client_jar!/version.json`，读不到再回退静态表（未知版本返回 `"unknown"`）。
pub fn audit_packs_with_client_jar(
    instance_dir: &Path,
    config: &InstanceConfig,
    client_jar: Option<&Path>,
) -> Result<PackAuditReport, io::Error> {
    let game_version = Some(config.game_version.as_str());
    let expected_ver = client_jar
        .and_then(read_resource_pack_format_from_client_jar)
        .or_else(|| game_version.and_then(meta_pack_format));
    let expected = expected_ver.map(|v| v.0);
    let enabled_order = parse_enabled_resource_packs(instance_dir);
    let enabled_set: HashSet<&str> = enabled_order.iter().map(String::as_str).collect();

    let mut resource_packs = Vec::new();
    let mut pack_assets_by_name: HashMap<String, Vec<String>> = HashMap::new();

    if let Ok(entries) = fs::read_dir(instance_dir.join("resourcepacks")) {
        for entry in entries.flatten() {
            let path = entry.path();
            let fname = entry.file_name().to_string_lossy().into_owned();
            if fname.starts_with('.') {
                continue;
            }
            let (fmt, spec, desc, assets) = inspect_resource_pack(&path);
            let enabled = enabled_set.contains(fname.as_str());
            let count = u32::try_from(assets.len()).unwrap_or(u32::MAX);
            if enabled {
                pack_assets_by_name.insert(fname.clone(), assets);
            }
            resource_packs.push(PackAuditItem {
                file_name: fname,
                kind: "resourcepack".to_owned(),
                enabled,
                pack_format: fmt,
                format_status: format_status(expected_ver, spec.as_ref()),
                description: desc,
                asset_count: count,
            });
        }
    }

    // Minecraft options.txt 中 resourcePacks 数组越靠后优先级越高（覆盖前面的包）
    let mut asset_owners: HashMap<String, Vec<String>> = HashMap::new();
    for pack_name in &enabled_order {
        if let Some(assets) = pack_assets_by_name.get(pack_name) {
            for asset in assets {
                asset_owners
                    .entry(asset.clone())
                    .or_default()
                    .push(pack_name.clone());
            }
        }
    }

    let mut override_conflicts: Vec<PackOverrideConflict> = asset_owners
        .into_iter()
        .filter(|(_, owners)| owners.len() > 1)
        .map(|(asset_path, mut owners)| {
            let winner = owners.pop().unwrap_or_default();
            owners.reverse();
            PackOverrideConflict {
                asset_path,
                winner,
                shadowed: owners,
            }
        })
        .collect();
    override_conflicts.sort_by(|a, b| {
        b.shadowed
            .len()
            .cmp(&a.shadowed.len())
            .then_with(|| a.asset_path.cmp(&b.asset_path))
    });
    override_conflicts.truncate(MAX_CONFLICTS_RETURNED);

    let mut shader_packs = Vec::new();
    if let Ok(entries) = fs::read_dir(instance_dir.join("shaderpacks")) {
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if fname.starts_with('.') || fname.ends_with(".txt") {
                continue;
            }
            shader_packs.push(PackAuditItem {
                file_name: fname,
                kind: "shaderpack".to_owned(),
                enabled: true,
                pack_format: None,
                format_status: "unknown".to_owned(),
                description: None,
                asset_count: 0,
            });
        }
    }

    let shader_advice = audit_shader_chain(instance_dir, config, shader_packs.len());

    resource_packs.sort_by(|a, b| {
        b.enabled
            .cmp(&a.enabled)
            .then_with(|| a.file_name.cmp(&b.file_name))
    });

    Ok(PackAuditReport {
        game_version: game_version.map(str::to_owned),
        expected_pack_format: expected,
        resource_packs,
        shader_packs,
        override_conflicts,
        shader_advice,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    fn make_pack_zip(path: &Path, fmt: u32, files: &[&str]) {
        let f = File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("pack.mcmeta", opts).unwrap();
        z.write_all(
            format!(r#"{{"pack":{{"pack_format":{fmt},"description":"demo"}}}}"#).as_bytes(),
        )
        .unwrap();
        for name in files {
            z.start_file(*name, opts).unwrap();
            z.write_all(b"png").unwrap();
        }
        z.finish().unwrap();
    }

    #[test]
    fn detects_override_conflicts_format_mismatch_and_optifine_clash() {
        let dir = TempDir::new().unwrap();
        let rp = dir.path().join("resourcepacks");
        let sp = dir.path().join("shaderpacks");
        let mods = dir.path().join("mods");
        fs::create_dir_all(&rp).unwrap();
        fs::create_dir_all(&sp).unwrap();
        fs::create_dir_all(&mods).unwrap();

        make_pack_zip(
            &rp.join("base.zip"),
            15,
            &["assets/minecraft/textures/block/stone.png"],
        );
        make_pack_zip(
            &rp.join("top.zip"),
            34,
            &["assets/minecraft/textures/block/stone.png"],
        );
        fs::write(
            dir.path().join("options.txt"),
            "resourcePacks:[\"vanilla\",\"file/base.zip\",\"file/top.zip\"]\n",
        )
        .unwrap();
        fs::write(sp.join("Complementary.zip"), b"shader").unwrap();
        fs::write(mods.join("sodium-0.6.jar"), b"jar").unwrap();
        fs::write(mods.join("OptiFine_1.21.jar"), b"jar").unwrap();

        let report = audit_packs(dir.path(), &InstanceConfig::new("t", "1.21.1", None)).unwrap();
        assert_eq!(report.expected_pack_format, Some(34));
        assert_eq!(report.override_conflicts.len(), 1);
        assert_eq!(report.override_conflicts[0].winner, "top.zip");
        assert_eq!(report.override_conflicts[0].shadowed, vec!["base.zip"]);
        assert!(report.shader_advice.iter().any(|a| a.severity == "danger"));
    }

    #[test]
    fn supports_1_21_11_two_dimensional_min_max_format_without_pack_format() {
        let dir = TempDir::new().unwrap();
        let rp = dir.path().join("resourcepacks");
        fs::create_dir_all(&rp).unwrap();
        let f = File::create(rp.join("modern.zip")).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("pack.mcmeta", opts).unwrap();
        z.write_all(
            br#"{"pack":{"min_format":[75,0],"max_format":[75,9],"description":"1.21.11 pack"}}"#,
        )
        .unwrap();
        z.finish().unwrap();

        let report = audit_packs(dir.path(), &InstanceConfig::new("t", "1.21.11", None)).unwrap();
        assert_eq!(report.expected_pack_format, Some(75));
        assert_eq!(report.resource_packs[0].format_status, "compatible");
    }

    #[test]
    fn audit_packs_with_client_jar_reads_version_json_and_handles_unknown() {
        let dir = TempDir::new().unwrap();
        let rp = dir.path().join("resourcepacks");
        fs::create_dir_all(&rp).unwrap();
        make_pack_zip(&rp.join("p104.zip"), 104, &[]);
        make_pack_zip(&rp.join("p150.zip"), 150, &[]);

        let make_client_jar = |name: &str, version_json: &[u8]| {
            let p = dir.path().join(name);
            let f = File::create(&p).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("version.json", opts).unwrap();
            z.write_all(version_json).unwrap();
            z.finish().unwrap();
            p
        };

        let jar_26_4 = make_client_jar(
            "26.4.jar",
            br#"{"id":"26.4","pack_version":{"resource":104,"data":110}}"#,
        );
        let r1 = audit_packs_with_client_jar(
            dir.path(),
            &InstanceConfig::new("t", "26.4", None),
            Some(&jar_26_4),
        )
        .unwrap();
        assert_eq!(r1.expected_pack_format, Some(104));
        assert_eq!(r1.resource_packs[0].format_status, "compatible");
        assert_eq!(r1.resource_packs[1].format_status, "mismatch");

        let jar_future = make_client_jar(
            "27.1.jar",
            br#"{"id":"27.1","pack_version":{"resource_major":150,"resource_minor":0}}"#,
        );
        let r2 = audit_packs_with_client_jar(
            dir.path(),
            &InstanceConfig::new("t", "27.1", None),
            Some(&jar_future),
        )
        .unwrap();
        assert_eq!(r2.expected_pack_format, Some(150));
        assert_eq!(r2.resource_packs[1].format_status, "compatible");

        let r_unknown =
            audit_packs_with_client_jar(dir.path(), &InstanceConfig::new("t", "27.1", None), None)
                .unwrap();
        assert_eq!(r_unknown.expected_pack_format, None);
        assert!(
            r_unknown
                .resource_packs
                .iter()
                .all(|p| p.format_status == "unknown")
        );
    }
}
