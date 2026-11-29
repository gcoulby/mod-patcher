//! Install flow: stage the source, preview, apply with a crash journal, undo on failure.

use crate::cache::Cache;
use crate::ctl::Ctl;
use crate::db::{self, FileRec, Install};
use crate::paths::{self, Res};
use crate::restore::{self, Policy};
use crate::verify;
use crate::store::{self, Store};
use rusqlite::Connection;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Temp directory removed on drop.
pub struct TempGuard(PathBuf);
impl TempGuard {
    pub fn new(p: PathBuf) -> Self {
        Self(p)
    }
}
impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Staged {
    pub root: PathBuf,
    pub kind: &'static str,
    /// Normalised relative paths, sorted.
    pub files: Vec<String>,
    /// For a single-file source: the file itself (its destination path may include a subfolder).
    single: Option<PathBuf>,
    _guard: Option<TempGuard>,
}

impl Staged {
    /// Where to read the source content for a destination-relative path.
    pub fn src(&self, rel: &str) -> PathBuf {
        match &self.single {
            Some(p) => p.clone(),
            None => paths::join(&self.root, rel),
        }
    }
}

#[derive(Serialize, Debug)]
pub struct Preview {
    pub kind: String,
    pub add: Vec<String>,
    pub overwrite: Vec<String>,
    pub unchanged: Vec<String>,
    /// Present from an earlier install, not in this one (v1 leaves these alone; mirror mode is a TODO).
    pub orphaned: Vec<String>,
    pub total_bytes: u64,
    /// Files this install would overwrite that earlier applied patches own, grouped by patch.
    pub conflicts: Vec<Conflict>,
    /// Latest applied install with the same name: this is probably an upgrade.
    pub replaceable: Option<Replaceable>,
    /// With a replace: files of the replaced version that the new one drops (removed).
    pub removed: Vec<String>,
}

#[derive(Serialize, Debug)]
pub struct Conflict {
    pub install_id: String,
    pub name: String,
    pub version: String,
    pub files: Vec<String>,
}

#[derive(Serialize, Debug)]
pub struct Replaceable {
    pub install_id: String,
    pub name: String,
    pub version: String,
    /// Later installs that overlap it; if any, it cannot be replaced cleanly.
    pub blocked_by: Vec<String>,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Outcome {
    Applied { id: String, files: usize },
    NothingChanged,
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Res<()> {
    for entry in fs::read_dir(dir).map_err(|e| store::io_msg(dir, "read", &e))? {
        let entry = entry.map_err(|e| store::io_msg(dir, "read", &e))?;
        let path = entry.path();
        let ft = entry.file_type().map_err(|e| store::io_msg(&path, "inspect", &e))?;
        if ft.is_symlink() {
            return Err(format!("'{}' in the source is a symbolic link, which is not supported. Remove it and try again.", path.display()));
        }
        if ft.is_dir() {
            walk(root, &path, out)?;
        } else {
            let rel = path.strip_prefix(root).unwrap().to_string_lossy().to_string();
            out.push(paths::clean_rel(&rel)?);
        }
    }
    Ok(())
}

fn extract_zip(zip_path: &Path, into: &Path) -> Res<()> {
    let f = fs::File::open(zip_path).map_err(|e| store::io_msg(zip_path, "open", &e))?;
    let mut ar = zip::ZipArchive::new(f).map_err(|e| format!("'{}' is not a valid zip: {e}. Download it again.", zip_path.display()))?;
    for i in 0..ar.len() {
        let mut entry = ar.by_index(i).map_err(|e| format!("Cannot read entry {i} of '{}': {e}", zip_path.display()))?;
        let name = entry.name().to_string();
        let rel = paths::clean_rel(&name).map_err(|_| {
            format!("Zip entry '{name}' would be written outside the destination (zip-slip). The archive is unsafe; do not install it.")
        })?;
        if entry.enclosed_name().is_none() {
            return Err(format!("Zip entry '{name}' is unsafe. The archive should not be installed."));
        }
        if let Some(mode) = entry.unix_mode() {
            if mode & 0o170000 == 0o120000 {
                return Err(format!("Zip entry '{name}' is a symbolic link, which is not supported."));
            }
        }
        let out = paths::join(into, &rel);
        if entry.is_dir() {
            fs::create_dir_all(&out).map_err(|e| store::io_msg(&out, "create", &e))?;
        } else {
            fs::create_dir_all(out.parent().unwrap()).map_err(|e| store::io_msg(&out, "create", &e))?;
            let mut w = fs::File::create(&out).map_err(|e| store::io_msg(&out, "write", &e))?;
            std::io::copy(&mut entry, &mut w).map_err(|e| store::io_msg(&out, "write", &e))?;
        }
    }
    Ok(())
}

/// Resolve the source: a directory is used in place, a `.zip` is extracted to a temp directory with path checks,
/// and any other single file is installed into `subdir` of the destination (if given), under `rename` (if given).
/// `rename` only applies to a single file and must be a bare file name.
pub fn stage_source(tmp_root: &Path, source: &Path, subdir: &str, rename: &str) -> Res<Staged> {
    let md = fs::metadata(source).map_err(|e| store::io_msg(source, "open", &e))?;
    let is_zip = source.extension().map(|e| e.eq_ignore_ascii_case("zip")).unwrap_or(false);
    if md.is_file() && !is_zip {
        let rename = rename.trim();
        if rename.contains(['/', '\\']) {
            return Err(format!("'{rename}' is not a file name. Enter a name without folders; use the subfolder box for the folder."));
        }
        let name = if rename.is_empty() { source.file_name().unwrap().to_string_lossy().to_string() } else { rename.to_string() };
        let sub = subdir.trim().trim_matches(['/', '\\']);
        let rel = paths::clean_rel(&if sub.is_empty() { name } else { format!("{sub}/{name}") })?;
        let root = source.parent().unwrap_or(source).to_path_buf();
        return Ok(Staged { root, kind: "file", files: vec![rel], single: Some(source.to_path_buf()), _guard: None });
    }
    let (root, kind, guard) = if md.is_dir() {
        (source.to_path_buf(), "directory", None)
    } else if is_zip {
        let dir = tmp_root.join(uuid::Uuid::now_v7().to_string());
        fs::create_dir_all(&dir).map_err(|e| store::io_msg(&dir, "create", &e))?;
        let guard = TempGuard(dir.clone());
        extract_zip(source, &dir)?;
        (dir, "zip", Some(guard))
    } else {
        return Err(format!("'{}' cannot be used as a source. Pick a folder, a .zip or a file.", source.display()));
    };
    let mut files = Vec::new();
    walk(&root, &root, &mut files)?;
    files.sort();
    let mut seen = HashSet::new();
    for f in &files {
        if !seen.insert(paths::key(f)) {
            return Err(format!("The source contains '{f}' twice with different capitalisation. Remove one and try again."));
        }
    }
    if files.is_empty() {
        return Err("The source contains no files. Pick a different source.".into());
    }
    Ok(Staged { root, kind, files, single: None, _guard: guard })
}

struct Work {
    rel: String,
    src: PathBuf,
    src_hash: String,
    size: u64,
}

struct Plan {
    preview: Preview,
    work: Vec<Work>,
}

fn make_plan(conn: &Connection, dest: &Path, staged: &Staged, replace: Option<&str>) -> Res<Plan> {
    if !dest.is_dir() {
        return Err(format!("Destination '{}' is not a folder. Pick the game folder.", dest.display()));
    }
    let mut p = Preview {
        kind: staged.kind.into(), add: vec![], overwrite: vec![], unchanged: vec![], orphaned: vec![], total_bytes: 0,
        conflicts: vec![], replaceable: None, removed: vec![],
    };
    // When replacing, pretend the old version is already uninstalled.
    let sim = match replace {
        Some(id) => Some(restore::undo_state(conn, id)?),
        None => None,
    };
    let mut work = Vec::new();
    for rel in &staged.files {
        let src = staged.src(rel);
        let target = paths::resolve_inside(dest, rel)?;
        let src_hash = store::hash_file(&src)?;
        let size = fs::metadata(&src).map_err(|e| store::io_msg(&src, "inspect", &e))?.len();
        if target.is_dir() {
            return Err(format!("'{}' is a folder in the destination but a file in the source. Move or rename it and try again.", target.display()));
        }
        let (exists, current) = match sim.as_ref().and_then(|m| m.get(&paths::key(rel))) {
            Some((ex, h)) => (*ex, h.clone()),
            None if target.is_file() => (true, Some(store::hash_file(&target)?)),
            None => (false, None),
        };
        if exists {
            if current.as_deref() == Some(src_hash.as_str()) {
                p.unchanged.push(rel.clone());
                continue;
            }
            p.overwrite.push(rel.clone());
        } else {
            p.add.push(rel.clone());
        }
        p.total_bytes += size;
        work.push(Work { rel: rel.clone(), src, src_hash, size });
    }

    if let Some(dest_id) = db::destination_find(conn, &dest.to_string_lossy())? {
        let applied: Vec<Install> = db::installs_for(conn, dest_id)?.into_iter().filter(|i| i.status == "applied").collect();
        // Who owns each path now (latest applied install wins), leaving out the one being replaced.
        let others: Vec<&Install> = applied.iter().filter(|i| Some(i.id.as_str()) != replace).collect();
        let mut owners: HashMap<String, (usize, String)> = HashMap::new();
        for (n, i) in others.iter().enumerate() {
            for f in db::files_for(conn, &i.id)? {
                owners.insert(paths::key(&f.rel_path), (n, f.rel_path));
            }
        }
        let mut by_owner: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for w in &work {
            if let Some((n, _)) = owners.get(&paths::key(&w.rel)) {
                by_owner.entry(*n).or_default().push(w.rel.clone());
            }
        }
        p.conflicts = by_owner
            .into_iter()
            .map(|(n, files)| Conflict { install_id: others[n].id.clone(), name: others[n].patch_name.clone(), version: others[n].version.clone(), files })
            .collect();

        let in_source: HashSet<String> = staged.files.iter().map(|f| paths::key(f)).collect();
        p.orphaned = owners.iter().filter(|(k, _)| !in_source.contains(*k)).map(|(_, (_, rel))| rel.clone()).collect();
        p.orphaned.sort();

        if let Some(id) = replace {
            p.removed = db::files_for(conn, id)?
                .into_iter()
                .filter(|f| !in_source.contains(&paths::key(&f.rel_path)))
                .map(|f| f.rel_path)
                .collect();
        }
    }
    Ok(Plan { preview: p, work })
}

/// Find the latest applied install in this destination with the given patch name.
fn find_replaceable(conn: &Connection, dest: &Path, name: &str) -> Res<Option<Replaceable>> {
    let Some(dest_id) = db::destination_find(conn, &dest.to_string_lossy())? else { return Ok(None) };
    let found = db::installs_for(conn, dest_id)?
        .into_iter()
        .rev()
        .find(|i| i.status == "applied" && i.patch_name.eq_ignore_ascii_case(name.trim()));
    match found {
        None => Ok(None),
        Some(i) => Ok(Some(Replaceable {
            blocked_by: restore::blockers(conn, &i.id)?,
            install_id: i.id,
            name: i.patch_name,
            version: i.version,
        })),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn preview(conn: &Connection, tmp_root: &Path, dest: &Path, source: &Path, subdir: &str, rename: &str, name: &str, replace: Option<&str>) -> Res<Preview> {
    let staged = stage_source(tmp_root, source, subdir, rename)?;
    let mut p = make_plan(conn, dest, &staged, replace)?.preview;
    p.replaceable = find_replaceable(conn, dest, name)?;
    Ok(p)
}

#[allow(clippy::too_many_arguments)]
pub fn install(
    conn: &Connection,
    store: &Store,
    cache: &Cache,
    tmp_root: &Path,
    dest: &Path,
    source: &Path,
    subdir: &str,
    rename: &str,
    name: &str,
    version: &str,
    replace: Option<&str>,
    ctl: &Ctl,
) -> Res<Outcome> {
    let staged = stage_source(tmp_root, source, subdir, rename)?;
    if let Some(id) = replace {
        // Upgrade: take the old version off first. Files the user changed since are kept, not overwritten.
        ctl.check_cancel()?;
        restore::run(conn, store, "uninstall", id, Policy::Skip, ctl)
            .map_err(|e| format!("Could not remove the previous version before installing: {e}"))?;
    }
    let plan = make_plan(conn, dest, &staged, None).map_err(|e| {
        if replace.is_some() {
            format!("{e}
The previous version was already removed; reinstall it from its cached source if needed.")
        } else {
            e
        }
    })?;
    if plan.work.is_empty() {
        return Ok(Outcome::NothingChanged);
    }
    let dest_str = dest.to_string_lossy().trim_end_matches(['\\', '/']).to_string();
    let dest_id = db::destination_get_or_create(conn, &dest_str)?;
    let inst = Install {
        id: uuid::Uuid::now_v7().to_string(),
        destination_id: dest_id,
        patch_name: name.into(),
        version: version.into(),
        source_path: source.to_string_lossy().into(),
        source_kind: staged.kind.into(),
        installed_at: db::now(),
        updated_at: db::now(),
        status: "failed".into(), // the crash journal: only flipped to `applied` at the very end
        seq: db::next_seq(conn, dest_id)?,
        file_count: 0,
        manifest_hash: None,
        cache_file: None,
    };
    db::install_insert(conn, &inst)?;

    let total = plan.work.len();
    let result = (|| -> Res<()> {
        for (n, w) in plan.work.iter().enumerate() {
            ctl.check_cancel()?;
            if ctl.crash_after == Some(n) {
                return Err("__simulated_crash__".into());
            }
            ctl.report(n, total, &w.rel);
            apply_file(conn, store, dest, dest_id, &inst.id, w)?;
        }
        Ok(())
    })();

    match result {
        Ok(()) => {
            ctl.report(total, total, "");
            let manifest = verify::manifest_hash(&db::files_for(conn, &inst.id)?);
            // A cache failure must never fail an install that otherwise succeeded.
            let cached = cache.put(&staged, source, name, version, &inst.id).ok();
            db::finalize(conn, &inst.id, &manifest, cached.as_ref().map(|p| p.to_string_lossy()).as_deref())?;
            Ok(Outcome::Applied { id: inst.id, files: total })
        }
        Err(e) if e == "__simulated_crash__" => Err(e), // leave the journal exactly as a crash would
        Err(e) => {
            let undo = restore::undo_install(conn, store, dest, &inst.id);
            if undo.is_ok() {
                db::mark_recovered(conn, &inst.id)?;
            }
            db::set_status(conn, &inst.id, "failed")?;
            match undo {
                Ok(()) => Err(format!("{e}\nThe install was undone; the destination is as it was.")),
                Err(u) => Err(format!("{e}\nUndo was incomplete and will be retried when ModPatcher next starts:\n{u}")),
            }
        }
    }
}

fn apply_file(conn: &Connection, store: &Store, dest: &Path, dest_id: i64, install_id: &str, w: &Work) -> Res<()> {
    let target = paths::resolve_inside(dest, &w.rel)?;

    // Create missing parent directories, journalling each one first.
    let parts: Vec<&str> = w.rel.split('/').collect();
    for depth in 1..parts.len() {
        let rel_dir = parts[..depth].join("/");
        let dir = paths::resolve_inside(dest, &rel_dir)?;
        if !dir.exists() {
            db::dir_insert(conn, install_id, &rel_dir)?;
            fs::create_dir(&dir).map_err(|e| store::io_msg(&dir, "create", &e))?;
        }
    }

    // Capture what is there. The baseline is written once, the first time a path is touched.
    let (existed, hash_before) = if target.is_file() {
        let h = store.put_file(&target)?;
        (true, Some(h))
    } else {
        (false, None)
    };
    db::baseline_insert(conn, dest_id, &paths::key(&w.rel), &w.rel, existed, hash_before.as_deref())?;

    // Journal before writing so a crash can always be undone.
    db::file_insert(
        conn,
        install_id,
        &FileRec { rel_path: w.rel.clone(), existed_before: existed, hash_before, hash_after: w.src_hash.clone(), size_after: w.size as i64 },
    )?;

    store::write_atomic(&w.src, &target)?;
    let after = store::hash_file(&target)?;
    if after != w.src_hash {
        return Err(format!("'{}' did not match the source after copying. Check the disk and try again.", target.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::AtomicBool;

    struct Env {
        _t: tempfile::TempDir,
        conn: Connection,
        store: Store,
        cache: Cache,
        tmp: PathBuf,
        dest: PathBuf,
        root: PathBuf,
        cancel: AtomicBool,
    }

    fn env() -> Env {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().to_path_buf();
        let dest = root.join("game");
        fs::create_dir_all(&dest).unwrap();
        let tmp = root.join("tmp");
        fs::create_dir_all(&tmp).unwrap();
        let conn = db::open(&root.join("t.db")).unwrap();
        let store = Store::new(root.join("blobs")).unwrap();
        let cache = Cache::new(root.join("sources")).unwrap();
        Env { _t: t, conn, store, cache, tmp, dest, root, cancel: AtomicBool::new(false) }
    }

    fn write(base: &Path, rel: &str, data: &[u8]) {
        let p = paths::join(base, rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    }

    /// Every file under `dir` with contents, sorted, for byte-for-byte comparison.
    fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut files = Vec::new();
        walk(dir, dir, &mut files).unwrap();
        files.sort();
        let mut v: Vec<_> = files.into_iter().map(|f| (f.clone(), fs::read(paths::join(dir, &f)).unwrap())).collect();
        // include empty directories
        fn dirs(root: &Path, d: &Path, out: &mut Vec<(String, Vec<u8>)>) {
            for e in fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    out.push((format!("{}/", p.strip_prefix(root).unwrap().to_string_lossy()), vec![]));
                    dirs(root, &p, out);
                }
            }
        }
        dirs(dir, dir, &mut v);
        v.sort();
        v
    }

    fn do_install(e: &Env, src: &Path, ver: &str, crash: Option<usize>) -> Res<Outcome> {
        do_install_named(e, src, "Victory-Lite", ver, crash, None)
    }

    fn do_install_named(e: &Env, src: &Path, name: &str, ver: &str, crash: Option<usize>, replace: Option<&str>) -> Res<Outcome> {
        let ctl = Ctl { cancel: &e.cancel, progress: &|_| {}, crash_after: crash };
        install(&e.conn, &e.store, &e.cache, &e.tmp, &e.dest, src, "", "", name, ver, replace, &ctl)
    }

    fn undo(e: &Env, kind: &str, id: &str, policy: Policy) -> Res<()> {
        let ctl = Ctl { cancel: &e.cancel, progress: &|_| {}, crash_after: None };
        restore::run(&e.conn, &e.store, kind, id, policy, &ctl)
    }

    fn dest_id(e: &Env) -> String {
        db::destinations(&e.conn).unwrap()[0].id.to_string()
    }

    fn make_src(e: &Env, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let d = e.root.join(name);
        for (r, b) in files {
            write(&d, r, b);
        }
        d
    }

    fn id_of(o: Res<Outcome>) -> String {
        match o.unwrap() {
            Outcome::Applied { id, .. } => id,
            o => panic!("unexpected {o:?}"),
        }
    }

    #[test]
    fn round_trip_install_then_restore_original() {
        let e = env();
        write(&e.dest, "a.txt", b"original a");
        write(&e.dest, "data/b.bin", &[0, 1, 2, 3]);
        let before = snapshot(&e.dest);

        let v1 = make_src(&e, "v1", &[("a.txt", b"v1 a"), ("new/deep/c.txt", b"c1"), ("data/b.bin", b"v1 b")]);
        let v2 = make_src(&e, "v2", &[("a.txt", b"v2 a"), ("new/deep/c.txt", b"c2"), ("extra.txt", b"x")]);
        id_of(do_install(&e, &v1, "1", None));
        id_of(do_install(&e, &v2, "2", None));
        assert_eq!(fs::read(e.dest.join("a.txt")).unwrap(), b"v2 a");

        undo(&e, "restore", &dest_id(&e), Policy::Abort).unwrap();
        assert_eq!(snapshot(&e.dest), before, "destination must be byte-for-byte original, no created dirs left");
        let installs = db::installs_for(&e.conn, 1).unwrap();
        assert!(installs.iter().all(|i| i.status == "uninstalled"));
    }

    #[test]
    fn rollback_and_uninstall_rules() {
        let e = env();
        write(&e.dest, "a.txt", b"orig");
        let v1 = make_src(&e, "v1", &[("a.txt", b"one"), ("only1.txt", b"1")]);
        let v2 = make_src(&e, "v2", &[("a.txt", b"two")]);
        let v3 = make_src(&e, "v3", &[("only3.txt", b"3")]);
        let i1 = id_of(do_install(&e, &v1, "1", None));
        let i2 = id_of(do_install(&e, &v2, "2", None));
        let i3 = id_of(do_install(&e, &v3, "3", None));

        // v1 overlaps v2, so it cannot be uninstalled alone
        let plan = restore::plan(&e.conn, "uninstall", &i1).unwrap();
        assert_eq!(plan.blocked_by.len(), 1);
        assert!(undo(&e, "uninstall", &i1, Policy::Abort).is_err());
        // v3 is independent
        undo(&e, "uninstall", &i3, Policy::Abort).unwrap();
        assert!(!e.dest.join("only3.txt").exists());

        // roll back to v1: v2 undone, history kept
        undo(&e, "rollback", &i1, Policy::Abort).unwrap();
        assert_eq!(fs::read(e.dest.join("a.txt")).unwrap(), b"one");
        assert_eq!(db::install_get(&e.conn, &i2).unwrap().status, "rolled_back");
        assert_eq!(db::install_get(&e.conn, &i1).unwrap().status, "applied");
        assert_eq!(db::installs_for(&e.conn, 1).unwrap().len(), 3);
    }

    #[test]
    fn same_source_twice_creates_no_record() {
        let e = env();
        let v1 = make_src(&e, "v1", &[("a.txt", b"one")]);
        id_of(do_install(&e, &v1, "1", None));
        assert_eq!(do_install(&e, &v1, "1", None).unwrap(), Outcome::NothingChanged);
        assert_eq!(db::installs_for(&e.conn, 1).unwrap().len(), 1);
    }

    #[test]
    fn crash_halfway_is_recovered_on_startup() {
        let e = env();
        write(&e.dest, "a.txt", b"orig a");
        write(&e.dest, "b.txt", b"orig b");
        let before = snapshot(&e.dest);
        let v1 = make_src(&e, "v1", &[("a.txt", b"x"), ("b.txt", b"y"), ("sub/c.txt", b"z"), ("sub/d.txt", b"w")]);
        let r = do_install(&e, &v1, "1", Some(3));
        assert!(r.is_err());
        assert_ne!(snapshot(&e.dest), before, "crash left partial changes");
        assert_eq!(restore::recover(&e.conn, &e.store).unwrap(), 1);
        assert_eq!(snapshot(&e.dest), before);
        assert_eq!(restore::recover(&e.conn, &e.store).unwrap(), 0, "recovery runs once");
    }

    #[test]
    fn failure_undoes_automatically() {
        let e = env();
        write(&e.dest, "a.txt", b"orig a");
        let before = snapshot(&e.dest);
        // 'blocked' exists as a directory in the destination only after the first file is written
        let v1 = make_src(&e, "v1", &[("a.txt", b"x"), ("sub/c.txt", b"z")]);
        e.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(do_install(&e, &v1, "1", None).is_err());
        e.cancel.store(false, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(snapshot(&e.dest), before);
    }

    #[test]
    fn drift_is_detected_and_respected() {
        let e = env();
        let v1 = make_src(&e, "v1", &[("a.txt", b"one"), ("b.txt", b"b")]);
        id_of(do_install(&e, &v1, "1", None));
        fs::write(e.dest.join("a.txt"), b"changed by steam").unwrap();
        let id = dest_id(&e);
        let plan = restore::plan(&e.conn, "restore", &id).unwrap();
        assert_eq!(plan.drift.len(), 1);
        assert!(undo(&e, "restore", &id, Policy::Abort).is_err());
        undo(&e, "restore", &id, Policy::Skip).unwrap();
        assert_eq!(fs::read(e.dest.join("a.txt")).unwrap(), b"changed by steam");
        assert!(!e.dest.join("b.txt").exists());
    }

    #[test]
    fn zip_slip_is_rejected() {
        let e = env();
        let zp = e.root.join("evil.zip");
        let mut z = zip::ZipWriter::new(fs::File::create(&zp).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("../evil.txt", opts).unwrap();
        z.write_all(b"x").unwrap();
        z.finish().unwrap();
        let err = do_install(&e, &zp, "1", None).unwrap_err();
        assert!(err.contains("zip-slip"), "{err}");
        assert!(!e.root.join("evil.txt").exists());
    }

    #[test]
    fn zip_install_works() {
        let e = env();
        let zp = e.root.join("Victory-Lite-2026.11.28.zip");
        let mut z = zip::ZipWriter::new(fs::File::create(&zp).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("mods/x.dll", opts).unwrap();
        z.write_all(b"dll").unwrap();
        z.finish().unwrap();
        id_of(do_install(&e, &zp, "2026.11.28", None));
        assert_eq!(fs::read(e.dest.join("mods/x.dll")).unwrap(), b"dll");
        undo(&e, "restore", &dest_id(&e), Policy::Abort).unwrap();
        assert!(!e.dest.join("mods").exists());
    }

    #[test]
    fn readonly_attribute_is_preserved_and_restored() {
        let e = env();
        write(&e.dest, "ro.txt", b"orig");
        store::set_readonly(&e.dest.join("ro.txt"), true).unwrap();
        let v1 = make_src(&e, "v1", &[("ro.txt", b"new")]);
        id_of(do_install(&e, &v1, "1", None));
        assert_eq!(fs::read(e.dest.join("ro.txt")).unwrap(), b"new");
        assert!(fs::metadata(e.dest.join("ro.txt")).unwrap().permissions().readonly());
        undo(&e, "restore", &dest_id(&e), Policy::Abort).unwrap();
        assert_eq!(fs::read(e.dest.join("ro.txt")).unwrap(), b"orig");
    }

    #[test]
    fn conflicts_are_reported_and_stack_by_default() {
        let e = env();
        let a = make_src(&e, "a", &[("shared.txt", b"a"), ("a_only.txt", b"a1")]);
        let b = make_src(&e, "b", &[("shared.txt", b"b"), ("b_only.txt", b"b1")]);
        let ia = id_of(do_install_named(&e, &a, "ModA", "1", None, None));
        let p = preview(&e.conn, &e.tmp, &e.dest, &b, "", "", "ModB", None).unwrap();
        assert_eq!(p.conflicts.len(), 1);
        assert_eq!(p.conflicts[0].install_id, ia);
        assert_eq!(p.conflicts[0].files, vec!["shared.txt"]);
        assert!(p.replaceable.is_none(), "different name is layered, not an upgrade");
        id_of(do_install_named(&e, &b, "ModB", "1", None, None));
        assert!(e.dest.join("a_only.txt").exists(), "stacking keeps the other patch");
    }

    #[test]
    fn upgrade_replaces_previous_version_and_drops_old_files() {
        let e = env();
        write(&e.dest, "shared.txt", b"orig");
        let before = snapshot(&e.dest);
        let v1 = make_src(&e, "v1", &[("shared.txt", b"v1"), ("old_only.txt", b"o"), ("keep.txt", b"k1")]);
        let v2 = make_src(&e, "v2", &[("shared.txt", b"v2"), ("keep.txt", b"k2"), ("new.txt", b"n")]);
        let i1 = id_of(do_install_named(&e, &v1, "Victory-Lite", "1", None, None));

        let p = preview(&e.conn, &e.tmp, &e.dest, &v2, "", "", "victory-lite", None).unwrap();
        let r = p.replaceable.expect("same name is replaceable");
        assert_eq!(r.install_id, i1);
        assert!(r.blocked_by.is_empty());
        let p = preview(&e.conn, &e.tmp, &e.dest, &v2, "", "", "Victory-Lite", Some(&i1)).unwrap();
        assert_eq!(p.removed, vec!["old_only.txt"]);
        assert!(p.conflicts.is_empty(), "the replaced version is not a conflict");
        assert!(p.orphaned.is_empty());

        id_of(do_install_named(&e, &v2, "Victory-Lite", "2", None, Some(&i1)));
        assert!(!e.dest.join("old_only.txt").exists());
        assert_eq!(fs::read(e.dest.join("shared.txt")).unwrap(), b"v2");
        assert_eq!(db::install_get(&e.conn, &i1).unwrap().status, "uninstalled");
        undo(&e, "restore", &dest_id(&e), Policy::Abort).unwrap();
        assert_eq!(snapshot(&e.dest), before);
    }

    #[test]
    fn replace_is_blocked_when_a_later_patch_overlaps() {
        let e = env();
        let v1 = make_src(&e, "v1", &[("x.txt", b"1")]);
        let other = make_src(&e, "o", &[("x.txt", b"o")]);
        let v2 = make_src(&e, "v2", &[("x.txt", b"2")]);
        id_of(do_install_named(&e, &v1, "Mod", "1", None, None));
        id_of(do_install_named(&e, &other, "Other", "1", None, None));
        let p = preview(&e.conn, &e.tmp, &e.dest, &v2, "", "", "Mod", None).unwrap();
        assert_eq!(p.replaceable.unwrap().blocked_by.len(), 1);
    }

    #[test]
    fn source_is_cached_manifest_stored_and_verify_works() {
        let e = env();
        let v1 = make_src(&e, "v1", &[("a.txt", b"aaa"), ("sub/b.txt", b"bbb")]);
        let id = id_of(do_install(&e, &v1, "1", None));
        let inst = db::install_get(&e.conn, &id).unwrap();
        assert!(inst.manifest_hash.is_some());
        let cache_file = inst.cache_file.clone().unwrap();
        assert!(Path::new(&cache_file).is_file());
        assert!(cache_file.contains("Victory-Lite-1-"));

        let r = verify::verify(&e.conn, &id).unwrap();
        assert_eq!((r.ok, r.modified, r.missing), (2, 0, 0));
        assert_eq!((r.manifest.as_str(), r.cache.as_str()), ("ok", "ok"));

        fs::write(e.dest.join("a.txt"), b"changed").unwrap();
        fs::remove_file(e.dest.join("sub/b.txt")).unwrap();
        let r = verify::verify(&e.conn, &id).unwrap();
        assert_eq!((r.ok, r.modified, r.missing), (0, 1, 1));

        // a cached copy that no longer matches the records is flagged
        fs::write(&cache_file, b"not a zip").unwrap();
        assert_eq!(verify::verify(&e.conn, &id).unwrap().cache, "missing");
    }

    #[test]
    fn cache_clear_keeps_applied_sources_only() {
        let e = env();
        let v1 = make_src(&e, "v1", &[("a.txt", b"1")]);
        let v2 = make_src(&e, "v2", &[("b.txt", b"2")]);
        let i1 = id_of(do_install(&e, &v1, "1", None));
        let i2 = id_of(do_install_named(&e, &v2, "Other", "1", None, None));
        undo(&e, "uninstall", &i1, Policy::Abort).unwrap();
        let (n, _) = e.cache.clear_unused(&e.conn).unwrap();
        assert_eq!(n, 1);
        assert!(db::install_get(&e.conn, &i1).unwrap().cache_file.is_none());
        assert!(db::install_get(&e.conn, &i2).unwrap().cache_file.is_some());
    }

    #[test]
    fn zip_source_is_cached_as_is() {
        let e = env();
        let zp = e.root.join("Mod-1.0.zip");
        let mut z = zip::ZipWriter::new(fs::File::create(&zp).unwrap());
        z.start_file("f.txt", zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(b"hello").unwrap();
        z.finish().unwrap();
        let id = id_of(do_install_named(&e, &zp, "Mod", "1.0", None, None));
        let c = db::install_get(&e.conn, &id).unwrap().cache_file.unwrap();
        assert_eq!(fs::read(&c).unwrap(), fs::read(&zp).unwrap());
        assert_eq!(verify::verify(&e.conn, &id).unwrap().cache, "ok");
    }

    #[test]
    fn single_file_source_goes_into_subfolder_and_round_trips() {
        let e = env();
        write(&e.dest, "mods/x.dll", b"orig");
        let before = snapshot(&e.dest);
        let f = e.root.join("x.dll");
        fs::write(&f, b"new").unwrap();
        let p = preview(&e.conn, &e.tmp, &e.dest, &f, "mods", "", "X", None).unwrap();
        assert_eq!((p.kind.as_str(), p.overwrite.clone()), ("file", vec!["mods/x.dll".to_string()]));

        let ctl = Ctl { cancel: &e.cancel, progress: &|_| {}, crash_after: None };
        let id = match install(&e.conn, &e.store, &e.cache, &e.tmp, &e.dest, &f, "mods", "", "X", "1", None, &ctl).unwrap() {
            Outcome::Applied { id, .. } => id,
            o => panic!("{o:?}"),
        };
        assert_eq!(fs::read(e.dest.join("mods/x.dll")).unwrap(), b"new");
        assert_eq!(verify::verify(&e.conn, &id).unwrap().cache, "ok");
        undo(&e, "restore", &dest_id(&e), Policy::Abort).unwrap();
        assert_eq!(snapshot(&e.dest), before);

        // escaping subfolders are rejected, and a bare file lands in the root
        assert!(preview(&e.conn, &e.tmp, &e.dest, &f, "../out", "", "X", None).is_err());
        let p = preview(&e.conn, &e.tmp, &e.dest, &f, "", "", "X", None).unwrap();
        assert_eq!(p.add, vec!["x.dll"]);

        // renamed on the way in; folders in the new name are refused
        let p = preview(&e.conn, &e.tmp, &e.dest, &f, "mods", "renamed.dll", "X", None).unwrap();
        assert_eq!(p.add, vec!["mods/renamed.dll"]);
        assert!(preview(&e.conn, &e.tmp, &e.dest, &f, "", "a/b.dll", "X", None).is_err());
        assert!(preview(&e.conn, &e.tmp, &e.dest, &f, "", "..\\b.dll", "X", None).is_err());
    }
}
