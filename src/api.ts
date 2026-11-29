import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";

export interface Install {
  id: string;
  destination_id: number;
  patch_name: string;
  version: string;
  source_path: string;
  source_kind: string;
  installed_at: number;
  updated_at: number;
  status: "applied" | "rolled_back" | "uninstalled" | "failed";
  seq: number;
  file_count: number;
  manifest_hash: string | null;
  cache_file: string | null;
}
export interface DestinationView {
  id: number;
  path: string;
  installs: Install[];
}
export interface FileRec {
  rel_path: string;
  existed_before: boolean;
  hash_before: string | null;
  hash_after: string;
  size_after: number;
}
export interface Preview {
  kind: string;
  add: string[];
  overwrite: string[];
  unchanged: string[];
  orphaned: string[];
  total_bytes: number;
  conflicts: { install_id: string; name: string; version: string; files: string[] }[];
  replaceable: { install_id: string; name: string; version: string; blocked_by: string[] } | null;
  removed: string[];
}
export interface VerifyReport {
  items: { rel_path: string; status: "ok" | "modified" | "missing" | "superseded" }[];
  ok: number;
  modified: number;
  missing: number;
  superseded: number;
  manifest: "ok" | "mismatch" | "none";
  cache: "ok" | "mismatch" | "missing" | "none";
  cache_issues: string[];
}
export type Outcome = { result: "applied"; id: string; files: number } | { result: "nothing_changed" };
export interface DriftItem {
  rel_path: string;
}
export interface UndoPlan {
  destination: string;
  install_ids: string[];
  names: string[];
  files: number;
  drift: DriftItem[];
  blocked_by: string[];
}
export type UndoKind = "uninstall" | "rollback" | "restore";
export type Policy = "abort" | "overwrite" | "skip";
export interface Script {
  id: number;
  destination_id: number;
  name: string;
  command: string;
  args: string;
}
export interface GithubLink {
  destination_id: number;
  patch_name: string;
  repo: string;
  asset_pattern: string;
  stamp: string | null;
  auto: boolean;
}
export interface UpdateStatus {
  destination_id: number;
  patch_name: string;
  repo: string;
  installed_version: string | null;
  latest_version: string | null;
  asset_name: string | null;
  available: boolean;
  error: string | null;
}
export interface Progress {
  done: number;
  total: number;
  file: string;
}

export const api = {
  preview: (source: string, destination: string, subdir: string, rename: string, name: string, replace: string | null) =>
    invoke<Preview>("preview", { source, destination, subdir, rename, name, replace }),
  install: (source: string, destination: string, subdir: string, rename: string, name: string, version: string, replace: string | null) =>
    invoke<Outcome>("install", { source, destination, subdir, rename, name, version, replace }),
  openFolder: (destinationId: number) => invoke<void>("open_folder", { destinationId }),
  listScripts: (destinationId: number) => invoke<Script[]>("list_scripts", { destinationId }),
  saveScript: (id: number | null, destinationId: number, name: string, command: string, args: string) =>
    invoke<number>("save_script", { id, destinationId, name, command, args }),
  deleteScript: (id: number) => invoke<void>("delete_script", { id }),
  runScript: (id: number) => invoke<number>("run_script", { id }),
  listLinks: () => invoke<GithubLink[]>("list_links"),
  linkGithub: (destinationId: number, patchName: string, repo: string, pattern: string, auto: boolean) =>
    invoke<void>("link_github", { destinationId, patchName, repo, pattern, auto }),
  unlinkGithub: (destinationId: number, patchName: string) => invoke<void>("unlink_github", { destinationId, patchName }),
  checkUpdates: () => invoke<UpdateStatus[]>("check_updates"),
  applyUpdate: (destinationId: number, patchName: string) => invoke<Outcome>("apply_update", { destinationId, patchName }),
  verify: (installId: string) => invoke<VerifyReport>("verify_install", { installId }),
  cacheSize: () => invoke<number>("cache_size"),
  clearCache: () => invoke<{ removed: number; bytes: number }>("clear_cache"),
  listInstalled: () => invoke<DestinationView[]>("list_installed"),
  installFiles: (installId: string) => invoke<FileRec[]>("install_files", { installId }),
  planUndo: (kind: UndoKind, id: string) => invoke<UndoPlan>("plan_undo", { kind, id }),
  runUndo: (kind: UndoKind, id: string, policy: Policy) => invoke<void>("run_undo", { kind, id, policy }),
  cancel: () => invoke<void>("cancel_operation"),
  onProgress: (cb: (p: Progress) => void) => listen<Progress>("progress", (e) => cb(e.payload)),
  pickFolder: async (title: string) => {
    const r = await open({ directory: true, multiple: false, title });
    return typeof r === "string" ? r : null;
  },
  pickFile: async () => {
    const r = await open({ multiple: false, title: "Choose a file" });
    return typeof r === "string" ? r : null;
  },
  pickZip: async () => {
    const r = await open({ multiple: false, title: "Choose a mod zip", filters: [{ name: "Zip", extensions: ["zip"] }] });
    return typeof r === "string" ? r : null;
  },
};

/** "Victory-Lite-2026.11.28.zip" -> { name: "Victory-Lite", version: "2026.11.28" } */
export function parseName(path: string): { name: string; version: string } {
  const base = path.split(/[\\/]/).pop() ?? path;
  const stem = base.replace(/\.zip$/i, "");
  const m = stem.match(/^(.*?)[-_ ]v?(\d[\w.]*)$/i);
  return m ? { name: m[1], version: m[2] } : { name: stem, version: "" };
}

export const fmtDate = (s: number) => new Date(s * 1000).toLocaleString("en-GB");
export const fmtBytes = (n: number) =>
  n > 1 << 30 ? `${(n / (1 << 30)).toFixed(1)} GB` : n > 1 << 20 ? `${(n / (1 << 20)).toFixed(1)} MB` : `${Math.ceil(n / 1024)} KB`;
export const errText = (e: unknown) => (typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e));
