//! Source cache: a compressed copy of every installed source, kept so installs can be verified and repaired.
//! This is a convenience only. Restoring the original state never depends on it.

use crate::db;
use crate::install::Staged;
use crate::paths::Res;
use crate::store::io_msg;
use rusqlite::Connection;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Cache {
    root: PathBuf,
}

fn safe(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect()
}

impl Cache {
    pub fn new(root: PathBuf) -> Res<Self> {
        fs::create_dir_all(&root).map_err(|e| io_msg(&root, "create", &e))?;
        Ok(Self { root })
    }

    pub fn contains(&self, p: &Path) -> bool {
        p.starts_with(&self.root)
    }

    /// Store the source as `<name>-<version>-<install id>.zip`. A zip is copied as is, a folder is zipped.
    /// A source that already lives in the cache (a repair) is reused rather than duplicated.
    pub fn put(&self, staged: &Staged, source: &Path, name: &str, version: &str, id: &str) -> Res<PathBuf> {
        if self.contains(source) {
            return Ok(source.to_path_buf());
        }
        let dest = self.root.join(format!("{}-{}-{}.zip", safe(name), safe(version), id));
        let tmp = dest.with_extension("zip.tmp");
        let result = (|| -> Res<()> {
            if staged.kind == "zip" {
                fs::copy(source, &tmp).map_err(|e| io_msg(source, "copy", &e))?;
            } else {
                let f = fs::File::create(&tmp).map_err(|e| io_msg(&tmp, "write", &e))?;
                let mut z = zip::ZipWriter::new(f);
                let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
                for rel in &staged.files {
                    z.start_file(rel.as_str(), opts).map_err(|e| format!("Could not cache '{rel}': {e}"))?;
                    let from = staged.src(rel);
                    let mut r = fs::File::open(&from).map_err(|e| io_msg(&from, "read", &e))?;
                    std::io::copy(&mut r, &mut z).map_err(|e| format!("Could not cache '{rel}': {e}"))?;
                }
                z.finish().map_err(|e| format!("Could not finish the cache archive: {e}"))?;
            }
            fs::rename(&tmp, &dest).map_err(|e| io_msg(&dest, "store", &e))
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result.map(|_| dest)
    }

    pub fn size(&self) -> u64 {
        fs::read_dir(&self.root)
            .map(|d| d.flatten().filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum())
            .unwrap_or(0)
    }

    /// Delete cached sources that no applied install needs. Backups are never touched.
    pub fn clear_unused(&self, conn: &Connection) -> Res<(usize, u64)> {
        let rows = db::cached_files(conn)?;
        let keep: HashSet<&str> = rows.iter().filter(|(_, s, _)| s == "applied").map(|(_, _, p)| p.as_str()).collect();
        let (mut n, mut bytes) = (0, 0);
        for entry in fs::read_dir(&self.root).map_err(|e| io_msg(&self.root, "read", &e))?.flatten() {
            let p = entry.path();
            if p.is_file() && !keep.contains(p.to_string_lossy().as_ref()) {
                bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
                if fs::remove_file(&p).is_ok() {
                    n += 1;
                }
            }
        }
        for (id, _, path) in rows {
            if !Path::new(&path).exists() {
                db::clear_cache_file(conn, &id)?;
            }
        }
        Ok((n, bytes))
    }
}
