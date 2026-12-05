use std::fs::File;
use std::io::Read;

use super::*;

fn world(instance: &Path, folder: &str, files: &[(&str, &[u8])]) -> PathBuf {
    let dir = instance.join("saves").join(folder);
    for (rel, bytes) in files {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    dir
}

fn read_tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    world_files(dir)
        .unwrap()
        .into_iter()
        .map(|f| (f.rel, std::fs::read(f.path).unwrap()))
        .collect()
}

fn create(b: &Backups, folder: &str, reason: BackupReason) -> BackupInfo {
    b.create(folder, reason, 3, &CancellationToken::new(), |_, _| {})
        .unwrap()
}

#[test]
fn backs_up_and_restores_a_world() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(
        dir.path(),
        "新的世界",
        &[
            ("level.dat", b"level v1"),
            ("region/r.0.0.mca", b"chunks v1"),
            ("session.lock", b"lock"),
        ],
    );
    let b = Backups::new(dir.path());
    let first = create(&b, "新的世界", BackupReason::AfterPlay);
    assert_eq!(b.list("新的世界"), std::slice::from_ref(&first));

    // 压缩包里带世界文件夹名，没有 session.lock
    let zip = b.locate("新的世界", &first.id).unwrap();
    let mut archive = zip::ZipArchive::new(File::open(&zip).unwrap()).unwrap();
    let names: Vec<String> = (0..archive.len())
        .map(|i| archive.by_index(i).unwrap().name().unwrap().to_string())
        .collect();
    assert!(
        names.contains(&"新的世界/level.dat".to_owned()),
        "{names:?}"
    );
    assert!(names.contains(&"新的世界/region/r.0.0.mca".to_owned()));
    assert!(!names.iter().any(|n| n.ends_with("session.lock")));

    // 世界被弄坏：多了个文件、区块变了
    std::fs::write(w.join("region/r.0.0.mca"), b"broken!!").unwrap();
    std::fs::write(w.join("garbage.dat"), b"x").unwrap();
    b.restore(
        "新的世界",
        &first.id,
        3,
        &CancellationToken::new(),
        |_, _| {},
    )
    .unwrap();
    let tree = read_tree(&w);
    assert_eq!(tree["region/r.0.0.mca"], b"chunks v1");
    assert!(!tree.contains_key("garbage.dat"));
    assert_eq!(
        b.auto_check("新的世界").unwrap(),
        AutoCheck::Unchanged,
        "刚从备份恢复的样子已经有备份了，进世界前不再备"
    );

    // 恢复前把坏掉的那个也备了一份，可以再换回去
    let list = b.list("新的世界");
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].reason, BackupReason::BeforeRestore);
    // saves 里没有留下临时文件夹
    let leftovers: Vec<_> = std::fs::read_dir(dir.path().join("saves"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(TEMP_PREFIX))
        .collect();
    assert!(leftovers.is_empty());
}

#[test]
fn restore_backs_up_again_when_the_matching_zip_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path(), "w", &[("level.dat", b"v1")]);
    let b = Backups::new(dir.path());
    let old = create(&b, "w", BackupReason::AfterPlay);
    std::fs::write(w.join("level.dat"), b"v2 now").unwrap();
    let latest = create(&b, "w", BackupReason::AfterPlay);
    // 和现在一样的那份 ZIP 被手动删了：记录还在，文件没了
    std::fs::remove_file(b.locate("w", &latest.id).unwrap()).unwrap();

    b.restore("w", &old.id, 3, &CancellationToken::new(), |_, _| {})
        .unwrap();
    assert_eq!(std::fs::read(w.join("level.dat")).unwrap(), b"v1");
    let before = b
        .list("w")
        .into_iter()
        .find(|i| i.reason == BackupReason::BeforeRestore)
        .expect("恢复前要先把现在的世界备一份");
    let zip = b.locate("w", &before.id).unwrap();
    let mut archive = zip::ZipArchive::new(File::open(&zip).unwrap()).unwrap();
    let mut level = Vec::new();
    archive
        .by_name("w/level.dat")
        .unwrap()
        .read_to_end(&mut level)
        .unwrap();
    assert_eq!(level, b"v2 now");
}

#[test]
fn unchanged_worlds_are_not_backed_up_again() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path(), "w", &[("level.dat", b"a")]);
    let b = Backups::new(dir.path());
    assert_eq!(b.auto_check("w").unwrap(), AutoCheck::Go);
    create(&b, "w", BackupReason::AfterPlay);
    assert_eq!(b.auto_check("w").unwrap(), AutoCheck::Unchanged);
    std::fs::write(w.join("level.dat"), b"ab").unwrap();
    assert_eq!(b.auto_check("w").unwrap(), AutoCheck::Go);
    assert!(matches!(b.auto_check("missing"), Err(BackupError::NoWorld)));
}

#[test]
fn keeps_only_the_newest_automatic_backups() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path(), "w", &[("level.dat", b"0")]);
    let b = Backups::new(dir.path());
    let manual = create(&b, "w", BackupReason::Manual);
    let mut auto = Vec::new();
    for i in 1..=5 {
        std::fs::write(w.join("level.dat"), i.to_string()).unwrap();
        auto.push(create(&b, "w", BackupReason::AfterPlay));
    }
    let list = b.list("w");
    let ids: Vec<&str> = list.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(list.len(), 4, "3 份自动 + 1 份手动：{ids:?}");
    assert!(ids.contains(&manual.id.as_str()), "手动的不自动删");
    assert!(!ids.contains(&auto[0].id.as_str()), "最旧的自动备份删了");
    assert!(b.locate("w", &auto[0].id).is_err(), "文件也删了");
    let (bytes, count) = b.usage();
    assert_eq!(count, 4);
    assert!(bytes > 0);

    assert_eq!(b.clear().unwrap(), bytes);
    assert!(b.list("w").is_empty());
    assert_eq!(b.usage(), (0, 0));
}

#[test]
fn large_worlds_ask_once() {
    let dir = tempfile::tempdir().unwrap();
    world(dir.path(), "big", &[("level.dat", b"a")]);
    let b = Backups::new(dir.path());
    // 不真写 1 GB：直接看判断用的记录
    b.set_auto_large("big", false).unwrap();
    let index = b.load_index();
    assert_eq!(index["big"].auto_large, Some(false));
    b.set_auto_large("big", true).unwrap();
    assert_eq!(b.load_index()["big"].auto_large, Some(true));
    assert!(b.set_auto_large("../x", true).is_err());
}

#[test]
fn an_interrupted_restore_puts_the_old_world_back() {
    let dir = tempfile::tempdir().unwrap();
    let w = world(dir.path(), "w", &[("level.dat", b"current")]);
    let b = Backups::new(dir.path());
    let saves = dir.path().join("saves");

    // 原来的已经挪开、新的解压好了还没换上去时被关掉
    let marker = RestoreMarker {
        folder: "w".to_owned(),
        old: ".mcl-old-1".to_owned(),
        new: ".mcl-restore-1".to_owned(),
    };
    write_json_atomic(&b.meta(RESTORE_FILE), &marker).unwrap();
    std::fs::rename(&w, saves.join(".mcl-old-1")).unwrap();
    world(dir.path(), ".mcl-restore-1", &[("level.dat", b"restored")]);
    b.settle().unwrap();
    assert_eq!(std::fs::read(w.join("level.dat")).unwrap(), b"current");
    assert!(!saves.join(".mcl-old-1").exists());
    assert!(!saves.join(".mcl-restore-1").exists());
    assert!(!b.meta(RESTORE_FILE).exists());

    // 已经换上去了、原来的还没删
    write_json_atomic(&b.meta(RESTORE_FILE), &marker).unwrap();
    world(dir.path(), ".mcl-old-1", &[("level.dat", b"older")]);
    b.settle().unwrap();
    assert_eq!(std::fs::read(w.join("level.dat")).unwrap(), b"current");
    assert!(!saves.join(".mcl-old-1").exists());
    b.settle().unwrap();
}

#[test]
fn finds_the_worlds_played_this_time() {
    let dir = tempfile::tempdir().unwrap();
    world(dir.path(), "played", &[("level.dat", b"a")]);
    world(dir.path(), ".mcl-old-x", &[("level.dat", b"a")]);
    let now = lumi_foundation::now_millis();
    assert_eq!(played_since(dir.path(), now), ["played"]);
    assert!(played_since(dir.path(), now + 3_600_000).is_empty());
}

#[test]
fn a_cancelled_backup_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    world(dir.path(), "w", &[("level.dat", b"a"), ("b.dat", b"b")]);
    let b = Backups::new(dir.path());
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        b.create("w", BackupReason::Manual, 3, &cancel, |_, _| {}),
        Err(BackupError::Cancelled)
    ));
    assert!(b.list("w").is_empty());
    let leftovers = std::fs::read_dir(b.backup_dir("w").unwrap())
        .unwrap()
        .count();
    assert_eq!(leftovers, 0, "没写完的压缩包删掉了");
}

#[test]
fn migrates_backups_to_custom_root_and_back() {
    let inst = tempfile::tempdir().unwrap();
    let custom = tempfile::tempdir().unwrap();
    world(inst.path(), "survival", &[("level.dat", b"hello-world")]);
    let cancel = CancellationToken::new();

    let default_backups = Backups::new(inst.path());
    let created = default_backups
        .create("survival", BackupReason::Manual, 3, &cancel, |_, _| {})
        .unwrap();
    assert_eq!(default_backups.list("survival").len(), 1);

    // 迁移到自定义目录
    let moved =
        migrate_backups_root(&[inst.path().to_path_buf()], None, Some(custom.path())).unwrap();
    assert_eq!(moved.moved_files, 1);
    assert!(moved.moved_bytes > 0.0);
    assert!(default_backups.list("survival").is_empty());

    let custom_backups = Backups::with_root(inst.path(), Some(custom.path()));
    let listed = custom_backups.list("survival");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, created.id);
    assert!(custom_backups.usage().0 > 0);

    // 迁回默认目录
    let moved_back =
        migrate_backups_root(&[inst.path().to_path_buf()], Some(custom.path()), None).unwrap();
    assert_eq!(moved_back.moved_files, 1);
    assert_eq!(default_backups.list("survival").len(), 1);
    assert!(custom_backups.list("survival").is_empty());
}
