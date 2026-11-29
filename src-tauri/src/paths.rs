//! Path validation and normalisation. Relative paths are stored with `/`.

use std::path::{Path, PathBuf};

pub type Res<T> = Result<T, String>;

/// Validate and normalise a relative path coming from a source or the database.
pub fn clean_rel(raw: &str) -> Res<String> {
    let s = raw.replace('\\', "/");
    if s.is_empty() || s.contains('\0') {
        return Err(format!("Unsafe or empty path '{raw}' in the source. Remove it and try again."));
    }
    if s.starts_with('/') || s.contains(':') {
        return Err(format!("Absolute path '{raw}' in the source is not allowed. Remove it and try again."));
    }
    let mut parts = Vec::new();
    for p in s.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                return Err(format!(
                    "Path '{raw}' in the source tries to escape the destination ('..'). Remove it and try again."
                ))
            }
            p => parts.push(p),
        }
    }
    if parts.is_empty() {
        return Err(format!("Unsafe or empty path '{raw}' in the source. Remove it and try again."));
    }
    Ok(parts.join("/"))
}

/// Case-insensitive comparison key (Windows).
pub fn key(rel: &str) -> String {
    rel.to_lowercase()
}

pub fn join(base: &Path, rel: &str) -> PathBuf {
    let mut p = base.to_path_buf();
    for part in rel.split('/') {
        p.push(part);
    }
    p
}

/// Resolve `rel` under `dest`, refusing to pass through any symlink or reparse point
/// and making sure the result stays inside the destination.
pub fn resolve_inside(dest: &Path, rel: &str) -> Res<PathBuf> {
    let rel = clean_rel(rel)?;
    let canon_dest = dest
        .canonicalize()
        .map_err(|e| format!("Cannot open destination '{}': {e}. Check the folder exists.", dest.display()))?;
    let mut cur = dest.to_path_buf();
    for part in rel.split('/') {
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(md) => {
                if md.file_type().is_symlink() {
                    return Err(format!(
                        "'{}' is a symbolic link; ModPatcher will not follow links out of the destination. Remove the link and try again.",
                        cur.display()
                    ));
                }
                let canon = cur.canonicalize().map_err(|e| format!("Cannot resolve '{}': {e}", cur.display()))?;
                if !canon.starts_with(&canon_dest) {
                    return Err(format!(
                        "'{}' resolves outside the destination (junction or link). Remove it and try again.",
                        cur.display()
                    ));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Cannot inspect '{}': {e}", cur.display())),
        }
    }
    Ok(join(dest, &rel))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_paths() {
        for bad in ["", "../x", "a/../../x", "/abs", "C:/x", "C:\\x", "a/b/..", "a\0b", "."] {
            assert!(clean_rel(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn normalises() {
        assert_eq!(clean_rel("a\\b/./c").unwrap(), "a/b/c");
        assert_eq!(clean_rel("a//b").unwrap(), "a/b");
    }

    #[test]
    fn resolves_inside() {
        let d = tempfile::tempdir().unwrap();
        assert!(resolve_inside(d.path(), "a/b.txt").is_ok());
        assert!(resolve_inside(d.path(), "../b.txt").is_err());
    }
}
