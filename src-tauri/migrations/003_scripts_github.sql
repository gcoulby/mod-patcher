-- Saved launch commands per game folder, e.g. `victory.exe play --preload`.
CREATE TABLE scripts (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  destination_id INTEGER NOT NULL REFERENCES destinations(id),
  name TEXT NOT NULL,
  command TEXT NOT NULL,
  args TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL
);

-- A patch linked to a GitHub repository, so new releases can be detected and installed as upgrades.
CREATE TABLE github_links (
  destination_id INTEGER NOT NULL REFERENCES destinations(id),
  patch_name TEXT NOT NULL COLLATE NOCASE,
  repo TEXT NOT NULL,              -- owner/name
  asset_pattern TEXT NOT NULL DEFAULT '',
  stamp TEXT,                      -- identifies the release asset last installed through the updater
  PRIMARY KEY (destination_id, patch_name)
);
