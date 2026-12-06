//! 一次启动里每个 jar 只打开一遍（#18 之外的阶段 4 目标）。
//! 单独一个测试文件：打开次数是全局计数，不能和别的测试在同一个进程里并行跑。

#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::Path;

use lumi_content::jar_probe::probe_open_count;
use lumi_content::mod_scan::ModInventory;
use lumi_instance::{InstanceConfig, LoaderKind, LoaderRef};

const MODS: usize = 6;

fn write_forge_jar(path: &Path, id: &str) {
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    zip.start_file(
        "META-INF/mods.toml",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    write!(
        zip,
        "modLoader=\"javafml\"\nloaderVersion=\"[47,)\"\n[[mods]]\nmodId=\"{id}\"\nversion=\"1.0\"\n"
    )
    .unwrap();
    zip.finish().unwrap();
}

fn forge_instance() -> (tempfile::TempDir, InstanceConfig) {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path().join("mods");
    fs::create_dir_all(&mods).unwrap();
    for i in 0..MODS {
        write_forge_jar(&mods.join(format!("mod{i}.jar")), &format!("mod{i}"));
    }
    let config = InstanceConfig::new(
        "t",
        "1.20.1",
        Some(LoaderRef {
            kind: LoaderKind::Forge,
            version: "47.4.28".into(),
        }),
    );
    (dir, config)
}

/// 启动里要「选 Java」和「认附加加载器」两件事，都要看 jar 里的元数据：
/// 以前各打开一遍（选 Java 一遍、认附加加载器一遍），现在共用一份清单，只开一遍；
/// 启动前预检建好的清单，文件没变时也直接拿来用，不再打开。
#[test]
fn one_launch_opens_each_jar_once() {
    let (dir, config) = forge_instance();
    let loader = config.loader.as_ref().map(|l| l.kind);
    let before = probe_open_count();

    // 预检：建清单、打开每个 jar 一次
    let preflight_inventory = ModInventory::scan(dir.path(), &config);
    let _ = lumi_launch::preflight::mods_required_java_in(dir.path(), &preflight_inventory, loader);
    assert_eq!(probe_open_count() - before, MODS, "预检打开一遍");

    // 准备启动：选 Java + 认附加加载器，复用预检的清单，不再打开
    let launch_inventory =
        ModInventory::scan_reusing(dir.path(), Some(&config), Some(&preflight_inventory));
    let _ = lumi_launch::preflight::mods_required_java_in(dir.path(), &launch_inventory, loader);
    assert!(launch_inventory.auxiliary_loaders().is_empty());
    assert_eq!(
        probe_open_count() - before,
        MODS,
        "整次启动每个 jar 只开一遍"
    );
    assert_eq!(launch_inventory.opened_jars(), 0, "复用来的，自己没开");

    // 预检之后文件变了（换了一个 jar）：不能用旧的探针，重新打开
    write_forge_jar(&dir.path().join("mods/mod0.jar"), "changed");
    let after_change =
        ModInventory::scan_reusing(dir.path(), Some(&config), Some(&preflight_inventory));
    let _ = lumi_launch::preflight::mods_required_java_in(dir.path(), &after_change, loader);
    assert_eq!(after_change.opened_jars(), MODS, "文件变了就重新打开");
}
