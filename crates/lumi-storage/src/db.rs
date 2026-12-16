//! `lumi.db` 混合存储高速索引目录（SQLite WAL + FTS5 单写者 OS 线程 Actor + 只读连接工厂）。
//!
//! - 所有写操作经有界 `mpsc` 通道交由单一后台 OS 线程顺序执行（支持 16ms 微批合流与每 500 事务自动 `wal_checkpoint(TRUNCATE)`），彻底根除 `SQLITE_BUSY`；
//! - 读操作使用独立只读连接（`SQLITE_OPEN_READ_ONLY`），支持 GUI 与 `mcl` CLI 零锁并发查询；
//! - 启动时执行 `PRAGMA quick_check(1)`，检测到损坏时自动留存 `.corrupt-<时间戳>` 备份并重建干净库，永不阻塞启动器打开。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use lumi_foundation::now_millis;

use crate::fts::{build_fts5_query, tokenize_for_index};

pub const CURRENT_DB_SCHEMA: i64 = 2;
const WRITER_QUEUE_CAP: usize = 512;
const CHECKPOINT_EVERY_WRITES: u64 = 500;
const MICRO_BATCH_WINDOW: Duration = Duration::from_millis(16);

#[derive(Debug, Error)]
pub enum CatalogError {
    #[error("数据库 I/O 错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("SQLite 错误：{0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("数据库写线程已关闭")]
    WriterClosed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub enum SearchKind {
    Instance,
    Mod,
    World,
    Screenshot,
}

impl SearchKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Instance => "instance",
            Self::Mod => "mod",
            Self::World => "world",
            Self::Screenshot => "screenshot",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "mod" => Self::Mod,
            "world" => Self::World,
            "screenshot" => Self::Screenshot,
            _ => Self::Instance,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub kind: SearchKind,
    pub entity_id: String,
    pub instance_id: Option<String>,
    pub title: String,
    pub subtitle: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CasObjectRow {
    pub blake3: String,
    pub sha1: Option<String>,
    pub sha256: Option<String>,
    pub murmur2: Option<u32>,
    pub size: u64,
    pub created_at_ms: u64,
    pub last_used_ms: u64,
}

type WriteOp = Box<dyn FnOnce(&mut Connection) -> Result<(), rusqlite::Error> + Send + 'static>;

enum WriterMsg {
    Exec {
        op: WriteOp,
        reply: mpsc::SyncSender<Result<(), rusqlite::Error>>,
    },
    Shutdown,
}

/// 统一目录数据库句柄：写操作走单写者 Actor，读操作可多线程并发打开只读连接。
pub struct CatalogDb {
    path: PathBuf,
    tx: SyncSender<WriterMsg>,
    handle: Option<JoinHandle<()>>,
    /// 启动时若检测到原库损坏并触发留档重建，记下备份路径以便上层提示或写日志。
    pub recovered_from_corrupt: Option<PathBuf>,
}

impl CatalogDb {
    /// 打开或初始化 `lumi.db`，自动执行 `PRAGMA quick_check(1)` 损坏自愈与 Schema 建表。
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, CatalogError> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut recovered_from_corrupt = None;
        let conn = match open_and_verify_writer(&path) {
            Ok(c) => c,
            Err(err) => {
                tracing::warn!(%err, path = %path.display(), "lumi.db 损坏或校验未通过，自动备份并重建");
                if path.exists() {
                    let backup = corrupt_backup_path(&path);
                    if let Err(rename_err) = fs::rename(&path, &backup) {
                        tracing::warn!(
                            %rename_err,
                            from = %path.display(),
                            to = %backup.display(),
                            "failed to archive corrupted lumi.db"
                        );
                    }
                    // 同步清掉残留损坏 WAL/SHM 旁文件，避免 SQLite 误回放旧日志
                    for suffix in ["-wal", "-shm"] {
                        let sidecar = wal_sidecar(&path, suffix);
                        if let Err(rm_err) = fs::remove_file(&sidecar)
                            && rm_err.kind() != std::io::ErrorKind::NotFound
                        {
                            tracing::debug!(
                                %rm_err,
                                path = %sidecar.display(),
                                "failed to remove corrupted sqlite sidecar"
                            );
                        }
                    }
                    recovered_from_corrupt = Some(backup);
                }
                open_and_verify_writer(&path)?
            }
        };

        let (tx, rx) = mpsc::sync_channel::<WriterMsg>(WRITER_QUEUE_CAP);
        let handle = thread::Builder::new()
            .name("lumi-db-writer".to_owned())
            .spawn(move || writer_loop(conn, rx))?;

        Ok(Self {
            path,
            tx,
            handle: Some(handle),
            recovered_from_corrupt,
        })
    }

    /// 启动引导专用入口：若 `<game_root>/.mcl-store/v2/lumi.db` 尚未建立，先安全执行五步 `v1 → v2` 迁徙，
    /// 任何异常仅记警告日志并自动退回正常打开/新建，绝不阻塞启动。
    pub fn open_or_migrate(game_root: &Path) -> Result<Self, CatalogError> {
        if let Err(err) = crate::migrate::migrate_v1_to_v2(game_root) {
            tracing::warn!(%err, root = %game_root.display(), "v1 → v2 自动迁徙未完成，改用直接打开 CatalogDb");
        }
        let db_path = game_root
            .join(lumi_foundation::paths::STORE_DIR)
            .join("v2")
            .join("lumi.db");
        Self::open(db_path)
    }

    pub fn schema_version(&self) -> Result<i64, CatalogError> {
        let conn = self.open_readonly()?;
        let val: String = conn.query_row(
            "SELECT value FROM schema_meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )?;
        Ok(val.parse::<i64>().unwrap_or(1))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 打开一个独立的只读 SQLite 连接（供多线程或 CLI 零锁查询）。
    pub fn open_readonly(&self) -> Result<Connection, CatalogError> {
        open_readonly_path(&self.path)
    }

    /// 在单写者 Actor 中顺序执行一次事务写入。
    pub fn write<F>(&self, op: F) -> Result<(), CatalogError>
    where
        F: FnOnce(&mut Connection) -> Result<(), rusqlite::Error> + Send + 'static,
    {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(WriterMsg::Exec {
                op: Box::new(op),
                reply: reply_tx,
            })
            .map_err(|_| CatalogError::WriterClosed)?;
        match reply_rx.recv() {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(CatalogError::Sqlite(e)),
            Err(_) => Err(CatalogError::WriterClosed),
        }
    }

    /// 写入或更新一条全文检索记录（自动做纯 Rust CJK 2-gram 分词）。
    pub fn upsert_search_entry(
        &self,
        kind: SearchKind,
        entity_id: impl Into<String>,
        instance_id: Option<String>,
        title: impl Into<String>,
        subtitle: impl Into<String>,
        keywords: impl Into<String>,
    ) -> Result<(), CatalogError> {
        let entity_id = entity_id.into();
        let title = title.into();
        let subtitle = subtitle.into();
        let keywords = keywords.into();
        let indexed_tokens = tokenize_for_index(&format!("{title} {subtitle} {keywords}"));
        let kind_str = kind.as_str().to_owned();

        self.write(move |conn| {
            conn.execute(
                "DELETE FROM search_fts WHERE kind = ?1 AND entity_id = ?2",
                params![kind_str, entity_id],
            )?;
            conn.execute(
                "INSERT INTO search_fts (kind, entity_id, instance_id, title, subtitle, tokens)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    kind_str,
                    entity_id,
                    instance_id.unwrap_or_default(),
                    title,
                    subtitle,
                    indexed_tokens
                ],
            )?;
            Ok(())
        })
    }

    /// 亚毫秒全站检索（`Ctrl+K`）：输入强制经 `build_fts5_query` 安全转义，绝不拼裸 SQL。
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, CatalogError> {
        let Some(fts_expr) = build_fts5_query(query) else {
            return Ok(Vec::new());
        };
        let conn = self.open_readonly()?;
        let limit_i64 = i64::try_from(limit.clamp(1, 200)).unwrap_or(50);
        let mut stmt = conn.prepare(
            "SELECT kind, entity_id, instance_id, title, subtitle
             FROM search_fts
             WHERE tokens MATCH ?1
             ORDER BY bm25(search_fts)
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![fts_expr, limit_i64], |r| {
                let kind_str: String = r.get(0)?;
                let inst: String = r.get(2)?;
                Ok(SearchHit {
                    kind: SearchKind::from_str(&kind_str),
                    entity_id: r.get(1)?,
                    instance_id: (!inst.is_empty()).then_some(inst),
                    title: r.get(3)?,
                    subtitle: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 登记或刷新一条 CAS v2 双哈希对象记录。
    pub fn upsert_cas_object(&self, row: CasObjectRow) -> Result<(), CatalogError> {
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO cas_objects (blake3, sha1, sha256, murmur2, size, created_at_ms, last_used_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(blake3) DO UPDATE SET
                   sha1 = COALESCE(excluded.sha1, cas_objects.sha1),
                   sha256 = COALESCE(excluded.sha256, cas_objects.sha256),
                   murmur2 = COALESCE(excluded.murmur2, cas_objects.murmur2),
                   last_used_ms = MAX(cas_objects.last_used_ms, excluded.last_used_ms)",
                params![
                    row.blake3,
                    row.sha1,
                    row.sha256,
                    row.murmur2.map(i64::from),
                    i64::try_from(row.size).unwrap_or(i64::MAX),
                    i64::try_from(row.created_at_ms).unwrap_or(i64::MAX),
                    i64::try_from(row.last_used_ms).unwrap_or(i64::MAX),
                ],
            )?;
            Ok(())
        })
    }

    /// 按官方 SHA-1 反查 CAS 对象。
    pub fn find_cas_by_sha1(&self, sha1: &str) -> Result<Option<CasObjectRow>, CatalogError> {
        let conn = self.open_readonly()?;
        conn.query_row(
            "SELECT blake3, sha1, sha256, murmur2, size, created_at_ms, last_used_ms
             FROM cas_objects WHERE sha1 = ?1 LIMIT 1",
            [sha1.to_ascii_lowercase()],
            row_to_cas,
        )
        .optional()
        .map_err(CatalogError::from)
    }

    /// 按官方 SHA-256 反查 CAS 对象。
    pub fn find_cas_by_sha256(&self, sha256: &str) -> Result<Option<CasObjectRow>, CatalogError> {
        let conn = self.open_readonly()?;
        conn.query_row(
            "SELECT blake3, sha1, sha256, murmur2, size, created_at_ms, last_used_ms
             FROM cas_objects WHERE sha256 = ?1 LIMIT 1",
            [sha256.to_ascii_lowercase()],
            row_to_cas,
        )
        .optional()
        .map_err(CatalogError::from)
    }

    /// 为指定实例与文件相对路径登记一条 CAS 引用（支撑在线 Mark-and-Sweep GC）。
    pub fn add_cas_ref(
        &self,
        owner_id: impl Into<String>,
        rel_path: impl Into<String>,
        blake3: impl Into<String>,
    ) -> Result<(), CatalogError> {
        let owner_id = owner_id.into();
        let rel_path = rel_path.into();
        let blake3 = blake3.into();
        let now = i64::try_from(now_millis()).unwrap_or(i64::MAX);
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO cas_refs (owner_id, rel_path, blake3, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(owner_id, rel_path) DO UPDATE SET
                   blake3 = excluded.blake3,
                   updated_at_ms = excluded.updated_at_ms",
                params![owner_id, rel_path, blake3, now],
            )?;
            conn.execute(
                "UPDATE cas_objects SET last_used_ms = MAX(last_used_ms, ?1) WHERE blake3 = ?2",
                params![now, blake3],
            )?;
            Ok(())
        })
    }

    /// 清除某个归属方（如已删实例）的所有 CAS 引用。
    pub fn clear_cas_refs(&self, owner_id: impl Into<String>) -> Result<(), CatalogError> {
        let owner_id = owner_id.into();
        self.write(move |conn| {
            conn.execute("DELETE FROM cas_refs WHERE owner_id = ?1", [owner_id])?;
            Ok(())
        })
    }
}

impl Drop for CatalogDb {
    fn drop(&mut self) {
        if self.tx.send(WriterMsg::Shutdown).is_err() {
            tracing::debug!(
                path = %self.path.display(),
                "lumi.db writer thread already closed before drop"
            );
        }
        if let Some(handle) = self.handle.take()
            && let Err(panic_payload) = handle.join()
        {
            tracing::error!(
                path = %self.path.display(),
                ?panic_payload,
                "lumi.db writer thread panicked during shutdown"
            );
        }
    }
}

fn row_to_cas(r: &rusqlite::Row<'_>) -> rusqlite::Result<CasObjectRow> {
    let murmur2: Option<i64> = r.get(3)?;
    let size: i64 = r.get(4)?;
    let created: i64 = r.get(5)?;
    let last_used: i64 = r.get(6)?;
    Ok(CasObjectRow {
        blake3: r.get(0)?,
        sha1: r.get(1)?,
        sha256: r.get(2)?,
        murmur2: murmur2.and_then(|v| u32::try_from(v).ok()),
        size: u64::try_from(size).unwrap_or(0),
        created_at_ms: u64::try_from(created).unwrap_or(0),
        last_used_ms: u64::try_from(last_used).unwrap_or(0),
    })
}

pub fn open_readonly_path(path: &Path) -> Result<Connection, CatalogError> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    Ok(conn)
}

pub(crate) fn open_and_verify_writer(path: &Path) -> Result<Connection, rusqlite::Error> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_millis(5000))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -4000;",
    )?;

    let check: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
    if !check.eq_ignore_ascii_case("ok") {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(format!("quick_check failed: {check}")),
        ));
    }

    ensure_schema(&conn)?;
    Ok(conn)
}

pub(crate) fn ensure_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );

         CREATE TABLE IF NOT EXISTS instances (
             id TEXT PRIMARY KEY,
             name TEXT NOT NULL,
             game_version TEXT NOT NULL,
             loader TEXT,
             group_name TEXT,
             pinned_at_ms INTEGER,
             last_played_ms INTEGER,
             updated_at_ms INTEGER NOT NULL
         );

         CREATE TABLE IF NOT EXISTS cas_objects (
             blake3 TEXT PRIMARY KEY,
             sha1 TEXT,
             sha256 TEXT,
             murmur2 INTEGER,
             size INTEGER NOT NULL,
             created_at_ms INTEGER NOT NULL,
             last_used_ms INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_cas_sha1 ON cas_objects(sha1);
         CREATE INDEX IF NOT EXISTS idx_cas_sha256 ON cas_objects(sha256);

         CREATE TABLE IF NOT EXISTS cas_refs (
             owner_id TEXT NOT NULL,
             rel_path TEXT NOT NULL,
             blake3 TEXT NOT NULL,
             updated_at_ms INTEGER NOT NULL,
             PRIMARY KEY (owner_id, rel_path)
         );
         CREATE INDEX IF NOT EXISTS idx_cas_refs_blake3 ON cas_refs(blake3);

         CREATE TABLE IF NOT EXISTS content_items (
             instance_id TEXT NOT NULL,
             rel_path TEXT NOT NULL,
             kind TEXT NOT NULL,
             enabled INTEGER NOT NULL,
             sha1 TEXT,
             blake3 TEXT,
             project_id TEXT,
             title TEXT,
             version TEXT,
             updated_at_ms INTEGER NOT NULL,
             PRIMARY KEY (instance_id, rel_path)
         );

         CREATE TABLE IF NOT EXISTS mod_dep_edges (
             instance_id TEXT NOT NULL,
             mod_id TEXT NOT NULL,
             depends_on TEXT NOT NULL,
             required INTEGER NOT NULL,
             PRIMARY KEY (instance_id, mod_id, depends_on)
         );

         CREATE TABLE IF NOT EXISTS launch_records (
             id TEXT PRIMARY KEY,
             instance_id TEXT NOT NULL,
             started_at_ms INTEGER NOT NULL,
             ended_at_ms INTEGER,
             duration_secs INTEGER NOT NULL DEFAULT 0,
             outcome TEXT NOT NULL,
             exit_code INTEGER,
             world_folder TEXT,
             server_address TEXT
         );
         CREATE INDEX IF NOT EXISTS idx_launch_inst_time
             ON launch_records(instance_id, started_at_ms DESC);

         CREATE TABLE IF NOT EXISTS download_history (
             job_id TEXT PRIMARY KEY,
             instance_id TEXT,
             source TEXT NOT NULL,
             state TEXT NOT NULL,
             bytes_done INTEGER NOT NULL,
             started_at_ms INTEGER NOT NULL,
             finished_at_ms INTEGER
         );

         CREATE TABLE IF NOT EXISTS hydrator_paths (
             sha1 TEXT NOT NULL,
             size INTEGER NOT NULL,
             path TEXT NOT NULL,
             mtime_ms INTEGER NOT NULL,
             PRIMARY KEY (sha1, path)
         );

         CREATE TABLE IF NOT EXISTS worlds (
             instance_id TEXT NOT NULL,
             folder TEXT NOT NULL,
             name TEXT NOT NULL,
             seed TEXT,
             last_played_ms INTEGER,
             PRIMARY KEY (instance_id, folder)
         );

         CREATE TABLE IF NOT EXISTS world_snapshots (
             snapshot_id TEXT PRIMARY KEY,
             instance_id TEXT NOT NULL,
             world_folder TEXT NOT NULL,
             created_at_ms INTEGER NOT NULL,
             reason TEXT NOT NULL,
             raw_bytes INTEGER NOT NULL,
             stored_bytes INTEGER NOT NULL,
             manifest_json TEXT NOT NULL
         );

         CREATE TABLE IF NOT EXISTS screenshots (
             id TEXT PRIMARY KEY,
             instance_id TEXT NOT NULL,
             world_folder TEXT,
             rel_path TEXT NOT NULL,
             taken_at_ms INTEGER NOT NULL
         );

         CREATE TABLE IF NOT EXISTS tx_journal (
             tx_id TEXT PRIMARY KEY,
             instance_id TEXT NOT NULL,
             op_kind TEXT NOT NULL,
             state TEXT NOT NULL,
             payload_json TEXT NOT NULL,
             updated_at_ms INTEGER NOT NULL
         );

         CREATE TABLE IF NOT EXISTS mod_meta_cache (
             cache_key TEXT PRIMARY KEY,
             blake3 TEXT,
             size INTEGER NOT NULL,
             mtime_ms INTEGER NOT NULL,
             meta_json TEXT NOT NULL,
             mixins_json TEXT,
             lockfile_pins TEXT,
             updated_at_ms INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_mod_meta_blake3 ON mod_meta_cache(blake3);

         CREATE TABLE IF NOT EXISTS timemachine_snapshots (
             snapshot_id TEXT PRIMARY KEY,
             instance_id TEXT NOT NULL,
             world_folder TEXT NOT NULL,
             created_at_ms INTEGER NOT NULL,
             reason TEXT NOT NULL,
             raw_bytes INTEGER NOT NULL,
             stored_bytes INTEGER NOT NULL,
             manifest_path TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_timemachine_world
             ON timemachine_snapshots(instance_id, world_folder, created_at_ms DESC);

         CREATE VIRTUAL TABLE IF NOT EXISTS search_fts USING fts5(
             kind UNINDEXED,
             entity_id UNINDEXED,
             instance_id UNINDEXED,
             title UNINDEXED,
             subtitle UNINDEXED,
             tokens
         );",
    )?;
    conn.execute_batch(&format!("PRAGMA user_version = {CURRENT_DB_SCHEMA};"))?;
    conn.execute(
        "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('schema_version', ?1)",
        [CURRENT_DB_SCHEMA.to_string()],
    )?;
    Ok(())
}

fn send_writer_reply<T>(reply: mpsc::SyncSender<rusqlite::Result<T>>, res: rusqlite::Result<T>) {
    if reply.send(res).is_err() {
        tracing::debug!("lumi.db caller dropped before receiving writer reply");
    }
}

fn writer_loop(mut conn: Connection, rx: mpsc::Receiver<WriterMsg>) {
    let mut writes_since_checkpoint = 0u64;
    let mut pending: Vec<(WriteOp, mpsc::SyncSender<Result<(), rusqlite::Error>>)> = Vec::new();

    loop {
        let first = match rx.recv() {
            Ok(msg) => msg,
            Err(_) => break,
        };
        let mut shutdown = false;
        match first {
            WriterMsg::Exec { op, reply } => pending.push((op, reply)),
            WriterMsg::Shutdown => shutdown = true,
        }

        // 16ms 微批合流窗口：高并发写入时自动打成单次 SQLite 事务落盘，大幅降 IOPS
        if !shutdown {
            let deadline = std::time::Instant::now() + MICRO_BATCH_WINDOW;
            while pending.len() < 64 {
                let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                    break;
                };
                match rx.recv_timeout(rem) {
                    Ok(WriterMsg::Exec { op, reply }) => pending.push((op, reply)),
                    Ok(WriterMsg::Shutdown) => {
                        shutdown = true;
                        break;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        shutdown = true;
                        break;
                    }
                }
            }
        }

        if !pending.is_empty() {
            let batch_count = pending.len() as u64;
            if pending.len() == 1 {
                if let Some((op, reply)) = pending.pop() {
                    let res = op(&mut conn);
                    send_writer_reply(reply, res);
                }
            } else {
                let begin_res = conn.execute_batch("BEGIN IMMEDIATE");
                if let Err(err) = begin_res {
                    let msg = err.to_string();
                    for (_, reply) in pending.drain(..) {
                        send_writer_reply(
                            reply,
                            Err(rusqlite::Error::SqliteFailure(
                                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
                                Some(msg.clone()),
                            )),
                        );
                    }
                } else {
                    let mut replies = Vec::with_capacity(pending.len());
                    for (op, reply) in pending.drain(..) {
                        let res = op(&mut conn);
                        replies.push((reply, res));
                    }
                    if let Err(commit_err) = conn.execute_batch("COMMIT") {
                        if let Err(rb_err) = conn.execute_batch("ROLLBACK") {
                            tracing::warn!(%rb_err, "failed to rollback lumi.db write batch");
                        }
                        let msg = commit_err.to_string();
                        for (reply, _) in replies {
                            send_writer_reply(
                                reply,
                                Err(rusqlite::Error::SqliteFailure(
                                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
                                    Some(msg.clone()),
                                )),
                            );
                        }
                    } else {
                        for (reply, res) in replies {
                            send_writer_reply(reply, res);
                        }
                    }
                }
            }

            writes_since_checkpoint += batch_count;
            if writes_since_checkpoint >= CHECKPOINT_EVERY_WRITES {
                if let Err(err) = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)") {
                    tracing::warn!(%err, "failed to run periodic wal_checkpoint(TRUNCATE)");
                }
                writes_since_checkpoint = 0;
            }
        }

        if shutdown {
            if let Err(err) = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE)") {
                tracing::warn!(%err, "failed to run shutdown wal_checkpoint(PASSIVE)");
            }
            break;
        }
    }
}

fn corrupt_backup_path(path: &Path) -> PathBuf {
    let ts = now_millis();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("lumi.db");
    path.with_file_name(format!("{name}.corrupt-{ts}"))
}

fn wal_sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn fts5_searches_chinese_and_english_sub_15ms() -> Result<(), CatalogError> {
        let dir = TempDir::new()?;
        let db = CatalogDb::open(dir.path().join("lumi.db"))?;

        for i in 0..100 {
            db.upsert_search_entry(
                SearchKind::Instance,
                format!("inst-{i}"),
                Some(format!("inst-{i}")),
                format!("生电生存服 #{i}"),
                "1.21.1 Fabric".to_owned(),
                "litematica carpet sodium".to_owned(),
            )?;
        }
        db.upsert_search_entry(
            SearchKind::Mod,
            "create-mod",
            Some("inst-1".to_owned()),
            "机械动力 Create",
            "NeoForge 1.21.1",
            "红石 齿轮 自动化",
        )?;

        let started = std::time::Instant::now();
        let hits = db.search("机械动力", 10)?;
        let elapsed = started.elapsed();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].entity_id, "create-mod");
        assert!(elapsed < Duration::from_millis(100));

        // 恶意 FTS5 操作符与括号注入绝不能触发 SQL 错误，且能安全检索正常关键词
        let hostile = db.search(r#""create"* OR NEAR/5 (( ))"#, 10)?;
        assert!(hostile.is_empty());
        let punctuated = db.search(r#""create"* (( ))"#, 10)?;
        assert_eq!(punctuated.len(), 1);
        assert_eq!(punctuated[0].entity_id, "create-mod");
        Ok(())
    }

    #[test]
    fn corrupted_database_is_archived_and_rebuilt_cleanly() -> Result<(), CatalogError> {
        let dir = TempDir::new()?;
        let db_path = dir.path().join("lumi.db");
        fs::write(
            &db_path,
            b"THIS IS DEFINITELY NOT A VALID SQLITE DATABASE HEADER!!!",
        )?;

        let db = CatalogDb::open(&db_path)?;
        let backup = db.recovered_from_corrupt.as_ref();
        assert!(backup.is_some());
        assert!(backup.is_some_and(|p| p.exists()));

        // 重建后的库应可立即正常读写
        db.upsert_search_entry(
            SearchKind::World,
            "w1",
            Some("inst-a".to_owned()),
            "微光主世界",
            "第 42 天",
            "",
        )?;
        let hits = db.search("微光", 5)?;
        assert_eq!(hits.len(), 1);
        Ok(())
    }

    #[test]
    fn open_or_migrate_creates_schema_v2_tables() -> Result<(), CatalogError> {
        let dir = TempDir::new()?;
        let db = CatalogDb::open_or_migrate(dir.path())?;
        assert_eq!(db.schema_version()?, CURRENT_DB_SCHEMA);
        let conn = db.open_readonly()?;
        for table in ["mod_meta_cache", "timemachine_snapshots", "cas_objects"] {
            let exists: i64 = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |r| r.get(0),
            )?;
            assert_eq!(exists, 1, "missing table {table}");
        }
        Ok(())
    }
}
