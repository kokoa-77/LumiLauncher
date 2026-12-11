//! 各加载器（Forge / NeoForge / Fabric / Quilt / LiteLoader / Legacy `mcmod.info`）清单解析辅助模块。

use lumi_foundation::jsonc::parse_lenient_json;
use lumi_meta::range::JavaVersionSet;
use serde_json::Value as JsonValue;

use super::{JarDependency, JarProbe};

pub(super) fn parse_mods_toml(bytes: &[u8], is_neoforge: bool, probe: &mut JarProbe) {
    let Ok(raw_text) = std::str::from_utf8(bytes) else {
        return;
    };
    let text = raw_text.trim_start_matches('\u{FEFF}');
    if text.trim().is_empty() {
        return;
    }

    let loader_kind = if is_neoforge { "neoforge" } else { "forge" };
    if probe.loader.is_none() {
        probe.loader = Some(loader_kind.to_owned());
    }
    push_unique_lower(&mut probe.loader_ids, loader_kind);

    let Ok(doc) = toml::from_str::<toml::Value>(text) else {
        fallback_parse_mods_toml(text, is_neoforge, loader_kind, probe);
        return;
    };

    if let Some(mod_loader) = doc.get("modLoader").and_then(|v| v.as_str())
        && mod_loader.eq_ignore_ascii_case("kotlinforforge")
    {
        push_unique_lower(&mut probe.loader_ids, "forge");
    }

    if let Some(mixins) = doc.get("mixins").and_then(|v| v.as_array()) {
        for item in mixins {
            if let Some(cfg) = item.get("config").and_then(|v| v.as_str()) {
                probe.has_mixin_config = true;
                if !probe.mixin_configs.iter().any(|c| c == cfg) {
                    probe.mixin_configs.push(cfg.to_owned());
                }
            }
        }
    }

    let Some(mods) = doc.get("mods").and_then(|v| v.as_array()) else {
        return;
    };
    if let Some(first) = mods.first() {
        if let Some(logo) = first.get("logoFile").and_then(|v| v.as_str()) {
            probe
                .icon_paths
                .entry(loader_kind.to_owned())
                .or_insert_with(|| logo.to_owned());
        }
        if probe.mod_id.is_none() {
            probe.mod_id = first
                .get("modId")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_owned());
        }
        if probe.name.is_none() {
            probe.name = first
                .get("displayName")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_owned());
        }
        if let Some(ver) = first.get("version").and_then(|v| v.as_str()) {
            apply_toml_mod_version(ver, probe);
        }
        if probe.description.is_none() {
            probe.description = first
                .get("description")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_owned());
        }
        if probe.authors.is_empty()
            && let Some(authors) = first.get("authors").and_then(|v| v.as_str())
        {
            probe.authors = authors
                .split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
        }
    }

    for extra in mods.iter().skip(1) {
        if let Some(id) = extra.get("modId").and_then(|v| v.as_str())
            && !probe
                .embedded_ids
                .iter()
                .any(|e| e.eq_ignore_ascii_case(id))
        {
            probe.embedded_ids.push(id.to_owned());
        }
    }

    let Some(deps_table) = doc.get("dependencies").and_then(|v| v.as_table()) else {
        return;
    };
    let mut keys_to_read: Vec<String> = Vec::new();
    if let Some(main_id) = &probe.mod_id
        && deps_table.contains_key(main_id)
    {
        keys_to_read.push(main_id.clone());
    }
    for k in deps_table.keys() {
        if !keys_to_read.contains(k) {
            keys_to_read.push(k.clone());
        }
    }
    for key in keys_to_read {
        let Some(entries) = deps_table.get(&key).and_then(|v| v.as_array()) else {
            continue;
        };
        for dep in entries {
            let Some(dep_id) = dep.get("modId").and_then(|v| v.as_str()) else {
                continue;
            };
            let range = dep
                .get("versionRange")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let side = dep
                .get("side")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_ascii_lowercase());
            let dep_type = dep
                .get("type")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_ascii_lowercase());
            let mandatory = if let Some(kind) = dep_type.as_deref() {
                kind == "required"
            } else {
                dep.get("mandatory")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(is_neoforge)
            };
            record_mods_toml_dep(
                dep_id,
                range,
                side,
                mandatory,
                dep_type.as_deref(),
                is_neoforge,
                loader_kind,
                probe,
            );
        }
    }
}

fn apply_toml_mod_version(ver: &str, probe: &mut JarProbe) {
    let trimmed = ver.trim();
    if trimmed == "${file.jarVersion}" {
        if let Some(mf_ver) = probe.manifest_value("Implementation-Version") {
            probe.version = Some(mf_ver.to_owned());
        }
    } else if !trimmed.is_empty() && probe.version.is_none() {
        probe.version = Some(trimmed.to_owned());
    }
}

#[allow(clippy::too_many_arguments)]
fn record_mods_toml_dep(
    dep_id: &str,
    range: Option<String>,
    side: Option<String>,
    mandatory: bool,
    dep_type: Option<&str>,
    is_neoforge: bool,
    loader_kind: &str,
    probe: &mut JarProbe,
) {
    if dep_id.eq_ignore_ascii_case("neoforge") && !is_neoforge {
        if probe.loader.as_deref() == Some("forge") {
            probe.loader = Some("neoforge".to_owned());
        }
        push_unique_lower(&mut probe.loader_ids, "neoforge");
    }
    if dep_id.eq_ignore_ascii_case("minecraft") {
        if let Some(r) = range
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.contains("${"))
        {
            probe
                .loader_minecraft_ranges
                .entry(loader_kind.to_owned())
                .or_insert_with(|| r.to_owned());
            if probe.minecraft_range.is_none() {
                probe.minecraft_range = Some(r.to_owned());
            }
        }
        return;
    }
    if dep_id.eq_ignore_ascii_case("java") {
        if let Some(r) = &range
            && let Some(parsed) = JavaVersionSet::parse_spec(r)
        {
            probe
                .loader_java_ranges
                .entry(loader_kind.to_owned())
                .or_insert_with(|| parsed.clone());
            if probe.java_range.is_none() {
                probe.java_range = Some(parsed);
            }
        }
        return;
    }
    if dep_type == Some("incompatible") {
        probe.breaks.push(JarDependency {
            id: dep_id.to_owned(),
            range,
            side,
            optional: false,
            source_loader: Some(loader_kind.to_owned()),
        });
        return;
    }
    let item = JarDependency {
        id: dep_id.to_owned(),
        range,
        side,
        optional: !mandatory,
        source_loader: Some(loader_kind.to_owned()),
    };
    if mandatory && dep_type != Some("discouraged") {
        probe.depends.push(item);
    } else {
        probe.optional_depends.push(item);
    }
}

#[derive(Default)]
struct FallbackTomlDep {
    mod_id: Option<String>,
    version_range: Option<String>,
    side: Option<String>,
    dep_type: Option<String>,
    mandatory: Option<bool>,
}

fn flush_fallback_dep(
    dep: &mut Option<FallbackTomlDep>,
    is_neoforge: bool,
    loader_kind: &str,
    probe: &mut JarProbe,
) {
    let Some(entry) = dep.take() else {
        return;
    };
    let Some(dep_id) = entry.mod_id.filter(|s| !s.is_empty()) else {
        return;
    };
    let dep_type = entry.dep_type.map(|s| s.to_ascii_lowercase());
    let mandatory = if let Some(kind) = dep_type.as_deref() {
        kind == "required"
    } else {
        entry.mandatory.unwrap_or(is_neoforge)
    };
    record_mods_toml_dep(
        &dep_id,
        entry.version_range.filter(|s| !s.is_empty()),
        entry.side.map(|s| s.to_ascii_lowercase()),
        mandatory,
        dep_type.as_deref(),
        is_neoforge,
        loader_kind,
        probe,
    );
}

/// 当开发者手写了重复键、非标准转义等导致严格 TOML 解析失败时，按节与键值对宽容抢救关键元数据。
fn fallback_parse_mods_toml(
    text: &str,
    is_neoforge: bool,
    loader_kind: &str,
    probe: &mut JarProbe,
) {
    #[derive(Copy, Clone, PartialEq, Eq)]
    enum Section {
        Top,
        Mod(usize),
        Dependency,
        Other,
    }
    let mut section = Section::Top;
    let mut mods_count = 0usize;
    let mut cur_dep: Option<FallbackTomlDep> = None;

    for raw_line in text.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            flush_fallback_dep(&mut cur_dep, is_neoforge, loader_kind, probe);
            let header = line.trim_matches(['[', ']', ' ', '\t']);
            if header == "mods" {
                mods_count += 1;
                section = Section::Mod(mods_count);
            } else if header.starts_with("dependencies") {
                section = Section::Dependency;
                cur_dep = Some(FallbackTomlDep::default());
            } else {
                section = Section::Other;
            }
            continue;
        }
        let Some((key, val)) = parse_toml_kv(line) else {
            continue;
        };
        match section {
            Section::Top => {
                if key == "modLoader" && val.eq_ignore_ascii_case("kotlinforforge") {
                    push_unique_lower(&mut probe.loader_ids, "forge");
                }
            }
            Section::Mod(1) => match key {
                "modId" if probe.mod_id.is_none() => {
                    if !val.is_empty() {
                        probe.mod_id = Some(val);
                    }
                }
                "displayName" if probe.name.is_none() => {
                    if !val.is_empty() {
                        probe.name = Some(val);
                    }
                }
                "version" => apply_toml_mod_version(&val, probe),
                "logoFile" if !val.is_empty() => {
                    probe
                        .icon_paths
                        .entry(loader_kind.to_owned())
                        .or_insert(val);
                }
                "description" if probe.description.is_none() && !val.is_empty() => {
                    probe.description = Some(val);
                }
                "authors" if probe.authors.is_empty() && !val.is_empty() => {
                    probe.authors = val
                        .split(',')
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect();
                }
                _ => {}
            },
            Section::Mod(_) => {
                if key == "modId"
                    && !val.is_empty()
                    && !probe
                        .embedded_ids
                        .iter()
                        .any(|e| e.eq_ignore_ascii_case(&val))
                {
                    probe.embedded_ids.push(val);
                }
            }
            Section::Dependency => {
                let d = cur_dep.get_or_insert_with(FallbackTomlDep::default);
                match key {
                    "modId" => d.mod_id = Some(val),
                    "versionRange" => d.version_range = Some(val),
                    "side" => d.side = Some(val),
                    "type" => d.dep_type = Some(val),
                    "mandatory" => d.mandatory = val.parse::<bool>().ok(),
                    _ => {}
                }
            }
            Section::Other => {}
        }
    }
    flush_fallback_dep(&mut cur_dep, is_neoforge, loader_kind, probe);
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        match in_quote {
            Some(q) => {
                if escaped {
                    escaped = false;
                } else if q == '"' && ch == '\\' {
                    escaped = true;
                } else if ch == q {
                    in_quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => in_quote = Some(ch),
                '#' => return &line[..idx],
                _ => {}
            },
        }
    }
    line
}

fn parse_toml_kv(line: &str) -> Option<(&str, String)> {
    let (raw_key, raw_val) = line.split_once('=')?;
    let key = raw_key.trim().trim_matches(['"', '\'']);
    let val_trimmed = raw_val.trim();
    if val_trimmed.is_empty() || key.is_empty() {
        return None;
    }
    let val = if let Some(inner) = val_trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
    {
        inner.replace("\\\"", "\"").replace("\\\\", "\\")
    } else if let Some(inner) = val_trimmed
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
    {
        inner.to_owned()
    } else {
        val_trimmed.to_owned()
    };
    Some((key, val.trim().to_owned()))
}

pub(super) fn parse_fabric_mod_json(
    bytes: &[u8],
    probe: &mut JarProbe,
    nested_paths: &mut Vec<String>,
) {
    let Some(root) = parse_lenient_json_bom(bytes) else {
        return;
    };
    if probe.loader.is_none() {
        probe.loader = Some("fabric".to_owned());
    }
    push_unique_lower(&mut probe.loader_ids, "fabric");

    let icon = match &root["icon"] {
        JsonValue::String(path) => Some(path.clone()),
        JsonValue::Object(sizes) => sizes
            .iter()
            .max_by_key(|(size, _)| size.parse::<u32>().unwrap_or(0))
            .and_then(|(_, path)| path.as_str().map(str::to_owned)),
        _ => None,
    };
    if let Some(icon) = icon {
        probe.icon_paths.entry("fabric".to_owned()).or_insert(icon);
    }

    if probe.mod_id.is_none() {
        probe.mod_id = json_str(&root, "id");
    }
    if probe.name.is_none() {
        probe.name = json_str(&root, "name");
    }
    if probe.version.is_none() {
        probe.version = json_str(&root, "version");
    }
    if probe.description.is_none() {
        probe.description = json_str(&root, "description");
    }
    if probe.environment.is_none() {
        probe.environment = json_str(&root, "environment");
    }
    if probe.authors.is_empty()
        && let Some(arr) = root.get("authors").and_then(|v| v.as_array())
    {
        for a in arr {
            if let Some(s) = a.as_str() {
                probe.authors.push(s.to_owned());
            } else if let Some(s) = a.get("name").and_then(|v| v.as_str()) {
                probe.authors.push(s.to_owned());
            }
        }
    }
    if let Some(provides) = root.get("provides").and_then(|v| v.as_array()) {
        for p in provides.iter().filter_map(|v| v.as_str()) {
            if !probe.provides.iter().any(|x| x == p) {
                probe.provides.push(p.to_owned());
            }
        }
    }
    if let Some(mixins) = root.get("mixins").and_then(|v| v.as_array()) {
        for m in mixins {
            let cfg = m
                .as_str()
                .or_else(|| m.get("config").and_then(|v| v.as_str()));
            if let Some(c) = cfg {
                probe.has_mixin_config = true;
                if !probe.mixin_configs.iter().any(|x| x == c) {
                    probe.mixin_configs.push(c.to_owned());
                }
            }
        }
    }
    if let Some(jars) = root.get("jars").and_then(|v| v.as_array()) {
        for j in jars {
            if let Some(file) = j.get("file").and_then(|v| v.as_str()) {
                nested_paths.push(file.to_owned());
            }
        }
    }
    if has_library_badge(&root["custom"]["modmenu"]["badges"]) {
        probe.is_language_provider_or_library = true;
    }

    collect_fabric_dep_map(&root, "depends", false, false, probe);
    collect_fabric_dep_map(&root, "recommends", true, false, probe);
    collect_fabric_dep_map(&root, "suggests", true, false, probe);
    collect_fabric_dep_map(&root, "breaks", false, true, probe);
    collect_fabric_dep_map(&root, "conflicts", false, true, probe);
}

fn collect_fabric_dep_map(
    root: &JsonValue,
    field: &str,
    optional: bool,
    is_break: bool,
    probe: &mut JarProbe,
) {
    let Some(map) = root.get(field).and_then(|v| v.as_object()) else {
        return;
    };
    for (dep_id, val) in map {
        let range = json_range_string(val);
        if !optional && !is_break && dep_id.eq_ignore_ascii_case("minecraft") {
            if let Some(r) = range
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.contains("${"))
            {
                probe
                    .loader_minecraft_ranges
                    .entry("fabric".to_owned())
                    .or_insert_with(|| r.to_owned());
                if probe.minecraft_range.is_none() {
                    probe.minecraft_range = Some(r.to_owned());
                }
            }
            continue;
        }
        if !optional && !is_break && dep_id.eq_ignore_ascii_case("java") {
            if let Some(parsed) = JavaVersionSet::parse_fabric_json(val) {
                probe
                    .loader_java_ranges
                    .entry("fabric".to_owned())
                    .or_insert_with(|| parsed.clone());
                if probe.java_range.is_none() {
                    probe.java_range = Some(parsed);
                }
            }
            continue;
        }
        let item = JarDependency {
            id: dep_id.clone(),
            range,
            side: None,
            optional,
            source_loader: Some("fabric".to_owned()),
        };
        if is_break {
            probe.breaks.push(item);
        } else if optional {
            probe.optional_depends.push(item);
        } else {
            probe.depends.push(item);
        }
    }
}

pub(super) fn parse_quilt_mod_json(
    bytes: &[u8],
    probe: &mut JarProbe,
    nested_paths: &mut Vec<String>,
) {
    let Some(root) = parse_lenient_json_bom(bytes) else {
        return;
    };
    let Some(ql) = root.get("quilt_loader") else {
        return;
    };
    if has_library_badge(&root["modmenu"]["badges"])
        || has_library_badge(&ql["metadata"]["modmenu"]["badges"])
    {
        probe.is_language_provider_or_library = true;
    }
    if probe.loader.is_none() {
        probe.loader = Some("quilt".to_owned());
    }
    push_unique_lower(&mut probe.loader_ids, "quilt");
    if let Some(icon) = ql["metadata"]["icon"].as_str() {
        probe
            .icon_paths
            .entry("quilt".to_owned())
            .or_insert_with(|| icon.to_owned());
    }
    if probe.mod_id.is_none() {
        probe.mod_id = json_str(ql, "id");
    }
    if let Some(provides) = ql.get("provides").and_then(|v| v.as_array()) {
        for entry in provides {
            let raw = entry
                .as_str()
                .or_else(|| entry.get("id").and_then(|v| v.as_str()));
            if let Some(id) = raw.map(str::trim).filter(|s| !s.is_empty())
                && !probe.provides.iter().any(|x| x == id)
            {
                probe.provides.push(id.to_owned());
            }
        }
    }
    if probe.version.is_none() {
        probe.version = json_str(ql, "version");
    }
    if let Some(meta) = ql.get("metadata") {
        if probe.name.is_none() {
            probe.name = json_str(meta, "name");
        }
        if probe.description.is_none() {
            probe.description = json_str(meta, "description");
        }
    }
    if let Some(jars) = ql.get("jars").and_then(|v| v.as_array()) {
        for j in jars {
            if let Some(file) = j.as_str() {
                nested_paths.push(file.to_owned());
            }
        }
    }
    if let Some(deps) = ql.get("depends").and_then(|v| v.as_array()) {
        for d in deps {
            let Some(id) = d.as_str().or_else(|| d.get("id").and_then(|v| v.as_str())) else {
                continue;
            };
            let range = d.get("versions").and_then(json_range_string);
            let optional = d.get("optional").and_then(|v| v.as_bool()).unwrap_or(false);
            if id.eq_ignore_ascii_case("minecraft") && !optional {
                if let Some(r) = range
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.contains("${"))
                {
                    probe
                        .loader_minecraft_ranges
                        .entry("quilt".to_owned())
                        .or_insert_with(|| r.to_owned());
                    if probe.minecraft_range.is_none() {
                        probe.minecraft_range = Some(r.to_owned());
                    }
                }
                continue;
            }
            if id.eq_ignore_ascii_case("java") && !optional {
                if let Some(r) = &range
                    && let Some(parsed) = JavaVersionSet::parse_spec(r)
                {
                    probe
                        .loader_java_ranges
                        .entry("quilt".to_owned())
                        .or_insert_with(|| parsed.clone());
                    if probe.java_range.is_none() {
                        probe.java_range = Some(parsed);
                    }
                }
                continue;
            }
            let item = JarDependency {
                id: id.to_owned(),
                range,
                side: None,
                optional,
                source_loader: Some("quilt".to_owned()),
            };
            if optional {
                probe.optional_depends.push(item);
            } else {
                probe.depends.push(item);
            }
        }
    }
    if let Some(breaks) = ql.get("breaks").and_then(|v| v.as_array()) {
        for b in breaks {
            if let Some(id) = b.as_str().or_else(|| b.get("id").and_then(|v| v.as_str())) {
                let range = b.get("versions").and_then(json_range_string);
                probe.breaks.push(JarDependency {
                    id: id.to_owned(),
                    range,
                    side: None,
                    optional: false,
                    source_loader: Some("quilt".to_owned()),
                });
            }
        }
    }
    if let Some(mixin) = root.get("mixin") {
        let items: Vec<&str> = match mixin {
            JsonValue::String(s) => vec![s.as_str()],
            JsonValue::Array(arr) => arr.iter().filter_map(|v| v.as_str()).collect(),
            _ => Vec::new(),
        };
        for c in items {
            probe.has_mixin_config = true;
            if !probe.mixin_configs.iter().any(|x| x == c) {
                probe.mixin_configs.push(c.to_owned());
            }
        }
    }
}

pub(super) fn parse_litemod_json(bytes: &[u8], probe: &mut JarProbe) {
    let Some(root) = parse_lenient_json_bom(bytes) else {
        return;
    };
    if probe.loader.is_none() {
        probe.loader = Some("liteloader".to_owned());
    }
    push_unique_lower(&mut probe.loader_ids, "liteloader");
    if probe.mod_id.is_none() {
        probe.mod_id = json_str(&root, "name");
    }
    if probe.name.is_none() {
        probe.name = json_str(&root, "displayName").or_else(|| json_str(&root, "name"));
    }
    if probe.version.is_none() {
        probe.version = json_str(&root, "version");
    }
    if probe.description.is_none() {
        probe.description = json_str(&root, "description");
    }
    if let Some(mc) = json_str(&root, "mcversion") {
        let trimmed = mc.trim();
        if !trimmed.is_empty() && !trimmed.contains("${") {
            probe
                .loader_minecraft_ranges
                .entry("liteloader".to_owned())
                .or_insert_with(|| trimmed.to_owned());
            if probe.minecraft_range.is_none() {
                probe.minecraft_range = Some(trimmed.to_owned());
            }
        }
    }
    if probe.authors.is_empty()
        && let Some(author) = json_str(&root, "author")
    {
        probe.authors.push(author);
    }
    if let Some(configs) = root.get("mixinConfigs").and_then(|v| v.as_array()) {
        for c in configs.iter().filter_map(|v| v.as_str()) {
            probe.has_mixin_config = true;
            if !probe.mixin_configs.iter().any(|x| x == c) {
                probe.mixin_configs.push(c.to_owned());
            }
        }
    }
}

pub(super) fn parse_mcmod_info(bytes: &[u8], probe: &mut JarProbe) {
    let Some(root) = parse_lenient_json_bom(bytes) else {
        return;
    };
    let entry = if let Some(arr) = root.as_array() {
        arr.first()
    } else {
        root.get("modList")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
    };
    let Some(entry) = entry else {
        return;
    };

    probe.has_mcmod_info = true;
    if probe.loader.is_none() {
        probe.loader = Some("forge".to_owned());
    }
    push_unique_lower(&mut probe.loader_ids, "forge");

    if let Some(logo) = json_str(entry, "logoFile").filter(|s| !s.is_empty()) {
        probe.icon_paths.entry("mcmod".to_owned()).or_insert(logo);
    }
    if probe.mod_id.is_none() {
        probe.mod_id = json_str(entry, "modid");
    }
    if probe.name.is_none() {
        probe.name = json_str(entry, "name");
    }
    if probe.version.is_none() {
        probe.version = json_str(entry, "version");
    }
    if probe.description.is_none() {
        probe.description = json_str(entry, "description");
    }
    if let Some(mc) = json_str(entry, "mcversion") {
        let trimmed = mc.trim();
        if !trimmed.is_empty() && !trimmed.contains("${") {
            probe
                .loader_minecraft_ranges
                .entry("forge_legacy".to_owned())
                .or_insert_with(|| trimmed.to_owned());
            if probe.minecraft_range.is_none() {
                probe.minecraft_range = Some(trimmed.to_owned());
            }
        }
    }
    if probe.authors.is_empty()
        && let Some(arr) = entry
            .get("authorList")
            .or_else(|| entry.get("authors"))
            .and_then(|v| v.as_array())
    {
        probe.authors = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
    }
    for key in ["requiredMods", "dependencies"] {
        if let Some(arr) = entry.get(key).and_then(|v| v.as_array()) {
            for dep in arr.iter().filter_map(|v| v.as_str()) {
                let (id, range) = match dep.split_once('@') {
                    Some((id, r)) => (id.trim(), Some(r.trim().to_owned())),
                    None => (dep.trim(), None),
                };
                if id.is_empty()
                    || id.eq_ignore_ascii_case("forge")
                    || id.eq_ignore_ascii_case("minecraft")
                {
                    continue;
                }
                let optional = key == "dependencies";
                if id.eq_ignore_ascii_case("java") && !optional {
                    if let Some(r) = &range
                        && let Some(parsed) = JavaVersionSet::parse_spec(r)
                    {
                        probe
                            .loader_java_ranges
                            .entry("forge_legacy".to_owned())
                            .or_insert_with(|| parsed.clone());
                        if probe.java_range.is_none() {
                            probe.java_range = Some(parsed);
                        }
                    }
                    continue;
                }
                let item = JarDependency {
                    id: id.to_owned(),
                    range,
                    side: None,
                    optional,
                    source_loader: Some("forge_legacy".to_owned()),
                };
                if optional {
                    if !probe.depends.iter().any(|d| d.id == id)
                        && !probe.optional_depends.iter().any(|d| d.id == id)
                    {
                        probe.optional_depends.push(item);
                    }
                } else if !probe.depends.iter().any(|d| d.id == id) {
                    probe.depends.push(item);
                }
            }
        }
    }
}

pub(super) fn finalize_fallbacks(probe: &mut JarProbe) {
    if probe.is_optifine {
        if probe.mod_id.is_none() {
            probe.mod_id = Some("optifine".to_owned());
        }
        if probe.name.is_none() {
            probe.name = Some("OptiFine".to_owned());
        }
        if probe.version.is_none() {
            probe.version = probe
                .manifest_value("OptiFine-Version")
                .or_else(|| probe.manifest_value("Bundle-Version"))
                .or_else(|| probe.manifest_value("Version"))
                .map(str::to_owned);
        }
        if probe.loader.is_none() {
            probe.loader = Some("optifine".to_owned());
        }
        push_unique_lower(&mut probe.loader_ids, "optifine");
    }

    if probe.mod_id.is_none() && probe.is_language_provider_or_library {
        if let Some(first_sub) = probe.embedded_probes.iter().find_map(|s| s.mod_id.as_ref()) {
            probe.mod_id = Some(first_sub.clone());
        } else if let Some(amn) = &probe.automatic_module_name {
            probe.mod_id = Some(amn.clone());
        } else if let Some(first_emb) = probe.embedded_ids.first() {
            probe.mod_id = Some(first_emb.clone());
        }
    }

    if probe.loader.is_none() && probe.is_language_provider_or_library {
        probe.loader = Some("library".to_owned());
    }

    if probe.name.is_none() {
        probe.name = probe.mod_id.clone();
    }
}

fn parse_lenient_json_bom(bytes: &[u8]) -> Option<JsonValue> {
    parse_lenient_json(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes))
}

fn json_str(obj: &JsonValue, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn json_range_string(val: &JsonValue) -> Option<String> {
    match val {
        JsonValue::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
        JsonValue::Array(arr) => {
            let parts: Vec<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_owned()))
                .filter(|s| !s.is_empty())
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join(" || "))
            }
        }
        _ => None,
    }
}

fn has_library_badge(val: &JsonValue) -> bool {
    val.as_array().is_some_and(|arr| {
        arr.iter()
            .filter_map(|v| v.as_str())
            .any(|b| b.trim().eq_ignore_ascii_case("library"))
    })
}

pub(super) fn push_unique_lower(list: &mut Vec<String>, item: &str) {
    let lower = item.to_ascii_lowercase();
    if !list.iter().any(|x| x == &lower) {
        list.push(lower);
    }
}
