use super::tests::{instance, staged};
use super::*;

fn test_plan_item(
    source: ContentSource,
    project_id: &str,
    version_id: &str,
    kind: ContentKind,
    reason: modrinth::PlanReason,
) -> modrinth::PlanItem {
    modrinth::PlanItem {
        project_id: project_id.to_owned(),
        version_id: version_id.to_owned(),
        title: format!("Title {project_id}"),
        version_number: "1.0.0".to_owned(),
        file_name: format!("{project_id}.jar"),
        size: 1024.0,
        kind,
        icon_url: None,
        reason,
        source,
        delivery: Delivery::Direct,
        page_url: None,
    }
}

#[test]
fn batch_merge_deduplicates_shared_dependencies_and_upgrades_requested_reason() {
    use modrinth::PlanReason::{Dependency, Requested};
    let plans = vec![
        vec![
            test_plan_item(
                ContentSource::Modrinth,
                "sodium",
                "v-sodium",
                ContentKind::Mod,
                Requested,
            ),
            test_plan_item(
                ContentSource::Modrinth,
                "fabric-api",
                "v-fapi",
                ContentKind::Mod,
                Dependency,
            ),
        ],
        vec![
            test_plan_item(
                ContentSource::Modrinth,
                "lithium",
                "v-lithium",
                ContentKind::Mod,
                Requested,
            ),
            test_plan_item(
                ContentSource::Modrinth,
                "fabric-api",
                "v-fapi",
                ContentKind::Mod,
                Dependency,
            ),
            test_plan_item(
                ContentSource::Modrinth,
                "cloth-config",
                "v-cloth",
                ContentKind::Mod,
                Dependency,
            ),
        ],
        // 用户同时显式选中了布料配置，优先级应从 Dependency 升为 Requested
        vec![test_plan_item(
            ContentSource::Modrinth,
            "cloth-config",
            "v-cloth",
            ContentKind::Mod,
            Requested,
        )],
    ];

    let merged = merge_batch_plans(plans);
    let ids: Vec<(&str, modrinth::PlanReason)> = merged
        .iter()
        .map(|i| (i.project_id.as_str(), i.reason))
        .collect();
    assert_eq!(
        ids,
        vec![
            ("sodium", Requested),
            ("lithium", Requested),
            ("cloth-config", Requested),
            ("fabric-api", Dependency),
        ]
    );
}

#[test]
fn batch_merge_preserves_order_and_separates_platforms() {
    use modrinth::PlanReason::{Dependency, Requested, ShaderLoader};
    let plans = vec![
        vec![
            test_plan_item(
                ContentSource::Modrinth,
                "bsl-shaders",
                "v-bsl",
                ContentKind::Shader,
                Requested,
            ),
            test_plan_item(
                ContentSource::Modrinth,
                "iris",
                "v-iris",
                ContentKind::Mod,
                ShaderLoader,
            ),
        ],
        vec![
            test_plan_item(
                ContentSource::CurseForge,
                "12345",
                "cf-1",
                ContentKind::Mod,
                Requested,
            ),
            test_plan_item(
                ContentSource::CurseForge,
                "99999",
                "cf-dep",
                ContentKind::Mod,
                Dependency,
            ),
        ],
        // Modrinth 同 ID 字符串但不同平台不应互相抵消
        vec![test_plan_item(
            ContentSource::Modrinth,
            "12345",
            "mr-1",
            ContentKind::Mod,
            Requested,
        )],
    ];

    let merged = merge_batch_plans(plans);
    assert_eq!(merged.len(), 5);
    assert_eq!(merged[0].project_id, "bsl-shaders");
    assert_eq!(merged[1].project_id, "12345");
    assert_eq!(merged[1].source, ContentSource::CurseForge);
    assert_eq!(merged[2].project_id, "12345");
    assert_eq!(merged[2].source, ContentSource::Modrinth);
    assert_eq!(merged[3].reason, ShaderLoader);
    assert_eq!(merged[4].reason, Dependency);
}

#[tokio::test]
async fn batch_finish_install_commits_single_history_and_undoes_atomically() {
    let (_dir, content) = instance();
    let batch = staged(
        &content,
        &[
            ("sodium.jar", b"sodium-bytes"),
            ("lithium.jar", b"lithium-bytes"),
            ("fabric-api.jar", b"fapi-bytes"),
        ],
    );

    content.finish_install(batch).await.unwrap();

    let installed = content.list(ContentKind::Mod).unwrap();
    assert_eq!(installed.len(), 3);
    let history = content.history();
    assert_eq!(history.len(), 1, "批量安装应仅生成 1 条可撤销历史记录");

    content.rollback(&history[0].id).await.unwrap();
    assert!(
        content.list(ContentKind::Mod).unwrap().is_empty(),
        "整批撤销后应完整移除全部批量安装的模组"
    );
}
