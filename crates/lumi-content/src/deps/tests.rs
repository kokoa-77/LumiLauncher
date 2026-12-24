use std::io::Write;

use super::*;
use crate::store::STORE_DIR;
use crate::{ContentSource, Record};

fn make_jar(path: &Path, entries: &[(&str, &[u8])]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default();
    for (name, bytes) in entries {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
}

fn make_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut buf);
    let opts = zip::write::SimpleFileOptions::default();
    for (name, bytes) in entries {
        zip.start_file(*name, opts).unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();
    buf.into_inner()
}

#[test]
fn parses_fabric_neoforge_forge_and_quilt_manifests() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Fabric + 嵌套子模块（模拟 Fabric API）
    let nested_sub = make_zip_bytes(&[(
        "fabric.mod.json",
        br#"{"schemaVersion":1,"id":"fabric-resource-loader-v0","version":"1.0"}"#,
    )]);
    let fabric_api = dir.path().join("fabric-api.jar");
    make_jar(
        &fabric_api,
        &[
            (
                "fabric.mod.json",
                br#"{"id":"fabric-api","provides":["fabric"],"jars":[{"file":"META-INF/jars/sub.jar"}]}"#,
            ),
            ("META-INF/jars/sub.jar", &nested_sub),
        ],
    );
    let meta = read_jar_deps(&fabric_api);
    assert!(meta.provided_ids.contains(&"fabric-api".to_owned()));
    assert!(meta.provided_ids.contains(&"fabric".to_owned()));
    assert!(
        meta.provided_ids
            .contains(&"fabric-resource-loader-v0".to_owned())
    );

    // 2. NeoForge mods.toml（区分 required 与 optional，过滤 minecraft/neoforge）
    let nf_mod = dir.path().join("waystones-nf.jar");
    make_jar(
        &nf_mod,
        &[(
            "META-INF/neoforge.mods.toml",
            br#"
[[mods]]
modId="waystones"

[[dependencies.waystones]]
modId="neoforge"
type="required"

[[dependencies.waystones]]
modId="balm"
# NeoForge defaults to required when type is omitted

[[dependencies.waystones]]
modId="jei"
type="optional"
"#,
        )],
    );
    let nf_meta = read_jar_deps(&nf_mod);
    assert_eq!(nf_meta.provided_ids, vec!["waystones"]);
    assert_eq!(nf_meta.required_ids, vec!["balm"]);

    // 3. Forge mods.toml（mandatory=true vs false）
    let forge_mod = dir.path().join("forge-mod.jar");
    make_jar(
        &forge_mod,
        &[(
            "META-INF/mods.toml",
            br#"
[[mods]]
modId="create"

[[dependencies.create]]
modId="forge"
mandatory=true

[[dependencies.create]]
modId="flywheel"
mandatory=true

[[dependencies.create]]
modId="jei"
mandatory=false
"#,
        )],
    );
    let forge_meta = read_jar_deps(&forge_mod);
    assert_eq!(forge_meta.provided_ids, vec!["create"]);
    assert_eq!(forge_meta.required_ids, vec!["flywheel"]);

    // 4. Quilt quilt.mod.json
    let quilt_mod = dir.path().join("quilt-mod.jar");
    make_jar(
        &quilt_mod,
        &[(
            "quilt.mod.json",
            br#"{"quilt_loader":{"id":"qmod","provides":[{"id":"qmod_alias"}],"depends":["qsl",{"id":"opt_lib","optional":true},{"id":"minecraft"}]}}"#,
        )],
    );
    let quilt_meta = read_jar_deps(&quilt_mod);
    assert!(quilt_meta.provided_ids.contains(&"qmod".to_owned()));
    assert!(quilt_meta.provided_ids.contains(&"qmod_alias".to_owned()));
    assert_eq!(quilt_meta.required_ids, vec!["qsl"]);
}

#[test]
fn reverse_deps_orphan_detection_and_shared_dependency_protection() {
    let dir = tempfile::tempdir().unwrap();
    let content = InstanceContent::new(dir.path(), dir.path().join(STORE_DIR));
    let mods = dir.path().join("mods");

    // Waystones → Balm → CoreLib（传递依赖）
    make_jar(
        &mods.join("corelib.jar"),
        &[("fabric.mod.json", br#"{"id":"corelib","version":"1.0"}"#)],
    );
    make_jar(
        &mods.join("balm.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"balm","depends":{"corelib":"*","minecraft":"*"}}"#,
        )],
    );
    make_jar(
        &mods.join("waystones.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"waystones","depends":{"balm":">=21.0"}}"#,
        )],
    );

    // 写入启动器记录，标记 balm 和 corelib 为自动前置
    let mut records = BTreeMap::new();
    records.insert(
        record_key(ContentKind::Mod, "waystones.jar"),
        Record {
            project_id: "waystones-id".to_owned(),
            version_id: "v1".to_owned(),
            title: "Waystones".to_owned(),
            version_number: "21.1.0".to_owned(),
            icon_url: None,
            source: ContentSource::Modrinth,
            auto_dependency: false,
            dep_projects: vec!["balm-id".to_owned()],
            upstream_file_name: None,
        },
    );
    records.insert(
        record_key(ContentKind::Mod, "balm.jar"),
        Record {
            project_id: "balm-id".to_owned(),
            version_id: "v1".to_owned(),
            title: "Balm".to_owned(),
            version_number: "21.0.9".to_owned(),
            icon_url: None,
            source: ContentSource::Modrinth,
            auto_dependency: true,
            dep_projects: vec!["corelib-id".to_owned()],
            upstream_file_name: None,
        },
    );
    records.insert(
        record_key(ContentKind::Mod, "corelib.jar"),
        Record {
            project_id: "corelib-id".to_owned(),
            version_id: "v1".to_owned(),
            title: "CoreLib".to_owned(),
            version_number: "1.0.0".to_owned(),
            icon_url: None,
            source: ContentSource::Modrinth,
            auto_dependency: true,
            dep_projects: Vec::new(),
            upstream_file_name: None,
        },
    );
    std::fs::create_dir_all(dir.path().join("Lumi")).unwrap();
    write_json_atomic(&dir.path().join("Lumi/content.json"), &records).unwrap();

    // 1. 反向依赖图：Balm 应显示被 Waystones 依赖
    let graph = content.mod_deps().unwrap();
    let balm_info = graph.items.get("balm.jar").unwrap();
    assert!(balm_info.auto_dependency);
    assert_eq!(balm_info.required_by.len(), 1);
    assert_eq!(balm_info.required_by[0].title, "Waystones");

    // 2. 尝试停用/卸载 Balm：应告警正被已启用的 Waystones 依赖
    let disable_balm = content
        .analyze_mod_impact(&["balm.jar".to_owned()], ImpactAction::Disable)
        .unwrap();
    assert_eq!(disable_balm.dependent_warnings.len(), 1);
    assert_eq!(
        disable_balm.dependent_warnings[0].dependents[0].title,
        "Waystones"
    );
    assert!(disable_balm.orphans.is_empty(), "停用不触发孤儿卸载清理");

    // 3. 卸载 Waystones：Balm 与传递前置 CoreLib 均失去全部依赖方，应被识别为孤儿
    let remove_ws = content
        .analyze_mod_impact(&["waystones.jar".to_owned()], ImpactAction::Remove)
        .unwrap();
    assert!(remove_ws.dependent_warnings.is_empty());
    let orphan_files: BTreeSet<&str> = remove_ws
        .orphans
        .iter()
        .map(|o| o.file_name.as_str())
        .collect();
    assert!(orphan_files.contains("balm.jar"));
    assert!(orphan_files.contains("corelib.jar"));

    // 4. 锁定 corelib.jar 版本后，不再把它判为孤儿
    content
        .set_locked(ContentKind::Mod, "corelib.jar", true)
        .unwrap();
    let remove_ws_locked = content
        .analyze_mod_impact(&["waystones.jar".to_owned()], ImpactAction::Remove)
        .unwrap();
    assert!(
        !remove_ws_locked
            .orphans
            .iter()
            .any(|o| o.file_name == "corelib.jar")
    );

    // 5. 再加入第二个也依赖 Balm 的模组（Crafting Tweaks）→ 卸载 Waystones 时绝不把 Balm 判为孤儿！
    make_jar(
        &mods.join("craftingtweaks.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"craftingtweaks","depends":{"balm":">=21.0"}}"#,
        )],
    );
    let remove_ws_shared = content
        .analyze_mod_impact(&["waystones.jar".to_owned()], ImpactAction::Remove)
        .unwrap();
    assert!(
        remove_ws_shared.orphans.is_empty(),
        "存在第二个依赖 Balm 的模组时，绝不能把 Balm 判为孤儿"
    );
}

#[test]
fn jarjar_server_side_library_detection_and_no_false_orphan_on_main_mod() {
    let dir = tempfile::tempdir().unwrap();
    let content = InstanceContent::new(dir.path(), dir.path().join(STORE_DIR));
    let mods = dir.path().join("mods");

    // 1. NeoForge 主模组 Create 内嵌 flywheel（Jar-in-Jar），且声明一条仅服务端依赖
    let flywheel_inner = make_zip_bytes(&[(
        "META-INF/neoforge.mods.toml",
        br#"
[[mods]]
modId="flywheel"
"#,
    )]);
    make_jar(
        &mods.join("create.jar"),
        &[
            (
                "META-INF/neoforge.mods.toml",
                br#"
[[mods]]
modId="create"

[[dependencies.create]]
modId="server_only_helper"
type="required"
side="SERVER"
"#,
            ),
            (
                "META-INF/jarjar/metadata.json",
                br#"{"jars":[{"path":"META-INF/jarjar/flywheel.jar"}]}"#,
            ),
            ("META-INF/jarjar/flywheel.jar", &flywheel_inner),
        ],
    );

    // 2. 官方声明的库（Fabric modmenu.badges: ["library"] + Forge FMLModType: GAMELIBRARY）
    make_jar(
        &mods.join("cloth-config.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"cloth-config","custom":{"modmenu":{"badges":["library"]}}}"#,
        )],
    );
    make_jar(
        &mods.join("fml-lib.jar"),
        &[
            (
                "META-INF/MANIFEST.MF",
                b"Manifest-Version: 1.0\r\nFMLModType: GAMELIBRARY\r\n",
            ),
            ("META-INF/mods.toml", b"[[mods]]\nmodId=\"fmllib\"\n"),
        ],
    );

    // 3. 附属模组依赖 Create（通过内嵌 flywheel）与官方库 cloth-config、fmllib
    make_jar(
        &mods.join("create-addon.jar"),
        &[(
            "META-INF/neoforge.mods.toml",
            br#"
[[mods]]
modId="create_addon"

[[dependencies.create_addon]]
modId="flywheel"
type="required"

[[dependencies.create_addon]]
modId="cloth-config"
type="required"

[[dependencies.create_addon]]
modId="fmllib"
type="required"
"#,
        )],
    );

    let create_meta = read_jar_deps(&mods.join("create.jar"));
    assert!(create_meta.provided_ids.contains(&"flywheel".to_owned()));
    assert!(
        !create_meta
            .required_ids
            .contains(&"server_only_helper".to_owned()),
        "side=SERVER 依赖不应算入客户端必选依赖"
    );
    assert!(!create_meta.is_library);
    assert!(read_jar_deps(&mods.join("cloth-config.jar")).is_library);
    assert!(read_jar_deps(&mods.join("fml-lib.jar")).is_library);

    // 写入旧版本缓存文件（version=0），验证启动时自动失效并重扫
    let store_dir = dir.path().join(STORE_DIR);
    std::fs::create_dir_all(&store_dir).unwrap();
    std::fs::write(
        store_dir.join(DEPS_CACHE_FILE),
        r#"{"version":0,"entries":{}}"#,
    )
    .unwrap();

    // 卸载 create-addon.jar：
    // - create.jar 既不是 auto_dependency 也不是 library → 绝不误判为孤儿！
    // - cloth-config.jar 与 fml-lib.jar 明确声明为库 → 应列为可选清理的孤儿前置（auto_dependency=false）
    let impact = content
        .analyze_mod_impact(&["create-addon.jar".to_owned()], ImpactAction::Remove)
        .unwrap();
    let orphan_files: BTreeSet<&str> = impact
        .orphans
        .iter()
        .map(|o| o.file_name.as_str())
        .collect();
    assert!(
        !orphan_files.contains("create.jar"),
        "卸载附属模组时不能把主内容模组 Create 误判为孤儿前置"
    );
    assert!(orphan_files.contains("cloth-config.jar"));
    assert!(orphan_files.contains("fml-lib.jar"));
    assert!(impact.orphans.iter().all(|o| !o.auto_dependency));
}

#[test]
fn parses_multiline_mods_toml_mcmod_info_and_quilt_provides() {
    let dir = tempfile::tempdir().unwrap();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();

    // 多行描述与行内表测试
    make_jar(
        &mods.join("toml_edge.jar"),
        &[(
            "META-INF/mods.toml",
            br#"
[[mods]]
modId="edge_mod"
description='''
line1
# not comment inside multiline
'''

[dependencies]
edge_mod=[{modId="curios",mandatory=true}]
"#,
        )],
    );
    let edge_meta = read_jar_deps(&mods.join("toml_edge.jar"));
    assert!(edge_meta.provided_ids.contains(&"edge_mod".to_owned()));
    assert!(edge_meta.required_ids.contains(&"curios".to_owned()));

    // mcmod.info 1.7.10/1.12.2 测试
    make_jar(
        &mods.join("legacy.jar"),
        &[(
            "mcmod.info",
            br#"[{"modid":"thaumcraft","name":"Thaumcraft","requiredMods":["baubles@1.5.2"]}]"#,
        )],
    );
    let legacy_meta = read_jar_deps(&mods.join("legacy.jar"));
    assert!(legacy_meta.provided_ids.contains(&"thaumcraft".to_owned()));
    assert!(legacy_meta.required_ids.contains(&"baubles".to_owned()));

    // quilt.mod.json provides 字符串与对象混合测试
    make_jar(
        &mods.join("quilt_alias.jar"),
        &[(
            "quilt.mod.json",
            br#"{"schema_version":1,"quilt_loader":{"id":"qsl_core","provides":["fabric-api-base",{"id":"quilted_helper"}]}}"#,
        )],
    );
    let quilt_meta = read_jar_deps(&mods.join("quilt_alias.jar"));
    assert!(quilt_meta.provided_ids.contains(&"qsl_core".to_owned()));
    assert!(
        quilt_meta
            .provided_ids
            .contains(&"fabric-api-base".to_owned())
    );
    assert!(
        quilt_meta
            .provided_ids
            .contains(&"quilted_helper".to_owned())
    );
}

#[test]
fn mod_relations_probes_jij_depends_breaks_disabled_and_rejects_traversal() {
    let dir = tempfile::tempdir().unwrap();
    let content = InstanceContent::new(dir.path(), dir.path().join(STORE_DIR));
    let mods = dir.path().join("mods");

    // 1. 内嵌两个子 JAR（一个正常 Fabric 子模块，一个仅含 MANIFEST 的纯库）
    let sub_a = make_zip_bytes(&[(
        "fabric.mod.json",
        br#"{"id":"fabric-api-base","name":"Fabric API Base","version":"0.4.42"}"#,
    )]);
    let sub_lib = make_zip_bytes(&[(
        "META-INF/MANIFEST.MF",
        b"Manifest-Version: 1.0\r\nAutomatic-Module-Name: com.example.jankson\r\nImplementation-Version: 1.2.3\r\n",
    )]);
    make_jar(
        &mods.join("hero-mod.jar"),
        &[
            (
                "fabric.mod.json",
                br#"{
                    "id": "hero_mod",
                    "name": "Hero Mod",
                    "version": "2.1.0",
                    "provides": ["hero-alias"],
                    "jars": [
                        {"file": "META-INF/jars/fabric-api-base.jar"},
                        {"file": "META-INF/jars/jankson-1.2.3.jar"}
                    ],
                    "depends": {
                        "fabricloader": ">=0.16.0",
                        "balm": ">=21.0",
                        "disabled_lib": "*",
                        "missing_core": ">=1.0"
                    },
                    "recommends": {
                        "opt_hud": "*"
                    },
                    "breaks": {
                        "bad_compat": "<2.0",
                        "absent_conflict": "*"
                    }
                }"#,
            ),
            ("META-INF/jars/fabric-api-base.jar", &sub_a),
            ("META-INF/jars/jankson-1.2.3.jar", &sub_lib),
        ],
    );

    // 同实例其他模组：balm（已启用）、disabled_lib（已停用）、bad_compat（已启用，触发冲突）、addon（反向依赖 hero_mod）
    make_jar(
        &mods.join("balm.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"balm","name":"Balm","version":"21.0.9"}"#,
        )],
    );
    make_jar(
        &mods.join("disabled-lib.jar.disabled"),
        &[(
            "fabric.mod.json",
            br#"{"id":"disabled_lib","name":"Disabled Lib","version":"1.0"}"#,
        )],
    );
    make_jar(
        &mods.join("bad-compat.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"bad_compat","name":"Bad Compat","version":"1.2"}"#,
        )],
    );
    make_jar(
        &mods.join("hero-addon.jar"),
        &[(
            "fabric.mod.json",
            br#"{"id":"hero_addon","name":"Hero Addon","depends":{"hero_mod":"*"}}"#,
        )],
    );

    // NeoForge JarJar 去重测试：metadata.json 的 artifact 与嵌套 JAR 的 mods.toml 同源，不应重复计数
    let flywheel_inner = make_zip_bytes(&[(
        "META-INF/neoforge.mods.toml",
        br#"
[[mods]]
modId="flywheel"
displayName="Flywheel"
version="1.0.1"
"#,
    )]);
    make_jar(
        &mods.join("create.jar.disabled"),
        &[
            (
                "META-INF/neoforge.mods.toml",
                br#"
[[mods]]
modId="create"
displayName="Create"
version="6.0.0"
"#,
            ),
            (
                "META-INF/jarjar/metadata.json",
                br#"{"jars":[{"identifier":{"group":"dev.engine_room","artifact":"flywheel-neoforge"},"path":"META-INF/jarjar/flywheel-neoforge-1.0.1.jar"}]}"#,
            ),
            ("META-INF/jarjar/flywheel-neoforge-1.0.1.jar", &flywheel_inner),
        ],
    );

    // 1. 验证 mod_deps() 顺带返回 embedded_count，且与 mod_relations() 严格一致
    let deps_graph = content.mod_deps().unwrap();
    assert_eq!(
        deps_graph.items.get("hero-mod.jar").unwrap().embedded_count,
        2
    );
    assert_eq!(
        deps_graph.items.get("create.jar").unwrap().embedded_count,
        1
    );
    assert_eq!(deps_graph.items.get("balm.jar").unwrap().embedded_count, 0);

    // 2. 验证 hero-mod.jar 的完整嵌套、依赖与冲突交叉比对
    let rel = content.mod_relations("hero-mod.jar").unwrap();
    assert!(rel.enabled);
    assert_eq!(rel.mod_id.as_deref(), Some("hero_mod"));
    assert_eq!(rel.name.as_deref(), Some("Hero Mod"));
    assert_eq!(rel.version.as_deref(), Some("2.1.0"));
    assert_eq!(rel.loader.as_deref(), Some("fabric"));
    assert_eq!(rel.provides, vec!["hero-alias"]);
    assert_eq!(rel.embedded.len(), 2);
    assert!(rel.embedded.iter().any(|e| {
        e.mod_id.as_deref() == Some("fabric-api-base")
            && e.version.as_deref() == Some("0.4.42")
            && e.jar_path.as_deref() == Some("META-INF/jars/fabric-api-base.jar")
    }));
    assert!(rel.embedded.iter().any(|e| {
        e.mod_id.as_deref() == Some("com.example.jankson") && e.version.as_deref() == Some("1.2.3")
    }));

    let find_dep = |id: &str| rel.depends.iter().find(|d| d.id == id).unwrap();
    assert_eq!(find_dep("balm").status, ConstraintStatus::MatchedEnabled);
    assert_eq!(find_dep("balm").matched_mods[0].file_name, "balm.jar");
    assert_eq!(
        find_dep("disabled_lib").status,
        ConstraintStatus::MatchedDisabled
    );
    assert_eq!(find_dep("missing_core").status, ConstraintStatus::Missing);
    assert_eq!(find_dep("fabricloader").status, ConstraintStatus::Builtin);
    assert!(find_dep("opt_hud").optional);
    assert_eq!(find_dep("opt_hud").status, ConstraintStatus::Missing);

    let bad = rel.breaks.iter().find(|b| b.id == "bad_compat").unwrap();
    assert_eq!(bad.status, ConstraintStatus::MatchedEnabled);
    assert_eq!(bad.matched_mods[0].file_name, "bad-compat.jar");
    let absent = rel
        .breaks
        .iter()
        .find(|b| b.id == "absent_conflict")
        .unwrap();
    assert_eq!(absent.status, ConstraintStatus::Missing);

    assert_eq!(rel.required_by.len(), 1);
    assert_eq!(rel.required_by[0].file_name, "hero-addon.jar");

    // 3. 停用模组（无论传 `create.jar` 还是 `create.jar.disabled`）均可探测，且 JarJar 不重复计数
    let create_rel = content.mod_relations("create.jar").unwrap();
    assert!(!create_rel.enabled);
    assert_eq!(create_rel.file_name, "create.jar");
    assert_eq!(create_rel.embedded.len(), 1);
    assert_eq!(create_rel.embedded[0].mod_id.as_deref(), Some("flywheel"));
    assert_eq!(create_rel.embedded[0].name, "Flywheel");
    assert_eq!(
        content.mod_relations("create.jar.disabled").unwrap(),
        create_rel
    );

    // 4. 拦截路径穿越与非模组扩展名
    assert!(content.mod_relations("../evil.jar").is_err());
    assert!(content.mod_relations("notes.txt").is_err());
    assert!(content.mod_relations("not-exist.jar").is_err());
}
