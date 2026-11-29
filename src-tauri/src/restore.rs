//! Undo operations: uninstall one patch, roll back to a version, restore the original state.

use crate::ctl::Ctl;
use crate::db::{self, Destination, Install};
use crate::paths::{self, Res};
use crate::store::{self, Store};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

#[derive(Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    Abort,
    Overwrite,
    Skip,
}

#[derive(Serialize, Clone, Debug)]
pub struct DriftItem {
    pub rel_path: String,
    pub expected: Option<String>,
    pub actual: Option<String>,
}

#[derive(Serialize, Debug)]
pub struct UndoPlan {
    pub destination: String,
    pub install_ids: Vec<String>,
    pub names: Vec<String>,
    pub files: usize,
    pub drift: Vec<DriftItem>,
    pub blocked_by: Vec<String>,
}

struct Target {
    rel: String,
    existed: bool,
    hash: Option<String>,
    /// Content we expect on disk right now; `None` means "do not check for drift".
    expected: Option<String>,
}

struct Prepared {
    dest: Destination,
    installs: Vec<Install>,
    targets: Vec<Target>,
    blocked_by: Vec<String>,
    new_status: &'static str,
    full_restore: bool,
}

// ---------- primitives ----------

/// Put one path back to a given state: restore the blob, or delete if it did not exist.
pub fn restore_path(dest: &Path, store: &Store, rel: &str, existed: bool, hash: Option<&str>) -> Res<()> {
    let target = paths::resolve_inside(dest, rel)?;
    if existed {
        let h = hash.ok_or_else(|| format!("The record for '{rel}' has no backup hash, so it cannot be restored."))?;
        store.restore_blob(h, &target)
    } else {
        match fs::symlink_metadata(&target) {
            Ok(_) => {
                let _ = store::set_readonly(&target, false);
                fs::remove_file(&target).map_err(|e| store::io_msg(&target, "delete", &e))
            }
            Err(_) => Ok(()),
        }
    }
}

/// Remove directories we created, deepest first, only if empty.
pub fn remove_dirs(dest: &Path, rels: Vec<String>) {
    let mut rels = rels;
    rels.sort_by_key(|r| std::cmp::Reverse(r.matches('/').count()));
    for r in rels {
        if let Ok(p) = paths::resolve_inside(dest, &r) {
            let _ = fs::remove_dir(&p); // fails if not empty, which is what we want
        }
    }
}

fn current_hash(dest: &Path, rel: &str) -> Res<Option<String>> {
    let p = paths::resolve_inside(dest, rel)?;
    if p.is_file() {
        Ok(Some(store::hash_file(&p)?))
    } else {
        Ok(None)
    }
}

/// Undo everything an install recorded. Used for failed installs and crash recovery.
pub fn undo_install(conn: &Connection, store: &Store, dest: &Path, install_id: &str) -> Res<()> {
    let mut errors = Vec::new();
    for f in db::files_for(conn, install_id)? {
        if let Err(e) = restore_path(dest, store, &f.rel_path, f.existed_before, f.hash_before.as_deref()) {
            errors.push(e);
        }
    }
    if errors.is_empty() {
        remove_dirs(dest, db::dirs_for_install(conn, install_id)?);
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

/// On startup: finish the undo of installs left `failed` by a crash.
pub fn recover(conn: &Connection, store: &Store) -> Res<usize> {
    let mut n = 0;
    for i in db::unrecovered_failed(conn)? {
        let dest = db::destination_by_id(conn, i.destination_id)?;
        if undo_install(conn, store, Path::new(&dest.path), &i.id).is_ok() {
            db::mark_recovered(conn, &i.id)?;
            n += 1;
        }
    }
    Ok(n)
}

// ---------- planning ----------

/// What each path the install touched would look like after it is uninstalled: (existed, blob hash).
pub fn undo_state(conn: &Connection, install_id: &str) -> Res<HashMap<String, (bool, Option<String>)>> {
    let inst = db::install_get(conn, install_id)?;
    Ok(build_targets(conn, std::slice::from_ref(&inst))?
        .into_iter()
        .map(|t| (paths::key(&t.rel), (t.existed, t.hash)))
        .collect())
}

/// Later installs that overlap this one and so block a single uninstall.
pub fn blockers(conn: &Connection, install_id: &str) -> Res<Vec<String>> {
    Ok(prepare(conn, "uninstall", install_id)?.blocked_by)
}


fn build_targets(conn: &Connection, installs: &[Install]) -> Res<Vec<Target>> {
    let mut sorted: Vec<&Install> = installs.iter().collect();
    sorted.sort_by_key(|i| i.seq);
    let mut idx: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Target> = Vec::new();
    for i in sorted {
        for f in db::files_for(conn, &i.id)? {
            let k = paths::key(&f.rel_path);
            match idx.get(&k) {
                Some(&n) => out[n].expected = Some(f.hash_after),
                None => {
                    idx.insert(k, out.len());
                    out.push(Target {
                        rel: f.rel_path,
                        existed: f.existed_before,
                        hash: f.hash_before,
                        expected: Some(f.hash_after),
                    });
                }
            }
        }
    }
    Ok(out)
}

fn prepare(conn: &Connection, kind: &str, id: &str) -> Res<Prepared> {
    match kind {
        "uninstall" | "rollback" => {
            let inst = db::install_get(conn, id)?;
            if inst.status != "applied" {
                return Err(format!("'{}' {} is not currently applied, so there is nothing to undo.", inst.patch_name, inst.version));
            }
            let dest = db::destination_by_id(conn, inst.destination_id)?;
            let later: Vec<Install> = db::installs_for(conn, dest.id)?
                .into_iter()
                .filter(|i| i.status == "applied" && i.seq > inst.seq)
                .collect();
            if kind == "uninstall" {
                let mine: HashSet<String> =
                    db::files_for(conn, &inst.id)?.iter().map(|f| paths::key(&f.rel_path)).collect();
                let mut blocked = Vec::new();
                for l in &later {
                    if db::files_for(conn, &l.id)?.iter().any(|f| mine.contains(&paths::key(&f.rel_path))) {
                        blocked.push(format!("{} {}", l.patch_name, l.version));
                    }
                }
                let targets = build_targets(conn, std::slice::from_ref(&inst))?;
                Ok(Prepared { dest, installs: vec![inst], targets, blocked_by: blocked, new_status: "uninstalled", full_restore: false })
            } else {
                if later.is_empty() {
                    return Err(format!("'{}' {} is already the latest applied install; there is nothing to roll back.", inst.patch_name, inst.version));
                }
                let targets = build_targets(conn, &later)?;
                Ok(Prepared { dest, installs: later, targets, blocked_by: vec![], new_status: "rolled_back", full_restore: false })
            }
        }
        "restore" => {
            let dest_id: i64 = id.parse().map_err(|_| format!("Bad destination id '{id}'."))?;
            let dest = db::destination_by_id(conn, dest_id)?;
            let all = db::installs_for(conn, dest_id)?;
            let applied: Vec<Install> = all.iter().filter(|i| i.status == "applied").cloned().collect();
            let expected: HashMap<String, Option<String>> = build_targets(conn, &applied)?
                .into_iter()
                .map(|t| (paths::key(&t.rel), t.expected))
                .collect();
            let targets = db::baselines_for(conn, dest_id)?
                .into_iter()
                .map(|b| Target {
                    expected: expected.get(&paths::key(&b.rel_path)).cloned().flatten(),
                    rel: b.rel_path,
                    existed: b.existed,
                    hash: b.blob_hash,
                })
                .collect();
            let installs = all.into_iter().filter(|i| i.status == "applied" || i.status == "rolled_back").collect();
            Ok(Prepared { dest, installs, targets, blocked_by: vec![], new_status: "uninstalled", full_restore: true })
        }
        other => Err(format!("Unknown operation '{other}'.")),
    }
}

fn find_drift(dest: &Path, targets: &[Target]) -> Res<Vec<DriftItem>> {
    let mut out = Vec::new();
    for t in targets {
        let Some(expected) = &t.expected else { continue };
        let actual = current_hash(dest, &t.rel)?;
        let already_undone = if t.existed { actual == t.hash } else { actual.is_none() };
        if actual.as_ref() != Some(expected) && !already_undone {
            out.push(DriftItem { rel_path: t.rel.clone(), expected: Some(expected.clone()), actual });
        }
    }
    Ok(out)
}

pub fn plan(conn: &Connection, kind: &str, id: &str) -> Res<UndoPlan> {
    let p = prepare(conn, kind, id)?;
    let drift = find_drift(Path::new(&p.dest.path), &p.targets)?;
    Ok(UndoPlan {
        destination: p.dest.path,
        install_ids: p.installs.iter().map(|i| i.id.clone()).collect(),
        names: p.installs.iter().map(|i| format!("{} {}", i.patch_name, i.version)).collect(),
        files: p.targets.len(),
        drift,
        blocked_by: p.blocked_by,
    })
}

// ---------- execution ----------

pub fn run(conn: &Connection, store: &Store, kind: &str, id: &str, policy: Policy, ctl: &Ctl) -> Res<()> {
    let p = prepare(conn, kind, id)?;
    if !p.blocked_by.is_empty() {
        return Err(format!(
            "Later installs change the same files: {}. Uninstall or roll back those first, or roll back to the version before this one.",
            p.blocked_by.join(", ")
        ));
    }
    let dest = Path::new(&p.dest.path);
    let drift = find_drift(dest, &p.targets)?;
    if !drift.is_empty() && policy == Policy::Abort {
        return Err(format!(
            "{} file(s) in the destination changed since ModPatcher wrote them (for example '{}'), often because of a game update. Review them, then choose to restore anyway or skip them.",
            drift.len(),
            drift[0].rel_path
        ));
    }
    let skip: HashSet<String> = if policy == Policy::Skip { drift.iter().map(|d| paths::key(&d.rel_path)).collect() } else { HashSet::new() };

    let total = p.targets.len();
    let mut errors = Vec::new();
    for (n, t) in p.targets.iter().enumerate() {
        ctl.check_cancel()?;
        ctl.report(n, total, &t.rel);
        if skip.contains(&paths::key(&t.rel)) {
            continue;
        }
        if let Err(e) = restore_path(dest, store, &t.rel, t.existed, t.hash.as_deref()) {
            errors.push(e);
        }
    }
    ctl.report(total, total, "");
    if !errors.is_empty() {
        return Err(format!("Some files could not be restored; no records were changed so you can retry:\n{}", errors.join("\n")));
    }

    let dirs = if p.full_restore {
        db::dirs_for_destination(conn, p.dest.id)?
    } else {
        let mut d = Vec::new();
        for i in &p.installs {
            d.extend(db::dirs_for_install(conn, &i.id)?);
        }
        d
    };
    remove_dirs(dest, dirs);
    for i in &p.installs {
        db::set_status(conn, &i.id, p.new_status)?;
    }
    if p.full_restore {
        db::baselines_delete(conn, p.dest.id)?;
    }
    Ok(())
}
