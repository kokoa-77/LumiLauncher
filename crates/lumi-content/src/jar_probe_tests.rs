use super::*;
use std::io::Write;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default();
        for (name, data) in entries {
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    buf.into_inner()
}

#[test]
fn parses_72_byte_folded_optifine_manifest_and_tweak_class() {
    let manifest = concat!(
        "Manifest-Version: 1.0\r\n",
        "Implementation-Title: Opti\r\n",
        " Fine HD U M5\r\n",
        "Implementation-Version: 1.8.9_HD_\r\n",
        " U_M5\r\n",
        "TweakClass: optifine.OptiFineForge\r\n",
        " Tweaker\r\n",
    );
    let zip = build_zip(&[
        ("META-INF/MANIFEST.MF", manifest.as_bytes()),
        ("optifine/Config.class", b"\xCA\xFE\xBA\xBE"),
    ]);
    let probe = probe_jar_bytes(&zip).unwrap();
    assert!(probe.is_optifine);
    assert_eq!(probe.mod_id.as_deref(), Some("optifine"));
    assert_eq!(probe.name.as_deref(), Some("OptiFine HD U M5"));
    assert_eq!(probe.version.as_deref(), Some("1.8.9_HD_U_M5"));
    assert_eq!(
        probe.tweak_class.as_deref(),
        Some("optifine.OptiFineForgeTweaker")
    );
    assert_eq!(probe.loader.as_deref(), Some("optifine"));
}

#[test]
fn recognizes_kotlinforforge_langprovider_with_jij() {
    let inner = build_zip(&[(
        "META-INF/mods.toml",
        br#"
modLoader="javafml"
loaderVersion="[47,)"
[[mods]]
modId="kotlinforforge"
version="4.12.0"
displayName="Kotlin for Forge"
"#,
    )]);
    let jarjar_meta = br#"{"jars":[{"identifier":{"group":"thedarkcolour","artifact":"kfflang"},"path":"META-INF/jarjar/kfflang-4.12.0.jar"}]}"#;
    let manifest =
        b"Manifest-Version: 1.0\r\nFMLModType: LANGPROVIDER\r\nImplementation-Version: 4.12.0\r\n";
    let outer = build_zip(&[
        ("META-INF/MANIFEST.MF", manifest),
        ("META-INF/jarjar/metadata.json", jarjar_meta),
        (
            "META-INF/services/net.minecraftforge.forgespi.locating.IModLocator",
            b"thedarkcolour.kotlinforforge.KotlinModLocator\n",
        ),
        ("META-INF/jarjar/kfflang-4.12.0.jar", &inner),
    ]);
    let probe = probe_jar_bytes(&outer).unwrap();
    assert!(probe.is_language_provider_or_library);
    assert_eq!(probe.fml_mod_type.as_deref(), Some("LANGPROVIDER"));
    assert!(probe.has_recognized_identity());
    assert!(probe.matches_id("kotlinforforge"));
    assert!(probe.matches_id("kfflang"));
}

#[test]
fn parses_jsonc_fabric_mod_json_with_java_and_breaks() {
    let jsonc = r#"{
      // 野生注释 + 尾逗号
      "schemaVersion": 1,
      "id": "sodium",
      "version": "0.6.13",
      "name": "Sodium",
      "provides": ["indium"],
      "depends": {
        "fabricloader": ">=0.16.0",
        "minecraft": ["1.21.1", "1.21.4"],
        "java": ">=21",
      },
      "breaks": {
        "optifabric": "*",
      },
      "mixins": ["sodium.mixins.json"],
    }"#
    .as_bytes();
    let zip = build_zip(&[
        ("fabric.mod.json", jsonc),
        ("sodium.mixins.json", br#"{"required":true}"#),
    ]);
    let probe = probe_jar_bytes(&zip).unwrap();
    assert_eq!(probe.loader.as_deref(), Some("fabric"));
    assert_eq!(probe.mod_id.as_deref(), Some("sodium"));
    assert!(probe.has_mixin_config);
    assert_eq!(probe.minecraft_range.as_deref(), Some("1.21.1 || 1.21.4"));
    assert_eq!(probe.java_range.as_ref().unwrap().min_major(), Some(21));
    assert!(probe.matches_id("indium"));
    assert_eq!(probe.breaks.len(), 1);
    assert_eq!(probe.breaks[0].id, "optifabric");
}

#[test]
fn parses_litemod_with_mixin_tweaker_and_jar_version_placeholder() {
    let litemod = br#"{
      "name": "VoxelMap",
      "version": "1.6.22",
      "mcversion": "1.8.9",
      "mixinConfigs": ["mixins.voxelmap.json"]
    }"#;
    let zip = build_zip(&[
        ("litemod.json", litemod),
        ("org/spongepowered/asm/launch/MixinTweaker.class", b"class"),
    ]);
    let probe = probe_jar_bytes(&zip).unwrap();
    assert_eq!(probe.loader.as_deref(), Some("liteloader"));
    assert_eq!(probe.mod_id.as_deref(), Some("VoxelMap"));
    assert_eq!(probe.minecraft_range.as_deref(), Some("1.8.9"));
    assert!(probe.has_mixin_config);

    let neo = build_zip(&[
        (
            "META-INF/MANIFEST.MF",
            b"Manifest-Version: 1.0\r\nImplementation-Version: 3.7.0\r\n",
        ),
        (
            "META-INF/neoforge.mods.toml",
            br#"
modLoader="javafml"
loaderVersion="[1,)"
[[mods]]
modId="i18nupdatemod"
version="${file.jarVersion}"
displayName="I18nUpdateMod"
[[dependencies.i18nupdatemod]]
modId="kotlinforforge"
type="required"
versionRange="[4.0,)"
[[dependencies.i18nupdatemod]]
modId="optifine"
type="incompatible"
versionRange="*"
"#,
        ),
    ]);
    let neo_probe = probe_jar_bytes(&neo).unwrap();
    assert_eq!(neo_probe.loader.as_deref(), Some("neoforge"));
    assert_eq!(neo_probe.version.as_deref(), Some("3.7.0"));
    assert!(neo_probe.depends.iter().any(|d| d.id == "kotlinforforge"));
    assert!(neo_probe.breaks.iter().any(|b| b.id == "optifine"));
}

#[test]
fn isolates_legacy_mcmod_info_range_from_bundled_modern_mods_toml() {
    let zip = build_zip(&[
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
    ]);
    let probe = probe_jar_bytes(&zip).unwrap();
    assert_eq!(
        probe
            .loader_minecraft_ranges
            .get("forge")
            .map(String::as_str),
        Some("[1.17.1,)")
    );
    assert_eq!(
        probe
            .loader_minecraft_ranges
            .get("forge_legacy")
            .map(String::as_str),
        Some("1.8.9")
    );
    assert_eq!(
        probe.minecraft_range_for(Some("forge"), true, false),
        Some(("1.8.9", false))
    );
    assert_eq!(
        probe.minecraft_range_for(Some("forge"), false, false),
        Some(("[1.17.1,)", true))
    );
}

#[test]
fn isolates_per_loader_java_ranges_in_dual_manifest_jar() {
    let zip = build_zip(&[
        (
            "META-INF/mods.toml",
            br#"
modLoader="javafml"
loaderVersion="[47,)"
[[mods]]
modId="dualmod"
version="1.0.0"
[[dependencies.dualmod]]
modId="java"
mandatory=true
versionRange="[17,)"
"#,
        ),
        (
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"dualmod","version":"1.0.0","depends":{"java":">=21"}}"#,
        ),
    ]);
    let probe = probe_jar_bytes(&zip).unwrap();
    assert_eq!(
        probe
            .java_range_for(Some("forge"))
            .and_then(|s| s.min_major()),
        Some(17)
    );
    assert_eq!(
        probe
            .java_range_for(Some("fabric"))
            .and_then(|s| s.min_major()),
        Some(21)
    );

    let fabric_only_java = build_zip(&[
        (
            "META-INF/mods.toml",
            br#"
modLoader="javafml"
loaderVersion="[47,)"
[[mods]]
modId="dualmod"
version="1.0.0"
"#,
        ),
        (
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"dualmod","version":"1.0.0","depends":{"java":">=25"}}"#,
        ),
    ]);
    let probe2 = probe_jar_bytes(&fabric_only_java).unwrap();
    assert_eq!(probe2.java_range_for(Some("forge")), None);
    assert_eq!(
        probe2
            .java_range_for(Some("fabric"))
            .and_then(|s| s.min_major()),
        Some(25)
    );
}

#[test]
fn parses_bom_and_non_strict_neoforge_mods_toml() {
    // 1. 带 UTF-8 BOM 的 26.4 NeoForge 清单
    let mut bom_toml = b"\xEF\xBB\xBF".to_vec();
    bom_toml.extend_from_slice(
        br#"modLoader="javafml"
[[mods]]
modId="ice_age"
version="1.2.0"
displayName="Ice Age Mod"
[[dependencies.ice_age]]
modId="minecraft"
type="required"
versionRange="[26.4,26.5)"
"#,
    );
    let zip_bom = build_zip(&[("META-INF/neoforge.mods.toml", &bom_toml)]);
    let probe_bom = probe_jar_bytes(&zip_bom).unwrap();
    assert_eq!(probe_bom.loader.as_deref(), Some("neoforge"));
    assert_eq!(probe_bom.mod_id.as_deref(), Some("ice_age"));
    assert_eq!(probe_bom.minecraft_range.as_deref(), Some("[26.4,26.5)"));

    // 2. 非严格 TOML（例如重复 displayName 键会导致严格 TOML 解析器报错）
    let broken_toml = br#"modLoader="javafml"
[[mods]]
modId="deepfreeze"
displayName="Deep Freeze"
displayName="Deep Freeze Duplicate"
version="${file.jarVersion}"
[[dependencies.deepfreeze]]
modId="minecraft"
type="required"
versionRange="[26.4,)"
"#;
    let zip_broken = build_zip(&[
        (
            "META-INF/MANIFEST.MF",
            b"Manifest-Version: 1.0\r\nImplementation-Version: 26.4.1\r\n",
        ),
        ("META-INF/neoforge.mods.toml", broken_toml),
    ]);
    let probe_broken = probe_jar_bytes(&zip_broken).unwrap();
    assert_eq!(probe_broken.loader.as_deref(), Some("neoforge"));
    assert!(probe_broken.loader_ids.iter().any(|l| l == "neoforge"));
    assert_eq!(probe_broken.mod_id.as_deref(), Some("deepfreeze"));
    assert_eq!(probe_broken.name.as_deref(), Some("Deep Freeze"));
    assert_eq!(probe_broken.version.as_deref(), Some("26.4.1"));
    assert_eq!(
        probe_broken.minecraft_range_for(Some("neoforge"), false, false),
        Some(("[26.4,)", true))
    );
}

#[test]
fn mcmod_info_java_range_attaches_to_forge_legacy_not_quilt() {
    let mcmod = br#"[{"modid":"oldmod","name":"Old Mod","version":"1.0","mcversion":"1.12.2","requiredMods":["java@8"]}]"#;
    let zip = build_zip(&[("mcmod.info", mcmod)]);
    let probe = probe_jar_bytes(&zip).unwrap();
    assert!(probe.loader_java_ranges.contains_key("forge_legacy"));
    assert!(!probe.loader_java_ranges.contains_key("quilt"));
    assert_eq!(
        probe
            .java_range_for(Some("forge"))
            .and_then(|s| s.min_major()),
        Some(8)
    );
}
