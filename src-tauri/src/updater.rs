//! GitHub release updater: link a patch to a repository, detect new releases, install them as upgrades.
//!
//! Only public repositories and the unauthenticated API are used, so nothing about the user is sent
//! beyond the repository being asked about.

use crate::cache::Cache;
use crate::ctl::Ctl;
use crate::db::{self, e};
use crate::install::{self, Outcome};
use crate::paths::Res;
use crate::restore;
use crate::store::{self, Store};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

#[derive(Serialize, Clone, Debug)]
pub struct Link {
    pub destination_id: i64,
    pub patch_name: String,
    pub repo: String,
    pub asset_pattern: String,
    pub stamp: Option<String>,
    /// Install new releases without asking.
    pub auto: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct UpdateStatus {
    pub destination_id: i64,
    pub patch_name: String,
    pub repo: String,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub asset_name: Option<String>,
    pub available: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Asset {
    pub id: i64,
    pub name: String,
    pub url: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub tag: String,
    pub assets: Vec<Asset>,
}

// ---------------- links (database) ----------------

pub fn links(conn: &Connection) -> Res<Vec<Link>> {
    let mut st = conn
        .prepare("SELECT destination_id, patch_name, repo, asset_pattern, stamp, auto FROM github_links ORDER BY destination_id, patch_name")
        .map_err(e)?;
    let rows = st
        .query_map([], |r| {
            Ok(Link { destination_id: r.get(0)?, patch_name: r.get(1)?, repo: r.get(2)?, asset_pattern: r.get(3)?, stamp: r.get(4)?, auto: r.get(5)? })
        })
        .map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}

pub fn link_get(conn: &Connection, dest_id: i64, patch_name: &str) -> Res<Link> {
    links(conn)?
        .into_iter()
        .find(|l| l.destination_id == dest_id && l.patch_name.eq_ignore_ascii_case(patch_name))
        .ok_or_else(|| format!("'{patch_name}' is not linked to a GitHub repository. Link it first."))
}

pub fn link_set(conn: &Connection, dest_id: i64, patch_name: &str, repo: &str, pattern: &str, auto: bool) -> Res<()> {
    let repo = parse_repo(repo)?;
    // Changing the repository or asset pattern invalidates the remembered stamp.
    conn.execute(
        "INSERT INTO github_links (destination_id, patch_name, repo, asset_pattern, auto) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(destination_id, patch_name) DO UPDATE SET repo = ?3, asset_pattern = ?4, auto = ?5, stamp = NULL",
        params![dest_id, patch_name, repo, pattern.trim(), auto],
    )
    .map_err(e)?;
    Ok(())
}

pub fn link_remove(conn: &Connection, dest_id: i64, patch_name: &str) -> Res<()> {
    conn.execute("DELETE FROM github_links WHERE destination_id = ?1 AND patch_name = ?2", params![dest_id, patch_name]).map_err(e)?;
    Ok(())
}

fn stamp_set(conn: &Connection, dest_id: i64, patch_name: &str, stamp: &str) -> Res<()> {
    conn.execute("UPDATE github_links SET stamp = ?3 WHERE destination_id = ?1 AND patch_name = ?2", params![dest_id, patch_name, stamp])
        .map_err(e)?;
    Ok(())
}

/// Version of the newest applied install of this patch in this destination.
fn installed(conn: &Connection, dest_id: i64, patch_name: &str) -> Res<Option<db::Install>> {
    Ok(db::installs_for(conn, dest_id)?
        .into_iter()
        .rev()
        .find(|i| i.status == "applied" && i.patch_name.eq_ignore_ascii_case(patch_name)))
}

// ---------------- pure helpers ----------------

/// Accept `owner/name` or any github.com URL for the repository.
pub fn parse_repo(input: &str) -> Res<String> {
    let bad = || format!("'{}' is not a GitHub repository. Enter it as owner/name, for example gcoulby/victory.", input.trim());
    let mut s = input.trim().trim_end_matches('/');
    for prefix in ["https://github.com/", "http://github.com/", "https://www.github.com/", "github.com/"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest;
            break;
        }
    }
    let mut it = s.split('/');
    let (Some(owner), Some(name)) = (it.next(), it.next()) else { return Err(bad()) };
    let name = name.strip_suffix(".git").unwrap_or(name);
    let ok = |p: &str| !p.is_empty() && p != "." && p != ".." && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !ok(owner) || !ok(name) {
        return Err(bad());
    }
    Ok(format!("{owner}/{name}"))
}

/// "v2026.11.28" and "2026.11.28" are the same version.
pub fn normalise(v: &str) -> String {
    let v = v.trim();
    v.strip_prefix(['v', 'V']).filter(|r| r.starts_with(|c: char| c.is_ascii_digit())).unwrap_or(v).to_string()
}

pub fn parse_release(json: &str) -> Res<Release> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|err| format!("GitHub sent a reply ModPatcher could not read: {err}. Try again later."))?;
    let tag = v["tag_name"].as_str().ok_or("GitHub's reply has no release tag. Check the repository has a published release.")?.to_string();
    let assets = v["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some(Asset {
                        id: x["id"].as_i64().unwrap_or(0),
                        name: x["name"].as_str()?.to_string(),
                        url: x["browser_download_url"].as_str()?.to_string(),
                        updated_at: x["updated_at"].as_str().unwrap_or("").to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Release { tag, assets })
}

pub fn is_zip(a: &Asset) -> bool {
    a.name.to_lowercase().ends_with(".zip")
}

/// The asset to install. An exact file name (any type, e.g. `victory.exe`) selects that single file.
/// Otherwise the first zip whose name contains `pattern` (case-insensitive), or the first zip if no pattern.
pub fn pick_asset<'a>(rel: &'a Release, pattern: &str) -> Res<&'a Asset> {
    let pat = pattern.trim().to_lowercase();
    if let Some(a) = rel.assets.iter().find(|a| !pat.is_empty() && a.name.to_lowercase() == pat) {
        return Ok(a);
    }
    rel.assets
        .iter()
        .find(|a| is_zip(a) && a.name.to_lowercase().contains(&pat))
        .ok_or_else(|| {
            if pat.is_empty() {
                format!("Release {} has no .zip file attached. Ask the author to attach one, or install it manually.", rel.tag)
            } else {
                format!("Release {} has no file named '{pattern}' and no .zip with that in its name. Change the file filter for this patch.", rel.tag)
            }
        })
}

pub fn stamp_of(a: &Asset) -> String {
    format!("{}:{}", a.id, a.updated_at)
}

/// An update is available when the tag differs from what is installed, or when the author re-uploaded
/// the same tag (the asset stamp differs from the one we installed).
pub fn is_update(installed_version: &str, tag: &str, installed_stamp: Option<&str>, latest_stamp: &str) -> bool {
    normalise(installed_version) != normalise(tag) || installed_stamp.is_some_and(|s| s != latest_stamp)
}

/// Downloads may only come from GitHub itself over https.
pub fn allowed_download(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    host == "github.com" || host.ends_with(".githubusercontent.com")
}

// ---------------- network ----------------

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout_read(Duration::from_secs(30)).user_agent("ModPatcher").build()
}

fn http_err(repo: &str, err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(404, _) => format!("No published release found for {repo}. Check the name, that the repository is public, and that it has a release."),
        ureq::Error::Status(403 | 429, _) => "GitHub is limiting requests from this connection. Try again in an hour.".into(),
        ureq::Error::Status(c, _) => format!("GitHub answered {c} for {repo}. Try again later."),
        ureq::Error::Transport(t) => format!("Could not reach GitHub: {t}. Check your internet connection."),
    }
}

pub fn fetch_latest(repo: &str) -> Res<Release> {
    let body = agent()
        .get(&format!("https://api.github.com/repos/{repo}/releases/latest"))
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|err| http_err(repo, err))?
        .into_string()
        .map_err(|err| format!("Could not read GitHub's reply: {err}. Try again."))?;
    parse_release(&body)
}

fn download(asset: &Asset, into: &Path) -> Res<()> {
    if !allowed_download(&asset.url) {
        return Err(format!("Refusing to download '{}' from an address that is not GitHub. Install it manually instead.", asset.name));
    }
    let resp = agent().get(&asset.url).timeout(Duration::from_secs(600)).call().map_err(|err| http_err(&asset.name, err))?;
    let mut r = resp.into_reader();
    let mut w = fs::File::create(into).map_err(|err| store::io_msg(into, "write", &err))?;
    std::io::copy(&mut r, &mut w).map_err(|err| format!("Download of '{}' was interrupted: {err}. Try again.", asset.name))?;
    Ok(())
}

// ---------------- operations ----------------

/// Check every linked patch. The database lock is only held to read the links, never during network calls.
pub fn check_all(db: &Mutex<rusqlite::Connection>) -> Res<Vec<UpdateStatus>> {
    let work: Vec<(Link, Option<String>)> = {
        let conn = db.lock().map_err(|_| "Database lock poisoned".to_string())?;
        links(&conn)?
            .into_iter()
            .map(|l| {
                let v = installed(&conn, l.destination_id, &l.patch_name).ok().flatten().map(|i| i.version);
                (l, v)
            })
            .collect()
    };
    Ok(work
        .into_iter()
        .map(|(l, installed_version)| {
            let mut s = UpdateStatus {
                destination_id: l.destination_id, patch_name: l.patch_name.clone(), repo: l.repo.clone(),
                installed_version: installed_version.clone(), latest_version: None, asset_name: None, available: false, error: None,
            };
            let res = fetch_latest(&l.repo).and_then(|rel| {
                let a = pick_asset(&rel, &l.asset_pattern)?.clone();
                Ok((rel, a))
            });
            match res {
                Ok((rel, a)) => {
                    s.latest_version = Some(normalise(&rel.tag));
                    s.asset_name = Some(a.name.clone());
                    s.available = installed_version.as_deref().is_some_and(|v| is_update(v, &rel.tag, l.stamp.as_deref(), &stamp_of(&a)));
                }
                Err(err) => s.error = Some(err),
            }
            s
        })
        .collect())
}

/// Download the latest release of a linked patch and install it, replacing the installed version if that is clean.
#[allow(clippy::too_many_arguments)]
pub fn apply(
    db: &Mutex<rusqlite::Connection>, store: &Store, cache: &Cache, tmp_root: &Path, dest_id: i64, patch_name: &str, ctl: &Ctl,
) -> Res<Outcome> {
    let (link, dest_path) = {
        let conn = db.lock().map_err(|_| "Database lock poisoned".to_string())?;
        (link_get(&conn, dest_id, patch_name)?, db::destination_by_id(&conn, dest_id)?.path)
    };
    let rel = fetch_latest(&link.repo)?;
    let asset = pick_asset(&rel, &link.asset_pattern)?.clone();
    ctl.check_cancel()?;

    let dir = tmp_root.join(uuid::Uuid::now_v7().to_string());
    fs::create_dir_all(&dir).map_err(|err| store::io_msg(&dir, "create", &err))?;
    let _guard = install::TempGuard::new(dir.clone());
    let file: PathBuf = dir.join(sanitise_file_name(&asset.name));
    ctl.report(0, 1, &format!("Downloading {}", asset.name));
    download(&asset, &file)?;
    ctl.check_cancel()?;

    let conn = db.lock().map_err(|_| "Database lock poisoned".to_string())?;
    let prev = installed(&conn, dest_id, &link.patch_name)?;
    // Replace the installed version when nothing later depends on it, otherwise install on top.
    let replace = match &prev {
        Some(i) if restore::blockers(&conn, &i.id)?.is_empty() => Some(i.id.clone()),
        _ => None,
    };
    // A single file goes back where the previous install put it (same folder and name), else the game folder.
    let (subdir, rename) = match (&prev, is_zip(&asset)) {
        (Some(i), false) => match db::files_for(&conn, &i.id)?.as_slice() {
            [f] => match f.rel_path.rsplit_once('/') {
                Some((dir, name)) => (dir.to_string(), name.to_string()),
                None => (String::new(), f.rel_path.clone()),
            },
            _ => (String::new(), String::new()),
        },
        _ => (String::new(), String::new()),
    };
    let out = install::install(
        &conn, store, cache, tmp_root, Path::new(&dest_path), &file, &subdir, &rename, &link.patch_name, &normalise(&rel.tag), replace.as_deref(), ctl,
    )?;
    stamp_set(&conn, dest_id, &link.patch_name, &stamp_of(&asset))?;
    Ok(out)
}

fn sanitise_file_name(n: &str) -> String {
    n.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{"tag_name":"v2026.11.29","assets":[
        {"id":1,"name":"notes.txt","browser_download_url":"https://github.com/o/r/releases/download/v1/notes.txt","updated_at":"t1"},
        {"id":2,"name":"Victory-Lite-2026.11.29.zip","browser_download_url":"https://github.com/o/r/releases/download/v1/a.zip","updated_at":"t2"},
        {"id":3,"name":"Victory-Full-2026.11.29.zip","browser_download_url":"https://github.com/o/r/releases/download/v1/b.zip","updated_at":"t3"}]}"#;

    #[test]
    fn repo_forms() {
        for ok in ["o/r", " o/r/ ", "https://github.com/o/r", "https://github.com/o/r.git", "github.com/o/r/releases/latest"] {
            assert_eq!(parse_repo(ok).unwrap(), "o/r", "{ok}");
        }
        for bad in ["", "o", "o/", "/r", "o/..", "../x", "o/r s", "a b/c"] {
            assert!(parse_repo(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn picks_the_right_zip() {
        let r = parse_release(JSON).unwrap();
        assert_eq!(r.tag, "v2026.11.29");
        assert_eq!(pick_asset(&r, "").unwrap().id, 2);
        assert_eq!(pick_asset(&r, "FULL").unwrap().id, 3);
        assert!(pick_asset(&r, "nope").is_err());
        // an exact name selects a single non-zip file
        let single = parse_release(r#"{"tag_name":"v1","assets":[{"id":9,"name":"victory.exe","browser_download_url":"https://github.com/o/r/releases/download/v1/victory.exe","updated_at":"t"}]}"#).unwrap();
        assert_eq!(pick_asset(&single, "Victory.exe").unwrap().id, 9);
        assert!(!is_zip(&single.assets[0]));
        assert!(pick_asset(&single, "").is_err()); // no pattern still means "a zip"
        assert!(parse_release("{}").is_err());
        assert!(parse_release("not json").is_err());
    }

    #[test]
    fn detects_updates() {
        assert_eq!(normalise("v1.2"), "1.2");
        assert_eq!(normalise("vNext"), "vNext");
        assert!(!is_update("1.2", "v1.2", None, "2:t2"));
        assert!(is_update("1.1", "v1.2", None, "2:t2"));
        assert!(!is_update("1.2", "v1.2", Some("2:t2"), "2:t2"));
        assert!(is_update("1.2", "v1.2", Some("2:old"), "2:t2")); // re-uploaded under the same tag
    }

    #[test]
    fn only_github_downloads() {
        assert!(allowed_download("https://github.com/o/r/releases/download/v1/a.zip"));
        assert!(allowed_download("https://objects.githubusercontent.com/x?y=1"));
        assert!(!allowed_download("http://github.com/o/r/a.zip"));
        assert!(!allowed_download("https://github.com.evil.com/a.zip"));
        assert!(!allowed_download("https://evilgithubusercontent.com/a.zip"));
        assert!(!allowed_download("https://evil.com/github.com/a.zip"));
    }

    #[test]
    fn link_lifecycle() {
        let conn = Connection::open_in_memory().unwrap();
        db::migrate(&conn).unwrap();
        let d = db::destination_get_or_create(&conn, "C:/Game").unwrap();
        link_set(&conn, d, "Victory", "https://github.com/o/r", "lite", true).unwrap();
        assert!(link_get(&conn, d, "Victory").unwrap().auto);
        stamp_set(&conn, d, "Victory", "2:t").unwrap();
        assert_eq!(link_get(&conn, d, "victory").unwrap().stamp.as_deref(), Some("2:t"));
        link_set(&conn, d, "Victory", "o/r2", "", false).unwrap(); // re-linking resets the stamp
        let l = link_get(&conn, d, "Victory").unwrap();
        assert_eq!((l.repo.as_str(), l.stamp), ("o/r2", None));
        link_remove(&conn, d, "Victory").unwrap();
        assert!(links(&conn).unwrap().is_empty());
    }
}
