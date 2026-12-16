//! 五步零丢失无痛迁徙引擎（`v1 → v2`）：
//!
//! 1. 迁徙前强制打包现有实例与元数据 JSON 为 `.mcl-store/migration-backups/pre-v2-<ts>.zip`；
//! 2. 影子构建 `.mcl-store/v2/lumi.db.building`，导入已有 `instances/*/Lumi/instance.json` 与基础元数据；
//! 3. 对影子库执行 `PRAGMA quick_check(1)` 完整性校验；
//! 4. 经 `rename_with_win_retry_sync` 原子切换为 `.mcl-store/v2/lumi.db`；
//! 5. 原地保留全部 `instance.json` 与旧版 `.mcl-store/objects/<2>/<sha1>`，支持零损降级与惰性升级。

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use rusqlite::params;
use serde::Deserialize;
use thiserror::Error;
use zip::write::SimpleFileOptions;

use lumi_foundation::fs::{remove_with_win_retry_sync, rename_with_win_retry_sync};
use lumi_foundation::now_millis;
use lumi_foundation::paths::{META_DIR, STORE_DIR};

use crate::db::open_and_verify_writer;
use crate::fts::tokenize_for_index;

#[derive(Debug, Error)]
pub enum MigrationError {
    #[error("迁徙磁盘读写失败：{0}")]
    Io(#[from] io::Error),
    #[error("迁徙备份压缩失败：{0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("迁徙影子数据库失败：{0}")]
    Sqlite(#[from] rusqlite::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub already_migrated: bool,
    pub backup_zip: Option<PathBuf>,
    pub db_path: PathBuf,
    pub indexed_instances: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyInstanceJson {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    game_version: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    loader: Option<String>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    pinned_at: Option<f64>,
    #[serde(default)]
    last_played: Option<f64>,
}

/// 若 `.mcl-store/v2/lumi.db` 尚未建立，执行五步原子迁徙；若已存在则零开销直接返回。
pub fn migrate_v1_to_v2(game_root: &Path) -> Result<MigrationReport, MigrationError> {
    let store_root = game_root.join(STORE_DIR);
    let v2_dir = store_root.join("v2");
    let target_db = v2_dir.join("lumi.db");

    if target_db.is_file() {
        return Ok(MigrationReport {
            already_migrated: true,
            backup_zip: None,
            db_path: target_db,
            indexed_instances: 0,
        });
    }

    fs::create_dir_all(&v2_dir)?;
    let backup_dir = store_root.join("migration-backups");
    fs::create_dir_all(&backup_dir)?;

    // 步骤 1：打包现有元数据为 pre-v2-<ts>.zip
    let ts = now_millis();
    let backup_zip = backup_dir.join(format!("pre-v2-{ts}.zip"));
    create_metadata_backup(game_root, &backup_zip)?;

    // 步骤 2：在影子库 lumi.db.building 中构建索引（绝不半途污染正式路径）
    let building_db = v2_dir.join("lumi.db.building");
    for old_path in [
        building_db.clone(),
        v2_dir.join("lumi.db.building-wal"),
        v2_dir.join("lumi.db.building-shm"),
    ] {
        if let Err(err) = fs::remove_file(&old_path)
            && err.kind() != io::ErrorKind::NotFound
        {
            tracing::debug!(%err, path = %old_path.display(), "failed to clean old shadow db file");
        }
    }

    let indexed_instances = {
        let conn = open_and_verify_writer(&building_db)?;
        let count = import_instances_into_shadow(&conn, game_root, ts)?;
        // 步骤 3：切回 DELETE 日志并复验 quick_check(1)，保证单一文件原子 rename 无残余 WAL
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")?;
        let check: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
        if !check.eq_ignore_ascii_case("ok") {
            return Err(MigrationError::Sqlite(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
                Some(format!("shadow db quick_check failed: {check}")),
            )));
        }
        count
    };

    // 步骤 4：原子切换为正式 lumi.db
    if let Err(err) = rename_with_win_retry_sync(&building_db, &target_db) {
        if let Err(rm_err) = remove_with_win_retry_sync(&building_db)
            && rm_err.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%rm_err, path = %building_db.display(), "failed to remove shadow db after rename failure");
        }
        return Err(MigrationError::Io(err));
    }

    Ok(MigrationReport {
        already_migrated: false,
        backup_zip: Some(backup_zip),
        db_path: target_db,
        indexed_instances,
    })
}

fn create_metadata_backup(game_root: &Path, zip_path: &Path) -> Result<(), MigrationError> {
    let tmp = zip_path.with_extension("zip.part");
    let file = File::create(&tmp)?;
    let mut writer = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let instances_dir = game_root.join("instances");
    if let Ok(entries) = fs::read_dir(&instances_dir) {
        for entry in entries.flatten() {
            let inst_path = entry.path();
            if !inst_path.is_dir() {
                continue;
            }
            let Some(inst_name) = inst_path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let meta_dir = inst_path.join(META_DIR);
            if let Ok(meta_entries) = fs::read_dir(&meta_dir) {
                for m in meta_entries.flatten() {
                    let p = m.path();
                    if !p.is_file() {
                        continue;
                    }
                    let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if !(fname.ends_with(".json") || fname.ends_with(".md")) {
                        continue;
                    }
                    if let Ok(bytes) = fs::read(&p) {
                        writer.start_file(
                            format!("instances/{inst_name}/{META_DIR}/{fname}"),
                            options,
                        )?;
                        writer.write_all(&bytes)?;
                    }
                }
            }
        }
    }

    writer.finish()?;
    if let Err(err) = rename_with_win_retry_sync(&tmp, zip_path) {
        if let Err(rm_err) = remove_with_win_retry_sync(&tmp)
            && rm_err.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%rm_err, path = %tmp.display(), "failed to remove migration backup part file");
        }
        return Err(MigrationError::Io(err));
    }
    Ok(())
}

fn import_instances_into_shadow(
    conn: &rusqlite::Connection,
    game_root: &Path,
    now_ms: u64,
) -> Result<usize, rusqlite::Error> {
    let instances_dir = game_root.join("instances");
    let Ok(entries) = fs::read_dir(&instances_dir) else {
        return Ok(0);
    };

    let now_i64 = i64::try_from(now_ms).unwrap_or(i64::MAX);
    let mut count = 0usize;

    for entry in entries.flatten() {
        let inst_path = entry.path();
        if !inst_path.is_dir() {
            continue;
        }
        let Some(id) = inst_path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let cfg_path = inst_path.join(META_DIR).join("instance.json");
        let Ok(raw) = fs::read(&cfg_path) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_slice::<LegacyInstanceJson>(&raw) else {
            continue;
        };

        let name = parsed.name.unwrap_or_else(|| id.to_owned());
        let game_version = parsed
            .game_version
            .or(parsed.version)
            .unwrap_or_else(|| "unknown".to_owned());
        let loader = parsed.loader;
        let pinned_ms = parsed.pinned_at.map(|v| v as i64);
        let last_played_ms = parsed.last_played.map(|v| v as i64);

        conn.execute(
            "INSERT OR REPLACE INTO instances
             (id, name, game_version, loader, group_name, pinned_at_ms, last_played_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                id,
                name,
                game_version,
                loader,
                parsed.group,
                pinned_ms,
                last_played_ms,
                now_i64
            ],
        )?;

        let subtitle = match &loader {
            Some(l) if !l.is_empty() => format!("{game_version} · {l}"),
            _ => game_version.clone(),
        };
        let tokens = tokenize_for_index(&format!("{name} {subtitle}"));
        conn.execute(
            "INSERT INTO search_fts (kind, entity_id, instance_id, title, subtitle, tokens)
             VALUES ('instance', ?1, ?1, ?2, ?3, ?4)",
            params![id, name, subtitle, tokens],
        )?;
        count += 1;
    }

    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::CatalogDb;
    use tempfile::TempDir;

    #[test]
    fn migrates_legacy_instances_with_backup_and_preserves_json_files()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = TempDir::new()?;
        let inst_meta = dir.path().join("instances/生存主档").join(META_DIR);
        fs::create_dir_all(&inst_meta)?;
        let cfg = inst_meta.join("instance.json");
        fs::write(
            &cfg,
            r#"{"name":"微光生存主档","gameVersion":"1.21.4","loader":"Fabric 0.16.10"}"#,
        )?;

        let rep = migrate_v1_to_v2(dir.path())?;
        assert!(!rep.already_migrated);
        assert_eq!(rep.indexed_instances, 1);
        assert!(rep.backup_zip.as_ref().is_some_and(|p| p.is_file()));
        // 原始 JSON 必须原样保留以支持随时降级
        assert!(cfg.is_file());

        // 迁移后直接打开 CatalogDb 即可毫秒检索
        let db = CatalogDb::open(&rep.db_path)?;
        let hits = db.search("微光生存", 5)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entity_id, "生存主档");

        // 二次调用幂等跳过
        let rep2 = migrate_v1_to_v2(dir.path())?;
        assert!(rep2.already_migrated);
        Ok(())
    }
}
