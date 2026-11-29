CREATE TABLE destinations (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  path TEXT NOT NULL UNIQUE COLLATE NOCASE,
  first_seen_at INTEGER NOT NULL
);

CREATE TABLE installs (
  id TEXT PRIMARY KEY,
  destination_id INTEGER NOT NULL REFERENCES destinations(id),
  patch_name TEXT NOT NULL,
  version TEXT NOT NULL,
  source_path TEXT NOT NULL,
  source_kind TEXT NOT NULL,
  installed_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  status TEXT NOT NULL,            -- applied | rolled_back | uninstalled | failed
  seq INTEGER NOT NULL,
  recovered INTEGER NOT NULL DEFAULT 0,
  UNIQUE (destination_id, seq)
);

CREATE TABLE install_files (
  install_id TEXT NOT NULL REFERENCES installs(id),
  rel_path TEXT NOT NULL,
  existed_before INTEGER NOT NULL,
  hash_before TEXT,
  hash_after TEXT NOT NULL,
  size_after INTEGER NOT NULL,
  PRIMARY KEY (install_id, rel_path)
);

-- Written once, the first time a path is touched: the absolute original state.
CREATE TABLE baselines (
  destination_id INTEGER NOT NULL REFERENCES destinations(id),
  key TEXT NOT NULL,               -- lower-cased rel_path for case-insensitive comparison
  rel_path TEXT NOT NULL,
  existed INTEGER NOT NULL,
  blob_hash TEXT,
  PRIMARY KEY (destination_id, key)
);

-- Directories ModPatcher created, so they can be removed again if empty.
CREATE TABLE created_dirs (
  install_id TEXT NOT NULL REFERENCES installs(id),
  rel_path TEXT NOT NULL,
  PRIMARY KEY (install_id, rel_path)
);
