//! Verify an install: manifest hash, files on disk, and the cached source.

use crate::db::{self, FileRec};
use crate::paths::{self, Res};
use crate::store;
use rusqlite::Connection;
use serde::Serialize;
use std::collections::HashSet;
use std::path::Path;

#[derive(Serialize, Debug)]
pub struct VerifyItem {
    pub rel_path: String,
    /// ok | modified | missing | superseded (a later patch owns the file now)
    pub status: String,
}

#[derive(Serialize, Debug)]
pub struct VerifyReport {
    pub items: Vec<VerifyItem>,
    pub ok: usize,
    pub modified: usize,
    pub missing: usize,
    pub superseded: usize,
    /// ok | mismatch | none
    pub manifest: String,
    /// ok | mismatch | missing | none
    pub cache: String,
    pub cache_issues: Vec<String>,
}

/// One hash over everything an install wrote: sorted `key NUL hash` lines.
pub fn manifest_hash(files: &[FileRec]) -> String {
    let mut lines: Vec<String> = files.iter().map(|f| format!("{}\0{}", paths::key(&f.rel_path), f.hash_after)).collect();
    lines.sort();
    store::hash_str(&lines.join("\n"))
}

pub fn verify(conn: &Connection, install_id: &str) -> Res<VerifyReport> {
    let inst = db::install_get(conn, install_id)?;
    let dest = db::destination_by_id(conn, inst.destination_id)?;
    let dest_path = Path::new(&dest.path);
    let files = db::files_for(conn, install_id)?;

    let manifest = match &inst.manifest_hash {
        None => "none",
        Some(h) if *h == manifest_hash(&files) => "ok",
        Some(_) => "mismatch",
    };

    let mut later: HashSet<String> = HashSet::new();
    for i in db::installs_for(conn, dest.id)?.into_iter().filter(|i| i.status == "applied" && i.seq > inst.seq) {
        later.extend(db::files_for(conn, &i.id)?.iter().map(|f| paths::key(&f.rel_path)));
    }

    let mut r = VerifyReport {
        items: vec![], ok: 0, modified: 0, missing: 0, superseded: 0,
        manifest: manifest.into(), cache: "none".into(), cache_issues: vec![],
    };
    for f in &files {
        let target = paths::resolve_inside(dest_path, &f.rel_path)?;
        let status = if later.contains(&paths::key(&f.rel_path)) {
            r.superseded += 1;
            "superseded"
        } else if !target.is_file() {
            r.missing += 1;
            "missing"
        } else if store::hash_file(&target)? == f.hash_after {
            r.ok += 1;
            "ok"
        } else {
            r.modified += 1;
            "modified"
        };
        r.items.push(VerifyItem { rel_path: f.rel_path.clone(), status: status.into() });
    }

    if let Some(cache) = &inst.cache_file {
        match std::fs::File::open(cache).ok().and_then(|f| zip::ZipArchive::new(f).ok()) {
            None => r.cache = "missing".into(),
            Some(mut z) => {
                r.cache = "ok".into();
                // Entry names are normalised the same way as on install (separators, "./").
                let idx: std::collections::HashMap<String, usize> = (0..z.len())
                    .filter_map(|i| z.name_for_index(i).and_then(|n| paths::clean_rel(n).ok()).map(|n| (paths::key(&n), i)))
                    .collect();
                for f in &files {
                    let h = idx
                        .get(&paths::key(&f.rel_path))
                        .and_then(|&i| z.by_index(i).ok())
                        .and_then(|mut e| store::hash_reader(&mut e).ok());
                    if h.as_deref() != Some(f.hash_after.as_str()) {
                        r.cache = "mismatch".into();
                        r.cache_issues.push(f.rel_path.clone());
                    }
                }
            }
        }
    }
    Ok(r)
}
