//! Saved launch commands for a game folder. Commands run without a shell, from the game folder.

use crate::db::{self, e};
use crate::paths::{self, Res};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Serialize, Clone, Debug)]
pub struct Script {
    pub id: i64,
    pub destination_id: i64,
    pub name: String,
    pub command: String,
    pub args: String,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Script> {
    Ok(Script { id: r.get(0)?, destination_id: r.get(1)?, name: r.get(2)?, command: r.get(3)?, args: r.get(4)? })
}

pub fn list(conn: &Connection, dest_id: i64) -> Res<Vec<Script>> {
    let mut st = conn
        .prepare("SELECT id, destination_id, name, command, args FROM scripts WHERE destination_id = ?1 ORDER BY id")
        .map_err(e)?;
    let rows = st.query_map([dest_id], row).map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}

pub fn get(conn: &Connection, id: i64) -> Res<Script> {
    conn.query_row("SELECT id, destination_id, name, command, args FROM scripts WHERE id = ?1", [id], row)
        .map_err(|_| format!("Script {id} was not found. Refresh the list and try again."))
}

/// Create (`id` None) or update a script.
pub fn save(conn: &Connection, id: Option<i64>, dest_id: i64, name: &str, command: &str, args: &str) -> Res<i64> {
    let (name, command) = (name.trim(), command.trim());
    if name.is_empty() {
        return Err("Give the script a name.".into());
    }
    if command.is_empty() {
        return Err("Enter the program to run, for example victory.exe.".into());
    }
    split_args(args)?; // reject unbalanced quotes now rather than at launch
    match id {
        Some(id) => {
            conn.execute(
                "UPDATE scripts SET name = ?2, command = ?3, args = ?4 WHERE id = ?1",
                params![id, name, command, args.trim()],
            )
            .map_err(e)?;
            Ok(id)
        }
        None => {
            conn.execute(
                "INSERT INTO scripts (destination_id, name, command, args, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![dest_id, name, command, args.trim(), db::now()],
            )
            .map_err(e)?;
            Ok(conn.last_insert_rowid())
        }
    }
}

pub fn delete(conn: &Connection, id: i64) -> Res<()> {
    conn.execute("DELETE FROM scripts WHERE id = ?1", [id]).map_err(e)?;
    Ok(())
}

/// Split an argument string into words. Double or single quotes group words; there are no escapes,
/// so Windows paths such as `C:\Games\x` survive untouched.
pub fn split_args(s: &str) -> Res<Vec<String>> {
    let (mut out, mut cur, mut quote, mut has) = (Vec::new(), String::new(), None::<char>, false);
    for c in s.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                has = true;
            }
            (None, c) if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if quote.is_some() {
        return Err(format!("The arguments '{s}' have an unclosed quote. Add the closing quote and save again."));
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    Ok(out)
}

/// Where to find the program. Absolute paths are used as is. A relative path is looked up in the game folder
/// (and may not climb out of it). A bare name that is not in the game folder is left to the system PATH.
pub fn resolve_command(dest: &Path, command: &str) -> Res<PathBuf> {
    let command = command.trim();
    let p = Path::new(command);
    if p.is_absolute() {
        return Ok(p.to_path_buf());
    }
    let rel = paths::clean_rel(command).map_err(|_| {
        format!("'{command}' points outside the game folder. Use a path inside it, or a full path such as C:\\Tools\\run.exe.")
    })?;
    let local = paths::join(dest, &rel);
    for cand in [local.clone(), PathBuf::from(format!("{}.exe", local.display()))] {
        if cand.is_file() {
            return Ok(cand);
        }
    }
    if rel.contains('/') {
        return Err(format!("'{}' was not found. Check the path is relative to the game folder.", local.display()));
    }
    Ok(PathBuf::from(command)) // e.g. `cmd` or `powershell`, found via PATH
}

/// Launch a saved script and return its process id. It keeps running independently of ModPatcher.
pub fn run(conn: &Connection, id: i64) -> Res<u32> {
    let s = get(conn, id)?;
    let dest = db::destination_by_id(conn, s.destination_id)?;
    let dest = Path::new(&dest.path);
    if !dest.is_dir() {
        return Err(format!("The game folder '{}' no longer exists. Check the drive is connected.", dest.display()));
    }
    let exe = resolve_command(dest, &s.command)?;
    let child = Command::new(&exe)
        .args(split_args(&s.args)?)
        .current_dir(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("Could not start '{}': {err}. Check the program name and that it is allowed to run.", exe.display()))?;
    Ok(child.id())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_quotes_and_keeps_backslashes() {
        assert_eq!(split_args("play --preload").unwrap(), ["play", "--preload"]);
        assert_eq!(split_args(r#"--dir "C:\My Games\x" 'a b' ''"#).unwrap(), ["--dir", r"C:\My Games\x", "a b", ""]);
        assert!(split_args("").unwrap().is_empty());
        assert!(split_args("\"open").is_err());
    }

    #[test]
    fn resolves_inside_the_game_folder_only() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join("bin")).unwrap();
        std::fs::write(t.path().join("victory.exe"), b"x").unwrap();
        std::fs::write(t.path().join("bin/tool.exe"), b"x").unwrap();
        assert_eq!(resolve_command(t.path(), "victory.exe").unwrap(), t.path().join("victory.exe"));
        assert_eq!(resolve_command(t.path(), "victory").unwrap(), t.path().join("victory.exe"));
        assert_eq!(resolve_command(t.path(), "bin/tool.exe").unwrap(), t.path().join("bin").join("tool.exe"));
        assert_eq!(resolve_command(t.path(), "cmd").unwrap(), PathBuf::from("cmd"));
        assert!(resolve_command(t.path(), "../evil.exe").is_err());
        assert!(resolve_command(t.path(), "bin/missing.exe").is_err());
    }

    #[test]
    fn crud_round_trip() {
        let conn = Connection::open_in_memory().unwrap();
        db::migrate(&conn).unwrap();
        let d = db::destination_get_or_create(&conn, "C:/Game").unwrap();
        let id = save(&conn, None, d, " Play ", "victory.exe", "play --preload").unwrap();
        assert_eq!(list(&conn, d).unwrap()[0].name, "Play");
        save(&conn, Some(id), d, "Play", "victory.exe", "play").unwrap();
        assert_eq!(get(&conn, id).unwrap().args, "play");
        assert!(save(&conn, None, d, "", "x", "").is_err());
        assert!(save(&conn, None, d, "x", "x", "\"").is_err());
        delete(&conn, id).unwrap();
        assert!(list(&conn, d).unwrap().is_empty());
    }
}
