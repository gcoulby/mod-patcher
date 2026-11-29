//! Content-addressed blob store: `blobs/<first 2 hex>/<sha256>`.

use crate::paths::Res;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Streaming SHA-256 of anything readable.
pub fn hash_reader(r: &mut impl Read) -> std::io::Result<String> {
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = r.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

/// Streaming SHA-256 of a file.
pub fn hash_file(path: &Path) -> Res<String> {
    let mut f = File::open(path).map_err(|e| io_msg(path, "read", &e))?;
    hash_reader(&mut f).map_err(|e| io_msg(path, "read", &e))
}

pub fn hash_str(s: &str) -> String {
    hex(&Sha256::digest(s.as_bytes()))
}

/// Friendly message naming the file; detects locked files on Windows.
pub fn io_msg(path: &Path, action: &str, e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(32) | Some(33) => format!(
            "'{}' is in use by another program (is the game running?). Close it and try again.",
            path.display()
        ),
        _ => format!(
            "Could not {action} '{}': {e}. Check the file is not locked or read-only and try again.",
            path.display()
        ),
    }
}

impl Store {
    pub fn new(root: PathBuf) -> Res<Self> {
        fs::create_dir_all(root.join("tmp")).map_err(|e| io_msg(&root, "create", &e))?;
        Ok(Self { root })
    }

    pub fn blob_path(&self, hash: &str) -> PathBuf {
        self.root.join(&hash[..2]).join(hash)
    }

    pub fn exists(&self, hash: &str) -> bool {
        hash.len() >= 2 && self.blob_path(hash).is_file()
    }

    /// Copy `src` into the store (streaming), returning its hash. Skips if already stored.
    pub fn put_file(&self, src: &Path) -> Res<String> {
        let tmp = self.root.join("tmp").join(uuid::Uuid::now_v7().to_string());
        let result = (|| -> Res<String> {
            let mut r = File::open(src).map_err(|e| io_msg(src, "read", &e))?;
            let mut w = File::create(&tmp).map_err(|e| io_msg(&tmp, "write", &e))?;
            let mut h = Sha256::new();
            let mut buf = vec![0u8; 1 << 20];
            loop {
                let n = r.read(&mut buf).map_err(|e| io_msg(src, "read", &e))?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
                w.write_all(&buf[..n]).map_err(|e| io_msg(&tmp, "write", &e))?;
            }
            w.sync_all().map_err(|e| io_msg(&tmp, "write", &e))?;
            drop(w);
            let hash = hex(&h.finalize());
            let dest = self.blob_path(&hash);
            if dest.is_file() {
                return Ok(hash);
            }
            fs::create_dir_all(dest.parent().unwrap()).map_err(|e| io_msg(&dest, "create", &e))?;
            fs::rename(&tmp, &dest).map_err(|e| io_msg(&dest, "store", &e))?;
            Ok(hash)
        })();
        let _ = fs::remove_file(&tmp);
        result
    }

    /// Write a blob back to `target` atomically (temp file in the same directory, then rename).
    pub fn restore_blob(&self, hash: &str, target: &Path) -> Res<()> {
        if !self.exists(hash) {
            return Err(format!(
                "The backup copy needed to restore '{}' is missing from the blob store ({hash}). It cannot be restored automatically.",
                target.display()
            ));
        }
        write_atomic(&self.blob_path(hash), target)
    }
}

/// Copy `src` over `target` via a temp file in the same directory. Handles read-only targets.
pub fn write_atomic(src: &Path, target: &Path) -> Res<()> {
    let dir = target.parent().ok_or_else(|| format!("Bad target '{}'", target.display()))?;
    fs::create_dir_all(dir).map_err(|e| io_msg(dir, "create", &e))?;
    let name = target.file_name().unwrap().to_string_lossy();
    let tmp = dir.join(format!(".{name}.mpatch-tmp"));
    fs::copy(src, &tmp).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        io_msg(target, "write", &e)
    })?;
    // Clear the read-only attribute on the target while replacing it, restore it afterwards.
    let was_readonly = match fs::metadata(target) {
        Ok(md) => {
            let ro = md.permissions().readonly();
            if ro {
                set_readonly(target, false)?;
            }
            ro
        }
        Err(_) => false,
    };
    set_readonly(&tmp, false).ok();
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        if was_readonly {
            let _ = set_readonly(target, true);
        }
        return Err(io_msg(target, "replace", &e));
    }
    if was_readonly {
        set_readonly(target, true)?;
    }
    Ok(())
}

pub fn set_readonly(path: &Path, ro: bool) -> Res<()> {
    let mut p = fs::metadata(path).map_err(|e| io_msg(path, "inspect", &e))?.permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    p.set_readonly(ro);
    fs::set_permissions(path, p).map_err(|e| io_msg(path, "change attributes of", &e))
}
