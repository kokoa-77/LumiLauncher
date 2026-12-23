use std::io::Write;

use zip::write::SimpleFileOptions;

use super::*;

fn write_jar(path: &Path, files: &[(&str, &[u8])]) {
    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default();
    for (name, bytes) in files {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn detects_missing_dep_duplicate_and_wrong_loader() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path();

    // NeoForge 模组缺少前置 balm
    write_jar(
        &mods.join("waystones.jar"),
        &[(
            "META-INF/neoforge.mods.toml",
            br#"
[[mods]]
modId="waystones"
displayName="Waystones"
[[dependencies.waystones]]
modId="balm"
type="required"
side="BOTH"
[[dependencies.waystones]]
modId="neoforge"
type="required"
"#,
        )],
    );
    // 重复的 waystones
    write_jar(
        &mods.join("waystones-old.jar"),
        &[(
            "META-INF/neoforge.mods.toml",
            br#"
[[mods]]
modId="waystones"
displayName="Waystones"
"#,
        )],
    );
    // 混进来的纯 Fabric 模组
    write_jar(
        &mods.join("sodium-fabric.jar"),
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"sodium","name":"Sodium","depends":{"fabricloader":">=0.15"}}"#,
        )],
    );
    // 停用的模组不参与检查
    write_jar(
        &mods.join("disabled.jar.disabled"),
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"waystones","name":"Disabled"}"#,
        )],
    );

    let (checked, issues) = check_mods_dir(mods, Some(LoaderKind::NeoForge));
    assert_eq!(checked, 3);
    assert!(
        issues
            .iter()
            .any(|i| i.kind == PreflightIssueKind::DuplicateModId && i.target == "waystones"),
        "应检出重复 modId：{issues:?}"
    );
    assert!(
        issues
            .iter()
            .any(|i| i.kind == PreflightIssueKind::MissingDependency && i.target == "balm"),
        "应检出缺失前置 balm：{issues:?}"
    );
    assert!(
        issues
            .iter()
            .any(|i| i.kind == PreflightIssueKind::WrongLoader && i.target == "Fabric"),
        "应检出加载器错配：{issues:?}"
    );
    assert!(
        !issues.iter().any(|i| i.target == "neoforge"),
        "内置运行时 neoforge 不应误报"
    );
}

#[test]
fn clean_fabric_setup_with_fabric_api_has_no_issues() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path();

    write_jar(
        &mods.join("fabric-api.jar"),
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"fabric-api","name":"Fabric API"}"#,
        )],
    );
    write_jar(
        &mods.join("cool-mod.jar"),
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"coolmod","name":"Cool Mod","depends":{"fabric":"*","fabric-resource-loader-v0":"*","minecraft":"~1.21"}}"#,
        )],
    );

    let (checked, issues) = check_mods_dir(mods, Some(LoaderKind::Fabric));
    assert_eq!(checked, 2);
    assert!(issues.is_empty(), "正常 Fabric 组合不应误报：{issues:?}");
}

#[test]
fn sinytra_connector_skips_wrong_loader_warning() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path();

    write_jar(
        &mods.join("connector.jar"),
        &[(
            "META-INF/neoforge.mods.toml",
            br#"[[mods]]
modId="connector"
displayName="Sinytra Connector"
"#,
        )],
    );
    write_jar(
        &mods.join("fabric-only.jar"),
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"fabonly","name":"FabOnly"}"#,
        )],
    );

    let (_, issues) = check_mods_dir(mods, Some(LoaderKind::NeoForge));
    assert!(
        !issues
            .iter()
            .any(|i| i.kind == PreflightIssueKind::WrongLoader),
        "装了 Sinytra Connector 不应误报加载器错配：{issues:?}"
    );
}

#[test]
fn detects_java_too_old_against_version_json() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path().to_path_buf());
    let ver_dir = game.version_dir("1.21.1").unwrap();
    std::fs::create_dir_all(&ver_dir).unwrap();
    std::fs::write(
        ver_dir.join("1.21.1.json"),
        r#"{"id":"1.21.1","type":"release","mainClass":"net.minecraft.client.main.Main","javaVersion":{"component":"java-runtime-delta","majorVersion":21},"libraries":[]}"#,
    )
    .unwrap();
    std::fs::create_dir_all(game.instance_dir("test").unwrap()).unwrap();
    let config = lumi_instance::InstanceConfig::new("test", "1.21.1", None);
    let instance = lumi_instance::register(&game, "test", &config).unwrap();

    let bad = check(&game, &instance, Some(17));
    assert!(
        bad.issues
            .iter()
            .any(|i| { i.kind == PreflightIssueKind::JavaTooOld && i.target == "Java 21" })
    );
    let ok = check(&game, &instance, Some(21));
    assert!(ok.issues.is_empty());
}

#[test]
fn detects_java_too_old_against_instance_patches() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path().to_path_buf());
    let ver_dir = game.version_dir("1.7.10").unwrap();
    std::fs::create_dir_all(&ver_dir).unwrap();
    std::fs::write(
        ver_dir.join("1.7.10.json"),
        r#"{"id":"1.7.10","type":"release","mainClass":"net.minecraft.client.main.Main","libraries":[]}"#,
    )
    .unwrap();
    let inst_dir = game.instance_dir("gtnh").unwrap();
    std::fs::create_dir_all(&inst_dir).unwrap();
    let config = lumi_instance::InstanceConfig::new("gtnh", "1.7.10", None);
    let instance = lumi_instance::register(&game, "gtnh", &config).unwrap();
    let patch = lumi_meta::patches::parse_patch(
        "lwjgl3ify.json",
        br#"{"uid":"com.gtnewhorizons.lwjgl3ify","compatibleJavaMajors":[17,21]}"#,
    )
    .unwrap();
    lumi_meta::patches::save_for_instance(
        &inst_dir,
        &lumi_meta::patches::InstancePatches::new(vec![patch], true),
    )
    .unwrap();

    let bad = check(&game, &instance, Some(8));
    assert!(
        bad.issues
            .iter()
            .any(|i| i.kind == PreflightIssueKind::JavaTooOld && i.target == "Java 21")
    );
    let ok = check(&game, &instance, Some(21));
    assert!(ok.issues.is_empty());
}

#[test]
fn parses_lenient_fabric_json_with_bom_comments_trailing_commas_and_nested_provides() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path();

    // 模拟汉化改包后的 sodium：带 UTF-8 BOM、行注释、字符串内换行与尾逗号
    let mut sodium_json = vec![0xEF, 0xBB, 0xBF];
    sodium_json.extend_from_slice(
        r#"{
            // 汉化说明
            "schemaVersion": 1,
            "id": "sodium",
            "name": "钠",
            "description": "第一行
第二行",
        }"#
        .as_bytes(),
    );
    write_jar(
        &mods.join("【钠】sodium.jar"),
        &[("fabric.mod.json", &sodium_json)],
    );

    // 模拟嵌套 JiJ 提供 malilib（通过 provides 声明）
    let mut nested_buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut nested_buf);
        z.start_file("fabric.mod.json", SimpleFileOptions::default())
            .unwrap();
        z.write_all(br#"{"schemaVersion":1,"id":"lib_bundle","provides":["malilib"]}"#)
            .unwrap();
        z.finish().unwrap();
    }
    write_jar(
        &mods.join("bundle.jar"),
        &[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"pack_helper","jars":[{"file":"META-INF/jars/nested.jar"}]}"#,
            ),
            ("META-INF/jars/nested.jar", nested_buf.get_ref()),
        ],
    );

    // Iris 依赖 sodium，ItemScroller 依赖 malilib
    write_jar(
        &mods.join("iris.jar"),
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"iris","name":"Iris","depends":{"sodium":"*"}}"#,
        )],
    );
    write_jar(
        &mods.join("itemscroller.jar"),
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"itemscroller","name":"Item Scroller","depends":{"malilib":"*"}}"#,
        )],
    );

    let (checked, issues) = check_mods_dir(mods, Some(LoaderKind::Fabric));
    assert_eq!(checked, 4);
    assert!(
        issues.is_empty(),
        "宽松 JSON 与嵌套 provides 不应误报：{issues:?}"
    );
}

#[test]
fn respects_fabric_loader_dependencies_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path().join("mods");
    let cfg = dir.path().join("config");
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::create_dir_all(&cfg).unwrap();

    write_jar(
        &mods.join("shulkerfix.jar"),
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"shulkerfix","name":"ShulkerFix","depends":{"carpet":"*"}}"#,
        )],
    );
    std::fs::write(
        cfg.join("fabric_loader_dependencies.json"),
        br#"{"version":1,"overrides":{"shulkerfix":{"-depends":{"carpet":"*"}}}}"#,
    )
    .unwrap();

    let overrides = load_fabric_dep_overrides(dir.path());
    let (_, issues) = check_mods_dir_with_overrides(&mods, Some(LoaderKind::Fabric), &overrides);
    assert!(
        issues.is_empty(),
        "fabric_loader_dependencies.json 解除的依赖不应误报：{issues:?}"
    );
}

#[test]
fn parses_mod_java_requirements_including_nested_jij_and_or_ranges() {
    assert_eq!(parse_java_version_range(">=25"), Some(25));
    assert_eq!(parse_java_version_range(">24"), Some(25));
    assert_eq!(parse_java_version_range(">=21 <26"), Some(21));
    assert_eq!(parse_java_version_range(">=1.8"), Some(8));
    assert_eq!(parse_java_version_range("[25,)"), Some(25));
    assert_eq!(parse_java_version_range("(24,)"), Some(25));
    assert_eq!(parse_java_version_range("*"), None);
    assert_eq!(parse_java_version_range("<25"), None);
    assert_eq!(
        parse_fabric_java_requirement(&serde_json::json!([">=21", ">=25"])),
        Some(21)
    );
    assert_eq!(
        parse_fabric_java_requirement(&serde_json::json!(["*", ">=25"])),
        None
    );

    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();

    // 模拟 C2ME 嵌套子模组 c2me-opts-natives-math 要求 java >= 25
    let mut nested_buf = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut nested_buf);
        z.start_file("fabric.mod.json", SimpleFileOptions::default())
            .unwrap();
        z.write_all(
            br#"{"schemaVersion":1,"id":"c2me-opts-natives-math","depends":{"java":">=25"}}"#,
        )
        .unwrap();
        z.finish().unwrap();
    }
    write_jar(
        &mods.join("c2me-1.21.11.jar"),
        &[
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"c2me","name":"C2ME","depends":{"java":">=21"},"jars":[{"file":"META-INF/jars/c2me-opts-natives-math.jar"}]}"#,
            ),
            (
                "META-INF/jars/c2me-opts-natives-math.jar",
                nested_buf.get_ref(),
            ),
        ],
    );

    assert_eq!(
        mods_required_java_for(dir.path(), None, Some(LoaderKind::Fabric)),
        Some(25)
    );

    // 若 fabric_loader_dependencies.json 显式屏蔽了 java 依赖，则不再强制抬升
    let cfg = dir.path().join("config");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(
        cfg.join("fabric_loader_dependencies.json"),
        br#"{"version":1,"overrides":{"c2me":{"-depends":{"java":"*"}}}}"#,
    )
    .unwrap();
    assert_eq!(
        mods_required_java_for(dir.path(), None, Some(LoaderKind::Fabric)),
        None
    );
}

#[test]
fn preflight_flags_java_too_old_when_mod_requires_newer_java_than_mc() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path().to_path_buf());
    let ver_dir = game.version_dir("1.21.11").unwrap();
    std::fs::create_dir_all(&ver_dir).unwrap();
    std::fs::write(
        ver_dir.join("1.21.11.json"),
        r#"{"id":"1.21.11","type":"release","mainClass":"net.minecraft.client.main.Main","javaVersion":{"component":"java-runtime-delta","majorVersion":21},"libraries":[]}"#,
    )
    .unwrap();
    let inst_dir = game.instance_dir("cpvp-1.21.11").unwrap();
    let mods = inst_dir.join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    write_jar(
        &mods.join("my-addon.jar"),
        &[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"my-addon","name":"Catnip","depends":{"java":">=25"}}"#,
        )],
    );
    let config = lumi_instance::InstanceConfig::new("CPVP 1.21.11", "1.21.11", None);
    let instance = lumi_instance::register(&game, "cpvp-1.21.11", &config).unwrap();

    let report = check(&game, &instance, Some(21));
    assert!(report.issues.iter().any(|i| {
        i.kind == PreflightIssueKind::JavaTooOld
            && i.target == "Java 25"
            && i.detail == "Java 21"
            && i.mod_name.as_deref() == Some("Catnip")
    }));

    let ok = check(&game, &instance, Some(25));
    assert!(ok.issues.is_empty());
}

#[test]
fn neoforge_20_5_omitted_dependency_type_defaults_to_required() {
    let dir = tempfile::tempdir().unwrap();
    let nf = dir.path().join("nf.jar");
    write_jar(
        &nf,
        &[(
            "META-INF/neoforge.mods.toml",
            br#"
[[mods]]
modId="demo"

[[dependencies.demo]]
modId="architectury"
side="BOTH"
"#,
        )],
    );
    let nf_probe = lumi_content::jar_probe::probe_jar(&nf).unwrap();
    assert_eq!(nf_probe.mod_id.as_deref(), Some("demo"));
    assert!(nf_probe.depends.iter().any(|d| d.id == "architectury"));

    // Legacy Forge omitting mandatory/type does NOT default to required
    let forge = dir.path().join("forge.jar");
    write_jar(
        &forge,
        &[(
            "META-INF/mods.toml",
            br#"
[[mods]]
modId="demo"

[[dependencies.demo]]
modId="architectury"
side="BOTH"
"#,
        )],
    );
    let forge_probe = lumi_content::jar_probe::probe_jar(&forge).unwrap();
    assert!(forge_probe.depends.is_empty());
}

#[test]
fn quilt_provides_mcmod_info_and_inline_table_toml() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();

    write_jar(
        &mods.join("quilt-lib.jar"),
        &[(
            "quilt.mod.json",
            br#"{"schema_version":1,"quilt_loader":{"id":"myq","provides":["alias_a",{"id":"alias_b"}]}}"#,
        )],
    );
    let q = lumi_content::jar_probe::probe_jar(&mods.join("quilt-lib.jar")).unwrap();
    assert!(q.provides.contains(&"alias_a".to_owned()));
    assert!(q.provides.contains(&"alias_b".to_owned()));

    write_jar(
        &mods.join("legacy-addon.jar"),
        &[(
            "mcmod.info",
            br#"{"modList":[{"modid":"legacyaddon","name":"Legacy Addon","requiredMods":["CodeChickenLib@3.2.0"]}]}"#,
        )],
    );
    let mc = lumi_content::jar_probe::probe_jar(&mods.join("legacy-addon.jar")).unwrap();
    assert_eq!(mc.mod_id.as_deref(), Some("legacyaddon"));
    assert_eq!(mc.name.as_deref(), Some("Legacy Addon"));
    assert!(mc.depends.iter().any(|d| d.id == "CodeChickenLib"));

    let multiline = dir.path().join("multiline.jar");
    write_jar(
        &multiline,
        &[(
            "META-INF/mods.toml",
            br#"
[[mods]]
modId="ml"
description="""
multi
[[dependencies.fake]]
"""

[dependencies]
ml=[{modId="jei",mandatory=true}]
"#,
        )],
    );
    let ml_probe = lumi_content::jar_probe::probe_jar(&multiline).unwrap();
    assert_eq!(ml_probe.mod_id.as_deref(), Some("ml"));
    assert!(ml_probe.depends.iter().any(|d| d.id == "jei"));
}

#[test]
fn detects_launchwrapper_java_8_upper_bound_and_optifine_shader_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path().to_path_buf());
    let config = lumi_instance::InstanceConfig::new(
        "OF 1.8.9",
        "1.8.9",
        Some(lumi_instance::LoaderRef {
            kind: LoaderKind::Forge,
            version: "11.15.1.2318".into(),
        }),
    );
    let instance = lumi_instance::register(&game, "of-1.8.9", &config).unwrap();
    let ver_id = instance.version_id();
    let ver_dir = game.version_dir(&ver_id).unwrap();
    std::fs::create_dir_all(&ver_dir).unwrap();
    std::fs::write(
        ver_dir.join(format!("{ver_id}.json")),
        format!(
            r#"{{"id":"{ver_id}","type":"release","mainClass":"net.minecraft.launchwrapper.Launch","libraries":[{{"name":"net.minecraft:launchwrapper:1.12"}}]}}"#
        ),
    )
    .unwrap();
    let inst_dir = game.instance_dir("of-1.8.9").unwrap();
    let mods = inst_dir.join("mods");
    std::fs::create_dir_all(mods.join("1.8.9")).unwrap();
    write_jar(
        &mods.join("OptiFine_1.8.9_HD_U_M5.jar"),
        &[(
            "META-INF/MANIFEST.MF",
            b"Manifest-Version: 1.0\r\nTweakClass: optifine.OptiFineForge\r\n Tweaker\r\n",
        )],
    );
    write_jar(
        &mods.join("1.8.9/sodium-fake.jar"),
        &[(
            "META-INF/mods.toml",
            br#"[[mods]]
modId="sodium"
displayName="Sodium"
version="0.5.0"
"#,
        )],
    );

    let report = check(&game, &instance, Some(17));
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.kind == PreflightIssueKind::JavaIncompatible)
    );
    assert!(
        report
            .issues
            .iter()
            .any(|i| i.kind == PreflightIssueKind::MixinConflict)
    );
}

#[test]
fn kotlinforforge_langprovider_satisfies_i18nupdatemod_with_no_false_positives() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();

    // KotlinForForge (-all.jar): FMLModType: LANGPROVIDER + jarjar + service locator + mods.toml
    let mut kff_inner = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut kff_inner);
        z.start_file("META-INF/mods.toml", SimpleFileOptions::default())
            .unwrap();
        z.write_all(
            br#"[[mods]]
modId="kotlinforforge"
version="4.12.0"
displayName="Kotlin for Forge"
"#,
        )
        .unwrap();
        z.finish().unwrap();
    }
    write_jar(
        &mods.join("kotlinforforge-4.12.0-all.jar"),
        &[
            (
                "META-INF/MANIFEST.MF",
                b"Manifest-Version: 1.0\r\nFMLModType: LANGPROVIDER\r\nImplementation-Version: 4.12.0\r\n",
            ),
            (
                "META-INF/jarjar/metadata.json",
                br#"{"jars":[{"identifier":{"group":"thedarkcolour","artifact":"kfflang"},"path":"META-INF/jarjar/kfflang-4.12.0.jar"}]}"#,
            ),
            (
                "META-INF/services/net.minecraftforge.forgespi.locating.IModLocator",
                b"thedarkcolour.kotlinforforge.KotlinModLocator\n",
            ),
            ("META-INF/jarjar/kfflang-4.12.0.jar", kff_inner.get_ref()),
        ],
    );
    write_jar(
        &mods.join("I18nUpdateMod-3.7.0-all.jar"),
        &[
            (
                "META-INF/MANIFEST.MF",
                b"Manifest-Version: 1.0\r\nImplementation-Version: 3.7.0\r\n",
            ),
            (
                "META-INF/neoforge.mods.toml",
                br#"
modLoader="kotlinforforge"
[[mods]]
modId="i18nupdatemod"
version="${file.jarVersion}"
displayName="I18nUpdateMod"
[[dependencies.i18nupdatemod]]
modId="kotlinforforge"
type="required"
versionRange="[4.0,)"
"#,
            ),
        ],
    );

    let (checked, issues) = check_mods_dir(&mods, Some(LoaderKind::NeoForge));
    assert_eq!(checked, 2);
    assert!(
        issues.is_empty(),
        "KotlinForForge + I18nUpdateMod 不应误报：{issues:?}"
    );
}

#[test]
fn legacy_forge_189_does_not_misreport_entityculling_with_modern_mods_toml() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();

    write_jar(
        &mods.join("EntityCulling-1.5.0-forge-1.8.9.jar"),
        &[
            (
                "META-INF/mods.toml",
                br#"
modLoader="javafml"
loaderVersion="[37,)"
[[mods]]
modId="entityculling"
version="1.5.0"
displayName="EntityCulling"
[[dependencies.entityculling]]
modId="minecraft"
mandatory=true
versionRange="[1.17.1,)"
"#,
            ),
            (
                "mcmod.info",
                br#"[{"modid":"entityculling","name":"EntityCulling","version":"1.5.0","mcversion":"1.8.9"}]"#,
            ),
        ],
    );

    let scope = ModScanScope::for_loader(Some("1.8.9"), Some(LoaderKind::Forge));
    let (_, parsed) = scan_enabled_mods(
        &ModInventory::scan_mods_dir(&mods, scope),
        Some(LoaderKind::Forge),
    );
    let issues = evaluate_mods(
        &parsed,
        Some(LoaderKind::Forge),
        Some("1.8.9"),
        &[],
        &FabricDepOverrides::default(),
    );
    assert!(
        issues.is_empty(),
        "1.8.9 Forge 下含现代 mods.toml 壳的 EntityCulling 不应误报：{issues:?}"
    );
}

#[test]
fn modern_forge_all_jar_ignores_fabric_only_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();

    write_jar(
        &mods.join("I18nUpdateMod-3.7.0-all.jar"),
        &[
            (
                "META-INF/mods.toml",
                br#"
modLoader="javafml"
loaderVersion="[47,)"
[[mods]]
modId="i18nupdatemod"
version="3.7.0"
displayName="I18nUpdateMod"
[[dependencies.i18nupdatemod]]
modId="minecraft"
mandatory=true
versionRange="[1.20.1,1.20.2)"
"#,
            ),
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"i18nupdatemod","name":"I18nUpdateMod","depends":{"fabric-api":"*","minecraft":"1.20.1"}}"#,
            ),
        ],
    );

    let scope = ModScanScope::for_loader(Some("1.20.1"), Some(LoaderKind::Forge));
    let (_, parsed) = scan_enabled_mods(
        &ModInventory::scan_mods_dir(&mods, scope),
        Some(LoaderKind::Forge),
    );
    let issues = evaluate_mods(
        &parsed,
        Some(LoaderKind::Forge),
        Some("1.20.1"),
        &[],
        &FabricDepOverrides::default(),
    );
    assert!(
        issues.is_empty(),
        "Forge 1.20.1 下 -all.jar 不应因同包内的 fabric.mod.json 误报缺 fabric-api：{issues:?}"
    );
}

#[test]
fn legacy_189_forge_liteloader_optifine_entityculling_has_zero_preflight_popups() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();

    write_jar(
        &mods.join("OptiFine_1.8.9_HD_U_M5.jar"),
        &[(
            "META-INF/MANIFEST.MF",
            b"Manifest-Version: 1.0\r\nTweakClass: optifine.OptiFineForgeTweaker\r\n",
        )],
    );
    write_jar(
        &mods.join("EntityCulling-1.8.9.jar"),
        &[
            (
                "mcmod.info",
                br#"[{"modid":"entityculling","name":"EntityCulling","version":"1.5.0","mcversion":"1.8.9"}]"#,
            ),
            (
                "META-INF/mods.toml",
                br#"modLoader="javafml"
[[mods]]
modId="entityculling"
[[dependencies.entityculling]]
modId="minecraft"
mandatory=true
versionRange="[1.17.1,)"
"#,
            ),
            ("entityculling.mixins.json", br#"{"mixins":[]}"#),
        ],
    );

    let scope = ModScanScope::for_loader(Some("1.8.9"), Some(LoaderKind::Forge));
    let (_, parsed) = scan_enabled_mods(
        &ModInventory::scan_mods_dir(&mods, scope),
        Some(LoaderKind::Forge),
    );
    let aux = vec!["LiteLoader".to_owned(), "OptiFine".to_owned()];
    let issues = evaluate_mods(
        &parsed,
        Some(LoaderKind::Forge),
        Some("1.8.9"),
        &aux,
        &FabricDepOverrides::default(),
    );
    assert!(
        issues.is_empty(),
        "可正常游玩的 1.8.9 Forge + LiteLoader + OptiFine + EntityCulling 组合不应再产生任何预检弹窗：{issues:?}"
    );
}

#[test]
fn modern_1_21_10_with_java_26_warns_without_launchwrapper_message() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path());
    let config = lumi_instance::InstanceConfig::new(
        "Fabric 1.21.10",
        "1.21.10",
        Some(lumi_instance::LoaderRef {
            kind: LoaderKind::Fabric,
            version: "0.20.1".into(),
        }),
    );
    let instance = lumi_instance::register(&game, "fabric-12110", &config).unwrap();
    let ver_id = instance.version_id();
    let ver_dir = game.version_dir(&ver_id).unwrap();
    std::fs::create_dir_all(&ver_dir).unwrap();
    std::fs::write(
        ver_dir.join(format!("{ver_id}.json")),
        format!(r#"{{"id":"{ver_id}","type":"release","javaVersion":{{"majorVersion":21}}}}"#),
    )
    .unwrap();

    let report = check(&game, &instance, Some(26));
    let java_issue = report
        .issues
        .iter()
        .find(|i| i.kind == PreflightIssueKind::JavaIncompatible)
        .expect("1.21.10 选用 Java 26 应触发不兼容预警");
    assert!(!java_issue.detail.contains("LaunchWrapper"));
    assert!(java_issue.detail.contains("Java 26"));
}

#[test]
fn forge_all_jar_does_not_inherit_fabric_java_requirement() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    write_jar(
        &mods.join("dual-all.jar"),
        &[
            (
                "META-INF/mods.toml",
                br#"
modLoader="javafml"
loaderVersion="[47,)"
[[mods]]
modId="dual"
version="1.0.0"
[[dependencies.dual]]
modId="java"
mandatory=true
versionRange="[17,)"
"#,
            ),
            (
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"dual","version":"1.0.0","depends":{"java":">=21"}}"#,
            ),
        ],
    );

    assert_eq!(
        mods_required_java_for(dir.path(), Some("1.20.1"), Some(LoaderKind::Forge)),
        Some(17)
    );
    assert_eq!(
        mods_required_java_for(dir.path(), Some("1.20.1"), Some(LoaderKind::Fabric)),
        Some(21)
    );
}

#[test]
fn modern_26_4_java_25_flags_next_lts_and_preserves_17_ceiling() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path());
    let config_26 = lumi_instance::InstanceConfig::new("Vanilla 26.4", "26.4", None);
    let inst_26 = lumi_instance::register(&game, "vanilla-26-4", &config_26).unwrap();
    let ver_26 = inst_26.version_id();
    let ver_dir_26 = game.version_dir(&ver_26).unwrap();
    std::fs::create_dir_all(&ver_dir_26).unwrap();
    std::fs::write(
        ver_dir_26.join(format!("{ver_26}.json")),
        format!(r#"{{"id":"{ver_26}","type":"release","javaVersion":{{"majorVersion":25}}}}"#),
    )
    .unwrap();

    assert!(check(&game, &inst_26, Some(28)).issues.is_empty());
    let issue_29 = check(&game, &inst_26, Some(29))
        .issues
        .into_iter()
        .find(|i| i.kind == PreflightIssueKind::JavaIncompatible)
        .expect("Java 25 基准使用 Java 29 应提示上限为 Java 25–28");
    assert_eq!(issue_29.target, "Java 25–28");

    let config_20 = lumi_instance::InstanceConfig::new("Vanilla 1.20.4", "1.20.4", None);
    let inst_20 = lumi_instance::register(&game, "vanilla-1204", &config_20).unwrap();
    let ver_20 = inst_20.version_id();
    let ver_dir_20 = game.version_dir(&ver_20).unwrap();
    std::fs::create_dir_all(&ver_dir_20).unwrap();
    std::fs::write(
        ver_dir_20.join(format!("{ver_20}.json")),
        format!(r#"{{"id":"{ver_20}","type":"release","javaVersion":{{"majorVersion":17}}}}"#),
    )
    .unwrap();
    assert!(check(&game, &inst_20, Some(21)).issues.is_empty());
    let issue_22 = check(&game, &inst_20, Some(22))
        .issues
        .into_iter()
        .find(|i| i.kind == PreflightIssueKind::JavaIncompatible)
        .expect("Java 17 基准使用 Java 22 应保留 Java 17–21 上限");
    assert_eq!(issue_22.target, "Java 17–21");
}

#[test]
fn linked_instance_warns_on_vulnerable_lwjgl_freetype_while_managed_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let game = GameDir::new(dir.path().join("lumi"));
    let ext_root = dir.path().join("external");
    let ext_ver = ext_root.join("versions/1.21.1");
    std::fs::create_dir_all(&ext_ver).unwrap();
    let ver_json = r#"{"id":"1.21.1","type":"release","mainClass":"net.minecraft.client.main.Main","javaVersion":{"majorVersion":21},"libraries":[{"name":"org.lwjgl:lwjgl-freetype:3.3.3"}]}"#;
    std::fs::write(ext_ver.join("1.21.1.json"), ver_json).unwrap();

    let mut linked_cfg = lumi_instance::InstanceConfig::new("Linked 1.21.1", "1.21.1", None);
    linked_cfg.link = Some(lumi_instance::Link {
        root: ext_root.clone(),
        version: "1.21.1".to_owned(),
        game_dir: ext_ver.clone(),
        launcher: lumi_foundation::launcher::Launcher::Other,
    });
    let linked_inst = lumi_instance::register(&game, "linked-1211", &linked_cfg).unwrap();
    let linked_report = check(&game, &linked_inst, Some(21));
    assert!(
        linked_report.issues.iter().any(|i| {
            i.kind == PreflightIssueKind::VulnerableNativeLibrary
                && i.target == "org.lwjgl:lwjgl-freetype:3.3.3"
        }),
        "expected VulnerableNativeLibrary warning: {:?}",
        linked_report.issues
    );

    let managed_ver = game.version_dir("1.21.1").unwrap();
    std::fs::create_dir_all(&managed_ver).unwrap();
    std::fs::write(managed_ver.join("1.21.1.json"), ver_json).unwrap();
    let managed_cfg = lumi_instance::InstanceConfig::new("Managed 1.21.1", "1.21.1", None);
    let managed_inst = lumi_instance::register(&game, "managed-1211", &managed_cfg).unwrap();
    let managed_report = check(&game, &managed_inst, Some(21));
    assert!(
        !managed_report
            .issues
            .iter()
            .any(|i| i.kind == PreflightIssueKind::VulnerableNativeLibrary),
        "managed instances auto-refresh on launch and should not emit linked warning: {:?}",
        managed_report.issues
    );
}
