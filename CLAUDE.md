# ModPatcher

Desktop tool for applying game mod releases onto a game folder, with full history and safe rollback. Built because the mod (e.g. `Victory-Lite-2026.11.28.zip`) ships new versions rapidly and manual copying is error prone.

## What it does

1. User picks a **source** (a directory or a `.zip`) and a **destination** directory (the game folder).
2. App copies every file from source into destination, overwriting where needed.
3. Before overwriting or adding anything, it records what was there so the change can be undone.
4. Each run is saved as an **install record** in SQLite.
5. An **Installed Patches** screen (add/remove programs style) lists every install with version and date. From there the user can uninstall, roll back, or restore the destination to its original state.

## Non-negotiable behaviour

- **Full uninstall always works.** For any destination, the user can return it to the exact state it was in before ModPatcher first touched it. Files that existed are restored byte for byte. Files that did not exist are deleted. Directories ModPatcher created are removed if empty.
- **Never lose original data.** The first time a path is touched in a destination, its original content is captured once and never overwritten or garbage collected while any install references it.
- **Never write outside the destination.** Reject `..` segments, absolute paths, and zip-slip entries. Do not follow symlinks out of the destination.
- **Failed installs leave no mess.** An install is all or nothing. If anything fails midway, undo what was done and leave the destination as it was.

## Stack

- Tauri 2 (Rust backend, web frontend)
- Frontend: React + TypeScript + Vite, styled with Tailwind and shadcn/ui. Package manager is pnpm, not npm or yarn.
- Database: SQLite via `rusqlite` (bundled feature). Migrations in `src-tauri/migrations/`, run on startup.
- Hashing: SHA-256 (`sha2` crate). Zips: `zip` crate. IDs: `uuid` (v7 so they sort by time).
- Target platform: Windows first. Do not hard code `\` or `/`, use `std::path` and store relative paths with `/` in the DB.

All file work lives in Rust. The frontend never touches the filesystem directly, it only calls Tauri commands.

## Data model

App data lives in the OS app data dir (`tauri::api::path::app_data_dir`), never inside the game folder.

```
<app_data>/
  modpatcher.db
  blobs/<first 2 hex of sha256>/<sha256>      content-addressed backup store
```

Tables (sketch, refine when implementing):

- `destinations(id, path UNIQUE, first_seen_at)`
- `installs(id GUID, destination_id, patch_name, version, source_path, source_kind, installed_at, status, seq)`
  - `seq` is the ordering of installs within one destination
  - `status`: `applied`, `rolled_back`, `uninstalled`, `failed`
- `install_files(install_id, rel_path, existed_before BOOL, hash_before, hash_after, size_after)`
  - `hash_before` is the blob hash of the pre-install content, NULL if `existed_before` is false
- `baselines(destination_id, rel_path, existed BOOL, blob_hash)`
  - Written once, the first time a path is touched. This is the "absolute original state".

### Why content-addressed blobs instead of one backup folder per GUID

Backing up into a folder per install GUID looks simple but copies the same large unchanged files again for every release. With rapid releases that fills the disk quickly. Store each distinct file once by hash, and let each install record point at hashes. The install GUID still identifies every version and every rollback point, which is what matters. Do not change this to per-GUID folders without checking disk use.

## Core operations

### Install

1. Resolve source. If zip, extract to a temp dir first (with path checks).
2. Walk source, build the file list (relative paths).
3. **Dry run / preview**: list files to add, files to overwrite, and files unchanged (same hash). Show this in the UI before committing.
4. Start a DB transaction and write the install row with status `failed`. This is the crash journal.
5. For each file: if the destination file exists, hash it and store it in `blobs/` (skip if already there). Record in `baselines` if this path has never been touched. Record `install_files`.
6. Copy the new file in. Copy to a temp name in the same directory, then rename over the target, so a crash never leaves a half written file.
7. Verify `hash_after`, set status to `applied`, commit.
8. On any error, undo files already written using the records so far, then mark `failed`.

On startup, look for installs left in `failed` with partial records and finish the undo.

### Uninstall a single patch

Only safe when it is the latest applied install for those files. If later installs overlap, tell the user which ones need to go first, or offer to roll back to before this one.

### Roll back to a version

"Go back to install N" means undo every applied install newer than N in reverse `seq` order, using each install's `hash_before` data. Mark them `rolled_back`. The history stays visible, nothing is deleted.

### Restore original (full uninstall)

Use `baselines`, not the install chain. For every path ever touched in the destination: restore the baseline blob, or delete the file if it did not exist originally. Then remove created empty directories. Mark all installs `uninstalled`. This must work even if intermediate install records are damaged.

### Drift detection

Before any undo, hash the current destination file and compare with the `hash_after` we expect. If it differs, the game launcher, Steam, or the user changed it since. Do not silently overwrite. Show the file list and let the user choose: restore anyway, skip, or cancel. Note that a game update replacing files is the most common cause.

## UI

Screens:

1. **Install**: pick source (folder or zip), pick destination, patch name and version (auto-fill from zip name where possible, editable), preview, confirm.
2. **Installed Patches**: table grouped by destination. Columns: name, version, installed date, file count, status. Row actions: Uninstall, Roll back to here, View files. Per destination: **Restore original**.
3. **History**: timeline for one destination, with date and GUID, showing every install and rollback.

Destructive actions (uninstall, rollback, restore original) always show a confirmation with the number of files affected. Long operations show progress and can be cancelled between files.

## Edge cases to handle

- Game running and a file is locked: detect, report the file, abort cleanly.
- Destination on a different drive from app data: always copy, never rename across volumes.
- Same zip installed twice: detect via file hashes and say nothing changed, do not create a pointless record.
- Case insensitive paths on Windows: normalise for comparison, keep original casing for display.
- Read-only files: clear the attribute temporarily, restore it afterwards.
- Very large files: stream hashing and copying, never load into memory.
- Source files deleted between versions: a newer version may drop files the older one added. v1 does not auto-delete these. Surface it in the preview as "present from earlier install, not in this one" and leave a TODO for a mirror mode.

## Out of scope for v1

- Mod dependency resolution or load ordering
- Downloading mods from anywhere other than a GitHub release the user has linked to a patch (see `updater.rs`)
- Binary diffing or delta patches
- Linux and macOS support (keep the code portable, but do not test for it)

## Project layout (planned)

```
src-tauri/
  src/
    main.rs
    commands.rs        Tauri command handlers, thin
    db.rs              connection, migrations, queries
    store.rs           blob store (put, get, exists)
    install.rs         install flow and failure undo
    restore.rs         rollback, uninstall, restore original
    paths.rs           path validation and normalisation
    scripts.rs         saved launch commands per game folder
    updater.rs         GitHub release check and upgrade install
  migrations/
src/                   frontend
```

## Working rules

- Write tests for `install.rs`, `restore.rs` and `paths.rs` before the UI. Use temp directories and assert byte for byte equality after install then full restore. This round trip is the most important test in the project.
- Include a test that kills the install halfway and checks recovery.
- Keep Tauri commands thin. Logic goes in modules that can be tested without the app running.
- Do not add dependencies without a reason. Prefer the standard library where it is enough.
- Errors shown to the user must name the file and say what to do next.
- Use British English in UI text and comments.

## Commands

Scaffolded. Local rustc is 1.89, so `src-tauri/.cargo/config.toml` makes cargo pick MSRV-compatible crate versions. Keep the npm `@tauri-apps/*` packages on the same minor as the Rust crates (currently 2.11 / plugin-dialog 2.7) or `tauri build` refuses.

```
pnpm install
pnpm tauri dev          # run the app
pnpm tauri build        # release build
cargo test --manifest-path src-tauri/Cargo.toml
```

## Releasing ModPatcher itself

- `.github/workflows/ci.yml` builds the frontend and runs `cargo test` on every push to main and every PR.
- `.github/workflows/release.yml` runs when a `v*` tag is pushed: checks the tag matches `version` in `tauri.conf.json` and `Cargo.toml`, tests, builds the Windows installers, signs them and publishes a GitHub release with `latest.json`.
- To release: bump the version in `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` and `package.json`, commit, then `git tag vX.Y.Z && git push --tags`.
- Installed copies check `https://github.com/gcoulby/mod-patcher/releases/latest/download/latest.json` on start and offer "Update and restart" (`AppUpdateBanner` in `App.tsx`).
- Repo secret needed: `TAURI_SIGNING_PRIVATE_KEY` (contents of the private key file). The key has no password, so the workflow sets the password to empty itself; do not add a password secret. The matching public key is in `tauri.conf.json`. Losing the private key means installed copies can no longer update.
