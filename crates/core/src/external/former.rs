//! 当过 Lumi 游戏目录的 `.minecraft`（里面有 `.mcl-store`）。
//!
//! 这种目录里可能既有 Lumi 自己的实例在用的版本，也有别家启动器装的版本
//! （比如先在别家启动器里装了 Forge，又让 Lumi 用过这个目录，后来 Lumi 的游戏目录换走了）。
//! 挂上它时只挂别家的版本；Lumi 自己的版本留给那边的实例，换回这个游戏目录就都在。

use std::collections::HashSet;
use std::path::Path;

use super::root;
use crate::content::store::STORE_DIR;
use crate::instance;
use crate::paths::GameDir;

/// 沿 `inheritsFrom` 往上最多找几层（防止版本描述互相继承、绕成圈）
const MAX_PARENTS: usize = 16;

/// 当过 Lumi 的游戏目录
pub fn was_lumi_game_dir(root: &Path) -> bool {
    root.join(STORE_DIR).exists()
}

/// `versions/` 里 Lumi 自己的版本：那边的实例（不算挂上的）在用的版本，连同它们继承的父版本。
/// 只列实际有文件夹的，按名字排；没当过 Lumi 游戏目录的返回空
pub fn lumi_versions(root: &Path) -> Vec<String> {
    if !was_lumi_game_dir(root) {
        return Vec::new();
    }
    let used = used_by_instances(root);
    root::version_folders(root)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| used.contains(name))
        .collect()
}

/// 别家启动器装的版本：有版本描述、又不是 Lumi 自己的版本，按名字排。
/// 没当过 Lumi 游戏目录的，就是全部有版本描述的版本
pub fn foreign_versions(root: &Path) -> Vec<String> {
    let lumi: HashSet<String> = lumi_versions(root).into_iter().collect();
    root::version_folders(root)
        .into_iter()
        .filter(|(name, dir)| dir.join(format!("{name}.json")).is_file())
        .map(|(name, _)| name)
        .filter(|name| !lumi.contains(name))
        .collect()
}

/// 这个目录里 Lumi 实例在用的版本 ID（连同父版本），不管文件夹在不在
fn used_by_instances(root: &Path) -> HashSet<String> {
    let files = GameDir::new(root);
    let mut used = HashSet::new();
    for found in instance::list(&files).iter().filter(|i| !i.is_linked()) {
        let mut id = found.version_id();
        for _ in 0..MAX_PARENTS {
            // 已经记过的（别的实例也用、或者绕成了圈）：它往上的父版本也都记过了
            if !used.insert(id.clone()) {
                break;
            }
            match parent_of(&files, &id) {
                Some(parent) => id = parent,
                None => break,
            }
        }
    }
    used
}

/// 版本描述里的 `inheritsFrom`；描述不在、读不了时返回空
fn parent_of(files: &GameDir, id: &str) -> Option<String> {
    let path = files.version_json(id).ok()?;
    let bytes = std::fs::read(path).ok()?;
    let raw: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    raw.get("inheritsFrom")?
        .as_str()
        .filter(|parent| !parent.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instance::InstanceConfig;

    fn add_version(root: &Path, folder: &str, parent: Option<&str>) {
        let dir = root.join("versions").join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let json = match parent {
            Some(parent) => format!(r#"{{"id":"{folder}","inheritsFrom":"{parent}"}}"#),
            None => format!(r#"{{"id":"{folder}","type":"release"}}"#),
        };
        std::fs::write(dir.join(format!("{folder}.json")), json).unwrap();
    }

    fn add_instance(root: &Path, name: &str, version_id: &str) {
        let mut config = InstanceConfig::new(name, "1.21.1", None);
        config.version_id = version_id.to_owned();
        instance::create(&GameDir::new(root), name, &config).unwrap();
    }

    #[test]
    fn splits_lumi_versions_from_other_launchers_versions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".minecraft2");
        std::fs::create_dir_all(root.join(STORE_DIR)).unwrap();
        add_version(&root, "1.21.1", None);
        add_version(&root, "fabric-loader-0.16.10-1.21.1", Some("1.21.1"));
        add_version(&root, "1.20.1", None);
        add_version(&root, "1.20.1-Forge_47.4.28", Some("1.20.1"));
        add_instance(&root, "生存", "fabric-loader-0.16.10-1.21.1");
        // 实例在用、但文件夹已经不在的版本不列
        add_instance(&root, "旧的", "1.19.4");

        assert_eq!(
            lumi_versions(&root),
            vec![
                "1.21.1".to_owned(),
                "fabric-loader-0.16.10-1.21.1".to_owned()
            ]
        );
        assert_eq!(
            foreign_versions(&root),
            vec!["1.20.1".to_owned(), "1.20.1-Forge_47.4.28".to_owned()]
        );
    }

    #[test]
    fn dirs_lumi_never_used_have_no_lumi_versions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".minecraft");
        add_version(&root, "1.21.1", None);
        // 没有 `.mcl-store`：哪怕有 `instances/` 也不算（MultiMC 之类也叫这个名字）
        add_instance(&root, "别家的", "1.21.1");
        std::fs::create_dir_all(root.join("versions").join("空文件夹")).unwrap();

        assert!(lumi_versions(&root).is_empty());
        assert_eq!(foreign_versions(&root), vec!["1.21.1".to_owned()]);
    }

    #[test]
    fn versions_inheriting_in_a_loop_do_not_hang() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(".minecraft");
        std::fs::create_dir_all(root.join(STORE_DIR)).unwrap();
        add_version(&root, "a", Some("b"));
        add_version(&root, "b", Some("a"));
        add_version(&root, "c", None);
        add_instance(&root, "圈", "a");

        assert_eq!(lumi_versions(&root), vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(foreign_versions(&root), vec!["c".to_owned()]);
    }
}
