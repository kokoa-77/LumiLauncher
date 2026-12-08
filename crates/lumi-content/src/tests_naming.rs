use std::collections::BTreeMap;

use super::*;
use crate::claim::ManualFile;
use crate::ops_active::{current_shader, enabled_resource_packs};

fn sha1_of(bytes: &[u8]) -> String {
    lumi_net::to_hex(&<sha1::Sha1 as sha1::Digest>::digest(bytes))
}

fn instance() -> (tempfile::TempDir, InstanceContent) {
    let dir = tempfile::tempdir().unwrap();
    let content = InstanceContent::new(dir.path(), dir.path().join(STORE_DIR));
    (dir, content)
}

fn make_record(
    source: ContentSource,
    project_id: &str,
    version_id: &str,
    title: &str,
    version_number: &str,
    upstream_file_name: Option<&str>,
) -> Record {
    Record {
        project_id: project_id.to_owned(),
        version_id: version_id.to_owned(),
        title: title.to_owned(),
        version_number: version_number.to_owned(),
        icon_url: None,
        source,
        auto_dependency: false,
        dep_projects: Vec::new(),
        upstream_file_name: upstream_file_name.map(str::to_owned),
    }
}

fn make_manual(kind: ContentKind, project_id: u32, file_name: &str, sha1: &str) -> ManualFile {
    ManualFile {
        project_id,
        file_id: 9001,
        project_name: "ManualProject".to_owned(),
        display_name: "1.0".to_owned(),
        file_name: file_name.to_owned(),
        size: 16.0,
        required: true,
        kind,
        page_url: None,
        icon_url: None,
        sha1: sha1.to_owned(),
        path: format!("{}/{file_name}", kind.folder()),
    }
}

type InstallRow<'a> = (
    ContentKind,
    &'a str,
    &'a str,
    &'a str,
    ContentSource,
    &'a [u8],
    bool,
);

struct UpdateSpec<'a> {
    kind: ContentKind,
    old_file_name: &'a str,
    new_upstream_name: &'a str,
    source: ContentSource,
    project_id: &'a str,
    new_bytes: &'a [u8],
    is_manual: bool,
}

fn build_staged_install(content: &InstanceContent, items: Vec<InstallRow<'_>>) -> StagedInstall {
    let dir = new_staging_dir(content.store.root());
    let mut entries = Vec::new();
    let mut manual = Vec::new();
    for (kind, file_name, project_id, title, source, bytes, is_manual) in items {
        let sha1 = sha1_of(bytes);
        let urls = if is_manual {
            let pid = project_id.parse().unwrap_or(1);
            manual.push(make_manual(kind, pid, file_name, &sha1));
            None
        } else {
            Some(vec![format!("https://cdn.example/{file_name}")])
        };
        entries.push(Prepared {
            kind,
            file_name: file_name.to_owned(),
            sha1,
            size: bytes.len() as u64,
            urls,
            record: make_record(source, project_id, "v1", title, "1.0", Some(file_name)),
        });
    }
    StagedInstall {
        prepared: PreparedInstall { entries, manual },
        dir,
    }
}

fn build_staged_update(content: &InstanceContent, spec: UpdateSpec<'_>) -> StagedUpdate {
    let dir = new_staging_dir(content.store.root());
    let sha1 = sha1_of(spec.new_bytes);
    let mut manual = Vec::new();
    let urls = if spec.is_manual {
        manual.push(make_manual(
            spec.kind,
            spec.project_id.parse().unwrap_or(1),
            spec.new_upstream_name,
            &sha1,
        ));
        None
    } else {
        Some(vec![format!(
            "https://cdn.example/{}",
            spec.new_upstream_name
        )])
    };
    StagedUpdate {
        prepared: PreparedUpdate {
            entries: vec![PreparedUpdateEntry {
                update: UpdateInfo {
                    kind: spec.kind,
                    file_name: spec.old_file_name.to_owned(),
                    title: "Item".to_owned(),
                    current_version: Some("1.0".to_owned()),
                    version_id: "v2".to_owned(),
                    version_number: "2.0".to_owned(),
                    source: spec.source,
                    project_id: Some(spec.project_id.to_owned()),
                    delivery: if spec.is_manual {
                        Delivery::Manual
                    } else {
                        Delivery::Direct
                    },
                    page_url: None,
                },
                project_id: spec.project_id.to_owned(),
                new_name: spec.new_upstream_name.to_owned(),
                upstream_file_name: spec.new_upstream_name.to_owned(),
                sha1,
                size: spec.new_bytes.len() as u64,
                urls,
                source: spec.source,
            }],
            manual,
        },
        dir,
    }
}

fn write_staged_install_payload(staged: &StagedInstall, payloads: &[&[u8]]) {
    for (entry, bytes) in staged.prepared.entries.iter().zip(payloads.iter()) {
        if entry.urls.is_some() {
            let p = staged.path_of(entry).unwrap();
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
    }
}

fn write_staged_update_payload(staged: &StagedUpdate, new_bytes: &[u8]) {
    for (idx, entry) in staged.prepared.entries.iter().enumerate() {
        if entry.urls.is_some() {
            let path = staged.path_of(idx, &entry.new_name).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, new_bytes).unwrap();
        }
    }
}

#[test]
fn apply_naming_covers_all_content_kinds_and_syncs_manual_claims() {
    let dir = tempfile::tempdir().unwrap();
    let content = InstanceContent::new(dir.path(), dir.path().join(STORE_DIR));
    let mut staged = build_staged_install(
        &content,
        vec![
            (
                ContentKind::Mod,
                "sodium-0.6.jar",
                "AANobbMI",
                "Sodium",
                ContentSource::Modrinth,
                b"m",
                false,
            ),
            (
                ContentKind::Shader,
                "comp-r5.zip",
                "shader1",
                "Complementary",
                ContentSource::Modrinth,
                b"s",
                false,
            ),
            (
                ContentKind::ResourcePack,
                "fresh-1.9.zip",
                "12345",
                "Fresh",
                ContentSource::CurseForge,
                b"r",
                true,
            ),
        ],
    );
    staged
        .prepared
        .apply_naming(FileNamingOptions::default(), |_, id| match id {
            "AANobbMI" => Some("钠".to_owned()),
            "shader1" => Some("补充光影".to_owned()),
            "12345" => Some("灵动动画".to_owned()),
            _ => None,
        });
    assert_eq!(staged.prepared.entries[0].file_name, "[钠] sodium-0.6.jar");
    assert_eq!(
        staged.prepared.entries[1].file_name,
        "[补充光影] comp-r5.zip"
    );
    assert_eq!(
        staged.prepared.entries[2].file_name,
        "[灵动动画] fresh-1.9.zip"
    );
    assert_eq!(
        staged.prepared.manual[0].file_name,
        "[灵动动画] fresh-1.9.zip"
    );
    assert_eq!(
        staged.prepared.manual[0].path,
        "resourcepacks/[灵动动画] fresh-1.9.zip"
    );

    // 关闭开关时恢复干净原文件名，补件同步还原
    staged.prepared.apply_naming(
        FileNamingOptions {
            append_chinese_name_on_download: false,
            preserve_local_affixes_on_update: true,
        },
        |_, _| Some("不应该加".to_owned()),
    );
    assert_eq!(staged.prepared.entries[0].file_name, "sodium-0.6.jar");
    assert_eq!(staged.prepared.manual[0].file_name, "fresh-1.9.zip");
}

#[tokio::test]
async fn finish_install_dedups_same_hash_and_replaces_stripped_base_conflict() {
    let (_dir, content) = instance();

    // 1. 先装无前缀版本（带 auto_dependency = true）
    let mut first = build_staged_install(
        &content,
        vec![(
            ContentKind::Mod,
            "sodium-0.6.0.jar",
            "AANobbMI",
            "Sodium",
            ContentSource::Modrinth,
            b"same-bytes",
            false,
        )],
    );
    first.prepared.entries[0].record.auto_dependency = true;
    write_staged_install_payload(&first, &[b"same-bytes"]);
    content.finish_install(first).await.unwrap();

    // 2. 开启中文前缀再装同一文件（同哈希不同文件名）：必须跳过，且解除 auto_dependency
    let mut second = build_staged_install(
        &content,
        vec![(
            ContentKind::Mod,
            "sodium-0.6.0.jar",
            "AANobbMI",
            "Sodium",
            ContentSource::Modrinth,
            b"same-bytes",
            false,
        )],
    );
    second
        .prepared
        .apply_naming(FileNamingOptions::default(), |_, _| Some("钠".to_owned()));
    write_staged_install_payload(&second, &[b"same-bytes"]);
    content.finish_install(second).await.unwrap();

    let items = content.list(ContentKind::Mod).unwrap();
    assert_eq!(items.len(), 1, "同哈希不得装出双份文件");
    assert_eq!(items[0].file_name, "sodium-0.6.0.jar");
    assert!(!content.load_records()["mods/sodium-0.6.0.jar"].auto_dependency);

    // 3. 若新装的 [钠] sodium-0.6.0.jar 内容不同（剥前缀基础名冲突），旧文件收进仓库，仅留新文件且可回滚
    let mut third = build_staged_install(
        &content,
        vec![(
            ContentKind::Mod,
            "sodium-0.6.0.jar",
            "AANobbMI",
            "Sodium",
            ContentSource::Modrinth,
            b"rebuilt-bytes",
            false,
        )],
    );
    third
        .prepared
        .apply_naming(FileNamingOptions::default(), |_, _| Some("钠".to_owned()));
    write_staged_install_payload(&third, &[b"rebuilt-bytes"]);
    content.finish_install(third).await.unwrap();

    let after = content.list(ContentKind::Mod).unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].file_name, "[钠] sodium-0.6.0.jar");
    assert_eq!(
        std::fs::read(
            content
                .folder(ContentKind::Mod)
                .join("[钠] sodium-0.6.0.jar")
        )
        .unwrap(),
        b"rebuilt-bytes"
    );

    let hist_id = content.history()[0].id.clone();
    content.rollback(&hist_id).await.unwrap();
    let rolled = content.list(ContentKind::Mod).unwrap();
    assert_eq!(rolled.len(), 1);
    assert_eq!(rolled[0].file_name, "sodium-0.6.0.jar");
    assert_eq!(
        std::fs::read(content.folder(ContentKind::Mod).join("sodium-0.6.0.jar")).unwrap(),
        b"same-bytes"
    );
}

#[tokio::test]
async fn update_preserves_affixes_via_cache_and_orphan_record_and_handles_disabled() {
    let (_dir, content) = instance();

    // 安装初始文件 [钠] sodium-0.5.jar，记录 upstream_file_name = sodium-0.5.jar 与缓存
    let mut install = build_staged_install(
        &content,
        vec![(
            ContentKind::Mod,
            "sodium-0.5.jar",
            "AANobbMI",
            "Sodium",
            ContentSource::Modrinth,
            b"sodium-v5",
            false,
        )],
    );
    install
        .prepared
        .apply_naming(FileNamingOptions::default(), |_, _| Some("钠".to_owned()));
    write_staged_install_payload(&install, &[b"sodium-v5"]);
    content.finish_install(install).await.unwrap();

    // 玩家在文件夹手工改名并停用（.disabled）
    let mods_dir = content.folder(ContentKind::Mod);
    std::fs::rename(
        mods_dir.join("[钠] sodium-0.5.jar"),
        mods_dir.join("【测试】[钠] sodium-0.5-自用.jar.disabled"),
    )
    .unwrap();

    let mut staged_upd = build_staged_update(
        &content,
        UpdateSpec {
            kind: ContentKind::Mod,
            old_file_name: "【测试】[钠] sodium-0.5-自用.jar",
            new_upstream_name: "sodium-0.6.jar",
            source: ContentSource::Modrinth,
            project_id: "AANobbMI",
            new_bytes: b"sodium-v6",
            is_manual: false,
        },
    );
    content
        .apply_update_naming(
            &mut staged_upd.prepared,
            FileNamingOptions::default(),
            |_, _| Some("钠".to_owned()),
        )
        .await;
    assert_eq!(
        staged_upd.prepared.entries[0].new_name,
        "【测试】[钠] sodium-0.6-自用.jar"
    );
    write_staged_update_payload(&staged_upd, b"sodium-v6");
    content.finish_update(staged_upd, "更新").await.unwrap();

    assert!(
        mods_dir
            .join("【测试】[钠] sodium-0.6-自用.jar.disabled")
            .is_file(),
        "停用模组更新后保留前后缀及 .disabled 状态"
    );
    let recs = content.load_records();
    assert_eq!(
        recs["mods/【测试】[钠] sodium-0.6-自用.jar"]
            .upstream_file_name
            .as_deref(),
        Some("sodium-0.6.jar")
    );

    // 再测试：清掉识别缓存并手动改名后，依靠孤儿记录回溯依然精准替换中间工件名，并同步更新补件名单
    std::fs::remove_file(content.store.root().join(crate::identify::CACHE_FILE)).unwrap();
    std::fs::rename(
        mods_dir.join("【测试】[钠] sodium-0.6-自用.jar.disabled"),
        mods_dir.join("【测试2】[钠] sodium-0.6-改.jar"),
    )
    .unwrap();
    let mut manual_upd = build_staged_update(
        &content,
        UpdateSpec {
            kind: ContentKind::Mod,
            old_file_name: "【测试2】[钠] sodium-0.6-改.jar",
            new_upstream_name: "sodium-0.7.jar",
            source: ContentSource::Modrinth,
            project_id: "AANobbMI",
            new_bytes: b"sodium-v7",
            is_manual: true,
        },
    );
    content
        .apply_update_naming(
            &mut manual_upd.prepared,
            FileNamingOptions::default(),
            |_, _| Some("钠".to_owned()),
        )
        .await;
    assert_eq!(
        manual_upd.prepared.entries[0].new_name,
        "【测试2】[钠] sodium-0.7-改.jar"
    );
    assert_eq!(
        manual_upd.prepared.manual[0].file_name,
        "【测试2】[钠] sodium-0.7-改.jar"
    );
    assert_eq!(
        manual_upd.prepared.manual[0].path,
        "mods/【测试2】[钠] sodium-0.7-改.jar"
    );
}

#[tokio::test]
async fn custom_named_mod_is_kept_intact_across_update_and_rollback() {
    let (_dir, content) = instance();
    let install = build_staged_install(
        &content,
        vec![(
            ContentKind::Mod,
            "sodium-0.5.jar",
            "AANobbMI",
            "Sodium",
            ContentSource::Modrinth,
            b"old-core",
            false,
        )],
    );
    write_staged_install_payload(&install, &[b"old-core"]);
    content.finish_install(install).await.unwrap();

    // 玩家彻底改名为完全无法匹配的新名字
    let mods_dir = content.folder(ContentKind::Mod);
    std::fs::rename(
        mods_dir.join("sodium-0.5.jar"),
        mods_dir.join("我的核心.jar"),
    )
    .unwrap();

    let mut staged_upd = build_staged_update(
        &content,
        UpdateSpec {
            kind: ContentKind::Mod,
            old_file_name: "我的核心.jar",
            new_upstream_name: "sodium-0.6.jar",
            source: ContentSource::Modrinth,
            project_id: "AANobbMI",
            new_bytes: b"new-core",
            is_manual: false,
        },
    );
    content
        .apply_update_naming(
            &mut staged_upd.prepared,
            FileNamingOptions::default(),
            |_, _| Some("钠".to_owned()),
        )
        .await;
    assert_eq!(staged_upd.prepared.entries[0].new_name, "我的核心.jar");
    write_staged_update_payload(&staged_upd, b"new-core");
    content.finish_update(staged_upd, "更新").await.unwrap();

    assert_eq!(
        std::fs::read(mods_dir.join("我的核心.jar")).unwrap(),
        b"new-core"
    );
    let hist_id = content.history()[0].id.clone();
    content.rollback(&hist_id).await.unwrap();
    assert_eq!(
        std::fs::read(mods_dir.join("我的核心.jar")).unwrap(),
        b"old-core"
    );
}

#[tokio::test]
async fn shaders_and_resource_packs_preserve_activation_order_locks_and_rollback() {
    let (dir, content) = instance();
    // 预置一个后置高优先级材质包 B.zip，确保目标包在列表中位且更新后位置不变
    std::fs::create_dir_all(content.folder(ContentKind::ResourcePack)).unwrap();
    std::fs::write(
        content.folder(ContentKind::ResourcePack).join("B.zip"),
        b"b",
    )
    .unwrap();

    let mut install = build_staged_install(
        &content,
        vec![
            (
                ContentKind::Shader,
                "comp-r5.1.zip",
                "comp",
                "Complementary",
                ContentSource::Modrinth,
                b"sh-v1",
                false,
            ),
            (
                ContentKind::ResourcePack,
                "fresh-1.8.zip",
                "fresh",
                "Fresh",
                ContentSource::Modrinth,
                b"rp-v1",
                false,
            ),
        ],
    );
    install
        .prepared
        .apply_naming(FileNamingOptions::default(), |_, id| match id {
            "comp" => Some("补充光影".to_owned()),
            "fresh" => Some("灵动动画".to_owned()),
            _ => None,
        });
    write_staged_install_payload(&install, &[b"sh-v1", b"rp-v1"]);
    content.finish_install(install).await.unwrap();
    content
        .set_enabled(ContentKind::ResourcePack, "B.zip", true)
        .unwrap();
    content
        .set_locked(ContentKind::ResourcePack, "[灵动动画] fresh-1.8.zip", true)
        .unwrap();

    // 对光影加局部前后缀后更新；同时更新已锁定的材质包（显式切版本场景）
    std::fs::rename(
        content
            .folder(ContentKind::Shader)
            .join("[补充光影] comp-r5.1.zip"),
        content
            .folder(ContentKind::Shader)
            .join("【自改】[补充光影] comp-r5.1.zip"),
    )
    .unwrap();

    let mut upd_shader = build_staged_update(
        &content,
        UpdateSpec {
            kind: ContentKind::Shader,
            old_file_name: "【自改】[补充光影] comp-r5.1.zip",
            new_upstream_name: "comp-r5.3.zip",
            source: ContentSource::Modrinth,
            project_id: "comp",
            new_bytes: b"sh-v2",
            is_manual: false,
        },
    );
    // 同步切换 iris 设置为改名后光影以模拟原已启用状态
    crate::ops_active::set_shader(dir.path(), Some("【自改】[补充光影] comp-r5.1.zip")).unwrap();
    content
        .apply_update_naming(
            &mut upd_shader.prepared,
            FileNamingOptions::default(),
            |_, _| Some("补充光影".to_owned()),
        )
        .await;
    write_staged_update_payload(&upd_shader, b"sh-v2");
    content.finish_update(upd_shader, "更新").await.unwrap();
    assert_eq!(
        current_shader(dir.path()).as_deref(),
        Some("【自改】[补充光影] comp-r5.3.zip")
    );

    let mut upd_rp = build_staged_update(
        &content,
        UpdateSpec {
            kind: ContentKind::ResourcePack,
            old_file_name: "[灵动动画] fresh-1.8.zip",
            new_upstream_name: "fresh-1.9.zip",
            source: ContentSource::Modrinth,
            project_id: "fresh",
            new_bytes: b"rp-v2",
            is_manual: false,
        },
    );
    content
        .apply_update_naming(
            &mut upd_rp.prepared,
            FileNamingOptions::default(),
            |_, _| Some("灵动动画".to_owned()),
        )
        .await;
    write_staged_update_payload(&upd_rp, b"rp-v2");
    content.finish_update(upd_rp, "切换版本").await.unwrap();

    assert_eq!(
        enabled_resource_packs(dir.path()),
        vec!["vanilla", "file/[灵动动画] fresh-1.9.zip", "file/B.zip"]
    );
    let rps = content.list(ContentKind::ResourcePack).unwrap();
    let updated_rp = rps
        .iter()
        .find(|i| i.file_name == "[灵动动画] fresh-1.9.zip")
        .unwrap();
    assert!(updated_rp.locked, "版本锁应随更新后的中文前缀文件名迁移");

    // 回滚材质包更新后，启用列表恢复旧文件名且版本锁随旧名还原
    let hist_id = content.history()[0].id.clone();
    content.rollback(&hist_id).await.unwrap();
    let rolled_packs = enabled_resource_packs(dir.path());
    assert!(
        rolled_packs.contains(&"file/[灵动动画] fresh-1.8.zip".to_owned()),
        "回滚后应恢复启用旧版资源包: {rolled_packs:?}"
    );
    assert!(!rolled_packs.contains(&"file/[灵动动画] fresh-1.9.zip".to_owned()));
    let rolled_items = content.list(ContentKind::ResourcePack).unwrap();
    let rolled_rp = rolled_items
        .iter()
        .find(|i| i.file_name == "[灵动动画] fresh-1.8.zip")
        .unwrap();
    assert!(rolled_rp.enabled);
    let _: BTreeMap<String, Record> = content.load_records();
}
