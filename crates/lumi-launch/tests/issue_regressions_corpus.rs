//! 用真实样本给 issue #13–#17 各锁一条回归测试（阶段 4 D12）。
//! 样本在 `tests/corpus/` 和 `crates/lumi-content/tests/corpus/`，来源见各自的 `SOURCE.md`。
//! 这些测试锁的是现在已经修好的行为，不加功能。

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use lumi_content::mod_scan::ModInventory;
use lumi_content::{ContentKind, InstanceContent};
use lumi_foundation::paths::GameDir;
use lumi_instance::{InstanceConfig, LoaderKind, LoaderRef};
use lumi_launch::LaunchRecord;
use lumi_launch::diagnostics::{CrashKind, analyze};
use lumi_launch::preflight::{PreflightIssueKind, check};

fn corpus(krate: &str, sample: &str, name: &str) -> PathBuf {
    [
        env!("CARGO_MANIFEST_DIR"),
        "..",
        krate,
        "tests",
        "corpus",
        sample,
        name,
    ]
    .iter()
    .collect()
}

fn read(krate: &str, sample: &str, name: &str) -> String {
    fs::read_to_string(corpus(krate, sample, name)).expect("样本文件存在")
}

fn write_jar(path: &Path, files: &[(&str, &[u8])]) {
    fs::create_dir_all(path.parent().expect("有父目录")).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, bytes) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn forge_1_8_9() -> InstanceConfig {
    InstanceConfig::new(
        "t",
        "1.8.9",
        Some(LoaderRef {
            kind: LoaderKind::Forge,
            version: "11.15.1.1902".into(),
        }),
    )
}

const OPTIFINE_MANIFEST: &[u8] =
    b"Manifest-Version: 1.0\r\nTweakClass: optifine.OptiFineForge\r\n Tweaker\r\n";

/// 注册一个 Forge 实例并写好版本文件，返回（游戏目录，实例）。`launchwrapper` 为真时按 1.8.9 的样子写。
fn registered(
    root: &Path,
    id: &str,
    config: &InstanceConfig,
    launchwrapper: bool,
) -> (GameDir, lumi_instance::Instance) {
    let game = GameDir::new(root.to_path_buf());
    let instance = lumi_instance::register(&game, id, config).unwrap();
    let ver_id = instance.version_id();
    let ver_dir = game.version_dir(&ver_id).unwrap();
    fs::create_dir_all(&ver_dir).unwrap();
    let json = if launchwrapper {
        format!(
            r#"{{"id":"{ver_id}","type":"release","mainClass":"net.minecraft.launchwrapper.Launch","libraries":[{{"name":"net.minecraft:launchwrapper:1.12"}}]}}"#
        )
    } else {
        format!(r#"{{"id":"{ver_id}","type":"release"}}"#)
    };
    fs::write(ver_dir.join(format!("{ver_id}.json")), json).unwrap();
    (game, instance)
}

fn forge_mod(id: &str) -> Vec<u8> {
    format!("[[mods]]\nmodId=\"{id}\"\nversion=\"1.0\"\n").into_bytes()
}

/// issue #16 的 6 个 jar：OptiFine 加 5 个 Forge 模组。
fn put_six_mods(mods: &Path, optifine_dir: &Path) {
    write_jar(
        &optifine_dir.join("optifine_1.8.9_hd_u_m5.jar"),
        &[("META-INF/MANIFEST.MF", OPTIFINE_MANIFEST)],
    );
    for i in 0..5 {
        write_jar(
            &mods.join(format!("mod{i}.jar")),
            &[("META-INF/mods.toml", &forge_mod(&format!("mod{i}")))],
        );
    }
}

/// #13：LiteLoader 自带的 Mixin 0.5.3 抢先初始化，后来的 mixin 全部报版本不支持。
/// 诊断给出「Mixin 运行时版本冲突」并把 LiteLoader 列为可疑。
#[test]
fn issue_13_liteloader_mixin_conflict_blames_liteloader() {
    let log = read("lumi-launch", "issue-13-liteloader-mixin", "game.log");
    let mut record = LaunchRecord::start(
        1.0,
        "1.8.9".into(),
        Some("Forge 11.15.1.1902".into()),
        None,
        &[],
    );
    record.auxiliary_loaders = vec!["LiteLoader".to_owned()];
    let diag = analyze(&log, None, Some(&record));
    assert_eq!(diag.kind, CrashKind::Conflict);
    assert_eq!(diag.rule.as_deref(), Some("mixin_version_conflict"));
    assert!(
        diag.suspects.iter().any(|s| s == "LiteLoader"),
        "{:?}",
        diag.suspects
    );
}

/// #14：LiteLoader 的 `.litemod` 放在 `mods/1.8.9/` 里也要被认出来，记进「附加加载器」。
#[test]
fn issue_14_litemod_in_version_subdir_is_a_liteloader() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("mods/1.8.9");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("voxelmap.litemod"), b"lite").unwrap();
    let inventory = ModInventory::scan(dir.path(), &forge_1_8_9());
    assert_eq!(inventory.auxiliary_loaders(), vec!["LiteLoader"]);
}

/// #15：真实诊断包 `diag-4e8e61` 里 OptiFine 被记成附加加载器；
/// 1.8.9 的 OptiFine 放在 `mods/` 根目录或 `mods/1.8.9/` 里，选 Java 17 都要被预检拦下（LaunchWrapper 只认 Java 8）。
#[test]
fn issue_15_optifine_is_recorded_and_blocks_java_17() {
    let summary: serde_json::Value =
        serde_json::from_str(&read("lumi-launch", "diag-4e8e61", "record.json")).unwrap();
    let loaders: Vec<&str> = summary["auxiliaryLoaders"]
        .as_array()
        .expect("有 auxiliaryLoaders")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(loaders.contains(&"OptiFine"), "{loaders:?}");

    for sub in ["mods", "mods/1.8.9"] {
        let dir = tempfile::tempdir().unwrap();
        let (game, instance) = registered(dir.path(), "of-1.8.9", &forge_1_8_9(), true);
        let inst_dir = game.instance_dir("of-1.8.9").unwrap();
        put_six_mods(&inst_dir.join("mods"), &inst_dir.join(sub));
        let inventory = ModInventory::scan(&inst_dir, &forge_1_8_9());
        assert_eq!(inventory.auxiliary_loaders(), vec!["OptiFine"], "{sub}");
        let report = check(&game, &instance, Some(17));
        assert!(
            report
                .issues
                .iter()
                .any(|i| i.kind == PreflightIssueKind::JavaIncompatible),
            "{sub}：{:?}",
            report.issues
        );
    }
}

/// #16：同样 6 个 jar，OptiFine 放 `mods/` 根目录和放 `mods/1.8.9/`，清单和模组页都是 6 个。
#[test]
fn issue_16_optifine_in_version_subdir_is_counted_everywhere() {
    for layout in read("lumi-launch", "issue-16-mods-subdir", "layout.txt").lines() {
        let layout = layout.trim();
        if layout.is_empty() {
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let mods = dir.path().join("mods");
        let optifine_dir = Path::new(layout)
            .parent()
            .map_or_else(|| mods.clone(), |p| dir.path().join(p));
        put_six_mods(&mods, &optifine_dir);

        let inventory = ModInventory::scan(dir.path(), &forge_1_8_9());
        assert_eq!(inventory.enabled().count(), 6, "清单：{layout}");

        let content = InstanceContent::new(dir.path(), dir.path().join("store"));
        let items = content.list_summary(ContentKind::Mod).unwrap();
        assert_eq!(items.len(), 6, "模组页和启动记录：{layout}");
        let record = LaunchRecord::start(1.0, "1.8.9".into(), None, None, &items);
        assert_eq!(record.mods.len(), 6, "启动记录：{layout}");
    }
}

/// #17：多端通用的 `-all.jar`（真实元数据）放进 Forge 实例，不能因为 `fabric.mod.json`
/// 报「加载器不匹配」，Fabric 的 Java 范围也不能管到 Forge。
#[test]
fn issue_17_universal_jars_are_not_a_wrong_loader_on_forge() {
    let fabric = fs::read(corpus(
        "lumi-content",
        "universal-all-jars",
        "i18nupdatemod-3.7.0-fabric.mod.json",
    ))
    .unwrap();
    let kff = fs::read(corpus(
        "lumi-content",
        "universal-all-jars",
        "kotlinforforge-4.12.0-kffmod-mods.toml",
    ))
    .unwrap();
    let manifest = fs::read(corpus(
        "lumi-content",
        "universal-all-jars",
        "i18nupdatemod-3.7.0-MANIFEST.txt",
    ))
    .unwrap();
    let service = fs::read(corpus(
        "lumi-content",
        "universal-all-jars",
        "i18nupdatemod-3.7.0-modlauncher-service.txt",
    ))
    .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let config = InstanceConfig::new(
        "t",
        "1.20.1",
        Some(LoaderRef {
            kind: LoaderKind::Forge,
            version: "47.4.28".into(),
        }),
    );
    let (game, instance) = registered(dir.path(), "forge-1201", &config, false);
    let mods = game.instance_dir("forge-1201").unwrap().join("mods");
    write_jar(
        &mods.join("I18nUpdateMod-3.7.0-all.jar"),
        &[
            ("fabric.mod.json", &fabric),
            ("META-INF/MANIFEST.MF", &manifest),
            (
                "META-INF/services/cpw.mods.modlauncher.api.ITransformationService",
                &service,
            ),
        ],
    );
    write_jar(
        &mods.join("kotlinforforge-4.12.0-all.jar"),
        &[("META-INF/mods.toml", &kff)],
    );
    let report = check(&game, &instance, Some(17));
    assert!(
        report
            .issues
            .iter()
            .all(|i| i.kind != PreflightIssueKind::WrongLoader),
        "通用包被报了加载器不匹配：{:?}",
        report.issues
    );
}
