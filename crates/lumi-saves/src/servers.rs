//! 多人游戏的服务器列表：实例目录下的 `servers.dat`（不压缩的 NBT）。
//!
//! 资源中心「加入服务器」时往里加一条，游戏里的「多人游戏」就能看到。
//! 读不懂的文件（坏了、里面有我们没保留内容的数组）一律报错、不覆盖，免得把玩家自己加的服务器弄丢。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::nbt::{self, NbtError, Value};
use lumi_foundation::fs::{AtomicWriteError, UnsafePath, safe_join, write_atomic};
use serde::{Deserialize, Serialize};

const FILE: &str = "servers.dat";
/// 服务器名最长多少个字（游戏里显示不下太长的）
const MAX_NAME: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerEntry {
    pub name: String,
    pub address: String,
}

/// 服务器资源包策略（对应 `servers.dat` 中的 `acceptTextures` NBT 字节标签）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum ResourcePackPolicy {
    /// 询问（不写 `acceptTextures` 标签）
    Prompt,
    /// 启用（`acceptTextures = 1`）
    Enabled,
    /// 禁用（`acceptTextures = 0`）
    Disabled,
}

#[derive(Debug, thiserror::Error)]
pub enum ServersError {
    #[error("服务器名称不能为空")]
    EmptyName,
    #[error("服务器地址不对：{0}")]
    BadAddress(String),
    #[error("列表中已经存在相同的服务器地址：{0}")]
    DuplicateAddress(String),
    #[error("找不到服务器条目：{0}")]
    NotFound(String),
    #[error("服务器列表路径不安全")]
    UnsafePath(#[from] UnsafePath),
    #[error("读服务器列表失败")]
    Read(#[source] std::io::Error),
    #[error("服务器列表文件读不懂，没有改动它")]
    Corrupt(#[source] NbtError),
    #[error("保存服务器列表失败")]
    Write(#[from] AtomicWriteError),
}

fn path_of(instance_dir: &Path) -> Result<PathBuf, ServersError> {
    Ok(safe_join(instance_dir, FILE)?)
}

/// 地址只认主机名 / IP 加可选端口：字母数字和 `.-_:[]`，不超过 255 个字符且至少含一个字母或数字
fn valid_address(address: &str) -> bool {
    !address.is_empty()
        && address.len() <= 255
        && !address.contains("..")
        && address.bytes().any(|b| b.is_ascii_alphanumeric())
        && address
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_:[]".contains(&b))
}

fn validate_name(name: &str) -> Result<String, ServersError> {
    let clean: String = name.trim().chars().take(MAX_NAME).collect();
    if clean.is_empty() {
        return Err(ServersError::EmptyName);
    }
    Ok(clean)
}

fn apply_resource_pack(map: &mut BTreeMap<String, Value>, policy: ResourcePackPolicy) {
    match policy {
        ResourcePackPolicy::Prompt => {
            map.remove("acceptTextures");
        }
        ResourcePackPolicy::Enabled => {
            map.insert("acceptTextures".to_owned(), Value::Byte(1));
        }
        ResourcePackPolicy::Disabled => {
            map.insert("acceptTextures".to_owned(), Value::Byte(0));
        }
    }
}

/// 解析服务器条目的 `acceptTextures` 标签为资源包策略。
pub fn resource_pack_policy(entry: &Value) -> ResourcePackPolicy {
    match entry.get("acceptTextures").and_then(Value::as_i64) {
        Some(1) => ResourcePackPolicy::Enabled,
        Some(0) => ResourcePackPolicy::Disabled,
        _ => ResourcePackPolicy::Prompt,
    }
}

/// 归一化服务器地址（去首尾空白 + ASCII 小写），用于去重与比较。
pub fn normalize_address(address: &str) -> String {
    address.trim().to_ascii_lowercase()
}

fn same_address(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// 读出整个文件的根标签；没有文件时是一个空的根
fn read_root(path: &Path) -> Result<BTreeMap<String, Value>, ServersError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(ServersError::Read(error)),
    };
    match nbt::parse(&bytes).map_err(ServersError::Corrupt)? {
        Value::Compound(map) => Ok(map),
        _ => Err(ServersError::Corrupt(NbtError::NotCompound)),
    }
}

/// 列表里的服务器（读不懂时返回空，只用来显示；跳过空白地址）
pub fn list(instance_dir: &Path) -> Vec<ServerEntry> {
    let Ok(path) = path_of(instance_dir) else {
        return Vec::new();
    };
    let Ok(root) = read_root(&path) else {
        return Vec::new();
    };
    let Some(Value::List(items)) = root.get("servers") else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let address = item.get("ip")?.as_str()?.trim();
            if address.is_empty() {
                return None;
            }
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(address)
                .to_owned();
            Some(ServerEntry {
                name,
                address: address.to_owned(),
            })
        })
        .collect()
}

/// 列出实例里的服务器并按地址去重（保留首次出现的顺序）。
pub fn list_unique(instance_dir: &Path) -> Vec<ServerEntry> {
    let mut seen = std::collections::HashSet::new();
    list(instance_dir)
        .into_iter()
        .filter(|entry| seen.insert(normalize_address(&entry.address)))
        .collect()
}

/// 加一个服务器到列表最前面；同一个地址已经在里面就不重复加，返回 `false`。
pub fn add(instance_dir: &Path, name: &str, address: &str) -> Result<bool, ServersError> {
    let address = address.trim();
    if !valid_address(address) {
        return Err(ServersError::BadAddress(address.to_owned()));
    }
    let name: String = name.trim().chars().take(MAX_NAME).collect();
    let path = path_of(instance_dir)?;
    let mut root = read_root(&path)?;
    let mut servers = match root.remove("servers") {
        Some(Value::List(items)) => items,
        None => Vec::new(),
        Some(_) => return Err(ServersError::Corrupt(NbtError::NotCompound)),
    };
    let exists = servers.iter().any(|item| {
        item.get("ip")
            .and_then(Value::as_str)
            .is_some_and(|ip| same_address(ip, address))
    });
    if exists {
        return Ok(false);
    }
    let mut entry = BTreeMap::new();
    entry.insert(
        "name".to_owned(),
        Value::String(if name.is_empty() {
            address.to_owned()
        } else {
            name
        }),
    );
    entry.insert("ip".to_owned(), Value::String(address.to_owned()));
    servers.insert(0, Value::Compound(entry));
    root.insert("servers".to_owned(), Value::List(servers));
    let bytes = nbt::write(&Value::Compound(root)).map_err(ServersError::Corrupt)?;
    write_atomic(&path, &bytes)?;
    Ok(true)
}

/// 读取一个 `servers.dat` 文件里的完整 NBT 条目列表；文件不存在返回空列表。
fn read_raw_entries(path: &Path) -> Result<(BTreeMap<String, Value>, Vec<Value>), ServersError> {
    let mut root = read_root(path)?;
    let servers = match root.remove("servers") {
        Some(Value::List(items)) => items,
        None => Vec::new(),
        Some(_) => return Err(ServersError::Corrupt(NbtError::NotCompound)),
    };
    Ok((root, servers))
}

fn entry_ip(value: &Value) -> Option<&str> {
    value.get("ip").and_then(Value::as_str).map(str::trim)
}

/// 把 `from` 中的服务器条目按地址无损去重合并进 `to`（完整保留图标与原生 NBT 字段）。
/// 返回新增写入到 `to` 的条目数；`from` 不存在时返回 0。
pub fn merge_files(from: &Path, to: &Path) -> Result<usize, ServersError> {
    if !from.is_file() {
        return Ok(0);
    }
    let (_, from_entries) = read_raw_entries(from)?;
    if from_entries.is_empty() {
        return Ok(0);
    }
    let (mut to_root, mut to_entries) = read_raw_entries(to)?;
    let mut added = 0usize;
    for entry in from_entries {
        let Some(ip) = entry_ip(&entry) else {
            continue;
        };
        if ip.is_empty() {
            continue;
        }
        let exists = to_entries
            .iter()
            .filter_map(entry_ip)
            .any(|existing| same_address(existing, ip));
        if !exists {
            to_entries.push(entry);
            added += 1;
        }
    }
    if added == 0 {
        return Ok(0);
    }
    to_root.insert("servers".to_owned(), Value::List(to_entries));
    let bytes = nbt::write(&Value::Compound(to_root)).map_err(ServersError::Corrupt)?;
    write_atomic(to, &bytes)?;
    Ok(added)
}

/// 校验 `from` 为合法 NBT 后完整覆盖写入 `to`，返回条目数。
pub fn overwrite_file(from: &Path, to: &Path) -> Result<usize, ServersError> {
    if !from.is_file() {
        return Ok(0);
    }
    let (mut root, entries) = read_raw_entries(from)?;
    let count = entries.len();
    root.insert("servers".to_owned(), Value::List(entries));
    let bytes = nbt::write(&Value::Compound(root)).map_err(ServersError::Corrupt)?;
    write_atomic(to, &bytes)?;
    Ok(count)
}

/// 统计 `from` 中有多少个服务器地址在 `to` 中缺失（只读，供同步差异预览）。
pub fn diff_missing_count(from: &Path, to: &Path) -> usize {
    let Ok((_, from_entries)) = read_raw_entries(from) else {
        return 0;
    };
    let Ok((_, to_entries)) = read_raw_entries(to) else {
        return 0;
    };
    from_entries
        .iter()
        .filter_map(entry_ip)
        .filter(|ip| !ip.is_empty())
        .filter(|ip| {
            !to_entries
                .iter()
                .filter_map(entry_ip)
                .any(|existing| same_address(existing, ip))
        })
        .count()
}

/// 统计一个 `servers.dat` 文件里的服务器数量（读不懂或不存在时返回 0）。
pub fn count_file(path: &Path) -> usize {
    read_raw_entries(path)
        .map(|(_, entries)| entries.len())
        .unwrap_or(0)
}

/// 读取指定 `servers.dat` 文件里的服务器条目（供共享同步库可视化管理使用）。
pub fn list_file(path: &Path) -> Vec<ServerEntry> {
    let Ok((_, items)) = read_raw_entries(path) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let address = item.get("ip")?.as_str()?.to_owned();
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&address)
                .to_owned();
            Some(ServerEntry { name, address })
        })
        .collect()
}

/// 向指定 `servers.dat` 文件新增一条服务器（同地址不重复添加）。
pub fn add_to_file(path: &Path, name: &str, address: &str) -> Result<bool, ServersError> {
    let address = address.trim();
    if !valid_address(address) {
        return Err(ServersError::BadAddress(address.to_owned()));
    }
    let name: String = name.trim().chars().take(MAX_NAME).collect();
    let (mut root, mut servers) = read_raw_entries(path)?;
    let exists = servers
        .iter()
        .filter_map(entry_ip)
        .any(|ip| same_address(ip, address));
    if exists {
        return Ok(false);
    }
    let mut entry = BTreeMap::new();
    entry.insert(
        "name".to_owned(),
        Value::String(if name.is_empty() {
            address.to_owned()
        } else {
            name
        }),
    );
    entry.insert("ip".to_owned(), Value::String(address.to_owned()));
    servers.push(Value::Compound(entry));
    root.insert("servers".to_owned(), Value::List(servers));
    let bytes = nbt::write(&Value::Compound(root)).map_err(ServersError::Corrupt)?;
    write_atomic(path, &bytes)?;
    Ok(true)
}

/// 从指定 `servers.dat` 文件删除匹配地址的服务器，返回是否删除了条目。
pub fn remove_from_file(path: &Path, address: &str) -> Result<bool, ServersError> {
    if !path.is_file() {
        return Ok(false);
    }
    let (mut root, mut servers) = read_raw_entries(path)?;
    let before = servers.len();
    servers.retain(|item| !entry_ip(item).is_some_and(|ip| same_address(ip, address)));
    if servers.len() == before {
        return Ok(false);
    }
    root.insert("servers".to_owned(), Value::List(servers));
    let bytes = nbt::write(&Value::Compound(root)).map_err(ServersError::Corrupt)?;
    write_atomic(path, &bytes)?;
    Ok(true)
}

/// 严格校验非空名称与合法地址后新增到实例列表最前面；地址重复时返回 [`ServersError::DuplicateAddress`]。
pub fn add_checked(instance_dir: &Path, name: &str, address: &str) -> Result<(), ServersError> {
    let clean_name = validate_name(name)?;
    let address = address.trim();
    if !valid_address(address) {
        return Err(ServersError::BadAddress(address.to_owned()));
    }
    let path = path_of(instance_dir)?;
    let (mut root, mut servers) = read_raw_entries(&path)?;
    let exists = servers
        .iter()
        .filter_map(entry_ip)
        .any(|ip| same_address(ip, address));
    if exists {
        return Err(ServersError::DuplicateAddress(address.to_owned()));
    }
    let mut entry = BTreeMap::new();
    entry.insert("name".to_owned(), Value::String(clean_name));
    entry.insert("ip".to_owned(), Value::String(address.to_owned()));
    servers.insert(0, Value::Compound(entry));
    root.insert("servers".to_owned(), Value::List(servers));
    let bytes = nbt::write(&Value::Compound(root)).map_err(ServersError::Corrupt)?;
    write_atomic(&path, &bytes)?;
    Ok(())
}

fn apply_entry_update(
    servers: &mut [Value],
    target_idx: usize,
    name: String,
    new_address: &str,
    resource_pack: Option<ResourcePackPolicy>,
) -> Result<(), ServersError> {
    let duplicate = servers.iter().enumerate().any(|(idx, item)| {
        idx != target_idx && entry_ip(item).is_some_and(|ip| same_address(ip, new_address))
    });
    if duplicate {
        return Err(ServersError::DuplicateAddress(new_address.to_owned()));
    }
    match servers.get_mut(target_idx) {
        Some(Value::Compound(map)) => {
            map.insert("name".to_owned(), Value::String(name));
            map.insert("ip".to_owned(), Value::String(new_address.to_owned()));
            if let Some(policy) = resource_pack {
                apply_resource_pack(map, policy);
            }
            Ok(())
        }
        Some(_) => Err(ServersError::Corrupt(NbtError::NotCompound)),
        None => Err(ServersError::NotFound(target_idx.to_string())),
    }
}

/// 按原地址修改指定 `servers.dat` 中的已有服务器条目，完整保留图标与其他 NBT 标签。
/// `resource_pack` 为 `None` 时保留原有 `acceptTextures` 标签不变。
pub fn update_in_file(
    path: &Path,
    old_address: &str,
    name: &str,
    new_address: &str,
    resource_pack: Option<ResourcePackPolicy>,
) -> Result<(), ServersError> {
    let clean_name = validate_name(name)?;
    let new_address = new_address.trim();
    if !valid_address(new_address) {
        return Err(ServersError::BadAddress(new_address.to_owned()));
    }
    let old_trimmed = old_address.trim();
    if old_trimmed.is_empty() {
        return Err(ServersError::NotFound(String::new()));
    }
    let (mut root, mut servers) = read_raw_entries(path)?;
    let target_idx = servers
        .iter()
        .position(|item| entry_ip(item).is_some_and(|ip| same_address(ip, old_trimmed)))
        .ok_or_else(|| ServersError::NotFound(old_trimmed.to_owned()))?;
    apply_entry_update(
        &mut servers,
        target_idx,
        clean_name,
        new_address,
        resource_pack,
    )?;
    root.insert("servers".to_owned(), Value::List(servers));
    let bytes = nbt::write(&Value::Compound(root)).map_err(ServersError::Corrupt)?;
    write_atomic(path, &bytes)?;
    Ok(())
}

/// 按条目下标修改指定 `servers.dat` 中的已有服务器条目，完整保留图标与其他 NBT 标签。
/// `resource_pack` 为 `None` 时保留原有 `acceptTextures` 标签不变。
pub fn update_in_file_at(
    path: &Path,
    index: usize,
    name: &str,
    new_address: &str,
    resource_pack: Option<ResourcePackPolicy>,
) -> Result<(), ServersError> {
    let clean_name = validate_name(name)?;
    let new_address = new_address.trim();
    if !valid_address(new_address) {
        return Err(ServersError::BadAddress(new_address.to_owned()));
    }
    let (mut root, mut servers) = read_raw_entries(path)?;
    if index >= servers.len() {
        return Err(ServersError::NotFound(index.to_string()));
    }
    apply_entry_update(&mut servers, index, clean_name, new_address, resource_pack)?;
    root.insert("servers".to_owned(), Value::List(servers));
    let bytes = nbt::write(&Value::Compound(root)).map_err(ServersError::Corrupt)?;
    write_atomic(path, &bytes)?;
    Ok(())
}

/// 按原地址修改实例 `servers.dat` 中的已有服务器条目。
pub fn update(
    instance_dir: &Path,
    old_address: &str,
    name: &str,
    new_address: &str,
    resource_pack: Option<ResourcePackPolicy>,
) -> Result<(), ServersError> {
    let path = path_of(instance_dir)?;
    update_in_file(&path, old_address, name, new_address, resource_pack)
}

/// 从实例 `servers.dat` 删除匹配地址的服务器，返回是否删除了条目。
pub fn remove(instance_dir: &Path, address: &str) -> Result<bool, ServersError> {
    let path = path_of(instance_dir)?;
    remove_from_file(&path, address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_once_and_keeps_existing_servers() {
        let dir = tempfile::tempdir().unwrap();
        assert!(list(dir.path()).is_empty());
        assert!(add(dir.path(), "老服务器", "old.example.com").unwrap());
        assert!(add(dir.path(), "宝可梦服", "play.example.com:25566").unwrap());
        // 同一个地址（大小写、空格不同）不重复加
        assert!(!add(dir.path(), "别名", " PLAY.example.com:25566 ").unwrap());
        let servers = list(dir.path());
        assert_eq!(
            servers,
            vec![
                ServerEntry {
                    name: "宝可梦服".into(),
                    address: "play.example.com:25566".into()
                },
                ServerEntry {
                    name: "老服务器".into(),
                    address: "old.example.com".into()
                },
            ]
        );
    }

    #[test]
    fn rejects_bad_addresses() {
        let dir = tempfile::tempdir().unwrap();
        for bad in ["", "a b.com", "x.com\nrm", "主机.com"] {
            assert!(matches!(
                add(dir.path(), "x", bad),
                Err(ServersError::BadAddress(_))
            ));
        }
        assert!(!dir.path().join(FILE).exists());
    }

    #[test]
    fn never_overwrites_a_file_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        // 损坏的未知 NBT 标签：绝不覆盖原文件
        std::fs::write(&path, b"\x0a\x00\x00\x7f\x00\x01x").unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(matches!(
            add(dir.path(), "x", "x.com"),
            Err(ServersError::Corrupt(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn preserves_extra_byte_array_tags_losslessly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let original = b"\x0a\x00\x00\x07\x00\x01x\x00\x00\x00\x02\x01\x02\x00";
        std::fs::write(&path, original).unwrap();
        assert!(add(dir.path(), "x", "x.com").unwrap());
        let saved = nbt::parse(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.get("x"), Some(&Value::ByteArray(vec![1, 2])));
    }

    #[test]
    fn list_unique_deduplicates_same_address_case_and_whitespace() {
        let dir = tempfile::tempdir().unwrap();
        let entry = |name: &str, ip: &str| {
            let mut map = BTreeMap::new();
            map.insert("name".to_owned(), Value::String(name.to_owned()));
            map.insert("ip".to_owned(), Value::String(ip.to_owned()));
            Value::Compound(map)
        };
        let mut root = BTreeMap::new();
        root.insert(
            "servers".to_owned(),
            Value::List(vec![
                entry("Minecraft服务器", "play.example.com"),
                entry("Minecraft服务器", " PLAY.EXAMPLE.COM "),
                entry("空地址", "   "),
                entry("二服", "play2.example.com:25566"),
            ]),
        );
        let bytes = nbt::write(&Value::Compound(root)).unwrap();
        std::fs::write(dir.path().join(FILE), bytes).unwrap();

        let unique = list_unique(dir.path());
        assert_eq!(
            unique,
            vec![
                ServerEntry {
                    name: "Minecraft服务器".into(),
                    address: "play.example.com".into(),
                },
                ServerEntry {
                    name: "二服".into(),
                    address: "play2.example.com:25566".into(),
                },
            ]
        );
    }

    #[test]
    fn add_checked_update_and_remove_preserve_extra_nbt_and_policy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);

        // 空名称或非法地址（含路径穿越字符）均拒绝
        assert!(matches!(
            add_checked(dir.path(), "   ", "play.example.com"),
            Err(ServersError::EmptyName)
        ));
        for bad in ["..", "../servers.dat", "foo/bar", ":::"] {
            assert!(matches!(
                add_checked(dir.path(), "测试服", bad),
                Err(ServersError::BadAddress(_))
            ));
        }

        // 构造带有 icon 与 hidden 标签的真实 servers.dat 条目
        let mut entry = BTreeMap::new();
        entry.insert("name".to_owned(), Value::String("原服".to_owned()));
        entry.insert(
            "ip".to_owned(),
            Value::String("alpha.example.com".to_owned()),
        );
        entry.insert(
            "icon".to_owned(),
            Value::String("BASE64_ICON_DATA".to_owned()),
        );
        entry.insert("hidden".to_owned(), Value::Byte(0));
        let mut root = BTreeMap::new();
        root.insert(
            "servers".to_owned(),
            Value::List(vec![Value::Compound(entry)]),
        );
        std::fs::write(&path, nbt::write(&Value::Compound(root)).unwrap()).unwrap();

        // 新增第二条，重复地址返回 DuplicateAddress
        add_checked(dir.path(), "二服", "beta.example.com:25566").unwrap();
        assert!(matches!(
            add_checked(dir.path(), "重复二服", "BETA.EXAMPLE.COM:25566"),
            Err(ServersError::DuplicateAddress(_))
        ));

        // 仅改名称（地址大小写不变）允许，且完整保留 icon 与 hidden
        update(
            dir.path(),
            "ALPHA.EXAMPLE.COM",
            "星光主服",
            "alpha.example.com",
            Some(ResourcePackPolicy::Enabled),
        )
        .unwrap();
        let parsed = nbt::parse(&std::fs::read(&path).unwrap()).unwrap();
        let Value::List(items) = parsed.get("servers").unwrap() else {
            panic!("expected servers list");
        };
        assert_eq!(items.len(), 2);
        let alpha = &items[1];
        assert_eq!(alpha.get("name").and_then(Value::as_str), Some("星光主服"));
        assert_eq!(
            alpha.get("icon").and_then(Value::as_str),
            Some("BASE64_ICON_DATA")
        );
        assert_eq!(alpha.get("hidden"), Some(&Value::Byte(0)));
        assert_eq!(resource_pack_policy(alpha), ResourcePackPolicy::Enabled);

        // 修改为冲突地址必须报错
        assert!(matches!(
            update(
                dir.path(),
                "alpha.example.com",
                "冲突服",
                "beta.example.com:25566",
                None
            ),
            Err(ServersError::DuplicateAddress(_))
        ));

        // 改地址 + 切回 Prompt 策略（移除 acceptTextures），并验证按 index 更新
        update_in_file_at(
            &path,
            1,
            "星光新域",
            "gamma.example.com",
            Some(ResourcePackPolicy::Prompt),
        )
        .unwrap();
        let parsed2 = nbt::parse(&std::fs::read(&path).unwrap()).unwrap();
        let Value::List(items2) = parsed2.get("servers").unwrap() else {
            panic!("expected servers list");
        };
        assert_eq!(
            items2[1].get("ip").and_then(Value::as_str),
            Some("gamma.example.com")
        );
        assert_eq!(items2[1].get("acceptTextures"), None);
        assert_eq!(
            items2[1].get("icon").and_then(Value::as_str),
            Some("BASE64_ICON_DATA")
        );

        // 改 Disabled 策略后应写入 acceptTextures = 0
        update(
            dir.path(),
            "gamma.example.com",
            "星光新域",
            "gamma.example.com",
            Some(ResourcePackPolicy::Disabled),
        )
        .unwrap();
        let parsed3 = nbt::parse(&std::fs::read(&path).unwrap()).unwrap();
        let Value::List(items3) = parsed3.get("servers").unwrap() else {
            panic!("expected servers list");
        };
        assert_eq!(
            resource_pack_policy(&items3[1]),
            ResourcePackPolicy::Disabled
        );

        // 不存在的原地址 / 越界下标返回 NotFound
        assert!(matches!(
            update(
                dir.path(),
                "missing.example.com",
                "x",
                "ok.example.com",
                None
            ),
            Err(ServersError::NotFound(_))
        ));
        assert!(matches!(
            update_in_file_at(&path, 99, "x", "ok.example.com", None),
            Err(ServersError::NotFound(_))
        ));

        // 删除后只剩 beta
        assert!(remove(dir.path(), "GAMMA.EXAMPLE.COM").unwrap());
        assert!(!remove(dir.path(), "gamma.example.com").unwrap());
        assert_eq!(
            list(dir.path()),
            vec![ServerEntry {
                name: "二服".into(),
                address: "beta.example.com:25566".into(),
            }]
        );
    }
}
