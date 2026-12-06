//! 键位冲突雷达（离线解析实例 `options.txt` 与模组 JAR 语言文件，启动前可视化排雷与安全改键）。
//!
//! - 解析 `options.txt` 全部 `key_*` 绑定；
//! - 扫描已启用 `mods/*.jar` 内的 `assets/*/lang/zh_cn.json` 与 `en_us.json`（单文件硬限流 2 MiB，防解压炸弹）提取中文键名；
//! - 改键写回严格采用 `write_atomic`，首次修改前自动留存 `options.txt.lumi-keybind.bak`。

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use serde::{Deserialize, Serialize};

use lumi_foundation::fs::write_atomic;
use lumi_instance::InstanceConfig;

const MAX_OPTIONS_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LANG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SCANNED_JARS: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct KeybindEntry {
    pub option_key: String,
    pub label: String,
    pub mod_source: Option<String>,
    pub raw_code: String,
    pub key_id: String,
    pub display_key: String,
    pub is_conflict: bool,
    pub conflict_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct KeybindConflictCluster {
    pub key_id: String,
    pub display_key: String,
    pub entries: Vec<KeybindEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct KeybindReport {
    pub has_options_file: bool,
    pub total_bindings: u32,
    pub conflict_keys: u32,
    pub conflict_entries: u32,
    pub entries: Vec<KeybindEntry>,
    pub clusters: Vec<KeybindConflictCluster>,
}

fn vanilla_label(option_key: &str) -> Option<&'static str> {
    match option_key {
        "key_key.forward" => Some("前进"),
        "key_key.back" => Some("后退"),
        "key_key.left" => Some("向左移动"),
        "key_key.right" => Some("向右移动"),
        "key_key.jump" => Some("跳跃"),
        "key_key.sneak" => Some("潜行"),
        "key_key.sprint" => Some("疾跑"),
        "key_key.inventory" => Some("打开/关闭物品栏"),
        "key_key.swapOffhand" => Some("副手交换物品"),
        "key_key.drop" => Some("丢弃选中物品"),
        "key_key.use" => Some("使用物品 / 放置方块"),
        "key_key.attack" => Some("攻击 / 破坏"),
        "key_key.pickItem" => Some("选取方块"),
        "key_key.chat" => Some("打开聊天栏"),
        "key_key.command" => Some("输入命令"),
        "key_key.playerlist" => Some("列出玩家"),
        "key_key.screenshot" => Some("截屏"),
        "key_key.togglePerspective" => Some("切换视角"),
        "key_key.fullscreen" => Some("切换全屏"),
        "key_key.advancements" => Some("进度"),
        "key_key.socialInteractions" => Some("社交界面"),
        _ => None,
    }
}

/// 将 `key.keyboard.r` / `key.mouse.left` 等归一化为简短按键 ID 与可读标签。
pub fn normalize_key_code(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "key.keyboard.unknown" || trimmed == "0" || trimmed == "-1"
    {
        return ("unbound".to_owned(), "未绑定".to_owned());
    }
    if let Some(rest) = trimmed.strip_prefix("key.keyboard.") {
        let key_id = rest.to_ascii_lowercase();
        let display = match key_id.as_str() {
            "left.shift" => "LShift".to_owned(),
            "right.shift" => "RShift".to_owned(),
            "left.control" => "LCtrl".to_owned(),
            "right.control" => "RCtrl".to_owned(),
            "left.alt" => "LAlt".to_owned(),
            "right.alt" => "RAlt".to_owned(),
            "space" => "Space".to_owned(),
            "tab" => "Tab".to_owned(),
            "escape" => "Esc".to_owned(),
            "enter" => "Enter".to_owned(),
            "backspace" => "Backspace".to_owned(),
            "grave.accent" => "`".to_owned(),
            "left.bracket" => "[".to_owned(),
            "right.bracket" => "]".to_owned(),
            "semicolon" => ";".to_owned(),
            "apostrophe" => "'".to_owned(),
            "comma" => ",".to_owned(),
            "period" => ".".to_owned(),
            "slash" => "/".to_owned(),
            "backslash" => "\\".to_owned(),
            "minus" => "-".to_owned(),
            "equal" => "=".to_owned(),
            other => other.to_ascii_uppercase(),
        };
        return (key_id, display);
    }
    if let Some(rest) = trimmed.strip_prefix("key.mouse.") {
        let key_id = format!("mouse.{rest}");
        let display = match rest {
            "left" => "鼠标左键".to_owned(),
            "right" => "鼠标右键".to_owned(),
            "middle" => "鼠标中键".to_owned(),
            other => format!("鼠标键 {other}"),
        };
        return (key_id, display);
    }
    (trimmed.to_ascii_lowercase(), trimmed.to_owned())
}

fn collect_mod_lang_labels(
    mods: &[crate::mod_scan::ScannedModFile],
) -> HashMap<String, (String, String)> {
    let mut labels: HashMap<String, (String, String)> = HashMap::new();

    let mut scanned = 0usize;
    for item in mods {
        if scanned >= MAX_SCANNED_JARS {
            break;
        }
        // 停用的模组游戏不加载，它的键位不会出现在 options.txt 里，也不用读
        if !item.enabled || !item.file_name.ends_with(".jar") {
            continue;
        }
        let path = &item.path;
        scanned += 1;

        let Ok(file) = File::open(path) else {
            continue;
        };
        let Ok(mut archive) = zip::ZipArchive::new(file) else {
            continue;
        };

        let mut zh_entries: Vec<(String, String)> = Vec::new();
        let mut en_entries: Vec<(String, String)> = Vec::new();
        for idx in 0..archive.len() {
            let Ok(mut entry) = archive.by_index(idx) else {
                continue;
            };
            let name = lumi_foundation::zip_name::decode_entry_name(entry.name_raw());
            let is_zh = name.starts_with("assets/") && name.ends_with("/lang/zh_cn.json");
            let is_en = name.starts_with("assets/") && name.ends_with("/lang/en_us.json");
            if !is_zh && !is_en {
                continue;
            }
            let ns = name
                .strip_prefix("assets/")
                .and_then(|s| s.split('/').next())
                .unwrap_or("mod")
                .to_owned();
            let mut buf = Vec::new();
            if entry
                .by_ref()
                .take(MAX_LANG_BYTES + 1)
                .read_to_end(&mut buf)
                .is_err()
                || buf.len() as u64 > MAX_LANG_BYTES
            {
                continue;
            }
            let Ok(map) = serde_json::from_slice::<HashMap<String, String>>(&buf) else {
                continue;
            };
            for (k, v) in map {
                if k.contains("key.") || k.starts_with("key_") {
                    if is_zh {
                        zh_entries.push((k, format!("{ns}\0{v}")));
                    } else {
                        en_entries.push((k, format!("{ns}\0{v}")));
                    }
                }
            }
        }

        // 英文兜底，简体中文覆盖优先
        for (k, payload) in en_entries {
            if let Some((ns, text)) = payload.split_once('\0') {
                labels
                    .entry(k)
                    .or_insert_with(|| (text.to_owned(), ns.to_owned()));
            }
        }
        for (k, payload) in zh_entries {
            if let Some((ns, text)) = payload.split_once('\0') {
                labels.insert(k, (text.to_owned(), ns.to_owned()));
            }
        }
    }

    labels
}

/// 离线扫描实例的键位绑定与冲突簇。
pub fn scan_keybinds(
    instance_dir: &Path,
    config: &InstanceConfig,
) -> Result<KeybindReport, io::Error> {
    let options_path = instance_dir.join("options.txt");
    if !options_path.is_file() {
        return Ok(KeybindReport {
            has_options_file: false,
            total_bindings: 0,
            conflict_keys: 0,
            conflict_entries: 0,
            entries: Vec::new(),
            clusters: Vec::new(),
        });
    }

    let mut raw_text = String::new();
    File::open(&options_path)?
        .take(MAX_OPTIONS_BYTES)
        .read_to_string(&mut raw_text)?;

    let lang_map =
        collect_mod_lang_labels(&crate::mod_scan::ModInventory::scan(instance_dir, config).files);
    let mut raw_entries: Vec<KeybindEntry> = Vec::new();
    let mut key_counts: HashMap<String, u32> = HashMap::new();

    for line in raw_text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("key_") {
            continue;
        }
        let Some((opt_key, val)) = trimmed.split_once(':') else {
            continue;
        };
        // Minecraft Forge/NeoForge 可能带修饰键后缀如 `key.keyboard.r:SHIFT`
        let base_val = val.split(':').next().unwrap_or(val);
        let (key_id, display_key) = normalize_key_code(base_val);
        if key_id != "unbound" {
            *key_counts.entry(key_id.clone()).or_insert(0) += 1;
        }

        let stripped = opt_key.strip_prefix("key_").unwrap_or(opt_key);
        let (label, mod_source) = if let Some(v) = vanilla_label(opt_key) {
            (v.to_owned(), Some("Minecraft".to_owned()))
        } else if let Some((l, ns)) = lang_map.get(stripped).or_else(|| lang_map.get(opt_key)) {
            (l.clone(), Some(ns.clone()))
        } else {
            (stripped.to_owned(), None)
        };

        raw_entries.push(KeybindEntry {
            option_key: opt_key.to_owned(),
            label,
            mod_source,
            raw_code: val.to_owned(),
            key_id,
            display_key,
            is_conflict: false,
            conflict_count: 1,
        });
    }

    let mut cluster_map: HashMap<String, Vec<KeybindEntry>> = HashMap::new();
    let mut conflict_entries = 0u32;

    for entry in &mut raw_entries {
        if entry.key_id != "unbound"
            && let Some(&count) = key_counts.get(&entry.key_id)
            && count > 1
        {
            entry.is_conflict = true;
            entry.conflict_count = count;
            conflict_entries += 1;
            cluster_map
                .entry(entry.key_id.clone())
                .or_default()
                .push(entry.clone());
        }
    }

    // 冲突条目排在前面方便一眼处理
    raw_entries.sort_by(|a, b| {
        b.is_conflict
            .cmp(&a.is_conflict)
            .then_with(|| b.conflict_count.cmp(&a.conflict_count))
            .then_with(|| a.display_key.cmp(&b.display_key))
            .then_with(|| a.label.cmp(&b.label))
    });

    let mut clusters: Vec<KeybindConflictCluster> = cluster_map
        .into_iter()
        .map(|(key_id, entries)| {
            let display_key = entries
                .first()
                .map_or_else(|| key_id.clone(), |e| e.display_key.clone());
            KeybindConflictCluster {
                key_id,
                display_key,
                entries,
            }
        })
        .collect();
    clusters.sort_by(|a, b| {
        b.entries
            .len()
            .cmp(&a.entries.len())
            .then_with(|| a.display_key.cmp(&b.display_key))
    });

    Ok(KeybindReport {
        has_options_file: true,
        total_bindings: u32::try_from(raw_entries.len()).unwrap_or(u32::MAX),
        conflict_keys: u32::try_from(clusters.len()).unwrap_or(u32::MAX),
        conflict_entries,
        entries: raw_entries,
        clusters,
    })
}

/// 在启动前安全改写 `options.txt` 中的某一条键位绑定（原子写 + 首次自动备份）。
pub fn set_keybind(
    instance_dir: &Path,
    config: &InstanceConfig,
    option_key: &str,
    new_raw_code: &str,
) -> Result<KeybindReport, io::Error> {
    if !option_key.starts_with("key_")
        || option_key.contains(['\r', '\n', ':'])
        || new_raw_code.contains(['\r', '\n'])
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "键位配置项或目标按键格式非法",
        ));
    }

    let options_path = instance_dir.join("options.txt");
    let existing = if options_path.is_file() {
        let mut s = String::new();
        File::open(&options_path)?
            .take(MAX_OPTIONS_BYTES)
            .read_to_string(&mut s)?;
        let bak = instance_dir.join("options.txt.lumi-keybind.bak");
        if !bak.exists() {
            let _ = fs::copy(&options_path, &bak);
        }
        s
    } else {
        String::new()
    };

    let mut replaced = false;
    let mut out_lines: Vec<String> = Vec::new();
    let prefix = format!("{option_key}:");
    for line in existing.lines() {
        if line.starts_with(&prefix) {
            out_lines.push(format!("{option_key}:{new_raw_code}"));
            replaced = true;
        } else {
            out_lines.push(line.to_owned());
        }
    }
    if !replaced {
        out_lines.push(format!("{option_key}:{new_raw_code}"));
    }

    let mut content = out_lines.join("\n");
    if !content.is_empty() {
        content.push('\n');
    }
    write_atomic(&options_path, content.as_bytes()).map_err(|e| io::Error::other(e.to_string()))?;

    scan_keybinds(instance_dir, config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    fn config() -> InstanceConfig {
        InstanceConfig::new("t", "1.8.9", None)
    }

    #[test]
    fn scans_conflicts_resolves_mod_zh_labels_and_rebinds_atomically() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("options.txt"),
            "fov:0.5\nkey_key.forward:key.keyboard.w\nkey_key.litematica.open:key.keyboard.r\nkey_key.jei.recipe:key.keyboard.r\nkey_key.unused:key.keyboard.unknown\n",
        )
        .unwrap();

        // 构造一个带中文语言文件的模拟模组 JAR
        let mods = dir.path().join("mods");
        fs::create_dir_all(&mods).unwrap();
        let jar_file = File::create(mods.join("litematica.jar")).unwrap();
        let mut zip = zip::ZipWriter::new(jar_file);
        zip.start_file(
            "assets/litematica/lang/zh_cn.json",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(r#"{"key.litematica.open":"打开投影菜单"}"#.as_bytes())
            .unwrap();
        zip.finish().unwrap();

        let report = scan_keybinds(dir.path(), &config()).unwrap();
        assert_eq!(report.total_bindings, 4);
        assert_eq!(report.conflict_keys, 1);
        assert_eq!(report.conflict_entries, 2);
        assert_eq!(report.clusters[0].display_key, "R");
        assert!(
            report.clusters[0]
                .entries
                .iter()
                .any(|e| e.label == "打开投影菜单")
        );

        // 改键后冲突归零，且首次备份文件存在
        let after = set_keybind(
            dir.path(),
            &config(),
            "key_key.jei.recipe",
            "key.keyboard.u",
        )
        .unwrap();
        assert_eq!(after.conflict_keys, 0);
        assert!(dir.path().join("options.txt.lumi-keybind.bak").is_file());
    }

    /// issue #16 的目录布局：模组放在 `mods/<游戏版本>/` 里，键位表也要看得到它的中文名。
    #[test]
    fn labels_come_from_mods_in_the_version_subdir() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("options.txt"),
            "key_key.voxel.open:key.keyboard.r
",
        )
        .unwrap();
        let sub = dir.path().join("mods").join("1.8.9");
        fs::create_dir_all(&sub).unwrap();
        let mut zip = zip::ZipWriter::new(File::create(sub.join("voxel.jar")).unwrap());
        zip.start_file(
            "assets/voxel/lang/zh_cn.json",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(r#"{"key.voxel.open":"打开地图"}"#.as_bytes())
            .unwrap();
        zip.finish().unwrap();

        let report = scan_keybinds(dir.path(), &config()).unwrap();
        assert!(report.entries.iter().any(|e| e.label == "打开地图"));
    }
}
