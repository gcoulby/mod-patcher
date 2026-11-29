//! SQLite connection, migrations and queries.

use crate::paths::Res;
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::Serialize;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/001_init.sql"),
    include_str!("../migrations/002_cache_manifest.sql"),
    include_str!("../migrations/003_scripts_github.sql"),
    include_str!("../migrations/004_auto_update.sql"),
];

pub fn e<T: std::fmt::Display>(err: T) -> String {
    format!("Database error: {err}. If this persists, restart ModPatcher.")
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn open(path: &Path) -> Res<Connection> {
    let conn = Connection::open(path).map_err(e)?;
    migrate(&conn)?;
    Ok(conn)
}

pub fn migrate(conn: &Connection) -> Res<()> {
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;").map_err(e)?;
    let current: usize = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(e)?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        conn.execute_batch(&format!("BEGIN; {sql}; PRAGMA user_version = {}; COMMIT;", i + 1)).map_err(e)?;
    }
    Ok(())
}

#[derive(Serialize, Clone, Debug)]
pub struct Install {
    pub id: String,
    pub destination_id: i64,
    pub patch_name: String,
    pub version: String,
    pub source_path: String,
    pub source_kind: String,
    pub installed_at: i64,
    pub updated_at: i64,
    pub status: String,
    pub seq: i64,
    pub file_count: i64,
    pub manifest_hash: Option<String>,
    pub cache_file: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct FileRec {
    pub rel_path: String,
    pub existed_before: bool,
    pub hash_before: Option<String>,
    pub hash_after: String,
    pub size_after: i64,
}

#[derive(Serialize, Clone, Debug)]
pub struct Baseline {
    pub rel_path: String,
    pub existed: bool,
    pub blob_hash: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Destination {
    pub id: i64,
    pub path: String,
}

const INSTALL_COLS: &str = "i.id, i.destination_id, i.patch_name, i.version, i.source_path, i.source_kind, i.installed_at, i.updated_at, i.status, i.seq, (SELECT COUNT(*) FROM install_files f WHERE f.install_id = i.id), i.manifest_hash, i.cache_file";

fn install_row(r: &Row) -> rusqlite::Result<Install> {
    Ok(Install {
        id: r.get(0)?,
        destination_id: r.get(1)?,
        patch_name: r.get(2)?,
        version: r.get(3)?,
        source_path: r.get(4)?,
        source_kind: r.get(5)?,
        installed_at: r.get(6)?,
        updated_at: r.get(7)?,
        status: r.get(8)?,
        seq: r.get(9)?,
        file_count: r.get(10)?,
        manifest_hash: r.get(11)?,
        cache_file: r.get(12)?,
    })
}

pub fn destination_get_or_create(conn: &Connection, path: &str) -> Res<i64> {
    if let Some(id) = conn
        .query_row("SELECT id FROM destinations WHERE path = ?1", [path], |r| r.get(0))
        .optional()
        .map_err(e)?
    {
        return Ok(id);
    }
    conn.execute("INSERT INTO destinations (path, first_seen_at) VALUES (?1, ?2)", params![path, now()]).map_err(e)?;
    Ok(conn.last_insert_rowid())
}

pub fn destination_by_id(conn: &Connection, id: i64) -> Res<Destination> {
    conn.query_row("SELECT id, path FROM destinations WHERE id = ?1", [id], |r| {
        Ok(Destination { id: r.get(0)?, path: r.get(1)? })
    })
    .map_err(e)
}

pub fn destinations(conn: &Connection) -> Res<Vec<Destination>> {
    let mut st = conn.prepare("SELECT id, path FROM destinations ORDER BY path").map_err(e)?;
    let rows = st.query_map([], |r| Ok(Destination { id: r.get(0)?, path: r.get(1)? })).map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}

pub fn installs_for(conn: &Connection, dest_id: i64) -> Res<Vec<Install>> {
    let mut st = conn
        .prepare(&format!("SELECT {INSTALL_COLS} FROM installs i WHERE destination_id = ?1 ORDER BY seq"))
        .map_err(e)?;
    let rows = st.query_map([dest_id], install_row).map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}

pub fn install_get(conn: &Connection, id: &str) -> Res<Install> {
    conn.query_row(&format!("SELECT {INSTALL_COLS} FROM installs i WHERE id = ?1"), [id], install_row)
        .map_err(|_| format!("Install record {id} was not found."))
}

pub fn next_seq(conn: &Connection, dest_id: i64) -> Res<i64> {
    conn.query_row("SELECT COALESCE(MAX(seq), 0) + 1 FROM installs WHERE destination_id = ?1", [dest_id], |r| r.get(0))
        .map_err(e)
}

pub fn install_insert(conn: &Connection, i: &Install) -> Res<()> {
    conn.execute(
        "INSERT INTO installs (id, destination_id, patch_name, version, source_path, source_kind, installed_at, updated_at, status, seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9)",
        params![i.id, i.destination_id, i.patch_name, i.version, i.source_path, i.source_kind, i.installed_at, i.status, i.seq],
    )
    .map_err(e)?;
    Ok(())
}

pub fn set_status(conn: &Connection, id: &str, status: &str) -> Res<()> {
    conn.execute("UPDATE installs SET status = ?2, updated_at = ?3 WHERE id = ?1", params![id, status, now()]).map_err(e)?;
    Ok(())
}

/// Final step of an install: store the manifest hash and cache location, and flip to `applied`.
pub fn finalize(conn: &Connection, id: &str, manifest: &str, cache_file: Option<&str>) -> Res<()> {
    conn.execute(
        "UPDATE installs SET status = 'applied', manifest_hash = ?2, cache_file = ?3, updated_at = ?4 WHERE id = ?1",
        params![id, manifest, cache_file, now()],
    )
    .map_err(e)?;
    Ok(())
}

pub fn destination_find(conn: &Connection, path: &str) -> Res<Option<i64>> {
    conn.query_row("SELECT id FROM destinations WHERE path = ?1", [path.trim_end_matches(['\\', '/'])], |r| r.get(0))
        .optional()
        .map_err(e)
}

pub fn cached_files(conn: &Connection) -> Res<Vec<(String, String, String)>> {
    let mut st = conn.prepare("SELECT id, status, cache_file FROM installs WHERE cache_file IS NOT NULL").map_err(e)?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}

pub fn clear_cache_file(conn: &Connection, id: &str) -> Res<()> {
    conn.execute("UPDATE installs SET cache_file = NULL WHERE id = ?1", [id]).map_err(e)?;
    Ok(())
}

pub fn mark_recovered(conn: &Connection, id: &str) -> Res<()> {
    conn.execute("UPDATE installs SET recovered = 1 WHERE id = ?1", [id]).map_err(e)?;
    Ok(())
}

pub fn unrecovered_failed(conn: &Connection) -> Res<Vec<Install>> {
    let mut st = conn
        .prepare(&format!("SELECT {INSTALL_COLS} FROM installs i WHERE status = 'failed' AND recovered = 0 ORDER BY seq DESC"))
        .map_err(e)?;
    let rows = st.query_map([], install_row).map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}

pub fn file_insert(conn: &Connection, install_id: &str, f: &FileRec) -> Res<()> {
    conn.execute(
        "INSERT OR REPLACE INTO install_files (install_id, rel_path, existed_before, hash_before, hash_after, size_after)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![install_id, f.rel_path, f.existed_before, f.hash_before, f.hash_after, f.size_after],
    )
    .map_err(e)?;
    Ok(())
}

pub fn files_for(conn: &Connection, install_id: &str) -> Res<Vec<FileRec>> {
    let mut st = conn
        .prepare("SELECT rel_path, existed_before, hash_before, hash_after, size_after FROM install_files WHERE install_id = ?1 ORDER BY rel_path")
        .map_err(e)?;
    let rows = st
        .query_map([install_id], |r| {
            Ok(FileRec {
                rel_path: r.get(0)?,
                existed_before: r.get(1)?,
                hash_before: r.get(2)?,
                hash_after: r.get(3)?,
                size_after: r.get(4)?,
            })
        })
        .map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}

pub fn baseline_insert(conn: &Connection, dest_id: i64, key: &str, rel: &str, existed: bool, hash: Option<&str>) -> Res<()> {
    conn.execute(
        "INSERT OR IGNORE INTO baselines (destination_id, key, rel_path, existed, blob_hash) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![dest_id, key, rel, existed, hash],
    )
    .map_err(e)?;
    Ok(())
}

pub fn baselines_for(conn: &Connection, dest_id: i64) -> Res<Vec<Baseline>> {
    let mut st = conn.prepare("SELECT rel_path, existed, blob_hash FROM baselines WHERE destination_id = ?1 ORDER BY rel_path").map_err(e)?;
    let rows = st
        .query_map([dest_id], |r| Ok(Baseline { rel_path: r.get(0)?, existed: r.get(1)?, blob_hash: r.get(2)? }))
        .map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}

pub fn baselines_delete(conn: &Connection, dest_id: i64) -> Res<()> {
    conn.execute("DELETE FROM baselines WHERE destination_id = ?1", [dest_id]).map_err(e)?;
    Ok(())
}

pub fn dir_insert(conn: &Connection, install_id: &str, rel: &str) -> Res<()> {
    conn.execute("INSERT OR IGNORE INTO created_dirs (install_id, rel_path) VALUES (?1, ?2)", params![install_id, rel]).map_err(e)?;
    Ok(())
}

pub fn dirs_for_install(conn: &Connection, install_id: &str) -> Res<Vec<String>> {
    let mut st = conn.prepare("SELECT rel_path FROM created_dirs WHERE install_id = ?1").map_err(e)?;
    let rows = st.query_map([install_id], |r| r.get(0)).map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}

pub fn dirs_for_destination(conn: &Connection, dest_id: i64) -> Res<Vec<String>> {
    let mut st = conn
        .prepare("SELECT DISTINCT d.rel_path FROM created_dirs d JOIN installs i ON i.id = d.install_id WHERE i.destination_id = ?1")
        .map_err(e)?;
    let rows = st.query_map([dest_id], |r| r.get(0)).map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}
