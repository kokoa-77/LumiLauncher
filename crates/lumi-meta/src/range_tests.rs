use super::*;

#[test]
fn maven_ranges_handle_unions_open_closed_bounds_and_exact() {
    let range = VersionSet::parse_maven("[1.20,1.20.2),[1.20.4]").unwrap();
    assert!(range.contains("1.20"));
    assert!(range.contains("1.20.1"));
    assert!(!range.contains("1.20.2"));
    assert!(!range.contains("1.20.3"));
    assert!(range.contains("1.20.4"));
    assert!(!range.contains("1.20.5"));

    let open = VersionSet::parse_maven("[47.4.0,)").unwrap();
    assert!(open.contains("47.4.0"));
    assert!(open.contains("47.4.12"));
    assert!(!open.contains("47.3.9"));
}

#[test]
fn fabric_semver_ranges_support_and_or_caret_tilde_x_and_complement() {
    let and_range = VersionSet::parse_fabric(">=0.100.0 <0.105.0").unwrap();
    assert!(and_range.contains("0.100.0"));
    assert!(and_range.contains("0.104.9"));
    assert!(!and_range.contains("0.105.0"));
    assert!(!and_range.contains("0.99.0"));

    let or_range = VersionSet::parse_fabric_json(&serde_json::json!(["^4.4.0", "~5.1.0"])).unwrap();
    assert!(or_range.contains("4.9.1"));
    assert!(!or_range.contains("5.0.0"));
    assert!(or_range.contains("5.1.8"));
    assert!(!or_range.contains("5.2.0"));

    let x_range = VersionSet::parse_fabric("1.20.x").unwrap();
    assert!(x_range.contains("1.20.0"));
    assert!(x_range.contains("1.20.6"));
    assert!(!x_range.contains("1.21.0"));

    let breaks = VersionSet::parse_fabric("<1.5.0").unwrap();
    let allowed = breaks.complement();
    assert!(!allowed.contains("1.4.9"));
    assert!(allowed.contains("1.5.0"));

    let a = VersionSet::parse_maven("[1.0, 2.0)").unwrap();
    let b = VersionSet::parse_maven("[2.0, 3.0]").unwrap();
    let merged = a.union(&b);
    assert_eq!(merged.intervals().len(), 1);
    assert!(merged.contains("2.0"));
}

#[test]
fn java_version_set_preserves_upper_bounds_and_intersects_cleanly() {
    let launchwrapper = JavaVersionSet::parse_spec("[8, 8]").unwrap();
    assert!(launchwrapper.contains(8));
    assert!(!launchwrapper.contains(17));
    assert!(!launchwrapper.contains(21));
    assert!(!launchwrapper.contains(26));

    let bounded = JavaVersionSet::parse_spec(">=21 <26").unwrap();
    assert!(!bounded.contains(17));
    assert!(bounded.contains(21));
    assert!(bounded.contains(25));
    assert!(!bounded.contains(26));
    assert_eq!(bounded.min_major(), Some(21));
    assert_eq!(bounded.max_major(), Some(25));

    let gtnh = JavaVersionSet::from_majors(&[17, 21, 25]);
    let mod_req = JavaVersionSet::parse_spec(">=21").unwrap();
    let inter = gtnh.intersect(&mod_req);
    assert_eq!(inter.ranges(), &[(21, 21), (25, 25)]);
    assert_eq!(parse_java_major("26.0.2.1"), Some(26));
    assert_eq!(parse_java_major("1.8.0_381"), Some(8));
}

#[test]
fn pack_format_spec_handles_1_21_11_and_two_dimensional_min_max_format() {
    assert_eq!(
        expected_resource_pack_format("1.21.11"),
        Some(PackFormatVersion(75, 0)),
        "1.21.11 不能被 starts_with(\"1.21\") 错判成 34"
    );
    assert_eq!(
        expected_resource_pack_format("1.21.1"),
        Some(PackFormatVersion(34, 0))
    );

    let modern = serde_json::json!({
        "min_format": [69, 0],
        "max_format": [75, 0]
    });
    let spec = PackFormatSpec::parse_mcmeta(&modern).unwrap();
    assert!(spec.matches(PackFormatVersion(75, 0)));
    assert!(spec.matches(PackFormatVersion(69, 0)));
    assert!(!spec.matches(PackFormatVersion(55, 0)));
    assert!(!spec.matches(PackFormatVersion(75, 1)));
}

#[test]
fn parses_version_json_pack_format_variants_and_rejects_unknown_future_static() {
    assert_eq!(
        parse_resource_pack_format_from_version_json(
            br#"{"id":"26.4","pack_version":{"resource":104,"data":110}}"#
        ),
        Some(PackFormatVersion(104, 0))
    );
    assert_eq!(
        parse_resource_pack_format_from_version_json(
            br#"{"id":"27.1","pack_version":{"resource_major":150,"resource_minor":2}}"#
        ),
        Some(PackFormatVersion(150, 2))
    );
    assert_eq!(
        parse_resource_pack_format_from_version_json(br#"{"pack_version":{"resource":[104,3]}}"#),
        Some(PackFormatVersion(104, 3))
    );
    assert_eq!(
        parse_resource_pack_format_from_version_json(
            br#"{"pack_version":{"resource":{"major":108,"minor":1}}}"#
        ),
        Some(PackFormatVersion(108, 1))
    );
    assert_eq!(parse_resource_pack_format_from_version_json(b"{}"), None);
    assert_eq!(
        parse_resource_pack_format_from_version_json(b"not-json"),
        None
    );

    assert_eq!(
        expected_resource_pack_format("26.4"),
        Some(PackFormatVersion(104, 0))
    );
    assert_eq!(expected_resource_pack_format("27.1"), None);
}

#[test]
fn java_lts_cadence_and_preferred_major_avoid_hardcoded_upper_bounds() {
    for lts in [8, 11, 17, 21, 25, 29, 33] {
        assert!(is_java_lts(lts), "Java {lts} 应判定为 LTS");
    }
    for non_lts in [7, 9, 16, 18, 20, 22, 24, 26, 28, 30] {
        assert!(!is_java_lts(non_lts), "Java {non_lts} 不应判定为 LTS");
    }
    assert_eq!(next_java_lts(8), 11);
    assert_eq!(next_java_lts(11), 17);
    assert_eq!(next_java_lts(17), 21);
    assert_eq!(next_java_lts(21), 25);
    assert_eq!(next_java_lts(24), 25);
    assert_eq!(next_java_lts(25), 29);
    assert_eq!(next_java_lts(29), 33);

    assert_eq!(
        crate::patches::preferred_java_major(&[17, 21, 25]),
        Some(21)
    );
    assert_eq!(
        crate::patches::preferred_java_major(&[24, 25, 26]),
        Some(25)
    );
    assert_eq!(
        crate::patches::preferred_java_major(&[28, 29, 30]),
        Some(29)
    );
    assert_eq!(crate::patches::preferred_java_major(&[22, 23]), Some(23));
}
