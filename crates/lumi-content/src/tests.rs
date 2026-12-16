use super::*;

fn instance() -> (tempfile::TempDir, InstanceContent) {
    let dir = tempfile::tempdir().unwrap();
    let content = InstanceContent::new(dir.path(), dir.path().join(STORE_DIR));
    (dir, content)
}

/// 下好的一个模组（测试用）：文件放进下载临时文件夹，返回对应的安装项
fn staged_mod(staged: &StagedInstall, file_name: &str, bytes: &[u8]) -> Prepared {
    let entry = Prepared {
        kind: ContentKind::Mod,
        file_name: file_name.to_owned(),
        sha1: lumi_net::to_hex(&<sha1::Sha1 as sha1::Digest>::digest(bytes)),
        size: bytes.len() as u64,
        urls: Some(vec![format!("https://cdn.modrinth.com/{file_name}")]),
        record: Record {
            project_id: file_name.to_owned(),
            version_id: "v1".to_owned(),
            title: file_name.to_owned(),
            version_number: "1.0".to_owned(),
            icon_url: None,
            source: ContentSource::Modrinth,
            auto_dependency: false,
            dep_projects: Vec::new(),
            upstream_file_name: Some(file_name.to_owned()),
        },
    };
    let path = staged.path_of(&entry).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    entry
}

fn staged(content: &InstanceContent, files: &[(&str, &[u8])]) -> StagedInstall {
    let mut staged = StagedInstall {
        prepared: PreparedInstall {
            entries: Vec::new(),
            manual: Vec::new(),
        },
        dir: content
            .store
            .root()
            .join(STAGING_DIR)
            .join(uuid::Uuid::new_v4().simple().to_string()),
    };
    for (name, bytes) in files {
        let entry = staged_mod(&staged, name, bytes);
        staged.prepared.entries.push(entry);
    }
    staged
}

#[tokio::test]
async fn update_check_counts_files_instead_of_response_hashes() {
    let (_dir, content) = instance();
    let kind = ContentKind::Mod;
    let mut curseforge = staged(&content, &[("cf-only.jar", b"C")]);
    curseforge.prepared.entries[0].record.source = ContentSource::CurseForge;
    content.finish_install(curseforge).await.unwrap();
    for (name, bytes) in [
        ("latest.jar", b"A"),
        ("latest-copy.jar.disabled", b"A"),
        ("update.jar", b"B"),
        ("unknown.jar", b"D"),
        ("missing-checksum.jar", b"E"),
        ("secondary.jar", b"F"),
    ] {
        std::fs::write(content.folder(kind).join(name), bytes).unwrap();
    }

    let hash = |bytes: &[u8]| lumi_net::to_hex(&<sha1::Sha1 as sha1::Digest>::digest(bytes));
    let file = |sha1: Option<String>, primary| {
        serde_json::json!({
            "url": "https://cdn.modrinth.com/data/project/versions/latest/new.jar",
            "filename": "new.jar",
            "primary": primary,
            "hashes": sha1.map_or_else(|| serde_json::json!({}), |sha1| serde_json::json!({ "sha1": sha1 })),
        })
    };
    let version = |files| {
        serde_json::from_value(serde_json::json!({
            "id": "latest",
            "project_id": "project",
            "version_number": "2.0",
            "files": files,
        }))
        .unwrap()
    };
    let latest = BTreeMap::from([
        (hash(b"A"), version(vec![file(Some(hash(b"A")), true)])),
        (hash(b"B"), version(vec![file(Some(hash(b"new")), true)])),
        (hash(b"E"), version(vec![file(None, true)])),
        (
            hash(b"F"),
            version(vec![
                file(Some(hash(b"primary")), true),
                file(Some(hash(b"F")), false),
            ]),
        ),
    ]);
    let result = content
        .check_updates_with(kind, |hashes| async move {
            assert_eq!(hashes.len(), 7);
            assert!(hashes.contains(&hash(b"C")));
            assert!(hashes.contains(&hash(b"D")));
            Ok(latest)
        })
        .await
        .unwrap();

    assert_eq!(result.checked, 4);
    assert_eq!(result.unchecked, 3);
    assert!(!result.lookup_failed);
    assert_eq!(result.updates.len(), 1);
    assert_eq!(result.updates[0].file_name, "update.jar");
    assert_eq!(result.updates[0].version_id, "latest");
    assert_eq!(
        std::fs::read(content.folder(kind).join("update.jar")).unwrap(),
        b"B"
    );
    assert_eq!(
        content.history().len(),
        1,
        "只有准备 CurseForge 文件的安装记录"
    );
}

#[tokio::test]
async fn update_check_reports_unmatched_and_unpacked_content() {
    let (_dir, content) = instance();
    let kind = ContentKind::ResourcePack;
    let folder = content.folder(kind);
    std::fs::create_dir_all(folder.join("unpacked")).unwrap();
    std::fs::write(folder.join("unknown.zip"), b"unknown").unwrap();

    let result = content
        .check_updates_with(kind, |hashes| async move {
            assert_eq!(hashes.len(), 1, "文件夹不参加联网查询");
            Ok(BTreeMap::new())
        })
        .await
        .unwrap();

    assert_eq!(result.checked, 0);
    assert_eq!(result.unchecked, 2);
    assert!(result.updates.is_empty());
    assert!(!result.lookup_failed);
}

#[tokio::test]
async fn update_check_marks_a_failed_platform_lookup() {
    let (_dir, content) = instance();
    let kind = ContentKind::Mod;
    let folder = content.folder(kind);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("mod.jar"), b"mod").unwrap();

    let result = content
        .check_updates_with(kind, |_| async {
            Err(ContentError::Api("查询失败".to_owned()))
        })
        .await
        .unwrap();

    assert_eq!(result.checked, 0);
    assert_eq!(result.unchecked, 1);
    assert!(result.updates.is_empty());
    assert!(result.lookup_failed);
}

/// 连续安装两个共用前置的模组：两个一起下完，先后放进实例。
/// 前置只放一份，第二次的改动历史里没有它（撤销第二个时不会把第一个要的前置删掉）
#[tokio::test]
async fn two_installs_sharing_a_dependency_place_it_once() {
    let (dir, content) = instance();
    let first = staged(&content, &[("anvils.jar", b"A"), ("puzzleslib.jar", b"P")]);
    let second = staged(
        &content,
        &[("workbench.jar", b"W"), ("puzzleslib.jar", b"P")],
    );
    let first_dir = first.dir.clone();

    content.finish_install(first).await.unwrap();
    content.finish_install(second).await.unwrap();

    let mut names: Vec<String> = content
        .list(ContentKind::Mod)
        .unwrap()
        .into_iter()
        .map(|i| i.file_name)
        .collect();
    names.sort();
    assert_eq!(names, ["anvils.jar", "puzzleslib.jar", "workbench.jar"]);
    let history = content.history();
    assert_eq!(history.len(), 2);
    assert_eq!(
        history[0].count, 1,
        "第二次只记它自己：{}",
        history[0].summary
    );
    assert_eq!(history[1].count, 2);
    assert!(!first_dir.exists(), "放完下载临时文件夹就删掉");

    content.rollback(&history[0].id).await.unwrap();
    assert!(
        dir.path().join("mods/puzzleslib.jar").exists(),
        "撤销第二个，前置还在"
    );
    assert!(!dir.path().join("mods/workbench.jar").exists());
}

/// 下到一半取消、失败：下载的文件一起删掉，实例不动
#[test]
fn dropped_staging_is_cleaned_up() {
    let (dir, content) = instance();
    let staged = staged(&content, &[("anvils.jar", b"A")]);
    let staging = staged.dir.clone();
    assert!(staging.join("mods/anvils.jar").exists());
    drop(staged);
    assert!(!staging.exists());
    assert!(!dir.path().join("mods").exists());
}

#[test]
fn update_keeps_icon_of_hand_added_mods() {
    // 手动放进来的模组没有安装记录，更新后仍保留原有图标
    let dir = tempfile::tempdir().unwrap();
    let mut cache = IdentityCache::load(dir.path());
    let old_sha1 = "a".repeat(40);
    cache.remember(
        old_sha1.clone(),
        Identity {
            title: "Jade".to_owned(),
            version: Some("15.10.3".to_owned()),
            icon_url: Some("https://cdn.modrinth.com/cache.webp".to_owned()),
            icon_file: None,
            project_id: Some("nvQzSEkH".to_owned()),
            version_id: Some("old".to_owned()),
            source: IdentitySource::Modrinth,
        },
    );
    assert_eq!(
        carried_icon(None, &cache, &old_sha1).as_deref(),
        Some("https://cdn.modrinth.com/cache.webp")
    );

    let record = Record {
        project_id: "nvQzSEkH".to_owned(),
        version_id: "old".to_owned(),
        title: "Jade".to_owned(),
        version_number: "15.10.3".to_owned(),
        icon_url: Some("https://cdn.modrinth.com/record.webp".to_owned()),
        source: ContentSource::Modrinth,
        auto_dependency: false,
        dep_projects: Vec::new(),
        upstream_file_name: None,
    };
    assert_eq!(
        carried_icon(Some(&record), &cache, &old_sha1).as_deref(),
        Some("https://cdn.modrinth.com/record.webp"),
        "有安装记录时优先用记录里的"
    );
    assert_eq!(carried_icon(None, &cache, &"b".repeat(40)), None);
}

#[test]
fn lists_and_toggles_mods() {
    let (dir, content) = instance();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(mods.join("sodium.jar"), b"x").unwrap();
    std::fs::write(mods.join("lithium.jar.disabled"), b"xy").unwrap();
    std::fs::write(mods.join("readme.txt"), b"not a mod").unwrap();

    let items = content.list(ContentKind::Mod).unwrap();
    assert_eq!(items.len(), 2);
    let lithium = items.iter().find(|i| i.file_name == "lithium.jar").unwrap();
    assert!(!lithium.enabled);
    assert_eq!(lithium.title, "lithium");

    content
        .set_enabled(ContentKind::Mod, "lithium.jar", true)
        .unwrap();
    content
        .set_enabled(ContentKind::Mod, "sodium.jar", false)
        .unwrap();
    assert!(mods.join("lithium.jar").exists());
    assert!(mods.join("sodium.jar.disabled").exists());
    assert!(
        content
            .set_enabled(ContentKind::Mod, "missing.jar", true)
            .is_err()
    );
    assert!(
        content
            .set_enabled(ContentKind::Mod, "../evil.jar", true)
            .is_err()
    );
}

#[test]
fn shader_selection_is_written_to_iris_settings() {
    let (dir, content) = instance();
    std::fs::create_dir_all(dir.path().join("shaderpacks")).unwrap();
    std::fs::write(dir.path().join("shaderpacks/BSL_v8.4.zip"), b"x").unwrap();
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(
        iris_config(dir.path()),
        "maxShadowRenderDistance=32\nenableShaders=false\n",
    )
    .unwrap();

    content
        .set_enabled(ContentKind::Shader, "BSL_v8.4.zip", true)
        .unwrap();
    let text = std::fs::read_to_string(iris_config(dir.path())).unwrap();
    assert!(text.contains("maxShadowRenderDistance=32"), "其他设置保留");
    assert!(text.contains("enableShaders=true"));
    assert!(text.contains("shaderPack=BSL_v8.4.zip"));
    assert!(content.list(ContentKind::Shader).unwrap()[0].enabled);

    content
        .set_enabled(ContentKind::Shader, "BSL_v8.4.zip", false)
        .unwrap();
    assert!(!content.list(ContentKind::Shader).unwrap()[0].enabled);
}

#[test]
fn resource_packs_are_added_to_options_txt() {
    let (dir, content) = instance();
    std::fs::create_dir_all(dir.path().join("resourcepacks")).unwrap();
    std::fs::write(dir.path().join("resourcepacks/Faithful.zip"), b"x").unwrap();
    std::fs::write(
        dir.path().join("options.txt"),
        "lang:zh_cn\nresourcePacks:[\"vanilla\"]\n",
    )
    .unwrap();

    content
        .set_enabled(ContentKind::ResourcePack, "Faithful.zip", true)
        .unwrap();
    let text = std::fs::read_to_string(dir.path().join("options.txt")).unwrap();
    assert!(text.contains("lang:zh_cn"));
    assert!(text.contains(r#"resourcePacks:["vanilla","file/Faithful.zip"]"#));
    assert!(content.list(ContentKind::ResourcePack).unwrap()[0].enabled);

    content
        .set_enabled(ContentKind::ResourcePack, "Faithful.zip", false)
        .unwrap();
    let text = std::fs::read_to_string(dir.path().join("options.txt")).unwrap();
    assert!(text.contains(r#"resourcePacks:["vanilla"]"#));
}

#[test]
fn options_txt_is_created_when_missing() {
    let (dir, content) = instance();
    content
        .set_enabled(ContentKind::ResourcePack, "Pack.zip", true)
        .unwrap();
    let text = std::fs::read_to_string(dir.path().join("options.txt")).unwrap();
    assert_eq!(text, "resourcePacks:[\"vanilla\",\"file/Pack.zip\"]\n");
}

#[tokio::test]
async fn removing_goes_to_the_store_and_can_be_undone() {
    let (dir, content) = instance();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(mods.join("a.jar"), b"mod a").unwrap();
    std::fs::write(mods.join("b.jar.disabled"), b"mod b").unwrap();

    content.remove(ContentKind::Mod, "a.jar").await.unwrap();
    content.remove(ContentKind::Mod, "b.jar").await.unwrap();
    assert!(content.list(ContentKind::Mod).unwrap().is_empty());

    let history = content.history();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].action, HistoryAction::Remove, "新的在前");
    assert_eq!(history[0].summary, "删除 b");

    content.rollback(&history[0].id).await.unwrap();
    assert!(
        mods.join("b.jar.disabled").exists(),
        "停用的模组放回来还是停用"
    );
    assert!(
        content.rollback(&history[0].id).await.is_err(),
        "不能撤销两次"
    );

    content.rollback(&history[1].id).await.unwrap();
    assert_eq!(std::fs::read(mods.join("a.jar")).unwrap(), b"mod a");
    assert!(content.history()[1].rolled_back);
}

#[tokio::test]
async fn dropped_files_are_copied_in_and_can_be_undone() {
    let (dir, content) = instance();
    let downloads = tempfile::tempdir().unwrap();
    let new = downloads.path().join("sodium-0.6.jar");
    std::fs::write(&new, b"sodium 0.6").unwrap();
    let pack = downloads.path().join("faithful.zip");
    std::fs::write(&pack, b"pack").unwrap();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    std::fs::write(mods.join("sodium-0.5.jar"), b"sodium 0.5").unwrap();

    let outcomes = content
        .add_local(&[
            LocalAdd {
                kind: ContentKind::Mod,
                source: new.clone(),
                replace: Some("sodium-0.5.jar".to_owned()),
            },
            LocalAdd {
                kind: ContentKind::ResourcePack,
                source: pack.clone(),
                replace: None,
            },
        ])
        .await
        .unwrap();
    assert_eq!(outcomes, [LocalOutcome::Added, LocalOutcome::Added]);
    assert!(new.exists(), "原文件不动");
    assert_eq!(
        std::fs::read(mods.join("sodium-0.6.jar")).unwrap(),
        b"sodium 0.6"
    );
    assert!(!mods.join("sodium-0.5.jar").exists(), "旧版本换掉了");
    assert!(
        enabled_resource_packs(dir.path()).contains(&"file/faithful.zip".to_owned()),
        "资源包装好就启用"
    );
    let history = content.history();
    assert_eq!(history.len(), 1, "一批算一条");
    assert_eq!(history[0].summary, "安装 sodium-0.6 等 2 项");

    // 再拖一次一模一样的：不动
    let again = content
        .add_local(&[LocalAdd {
            kind: ContentKind::Mod,
            source: new,
            replace: None,
        }])
        .await
        .unwrap();
    assert_eq!(again, [LocalOutcome::Same]);
    assert_eq!(content.history().len(), 1);

    content.rollback(&history[0].id).await.unwrap();
    assert_eq!(
        std::fs::read(mods.join("sodium-0.5.jar")).unwrap(),
        b"sodium 0.5"
    );
    assert!(!mods.join("sodium-0.6.jar").exists());
    assert!(!dir.path().join("resourcepacks/faithful.zip").exists());
}

#[tokio::test]
async fn removing_many_is_one_history_entry_and_one_undo() {
    let (dir, content) = instance();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(&mods).unwrap();
    for name in ["a.jar", "b.jar", "c.jar", "d.jar"] {
        std::fs::write(mods.join(name), name.as_bytes()).unwrap();
    }
    let names: Vec<String> = ["a.jar", "b.jar", "c.jar", "d.jar"]
        .map(String::from)
        .to_vec();
    assert_eq!(
        content.remove_many(ContentKind::Mod, &names).await.unwrap(),
        4
    );
    assert!(content.list(ContentKind::Mod).unwrap().is_empty());

    let history = content.history();
    assert_eq!(history.len(), 1, "四个只记一条");
    assert_eq!(history[0].summary, "删除 4 项：a、b、c……");

    content.rollback(&history[0].id).await.unwrap();
    assert_eq!(
        content.list(ContentKind::Mod).unwrap().len(),
        4,
        "一次撤销全部回来"
    );

    // 找文件位置：停用的也找得到
    content
        .set_enabled(ContentKind::Mod, "a.jar", false)
        .unwrap();
    assert_eq!(
        content.locate(ContentKind::Mod, "a.jar").unwrap(),
        mods.join("a.jar.disabled")
    );
    assert!(content.locate(ContentKind::Mod, "../x.jar").is_err());
}

#[tokio::test]
async fn removing_the_active_shader_turns_shaders_off() {
    let (dir, content) = instance();
    std::fs::create_dir_all(dir.path().join("shaderpacks")).unwrap();
    std::fs::write(dir.path().join("shaderpacks/BSL.zip"), b"x").unwrap();
    content
        .set_enabled(ContentKind::Shader, "BSL.zip", true)
        .unwrap();

    content
        .remove(ContentKind::Shader, "BSL.zip")
        .await
        .unwrap();
    assert_eq!(current_shader(dir.path()), None);

    let id = content.history()[0].id.clone();
    content.rollback(&id).await.unwrap();
    assert_eq!(
        current_shader(dir.path()).as_deref(),
        Some("BSL.zip"),
        "撤销后恢复成当前光影"
    );
}

#[test]
fn property_values_are_escaped() {
    let text = set_properties("", &[("shaderPack", "a=b:c.zip".to_owned())]);
    assert_eq!(text, "shaderPack=a\\=b\\:c.zip\n");
}

// ---------- 改到一半能恢复 ----------

use journal::Fault;

/// 实例里所有文件的内容（不算内容仓库、快照，也不算文件夹）：比较「改之前」和「退回之后」
fn files_of(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if rel == STORE_DIR || rel == format!("{META_DIR}/snapshot.json") {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// 一个有点东西的实例：两个装的模组（有来源记录、有一条历史）、一个手动放的停用模组、
/// 一个正在用的材质包、一个正在用的光影
async fn stocked() -> (tempfile::TempDir, InstanceContent) {
    let (dir, content) = instance();
    content
        .finish_install(staged(&content, &[("a.jar", b"a1"), ("c.jar", b"c1")]))
        .await
        .unwrap();
    let root = dir.path();
    std::fs::write(root.join("mods/b.jar.disabled"), b"b1").unwrap();
    std::fs::create_dir_all(root.join("resourcepacks")).unwrap();
    std::fs::write(root.join("resourcepacks/R.zip"), b"r1").unwrap();
    std::fs::create_dir_all(root.join("shaderpacks")).unwrap();
    std::fs::write(root.join("shaderpacks/S.zip"), b"s1").unwrap();
    std::fs::write(
        root.join("options.txt"),
        "lang:zh_cn\nresourcePacks:[\"vanilla\",\"file/R.zip\"]\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("config")).unwrap();
    std::fs::write(iris_config(root), "enableShaders=true\nshaderPack=S.zip\n").unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    std::fs::write(root.join("downloads/e.jar"), b"e1").unwrap();
    std::fs::write(root.join("downloads/T.zip"), b"t1").unwrap();
    (dir, content)
}

#[derive(Debug, Clone, Copy)]
enum Op {
    RemoveMods,
    RemoveShader,
    RemovePack,
    Install,
    DropIn,
    DisableAll,
    Undo,
    Restore,
}

const OPS: [Op; 8] = [
    Op::RemoveMods,
    Op::RemoveShader,
    Op::RemovePack,
    Op::Install,
    Op::DropIn,
    Op::DisableAll,
    Op::Undo,
    Op::Restore,
];

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

/// 做这个操作之前要先做好的（不会被打断）
async fn before_op(content: &InstanceContent, op: Op) {
    let root = content.dir.clone();
    match op {
        Op::Undo => {
            content
                .remove_many(ContentKind::Mod, &names(&["a.jar", "c.jar"]))
                .await
                .unwrap();
        }
        Op::Restore => {
            content.mark_good().await.unwrap();
            content.remove(ContentKind::Mod, "a.jar").await.unwrap();
            content
                .add_local(&[LocalAdd {
                    kind: ContentKind::Mod,
                    source: root.join("downloads/e.jar"),
                    replace: Some("c.jar".to_owned()),
                }])
                .await
                .unwrap();
            content
                .set_enabled(ContentKind::Mod, "b.jar", true)
                .unwrap();
            content
                .remove(ContentKind::ResourcePack, "R.zip")
                .await
                .unwrap();
        }
        _ => {}
    }
}

async fn run_op(content: &InstanceContent, op: Op) -> Result<(), ContentError> {
    let root = content.dir.clone();
    match op {
        Op::RemoveMods => content
            .remove_many(ContentKind::Mod, &names(&["a.jar", "b.jar", "c.jar"]))
            .await
            .map(|_| ()),
        Op::RemoveShader => content.remove(ContentKind::Shader, "S.zip").await,
        Op::RemovePack => content.remove(ContentKind::ResourcePack, "R.zip").await,
        Op::Install => {
            // a.jar 换成内容不一样的新文件（旧的要收进仓库），再加一个 d.jar
            let staged = staged(content, &[("a.jar", b"a2"), ("d.jar", b"d1")]);
            content.finish_install(staged).await
        }
        Op::DropIn => content
            .add_local(&[
                LocalAdd {
                    kind: ContentKind::Mod,
                    source: root.join("downloads/e.jar"),
                    replace: Some("c.jar".to_owned()),
                },
                LocalAdd {
                    kind: ContentKind::ResourcePack,
                    source: root.join("downloads/T.zip"),
                    replace: None,
                },
            ])
            .await
            .map(|_| ()),
        Op::DisableAll => content
            .set_many_enabled(
                ContentKind::Mod,
                &names(&["a.jar", "b.jar", "c.jar"]),
                false,
            )
            .await
            .map(|_| ()),
        Op::Undo => {
            let id = content.history()[0].id.clone();
            content.rollback(&id).await
        }
        Op::Restore => content.restore_snapshot().await.map(|_| ()),
    }
}

fn set_fault(content: &InstanceContent, fault: Option<Fault>) {
    *content.fault.lock().unwrap() = fault;
}

/// 崩溃恢复不变量：每种操作在每一步之前被打断（启动器被关掉），下次打开都退回成一模一样的「改之前」，
/// 退回本身再做一遍也不出错
#[tokio::test]
async fn every_interruption_goes_back_to_exactly_before() {
    for op in OPS {
        let mut step = 0;
        loop {
            let (dir, content) = stocked().await;
            before_op(&content, op).await;
            let before = files_of(dir.path());
            set_fault(&content, Some(Fault::CrashAt(step)));
            let result = run_op(&content, op).await;
            set_fault(&content, None);
            if result.is_ok() {
                // 这一步已经超过总步数：没被打断、正常做完了
                assert!(!content.has_pending(), "{op:?} 做完了日志要删掉");
                assert_ne!(files_of(dir.path()), before, "{op:?} 做完了要有变化");
                assert!(step >= 2, "{op:?} 只有 {step} 步，不像");
                break;
            }
            assert!(
                content.has_pending(),
                "{op:?} 第 {step} 步被打断，日志要留着"
            );
            let journal = std::fs::read(content.journal_path()).unwrap();
            // 被打断时复制留下的半个临时文件，退回时在这次动过的文件夹里一起清掉
            let folder = match op {
                Op::RemoveShader => "shaderpacks",
                Op::RemovePack => "resourcepacks",
                _ => "mods",
            };
            std::fs::write(
                dir.path()
                    .join(folder)
                    .join("x.part-0123456789abcdef0123456789abcdef"),
                b"half",
            )
            .unwrap();

            let recovered = content.recover().await.unwrap().unwrap();
            assert!(!recovered.summary.is_empty());
            assert!(!content.has_pending());
            assert_eq!(
                files_of(dir.path()),
                before,
                "{op:?} 第 {step} 步被打断后没退回原样"
            );

            // 退回到一半又被关掉：再退一次也一样
            std::fs::write(content.journal_path(), journal).unwrap();
            content.recover().await.unwrap().unwrap();
            assert_eq!(
                files_of(dir.path()),
                before,
                "{op:?} 第 {step} 步：退回做两遍不一样"
            );
            step += 1;
        }
    }
}

/// 中途出错（这里模拟磁盘满）：当场退回，什么都没变，告诉用户为什么
#[tokio::test]
async fn a_failure_midway_reverts_on_the_spot() {
    for op in OPS {
        let (dir, content) = stocked().await;
        before_op(&content, op).await;
        let before = files_of(dir.path());
        set_fault(
            &content,
            Some(Fault::FailAt(1, std::io::ErrorKind::StorageFull)),
        );
        let error = run_op(&content, op).await.unwrap_err();
        let message = error.to_string();
        assert!(
            matches!(error, ContentError::Reverted { .. }),
            "{op:?}：{message}"
        );
        assert!(message.contains("磁盘空间不够"), "{op:?}：{message}");
        assert!(message.contains("实例保持原样"), "{op:?}：{message}");
        assert!(!content.has_pending());
        assert_eq!(files_of(dir.path()), before, "{op:?}");
    }
}

/// 游戏开着时 Java 就是这样打开模组的：别人能读，不能改名、删除
#[cfg(windows)]
#[tokio::test]
async fn a_locked_file_reverts_the_whole_batch() {
    use std::os::windows::fs::OpenOptionsExt;
    let (dir, content) = stocked().await;
    let before = files_of(dir.path());
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1) // FILE_SHARE_READ
        .open(dir.path().join("mods/c.jar"))
        .unwrap();
    let error = content
        .remove_many(ContentKind::Mod, &names(&["a.jar", "b.jar", "c.jar"]))
        .await
        .unwrap_err();
    let message = error.to_string();
    assert!(message.contains("「c.jar」被别的程序占用"), "{message}");
    assert!(message.contains("实例保持原样"), "{message}");
    assert!(!content.has_pending());
    drop(lock);
    assert_eq!(files_of(dir.path()), before);
    assert_eq!(content.history().len(), 1, "没多出历史");
}

/// 来源记录写不进去（只读）：文件都退回去
#[tokio::test]
async fn records_that_cannot_be_written_revert_the_files() {
    let (dir, content) = stocked().await;
    let before = files_of(dir.path());
    let records = dir.path().join("Lumi/content.json");
    let mut readonly = std::fs::metadata(&records).unwrap().permissions();
    readonly.set_readonly(true);
    std::fs::set_permissions(&records, readonly.clone()).unwrap();

    let error = content
        .remove_many(ContentKind::Mod, &names(&["a.jar", "c.jar"]))
        .await
        .unwrap_err();
    let message = error.to_string();

    #[allow(clippy::permissions_set_readonly_false)]
    readonly.set_readonly(false);
    std::fs::set_permissions(&records, readonly).unwrap();
    assert!(message.contains("content.json"), "{message}");
    assert!(message.contains("实例保持原样"), "{message}");
    assert!(!content.has_pending());
    assert_eq!(files_of(dir.path()), before);
}

/// 改动日志都写不进去：一个文件都没动
#[tokio::test]
async fn nothing_is_touched_when_the_journal_cannot_be_written() {
    let (dir, content) = stocked().await;
    let before = files_of(dir.path());
    set_fault(&content, Some(Fault::NoJournal));
    let error = content
        .remove_many(ContentKind::Mod, &names(&["a.jar", "c.jar"]))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("记不下要做的事"), "{error}");
    assert_eq!(files_of(dir.path()), before);
}

/// 上次没做完的，下次改之前先退回，再做这次的
#[tokio::test]
async fn the_next_change_settles_the_last_one_first() {
    let (dir, content) = stocked().await;
    set_fault(&content, Some(Fault::CrashAt(1)));
    run_op(&content, Op::RemoveMods).await.unwrap_err();
    set_fault(&content, None);
    assert!(content.has_pending());

    content.remove(ContentKind::Shader, "S.zip").await.unwrap();
    assert!(!content.has_pending());
    let mods = dir.path().join("mods");
    assert!(mods.join("a.jar").exists() && mods.join("c.jar").exists());
    assert!(mods.join("b.jar.disabled").exists());
    assert!(!dir.path().join("shaderpacks/S.zip").exists());
    assert_eq!(content.history()[0].summary, "删除 S");
}

#[tokio::test]
async fn nothing_to_recover_is_fine() {
    let (_dir, content) = instance();
    assert!(!content.has_pending());
    assert_eq!(content.recover().await.unwrap(), None);
}

/// 同名但内容不一样的安装：以前直接盖掉，现在旧的进仓库，撤销能回来
#[tokio::test]
async fn installing_over_a_different_file_keeps_the_old_one() {
    let (dir, content) = stocked().await;
    content
        .finish_install(staged(&content, &[("a.jar", b"a2")]))
        .await
        .unwrap();
    let a = dir.path().join("mods/a.jar");
    assert_eq!(std::fs::read(&a).unwrap(), b"a2");
    let id = content.history()[0].id.clone();
    content.rollback(&id).await.unwrap();
    assert_eq!(std::fs::read(&a).unwrap(), b"a1");
}

/// 批量停用一次做完，再反过来调一次就是撤销
#[tokio::test]
async fn disabling_many_and_back() {
    let (dir, content) = stocked().await;
    let changed = content
        .set_many_enabled(
            ContentKind::Mod,
            &names(&["a.jar", "b.jar", "c.jar"]),
            false,
        )
        .await
        .unwrap();
    assert_eq!(changed, ["a.jar", "c.jar"], "已经停用的 b 不算");
    let mods = dir.path().join("mods");
    assert!(mods.join("a.jar.disabled").exists() && mods.join("c.jar.disabled").exists());
    content
        .set_many_enabled(ContentKind::Mod, &changed, true)
        .await
        .unwrap();
    assert!(mods.join("a.jar").exists() && mods.join("c.jar").exists());
    assert!(mods.join("b.jar.disabled").exists());

    let packs = content
        .set_many_enabled(ContentKind::ResourcePack, &names(&["R.zip"]), false)
        .await
        .unwrap();
    assert_eq!(packs, ["R.zip"]);
    assert!(!enabled_resource_packs(dir.path()).contains(&"file/R.zip".to_owned()));
}

/// 材质包更新后还在列表里原来的位置
#[test]
fn an_updated_pack_keeps_its_place() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("options.txt"),
        "resourcePacks:[\"vanilla\",\"file/A.zip\",\"file/B.zip\"]\n",
    )
    .unwrap();
    let mut active = Active::load(dir.path());
    active.replace(ContentKind::ResourcePack, "A.zip", "A2.zip");
    assert_eq!(active.packs, ["vanilla", "file/A2.zip", "file/B.zip"]);
    active.set(ContentKind::ResourcePack, "C.zip", true);
    assert_eq!(active.packs.last().map(String::as_str), Some("file/C.zip"));
    active.set(ContentKind::Shader, "X.zip", false);
    assert_eq!(active.shader, None, "关一个没在用的光影不影响");
}

#[tokio::test]
async fn locking_content_persists_and_skips_update_checks() {
    let (_dir, content) = instance();
    let kind = ContentKind::Mod;
    std::fs::create_dir_all(content.folder(kind)).unwrap();
    std::fs::write(content.folder(kind).join("locked.jar"), b"old-locked").unwrap();
    std::fs::write(content.folder(kind).join("free.jar"), b"old-free").unwrap();

    assert!(content.set_locked(kind, "locked.jar", true).unwrap());
    let listed = content.list(kind).unwrap();
    let is_locked = |name: &str| listed.iter().find(|i| i.file_name == name).unwrap().locked;
    assert!(is_locked("locked.jar"));
    assert!(!is_locked("free.jar"));

    let hash = |bytes: &[u8]| lumi_net::to_hex(&<sha1::Sha1 as sha1::Digest>::digest(bytes));
    let new_ver = |id: &str| {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "project_id": "proj",
            "version_number": "2.0",
            "files": [{
                "url": "https://cdn.modrinth.com/data/proj/versions/v2/new.jar",
                "filename": "new.jar",
                "primary": true,
                "hashes": { "sha1": hash(b"new-bytes") }
            }]
        }))
        .unwrap()
    };
    let latest = BTreeMap::from([
        (hash(b"old-locked"), new_ver("v2-locked")),
        (hash(b"old-free"), new_ver("v2-free")),
    ]);
    let res = content
        .check_updates_with(kind, |hashes| async move {
            assert_eq!(hashes, vec![hash(b"old-free")], "锁定项不参与联网查询");
            Ok(latest)
        })
        .await
        .unwrap();
    assert_eq!(res.checked, 1);
    assert_eq!(res.unchecked, 0);
    assert_eq!(res.updates.len(), 1);
    assert_eq!(res.updates[0].file_name, "free.jar");

    assert!(!content.set_locked(kind, "locked.jar", false).unwrap());
    assert!(
        !content
            .list(kind)
            .unwrap()
            .iter()
            .find(|i| i.file_name == "locked.jar")
            .unwrap()
            .locked
    );
}

#[test]
fn curseforge_update_check_detects_direct_modrinth_and_manual_updates() {
    let (_dir, content) = instance();
    let kind = ContentKind::Mod;
    std::fs::create_dir_all(content.folder(kind)).unwrap();
    std::fs::write(content.folder(kind).join("direct.jar"), b"old1").unwrap();
    std::fs::write(content.folder(kind).join("manual.jar"), b"old2").unwrap();
    std::fs::write(content.folder(kind).join("current.jar"), b"cur3").unwrap();
    let scanned = content.scan(kind).unwrap();
    let items = content.list(kind).unwrap();
    let hash = |bytes: &[u8]| lumi_net::to_hex(&<sha1::Sha1 as sha1::Digest>::digest(bytes));
    let mk_file = |id: u32, mod_id: u32, name: &str, sha1: &str, url: Option<&str>| {
        serde_json::from_value::<curseforge::File>(serde_json::json!({
            "id": id,
            "modId": mod_id,
            "displayName": format!("{name} v2"),
            "fileName": format!("{name}-2.jar"),
            "releaseType": 1,
            "hashes": [{ "value": sha1, "algo": 1 }],
            "fileLength": 123,
            "downloadUrl": url,
            "gameVersions": ["1.21.1"],
            "dependencies": [],
            "fileFingerprint": 1
        }))
        .unwrap()
    };
    let direct_s = scanned
        .iter()
        .find(|s| s.file_name == "direct.jar")
        .unwrap();
    let manual_s = scanned
        .iter()
        .find(|s| s.file_name == "manual.jar")
        .unwrap();
    let cur_s = scanned
        .iter()
        .find(|s| s.file_name == "current.jar")
        .unwrap();
    let h_old1 = hash(b"old1");
    let h_old2 = hash(b"old2");
    let h_cur3 = hash(b"cur3");
    let h_new1 = hash(b"new1");
    let h_new2 = hash(b"new2");
    let latest_cf = HashMap::from([
        (
            101,
            (
                mk_file(
                    501,
                    101,
                    "Direct",
                    &h_new1,
                    Some("https://edge.forgecdn.net/files/501/Direct-2.jar"),
                ),
                Some("https://www.curseforge.com/minecraft/mc-mods/direct".to_owned()),
            ),
        ),
        (
            102,
            (
                mk_file(502, 102, "Manual", &h_new2, None),
                Some("https://www.curseforge.com/minecraft/mc-mods/manual".to_owned()),
            ),
        ),
        (
            103,
            (
                mk_file(
                    503,
                    103,
                    "Current",
                    &h_cur3,
                    Some("https://edge.forgecdn.net/files/503/Current.jar"),
                ),
                None,
            ),
        ),
    ]);
    let mut res = UpdateCheckResult {
        unchecked: 3,
        ..UpdateCheckResult::default()
    };
    apply_curseforge_updates(
        kind,
        &[
            (direct_s, &h_old1, 101),
            (manual_s, &h_old2, 102),
            (cur_s, &h_cur3, 103),
        ],
        &Records::new(),
        &items,
        &latest_cf,
        &HashSet::new(),
        &mut res,
    );
    assert_eq!(res.checked, 3);
    assert_eq!(res.unchecked, 0);
    assert_eq!(res.updates.len(), 2);
    let d = res
        .updates
        .iter()
        .find(|u| u.file_name == "direct.jar")
        .unwrap();
    assert_eq!(d.source, ContentSource::CurseForge);
    assert_eq!(d.delivery, Delivery::Direct);
    let m = res
        .updates
        .iter()
        .find(|u| u.file_name == "manual.jar")
        .unwrap();
    assert_eq!(m.source, ContentSource::CurseForge);
    assert_eq!(m.delivery, Delivery::Manual);
    assert_eq!(
        m.page_url.as_deref(),
        Some("https://www.curseforge.com/minecraft/mc-mods/manual/download/502")
    );
}

#[tokio::test]
async fn finish_update_transfers_lock_and_supports_rollback() {
    let (_dir, content) = instance();
    let kind = ContentKind::Mod;
    let old_staged = staged(&content, &[("mod-1.0.jar", b"v1")]);
    content.finish_install(old_staged).await.unwrap();
    content.set_locked(kind, "mod-1.0.jar", true).unwrap();

    let new_bytes = b"v2";
    let new_sha1 = lumi_net::to_hex(&<sha1::Sha1 as sha1::Digest>::digest(new_bytes));
    let staging_dir = new_staging_dir(content.store.root());
    let new_temp = safe_join(&staging_dir.join("0"), "mod-2.0.jar").unwrap();
    std::fs::create_dir_all(new_temp.parent().unwrap()).unwrap();
    std::fs::write(&new_temp, new_bytes).unwrap();
    let staged_upd = StagedUpdate {
        prepared: PreparedUpdate {
            entries: vec![PreparedUpdateEntry {
                update: UpdateInfo {
                    kind,
                    file_name: "mod-1.0.jar".to_owned(),
                    title: "Mod".to_owned(),
                    current_version: Some("1.0".to_owned()),
                    version_id: "2002".to_owned(),
                    version_number: "2.0".to_owned(),
                    source: ContentSource::CurseForge,
                    project_id: Some("1001".to_owned()),
                    delivery: Delivery::Direct,
                    page_url: None,
                },
                project_id: "1001".to_owned(),
                new_name: "mod-2.0.jar".to_owned(),
                upstream_file_name: "mod-2.0.jar".to_owned(),
                sha1: new_sha1,
                size: new_bytes.len() as u64,
                urls: Some(vec!["https://edge.forgecdn.net/mod-2.0.jar".to_owned()]),
                source: ContentSource::CurseForge,
            }],
            manual: Vec::new(),
        },
        dir: staging_dir,
    };
    content.finish_update(staged_upd, "切换版本").await.unwrap();
    let items = content.list(kind).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].file_name, "mod-2.0.jar");
    assert!(items[0].locked, "版本锁应自动迁移到新文件名");
    assert_eq!(items[0].source, Some(IdentitySource::CurseForge));

    let hist_id = content.history()[0].id.clone();
    content.rollback(&hist_id).await.unwrap();
    let restored = content.list(kind).unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].file_name, "mod-1.0.jar");
}

#[tokio::test]
async fn dropped_file_can_replace_mod_in_version_subdir() {
    let (dir, content) = instance();
    let downloads = tempfile::tempdir().unwrap();
    let new = downloads.path().join("voxelmap-2.0.jar");
    std::fs::write(&new, b"voxel 2.0").unwrap();
    let mods = dir.path().join("mods");
    std::fs::create_dir_all(mods.join("1.8.9")).unwrap();
    std::fs::write(mods.join("1.8.9/voxelmap.litemod"), b"voxel 1.0").unwrap();

    let outcomes = content
        .add_local(&[LocalAdd {
            kind: ContentKind::Mod,
            source: new,
            replace: Some("1.8.9/voxelmap.litemod".to_owned()),
        }])
        .await
        .unwrap();
    assert_eq!(outcomes, [LocalOutcome::Added]);
    assert!(mods.join("voxelmap-2.0.jar").exists());
    assert!(!mods.join("1.8.9/voxelmap.litemod").exists());

    let hist_id = content.history()[0].id.clone();
    content.rollback(&hist_id).await.unwrap();
    assert!(!mods.join("voxelmap-2.0.jar").exists());
    assert_eq!(
        std::fs::read(mods.join("1.8.9/voxelmap.litemod")).unwrap(),
        b"voxel 1.0"
    );
}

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
