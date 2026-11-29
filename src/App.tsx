import { useCallback, useEffect, useState } from "react";
import {
  AlertTriangle, ArchiveRestore, Check, Download, FileArchive, FileText, FolderOpen,
  ArrowUpCircle, GitBranch, History as HistoryIcon, Layers, Package, Pencil, Play, Plus, RefreshCw, Rewind, ShieldCheck, Terminal, Trash2, Undo2, Wrench, X,
} from "lucide-react";
import { check as checkAppUpdate, type Update } from "@tauri-apps/plugin-updater";
import { getVersion } from "@tauri-apps/api/app";
import { relaunch } from "@tauri-apps/plugin-process";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Progress as Bar } from "@/components/ui/progress";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import {
  api, errText, fmtBytes, fmtDate, parseName,
  type DestinationView, type FileRec, type GithubLink, type Install, type Outcome, type Policy, type Preview, type Progress, type Script, type UndoKind, type UndoPlan, type UpdateStatus, type VerifyReport,
} from "./api";

type Screen = "install" | "patches" | "history";

// ---------------- shared bits ----------------

function useProgress() {
  const [p, setP] = useState<Progress | null>(null);
  useEffect(() => {
    const un = api.onProgress(setP);
    return () => { un.then((f) => f()); };
  }, []);
  return [p, setP] as const;
}

function Card({ className = "", children }: { className?: string; children: React.ReactNode }) {
  return <div className={`rounded-2xl border bg-card/80 shadow-lg shadow-black/10 backdrop-blur ${className}`}>{children}</div>;
}

function Empty({ icon: Icon, title, hint }: { icon: typeof Package; title: string; hint: string }) {
  return (
    <Card className="flex flex-col items-center gap-2 px-6 py-16 text-center">
      <div className="grid size-12 place-items-center rounded-full bg-primary/15 text-primary"><Icon className="size-6" /></div>
      <p className="font-medium">{title}</p>
      <p className="text-sm text-muted-foreground">{hint}</p>
    </Card>
  );
}

const statusStyle: Record<Install["status"], string> = {
  applied: "bg-emerald-500/15 text-emerald-300 border-emerald-500/30",
  rolled_back: "bg-amber-500/15 text-amber-300 border-amber-500/30",
  uninstalled: "bg-muted text-muted-foreground border-transparent",
  failed: "bg-red-500/15 text-red-300 border-red-500/30",
};
function StatusBadge({ s }: { s: Install["status"] }) {
  return <Badge variant="outline" className={`capitalize ${statusStyle[s]}`}>{s.replace("_", " ")}</Badge>;
}

function ErrorBox({ msg, onClose }: { msg: string | null; onClose?: () => void }) {
  if (!msg) return null;
  return (
    <div className="flex items-start gap-3 rounded-xl border border-destructive/40 bg-destructive/10 p-4 text-sm">
      <AlertTriangle className="mt-0.5 size-4 shrink-0 text-destructive" />
      <pre className="flex-1 whitespace-pre-wrap font-sans text-red-200">{msg}</pre>
      {onClose && <button onClick={onClose} className="text-muted-foreground hover:text-foreground"><X className="size-4" /></button>}
    </div>
  );
}

function ProgressBlock({ p, onCancel }: { p: Progress | null; onCancel: () => void }) {
  return (
    <Card className="space-y-3 p-4">
      <Bar value={p && p.total ? (p.done / p.total) * 100 : 0} />
      <div className="flex items-center justify-between gap-4 text-sm text-muted-foreground">
        <span className="truncate font-mono text-xs">{p ? `${p.done}/${p.total}  ${p.file}` : "Starting…"}</span>
        <Button variant="outline" size="sm" onClick={onCancel}>Cancel</Button>
      </div>
    </Card>
  );
}

function PageHeader({ title, sub, children }: { title: string; sub: string; children?: React.ReactNode }) {
  return (
    <div className="mb-6 flex items-end justify-between gap-4">
      <div>
        <h1 className="text-2xl font-semibold tracking-tight">{title}</h1>
        <p className="mt-1 text-sm text-muted-foreground">{sub}</p>
      </div>
      {children}
    </div>
  );
}

// ---------------- Install ----------------

function PathField(props: {
  step: number; label: string; hint: string; value: string; placeholder: string;
  onChange: (v: string) => void; actions: { label: string; icon: typeof Package; run: () => void }[];
}) {
  return (
    <Card className="p-5">
      <div className="mb-3 flex items-center gap-3">
        <span className="grid size-6 place-items-center rounded-full bg-primary/20 text-xs font-semibold text-primary">
          {props.value ? <Check className="size-3.5" /> : props.step}
        </span>
        <div>
          <p className="text-sm font-medium leading-none">{props.label}</p>
          <p className="mt-1 text-xs text-muted-foreground">{props.hint}</p>
        </div>
      </div>
      <div className="flex gap-2">
        <input
          className="h-10 min-w-0 flex-1 rounded-lg border bg-background/60 px-3 font-mono text-xs outline-none transition focus:border-primary focus:ring-2 focus:ring-primary/30"
          value={props.value} placeholder={props.placeholder} spellCheck={false}
          onChange={(e) => props.onChange(e.target.value)}
        />
        {props.actions.map((a) => (
          <Button key={a.label} variant="secondary" className="h-10" onClick={a.run}><a.icon className="size-4" />{a.label}</Button>
        ))}
      </div>
    </Card>
  );
}

function TextField({ label, value, onChange }: { label: string; value: string; onChange: (v: string) => void }) {
  return (
    <label className="block space-y-1.5">
      <span className="text-xs font-medium text-muted-foreground">{label}</span>
      <input
        className="h-10 w-full rounded-lg border bg-background/60 px-3 text-sm outline-none transition focus:border-primary focus:ring-2 focus:ring-primary/30"
        value={value} onChange={(e) => onChange(e.target.value)}
      />
    </label>
  );
}

function Stat({ label, value, tone }: { label: string; value: number; tone: string }) {
  return (
    <div className="rounded-xl border bg-background/40 p-4">
      <p className={`text-2xl font-semibold tabular-nums ${tone}`}>{value}</p>
      <p className="mt-0.5 text-xs text-muted-foreground">{label}</p>
    </div>
  );
}

function FileList({ title, files, open }: { title: string; files: string[]; open?: boolean }) {
  if (!files.length) return null;
  return (
    <details className="group rounded-xl border bg-background/40" open={open}>
      <summary className="flex cursor-pointer list-none items-center justify-between px-4 py-3 text-sm font-medium">
        {title}<span className="text-xs text-muted-foreground">{files.length} files</span>
      </summary>
      <ul className="max-h-52 overflow-auto border-t px-4 py-2 font-mono text-xs leading-6 text-muted-foreground">
        {files.map((f) => <li key={f}>{f}</li>)}
      </ul>
    </details>
  );
}

interface Prefill { source: string; dest: string; name: string; version: string }

function lastDest() {
  try { return localStorage.getItem("lastDest") ?? ""; } catch { return ""; }
}

function InstallScreen({ onDone, prefill }: { onDone: () => void; prefill: Prefill | null }) {
  const [source, setSource] = useState(prefill?.source ?? "");
  const [dest, setDest] = useState(prefill?.dest ?? lastDest());
  const [name, setName] = useState(prefill?.name ?? "");
  const [version, setVersion] = useState(prefill?.version ?? "");
  const [replaceOn, setReplaceOn] = useState(true);
  const [isFile, setIsFile] = useState(false);
  const [subdir, setSubdir] = useState("");
  const [rename, setRename] = useState("");
  const [preview, setPreview] = useState<Preview | null>(null);
  const [busy, setBusy] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const [prog, setProg] = useProgress();

  const setSrc = (s: string | null, file = false) => {
    if (!s) return;
    setSource(s); setPreview(null); setMsg(null); setIsFile(file); setRename("");
    if (file) {
      // A single file: name it after the file, and default the version to today's date.
      const base = s.split(/[\\/]/).pop() ?? s;
      setName(base.replace(/\.[A-Za-z0-9]+$/, "")); setVersion(new Date().toISOString().slice(0, 10));
    } else {
      const p = parseName(s);
      setName(p.name); setVersion(p.version);
    }
  };
  const showSubdir = isFile || preview?.kind === "file";

  /** Preview. If the name matches an applied install, upgrading is on by default and the preview is redone with it. */
  const doPreview = async (replace: boolean = replaceOn) => {
    setErr(null); setMsg(null); setBusy(true);
    try {
      let p = await api.preview(source, dest, subdir, rename, name, null);
      const r = p.replaceable;
      if (replace && r && r.blocked_by.length === 0) p = await api.preview(source, dest, subdir, rename, name, r.install_id);
      setPreview(p);
    } catch (e) { setErr(errText(e)); } finally { setBusy(false); }
  };
  const replaceId = preview?.replaceable && preview.replaceable.blocked_by.length === 0 && replaceOn ? preview.replaceable.install_id : null;

  const doInstall = async () => {
    setErr(null); setBusy(true); setInstalling(true); setProg(null);
    try {
      try { localStorage.setItem("lastDest", dest); } catch { /* ignore */ }
      const o: Outcome = await api.install(source, dest, subdir, rename, name, version, replaceId);
      setMsg(o.result === "applied" ? `Installed ${o.files} file${o.files === 1 ? "" : "s"} successfully.` : "Nothing changed: every file already matches, so no record was created.");
      setPreview(null); onDone();
    } catch (e) { setErr(errText(e)); } finally { setBusy(false); setInstalling(false); }
  };

  const writes = preview ? preview.add.length + preview.overwrite.length : 0;
  const ready = !!(source && dest && name.trim() && version.trim());
  return (
    <div className="space-y-4">
      <PageHeader title="Install a patch" sub="Apply a mod release to your game folder. Everything is backed up first, so you can always undo it." />
      <PathField step={1} label="Mod source" hint="A .zip release, an extracted folder, or a single file" value={source} placeholder="Choose or paste a path…"
        onChange={(v) => { setSource(v); setPreview(null); }}
        actions={[
          { label: "Zip", icon: FileArchive, run: async () => setSrc(await api.pickZip()) },
          { label: "Folder", icon: FolderOpen, run: async () => setSrc(await api.pickFolder("Choose a mod folder")) },
          { label: "File", icon: FileText, run: async () => { const f = await api.pickFile(); setSrc(f, !!f && !/\.zip$/i.test(f)); } },
        ]} />
      <PathField step={2} label="Game folder" hint="Where the files will be copied" value={dest} placeholder="Choose the game folder…"
        onChange={(v) => { setDest(v); setPreview(null); }}
        actions={[{ label: "Browse", icon: FolderOpen, run: async () => { const d = await api.pickFolder("Choose the game folder"); if (d) { setDest(d); setPreview(null); } } }]} />
      <Card className="grid gap-4 p-5 sm:grid-cols-2">
        <TextField label="Patch name" value={name} onChange={setName} />
        <TextField label="Version" value={version} onChange={setVersion} />
        {showSubdir && (
          <>
            <TextField label="Install into subfolder (optional, e.g. mods/plugins)" value={subdir} onChange={(v) => { setSubdir(v); setPreview(null); }} />
            <TextField label="Save as (optional, rename the file in the game folder)" value={rename} onChange={(v) => { setRename(v); setPreview(null); }} />
          </>
        )}
      </Card>

      <div className="flex items-center gap-3">
        <Button variant="secondary" size="lg" disabled={busy || !source || !dest} onClick={() => doPreview()}>
          {busy && !installing ? <RefreshCw className="size-4 animate-spin" /> : null}Preview changes
        </Button>
        <Button size="lg" disabled={busy || !preview || !ready || writes === 0} onClick={doInstall}>
          <Download className="size-4" />Install{writes ? ` ${writes} files` : ""}
        </Button>
      </div>

      {installing && <ProgressBlock p={prog} onCancel={() => api.cancel()} />}
      <ErrorBox msg={err} onClose={() => setErr(null)} />
      {msg && (
        <div className="flex items-center gap-3 rounded-xl border border-emerald-500/30 bg-emerald-500/10 p-4 text-sm text-emerald-200">
          <Check className="size-4" />{msg}
        </div>
      )}

      {preview && (
        <Card className="space-y-4 p-5">
          <div className="flex items-baseline justify-between">
            <h2 className="font-medium">Preview</h2>
            <span className="text-xs text-muted-foreground">Source is a {preview.kind} · {fmtBytes(preview.total_bytes)} to write</span>
          </div>
          <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
            <Stat label="New files" value={preview.add.length} tone="text-emerald-400" />
            <Stat label="Overwritten" value={preview.overwrite.length} tone="text-amber-400" />
            <Stat label="Unchanged" value={preview.unchanged.length} tone="text-muted-foreground" />
            <Stat label="Left from earlier" value={preview.orphaned.length} tone="text-sky-400" />
          </div>
          {preview.replaceable && (
            <div className="rounded-xl border border-primary/40 bg-primary/10 p-4 text-sm">
              {preview.replaceable.blocked_by.length === 0 ? (
                <label className="flex cursor-pointer items-start gap-3">
                  <input type="checkbox" className="mt-1" checked={replaceOn}
                    onChange={(e) => { setReplaceOn(e.target.checked); doPreview(e.target.checked); }} />
                  <span>
                    <span className="font-medium">Replace {preview.replaceable.name} {preview.replaceable.version}</span>
                    <span className="block text-muted-foreground">
                      Looks like an upgrade. The old version is removed first{preview.removed.length > 0 && <>, which also cleans up {preview.removed.length} file{preview.removed.length === 1 ? "" : "s"} the new one no longer ships</>}.
                    </span>
                  </span>
                </label>
              ) : (
                <p>
                  <span className="font-medium">{preview.replaceable.name} {preview.replaceable.version} is already installed</span>
                  <span className="block text-muted-foreground">It can’t be replaced because later patches change the same files ({preview.replaceable.blocked_by.join(", ")}). This will install on top of it instead.</span>
                </p>
              )}
            </div>
          )}
          {preview.conflicts.length > 0 && (
            <div className="space-y-2 rounded-xl border border-amber-500/40 bg-amber-500/10 p-4 text-sm">
              <p className="flex items-center gap-2 font-medium text-amber-200"><AlertTriangle className="size-4" />This overwrites files from other patches</p>
              {preview.conflicts.map((c) => (
                <details key={c.install_id}>
                  <summary className="cursor-pointer text-amber-100">{c.files.length} file{c.files.length === 1 ? "" : "s"} from {c.name} {c.version}</summary>
                  <ul className="mt-1 max-h-32 overflow-auto font-mono text-xs leading-6 text-muted-foreground">{c.files.map((f) => <li key={f}>{f}</li>)}</ul>
                </details>
              ))}
              <p className="text-xs text-muted-foreground">Nothing is lost, their versions are backed up. To remove {preview.conflicts.length === 1 ? "that patch" : "those patches"} later you will need to remove this one first.</p>
            </div>
          )}
          {writes === 0 && <p className="text-sm text-muted-foreground">Every file already matches, so installing would change nothing.</p>}
          <FileList title="New files" files={preview.add} open />
          <FileList title="Will be overwritten (originals backed up)" files={preview.overwrite} open />
          <FileList title="Unchanged" files={preview.unchanged} />
          <FileList title="Removed with the old version (not in this one)" files={preview.removed} />
          <FileList title="From an earlier install, not in this one (left in place)" files={preview.orphaned} />
        </Card>
      )}
    </div>
  );
}

// ---------------- Undo confirmation ----------------

interface UndoState { kind: UndoKind; id: string; plan: UndoPlan; title: string }

function UndoDialog({ undo, onClose, onDone }: { undo: UndoState | null; onClose: () => void; onDone: () => void }) {
  const [policy, setPolicy] = useState<Policy>("skip");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [prog, setProg] = useProgress();
  useEffect(() => { setErr(null); setPolicy("skip"); setBusy(false); setProg(null); }, [undo, setProg]);
  if (!undo) return null;
  const { plan } = undo;
  const blocked = plan.blocked_by.length > 0;
  const confirm = async () => {
    setBusy(true); setErr(null);
    try {
      await api.runUndo(undo.kind, undo.id, plan.drift.length ? policy : "abort");
      onDone(); onClose();
    } catch (e) { setErr(errText(e)); } finally { setBusy(false); }
  };
  const choice = (v: Policy, title: string, hint: string) => (
    <button onClick={() => setPolicy(v)}
      className={`w-full rounded-xl border p-3 text-left transition ${policy === v ? "border-primary bg-primary/10" : "hover:bg-muted/50"}`}>
      <p className="text-sm font-medium">{title}</p><p className="text-xs text-muted-foreground">{hint}</p>
    </button>
  );
  return (
    <Dialog open onOpenChange={(o) => { if (!o && !busy) onClose(); }}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{undo.title}</DialogTitle>
          <DialogDescription>
            {plan.files} file{plan.files === 1 ? "" : "s"} will be put back in <span className="font-mono text-xs">{plan.destination}</span>
            {plan.names.length > 0 && <>, undoing {plan.names.join(", ")}</>}.
          </DialogDescription>
        </DialogHeader>
        {blocked && (
          <ErrorBox msg={`Later installs change the same files: ${plan.blocked_by.join(", ")}. Uninstall or roll back those first, or use “Roll back to here” on an earlier version.`} />
        )}
        {plan.drift.length > 0 && (
          <div className="space-y-3 text-sm">
            <p className="flex items-start gap-2 text-amber-300"><AlertTriangle className="mt-0.5 size-4 shrink-0" />{plan.drift.length} file{plan.drift.length === 1 ? " has" : "s have"} changed since ModPatcher wrote {plan.drift.length === 1 ? "it" : "them"}. A game update is the usual cause.</p>
            <ul className="max-h-28 overflow-auto rounded-lg border bg-background/40 p-2 font-mono text-xs text-muted-foreground">
              {plan.drift.map((d) => <li key={d.rel_path}>{d.rel_path}</li>)}
            </ul>
            {choice("skip", "Skip those files", "Keep their current content, restore everything else")}
            {choice("overwrite", "Restore anyway", "Overwrite the changes with the backed-up version")}
          </div>
        )}
        {busy && <ProgressBlock p={prog} onCancel={() => api.cancel()} />}
        <ErrorBox msg={err} />
        <DialogFooter>
          <Button variant="outline" disabled={busy} onClick={onClose}>Cancel</Button>
          <Button variant="destructive" disabled={busy || blocked} onClick={confirm}>Confirm</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

// ---------------- Scripts ----------------

function ScriptDialog({ dest, script, onClose, onSaved }: { dest: number; script: Partial<Script> | null; onClose: () => void; onSaved: () => void }) {
  const [name, setName] = useState("");
  const [command, setCommand] = useState("");
  const [args, setArgs] = useState("");
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => { setName(script?.name ?? ""); setCommand(script?.command ?? ""); setArgs(script?.args ?? ""); setErr(null); }, [script]);
  const save = async () => {
    try { await api.saveScript(script?.id ?? null, dest, name, command, args); onSaved(); onClose(); } catch (e) { setErr(errText(e)); }
  };
  return (
    <Dialog open={!!script} onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{script?.id ? "Edit script" : "New script"}</DialogTitle>
          <DialogDescription>Runs from the game folder. Use a path inside it (victory.exe) or a full path.</DialogDescription>
        </DialogHeader>
        <TextField label="Name" value={name} onChange={setName} />
        <TextField label="Program" value={command} onChange={setCommand} />
        <TextField label="Arguments (optional)" value={args} onChange={setArgs} />
        <ErrorBox msg={err} />
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>Cancel</Button>
          <Button onClick={save}>Save</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function ScriptsPanel({ dest, onError }: { dest: number; onError: (m: string) => void }) {
  const [list, setList] = useState<Script[]>([]);
  const [edit, setEdit] = useState<Partial<Script> | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const load = useCallback(() => { api.listScripts(dest).then(setList).catch((e) => onError(errText(e))); }, [dest, onError]);
  useEffect(load, [load]);
  const run = async (s: Script) => {
    try { await api.runScript(s.id); setNote(`Started ${s.name}.`); } catch (e) { onError(errText(e)); }
  };
  return (
    <div className="rounded-xl border bg-background/40 p-3">
      <div className="flex items-center justify-between">
        <p className="flex items-center gap-2 text-xs font-medium text-muted-foreground"><Terminal className="size-3.5" />Scripts</p>
        <Button size="sm" variant="ghost" onClick={() => setEdit({})}><Plus className="size-4" />Add</Button>
      </div>
      {list.length === 0 && <p className="mt-1 text-xs text-muted-foreground">Save launch commands such as <span className="font-mono">victory.exe play --preload</span> and run them from here.</p>}
      <ul className="mt-1 space-y-1">
        {list.map((s) => (
          <li key={s.id} className="flex items-center gap-2 text-sm">
            <Button size="sm" variant="secondary" onClick={() => run(s)}><Play className="size-3.5" />{s.name}</Button>
            <span className="min-w-0 flex-1 truncate font-mono text-xs text-muted-foreground">{s.command} {s.args}</span>
            <Button size="sm" variant="ghost" onClick={() => setEdit(s)}><Pencil className="size-3.5" /></Button>
            <Button size="sm" variant="ghost" className="text-destructive" onClick={async () => { await api.deleteScript(s.id).catch((e) => onError(errText(e))); load(); }}><Trash2 className="size-3.5" /></Button>
          </li>
        ))}
      </ul>
      {note && <p className="mt-1 text-xs text-emerald-300">{note}</p>}
      <ScriptDialog dest={dest} script={edit} onClose={() => setEdit(null)} onSaved={load} />
    </div>
  );
}

// ---------------- GitHub link ----------------

function LinkDialog({ target, link, onClose, onSaved }: { target: { dest: number; name: string } | null; link: GithubLink | undefined; onClose: () => void; onSaved: () => void }) {
  const [repo, setRepo] = useState("");
  const [pattern, setPattern] = useState("");
  const [auto, setAuto] = useState(true);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => { setRepo(link?.repo ?? ""); setPattern(link?.asset_pattern ?? ""); setAuto(link?.auto ?? true); setErr(null); }, [target, link]);
  if (!target) return null;
  const save = async () => { try { await api.linkGithub(target.dest, target.name, repo, pattern, auto); onSaved(); onClose(); } catch (e) { setErr(errText(e)); } };
  const remove = async () => { try { await api.unlinkGithub(target.dest, target.name); onSaved(); onClose(); } catch (e) { setErr(errText(e)); } };
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Updates for {target.name}</DialogTitle>
          <DialogDescription>Link a public GitHub repository. ModPatcher checks its latest release when it starts and offers to install it as an upgrade.</DialogDescription>
        </DialogHeader>
        <TextField label="Repository (owner/name or URL)" value={repo} onChange={setRepo} />
        <TextField label="File to download (optional): a file name such as victory.exe, or text the zip name contains, e.g. lite" value={pattern} onChange={setPattern} />
        <label className="flex cursor-pointer items-start gap-3 text-sm">
          <input type="checkbox" className="mt-1" checked={auto} onChange={(e) => setAuto(e.target.checked)} />
          <span><span className="font-medium">Update automatically</span><span className="block text-xs text-muted-foreground">Install new releases when ModPatcher starts. The old version is backed up, so you can still roll back.</span></span>
        </label>
        <ErrorBox msg={err} />
        <DialogFooter>
          {link && <Button variant="outline" className="mr-auto text-destructive" onClick={remove}>Unlink</Button>}
          <Button variant="outline" onClick={onClose}>Cancel</Button>
          <Button onClick={save}>Save</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

// ---------------- Installed patches ----------------

function VerifyDialog({ report, title, onClose }: { report: VerifyReport | null; title: string; onClose: () => void }) {
  const bad = report?.items.filter((i) => i.status === "modified" || i.status === "missing") ?? [];
  const tag = (ok: boolean, text: string) => <span className={ok ? "text-emerald-400" : "text-amber-400"}>{text}</span>;
  return (
    <Dialog open={!!report} onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <DialogHeader><DialogTitle>Verify {title}</DialogTitle><DialogDescription>Checks the game folder against what this install wrote.</DialogDescription></DialogHeader>
        {report && <>
          <div className="grid grid-cols-4 gap-2">
            <Stat label="Match" value={report.ok} tone="text-emerald-400" />
            <Stat label="Modified" value={report.modified} tone="text-amber-400" />
            <Stat label="Missing" value={report.missing} tone="text-red-400" />
            <Stat label="Replaced later" value={report.superseded} tone="text-muted-foreground" />
          </div>
          <p className="text-sm text-muted-foreground">
            Records: {report.manifest === "none" ? "no manifest" : tag(report.manifest === "ok", report.manifest === "ok" ? "intact" : "do not match their manifest")} ·{" "}
            Cached source: {report.cache === "none" ? "none" : tag(report.cache === "ok", report.cache === "ok" ? "matches" : report.cache === "missing" ? "missing or unreadable" : `${report.cache_issues.length} file(s) differ`)}
          </p>
          {bad.length > 0 ? (
            <ul className="max-h-40 overflow-auto rounded-lg border bg-background/40 p-2 font-mono text-xs">
              {bad.map((b) => <li key={b.rel_path}><span className={b.status === "missing" ? "text-red-400" : "text-amber-400"}>{b.status}</span> {b.rel_path}</li>)}
            </ul>
          ) : <p className="flex items-center gap-2 text-sm text-emerald-300"><Check className="size-4" />Every file still matches.</p>}
        </>}
        <DialogFooter><Button variant="outline" onClick={onClose}>Close</Button></DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

interface UpdateProps { updates: UpdateStatus[]; links: GithubLink[]; checking: boolean; onCheck: () => void; onLinksChanged: () => void }

function PatchesScreen({ data, refresh, onRepair, updates, links, checking, onCheck, onLinksChanged }: { data: DestinationView[]; refresh: () => void; onRepair: (p: Prefill) => void } & UpdateProps) {
  const [linkTarget, setLinkTarget] = useState<{ dest: number; name: string } | null>(null);
  const [updating, setUpdating] = useState<string | null>(null);
  const [prog, setProg] = useProgress();
  const findLink = (dest: number, name: string) => links.find((l) => l.destination_id === dest && l.patch_name.toLowerCase() === name.toLowerCase());
  const findUpdate = (dest: number, name: string) => updates.find((u) => u.destination_id === dest && u.patch_name.toLowerCase() === name.toLowerCase());
  const applyUpdate = async (dest: number, name: string) => {
    setErr(null); setNote(null); setUpdating(name); setProg(null);
    try {
      const o = await api.applyUpdate(dest, name);
      setNote(o.result === "applied" ? `Updated ${name} (${o.files} files).` : `${name} already matches the latest release.`);
      refresh(); onCheck();
    } catch (e) { setErr(errText(e)); } finally { setUpdating(null); }
  };
  const [verify, setVerify] = useState<{ title: string; report: VerifyReport } | null>(null);
  const [cacheBytes, setCacheBytes] = useState(0);
  const [note, setNote] = useState<string | null>(null);
  const loadCache = useCallback(() => { api.cacheSize().then(setCacheBytes).catch(() => {}); }, []);
  useEffect(loadCache, [loadCache, data]);
  const runVerify = async (i: Install) => {
    try { setVerify({ title: `${i.patch_name} ${i.version}`, report: await api.verify(i.id) }); } catch (e) { setErr(errText(e)); }
  };
  const clear = async () => {
    try {
      const r = await api.clearCache();
      setNote(`Removed ${r.removed} cached source${r.removed === 1 ? "" : "s"} (${fmtBytes(r.bytes)}).`);
      loadCache(); refresh();
    } catch (e) { setErr(errText(e)); }
  };
  const [undo, setUndo] = useState<UndoState | null>(null);
  const [files, setFiles] = useState<{ title: string; list: FileRec[] } | null>(null);
  const [err, setErr] = useState<string | null>(null);

  const start = async (kind: UndoKind, id: string, title: string) => {
    setErr(null);
    try { setUndo({ kind, id, title, plan: await api.planUndo(kind, id) }); } catch (e) { setErr(errText(e)); }
  };
  const view = async (i: Install) => {
    try { setFiles({ title: `${i.patch_name} ${i.version}`, list: await api.installFiles(i.id) }); } catch (e) { setErr(errText(e)); }
  };

  return (
    <div className="space-y-6">
      <PageHeader title="Installed patches" sub="Everything ModPatcher has applied, newest first.">
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          Cached sources: {fmtBytes(cacheBytes)}
          <Button size="sm" variant="outline" onClick={clear}>Clear unused</Button>
          <Button size="sm" variant="outline" disabled={checking || !links.length} onClick={onCheck}>
            <RefreshCw className={`size-3.5 ${checking ? "animate-spin" : ""}`} />Check for updates
          </Button>
        </div>
      </PageHeader>
      {note && <p className="text-sm text-muted-foreground">{note}</p>}
      {updates.filter((u) => u.error).map((u) => <p key={u.destination_id + u.patch_name} className="text-xs text-amber-300">Update check for {u.patch_name} failed: {u.error}</p>)}
      <ErrorBox msg={err} onClose={() => setErr(null)} />
      {updating && <ProgressBlock p={prog} onCancel={() => api.cancel()} />}
      {!data.length && <Empty icon={Layers} title="Nothing installed yet" hint="Install a patch and it will show up here." />}
      {data.map((d) => {
        const visible = d.installs.filter((i) => i.status !== "failed" || i.file_count > 0);
        return (
          <section key={d.id} className="space-y-3">
            <div className="flex items-center justify-between gap-3">
              <div className="flex min-w-0 items-center gap-2 text-sm text-muted-foreground">
                <FolderOpen className="size-4 shrink-0" /><span className="truncate font-mono text-xs">{d.path}</span>
              </div>
              <div className="flex shrink-0 gap-2">
                <Button variant="outline" size="sm" onClick={() => api.openFolder(d.id).catch((e) => setErr(errText(e)))}>
                  <FolderOpen className="size-4" />Open folder
                </Button>
                <Button variant="outline" size="sm" className="border-destructive/40 text-destructive hover:bg-destructive/10"
                  onClick={() => start("restore", String(d.id), "Restore original state")}>
                  <ArchiveRestore className="size-4" />Restore original
                </Button>
              </div>
            </div>
            <ScriptsPanel dest={d.id} onError={setErr} />
            <div className="space-y-2">
              {[...visible].reverse().map((i) => (
                <Card key={i.id} className="flex flex-wrap items-center gap-4 px-5 py-4">
                  <div className="grid size-10 place-items-center rounded-xl bg-primary/15 text-primary"><Package className="size-5" /></div>
                  <div className="min-w-0 flex-1">
                    <p className="truncate font-medium">{i.patch_name} <span className="font-normal text-muted-foreground">{i.version}</span></p>
                    <p className="text-xs text-muted-foreground">{fmtDate(i.installed_at)} · {i.file_count} files</p>
                  </div>
                  <StatusBadge s={i.status} />
                  <div className="flex gap-1">
                    <Button size="sm" variant="ghost" onClick={() => view(i)}><FileText className="size-4" />Files</Button>
                    {i.status === "applied" && <>
                      {(() => {
                        const u = findUpdate(d.id, i.patch_name);
                        const latest = [...d.installs].reverse().find((x) => x.status === "applied" && x.patch_name.toLowerCase() === i.patch_name.toLowerCase());
                        return u?.available && latest?.id === i.id ? (
                          <Button size="sm" disabled={!!updating} onClick={() => applyUpdate(d.id, i.patch_name)}><ArrowUpCircle className="size-4" />Update to {u.latest_version}</Button>
                        ) : null;
                      })()}
                      <Button size="sm" variant="ghost" title={findLink(d.id, i.patch_name)?.repo ?? "Link a GitHub repository for updates"}
                        className={findLink(d.id, i.patch_name) ? "text-primary" : ""} onClick={() => setLinkTarget({ dest: d.id, name: i.patch_name })}><GitBranch className="size-4" /></Button>
                      <Button size="sm" variant="ghost" onClick={() => runVerify(i)}><ShieldCheck className="size-4" />Verify</Button>
                      {i.cache_file && <Button size="sm" variant="ghost" title="Reinstall from the cached source" onClick={() => onRepair({ source: i.cache_file!, dest: d.path, name: i.patch_name, version: i.version })}><Wrench className="size-4" />Repair</Button>}
                      <Button size="sm" variant="ghost" onClick={() => start("rollback", i.id, `Roll back to ${i.patch_name} ${i.version}`)}><Rewind className="size-4" />Roll back to here</Button>
                      <Button size="sm" variant="ghost" className="text-destructive hover:bg-destructive/10 hover:text-destructive" onClick={() => start("uninstall", i.id, `Uninstall ${i.patch_name} ${i.version}`)}><Trash2 className="size-4" />Uninstall</Button>
                    </>}
                  </div>
                </Card>
              ))}
            </div>
          </section>
        );
      })}
      <LinkDialog target={linkTarget} link={linkTarget ? findLink(linkTarget.dest, linkTarget.name) : undefined} onClose={() => setLinkTarget(null)} onSaved={() => { onLinksChanged(); onCheck(); }} />
      <UndoDialog undo={undo} onClose={() => setUndo(null)} onDone={refresh} />
      <VerifyDialog report={verify?.report ?? null} title={verify?.title ?? ""} onClose={() => setVerify(null)} />
      <Dialog open={!!files} onOpenChange={(o) => !o && setFiles(null)}>
        <DialogContent className="max-w-2xl">
          <DialogHeader><DialogTitle>{files?.title}</DialogTitle><DialogDescription>{files?.list.length} files written by this install.</DialogDescription></DialogHeader>
          <ul className="max-h-80 space-y-0.5 overflow-auto font-mono text-xs">
            {files?.list.map((f) => (
              <li key={f.rel_path} className="flex items-center gap-2">
                <span className={`w-16 shrink-0 ${f.existed_before ? "text-amber-400" : "text-emerald-400"}`}>{f.existed_before ? "overwrote" : "added"}</span>
                <span className="truncate">{f.rel_path}</span><span className="ml-auto shrink-0 text-muted-foreground">{fmtBytes(f.size_after)}</span>
              </li>
            ))}
          </ul>
        </DialogContent>
      </Dialog>
    </div>
  );
}

// ---------------- History ----------------

function HistoryScreen({ data }: { data: DestinationView[] }) {
  const [sel, setSel] = useState<number | null>(null);
  const d = data.find((x) => x.id === sel) ?? data[0];
  if (!d) return (<><PageHeader title="History" sub="A timeline of every install and rollback." /><Empty icon={HistoryIcon} title="No history yet" hint="Installs and rollbacks will appear here." /></>);
  type Ev = { at: number; text: string; id: string; key: string; kind: "install" | "undo" | "fail" };
  const events: Ev[] = d.installs
    .filter((i) => i.status !== "failed" || i.file_count > 0)
    .flatMap((i): Ev[] => {
      const ev: Ev[] = [{ at: i.installed_at, text: `Installed ${i.patch_name} ${i.version}`, id: i.id, key: i.id + "i", kind: "install" }];
      if (i.status === "rolled_back") ev.push({ at: i.updated_at, text: `Rolled back ${i.patch_name} ${i.version}`, id: i.id, key: i.id + "u", kind: "undo" });
      if (i.status === "uninstalled") ev.push({ at: i.updated_at, text: `Uninstalled ${i.patch_name} ${i.version}`, id: i.id, key: i.id + "u", kind: "undo" });
      if (i.status === "failed") ev.push({ at: i.updated_at, text: `Failed and was undone: ${i.patch_name} ${i.version}`, id: i.id, key: i.id + "u", kind: "fail" });
      return ev;
    })
    .sort((a, b) => b.at - a.at);
  const dot = { install: "bg-emerald-500/20 text-emerald-400", undo: "bg-amber-500/20 text-amber-400", fail: "bg-red-500/20 text-red-400" };
  return (
    <div className="space-y-4">
      <PageHeader title="History" sub="A timeline of every install and rollback.">
        <select className="h-9 max-w-xs rounded-lg border bg-card px-3 text-sm" value={d.id} onChange={(e) => setSel(Number(e.target.value))}>
          {data.map((x) => <option key={x.id} value={x.id}>{x.path}</option>)}
        </select>
      </PageHeader>
      <Card className="p-6">
        <ol className="relative space-y-6 before:absolute before:bottom-2 before:left-4 before:top-2 before:w-px before:bg-border">
          {events.map((e) => (
            <li key={e.key} className="relative flex gap-4">
              <span className={`z-10 grid size-8 shrink-0 place-items-center rounded-full ${dot[e.kind]}`}>
                {e.kind === "install" ? <Plus className="size-4" /> : e.kind === "undo" ? <Undo2 className="size-4" /> : <X className="size-4" />}
              </span>
              <div className="min-w-0 pt-0.5">
                <p className="text-sm font-medium">{e.text}</p>
                <p className="text-xs text-muted-foreground">{fmtDate(e.at)} · <span className="font-mono">{e.id}</span></p>
              </div>
            </li>
          ))}
        </ol>
      </Card>
    </div>
  );
}

// ---------------- ModPatcher self-update ----------------

/** Checks the latest ModPatcher release on GitHub. Installing restarts the app, so it waits for a click. */
function AppUpdateBanner({ nonce, onStatus }: { nonce: number; onStatus: (s: string) => void }) {
  const [update, setUpdate] = useState<Update | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  // Runs on start (nonce 0) and again whenever "Check for updates" is clicked.
  useEffect(() => {
    onStatus("Checking for updates…");
    checkAppUpdate()
      .then((u) => { setUpdate(u); onStatus(u ? `Version ${u.version} is available.` : "You are up to date."); })
      .catch((e) => onStatus(`Update check failed: ${errText(e)}`));
  }, [nonce]); // eslint-disable-line react-hooks/exhaustive-deps
  if (!update && !err) return null;
  const go = async () => {
    setBusy(true); setErr(null);
    try { await update!.downloadAndInstall(); await relaunch(); } catch (e) { setErr(`Could not update ModPatcher: ${errText(e)}. Download the latest installer from GitHub instead.`); setBusy(false); }
  };
  return (
    <>
      {update && (
        <div className="flex items-center justify-between gap-3 rounded-xl border border-primary/40 bg-primary/10 p-3 text-sm">
          <span><span className="font-medium">ModPatcher {update.version} is available.</span> Finish any running install first; the app restarts to update.</span>
          <Button size="sm" disabled={busy} onClick={go}><ArrowUpCircle className="size-4" />{busy ? "Updating…" : "Update and restart"}</Button>
        </div>
      )}
      <ErrorBox msg={err} onClose={() => setErr(null)} />
    </>
  );
}

// ---------------- Shell ----------------

export default function App() {
  const [screen, setScreen] = useState<Screen>("install");
  const [data, setData] = useState<DestinationView[]>([]);
  const [err, setErr] = useState<string | null>(null);
  const [prefill, setPrefill] = useState<Prefill | null>(null);
  const [appVersion, setAppVersion] = useState("");
  const [updateNonce, setUpdateNonce] = useState(0);
  const [updateStatus, setUpdateStatus] = useState("");
  useEffect(() => { getVersion().then(setAppVersion).catch(() => {}); }, []);
  const refresh = useCallback(() => { api.listInstalled().then(setData).catch((e) => setErr(errText(e))); }, []);
  useEffect(refresh, [refresh]);
  const [updates, setUpdates] = useState<UpdateStatus[]>([]);
  const [links, setLinks] = useState<GithubLink[]>([]);
  const [checking, setChecking] = useState(false);
  const loadLinks = useCallback(() => { api.listLinks().then(setLinks).catch(() => {}); }, []);
  const check = useCallback(async () => {
    setChecking(true);
    try { setUpdates(await api.checkUpdates()); } catch (e) { setErr(errText(e)); } finally { setChecking(false); }
  }, []);
  const [autoMsg, setAutoMsg] = useState<string | null>(null);
  // On start: look for new releases and install those linked with "update automatically".
  useEffect(() => {
    (async () => {
      loadLinks();
      setChecking(true);
      let found: UpdateStatus[] = [];
      try { found = await api.checkUpdates(); setUpdates(found); } catch (e) { setErr(errText(e)); } finally { setChecking(false); }
      const links = await api.listLinks().catch(() => [] as GithubLink[]);
      for (const u of found.filter((x) => x.available)) {
        if (!links.some((l) => l.auto && l.destination_id === u.destination_id && l.patch_name.toLowerCase() === u.patch_name.toLowerCase())) continue;
        setAutoMsg(`Updating ${u.patch_name} to ${u.latest_version}…`);
        try {
          await api.applyUpdate(u.destination_id, u.patch_name);
          setAutoMsg(`Updated ${u.patch_name} to ${u.latest_version}.`);
        } catch (e) { setAutoMsg(null); setErr(`Automatic update of ${u.patch_name} failed: ${errText(e)}`); }
      }
      refresh();
      api.checkUpdates().then(setUpdates).catch(() => {});
    })();
  }, [loadLinks, refresh]);
  const pending = updates.filter((u) => u.available).length;

  const applied = data.reduce((n, d) => n + d.installs.filter((i) => i.status === "applied").length, 0);
  const tabs: [Screen, string, typeof Package][] = [["install", "Install", Download], ["patches", "Installed patches", Layers], ["history", "History", HistoryIcon]];
  return (
    <div className="flex min-h-screen">
      <aside className="sticky top-0 flex h-screen w-60 shrink-0 flex-col border-r bg-sidebar/80 p-4 backdrop-blur">
        <div className="mb-8 flex items-center gap-3 px-2 pt-2">
          <div className="grid size-9 place-items-center rounded-xl bg-gradient-to-br from-indigo-400 to-violet-600 text-white shadow-lg shadow-indigo-500/30"><Package className="size-5" /></div>
          <span className="text-lg font-semibold tracking-tight">ModPatcher</span>
        </div>
        <nav className="space-y-1">
          {tabs.map(([k, label, Icon]) => (
            <button key={k} onClick={() => { if (k === "install") setPrefill(null); setScreen(k); refresh(); }}
              className={`flex w-full items-center gap-3 rounded-lg px-3 py-2.5 text-sm font-medium transition ${screen === k ? "bg-sidebar-accent text-foreground" : "text-muted-foreground hover:bg-sidebar-accent/50 hover:text-foreground"}`}>
              <Icon className={`size-4 ${screen === k ? "text-primary" : ""}`} />{label}
              {k === "patches" && pending > 0 && <span title="Updates available" className="ml-auto rounded-full bg-amber-500/20 px-2 py-0.5 text-xs text-amber-300">{pending} new</span>}
              {k === "patches" && pending === 0 && applied > 0 && <span className="ml-auto rounded-full bg-primary/20 px-2 py-0.5 text-xs text-primary">{applied}</span>}
            </button>
          ))}
        </nav>
        <div className="mt-auto space-y-1 px-2 text-xs text-muted-foreground">
          <p>Backed up. Reversible.</p>
          <p className="font-medium text-foreground">ModPatcher {appVersion ? `v${appVersion}` : ""}</p>
          <p title={updateStatus}>{updateStatus}</p>
          <button className="text-primary hover:underline" onClick={() => setUpdateNonce((n) => n + 1)}>Check for updates</button>
        </div>
      </aside>
      <main className="min-w-0 flex-1 overflow-auto p-8">
        <div className="mx-auto max-w-3xl space-y-4">
          <ErrorBox msg={err} onClose={() => setErr(null)} />
          <AppUpdateBanner nonce={updateNonce} onStatus={setUpdateStatus} />
          {autoMsg && <div className="rounded-xl border border-primary/40 bg-primary/10 p-3 text-sm">{autoMsg}</div>}
          {screen === "install" && <InstallScreen key={prefill?.source ?? "new"} onDone={refresh} prefill={prefill} />}
          {screen === "patches" && <PatchesScreen data={data} refresh={refresh} onRepair={(p) => { setPrefill(p); setScreen("install"); }} updates={updates} links={links} checking={checking} onCheck={check} onLinksChanged={loadLinks} />}
          {screen === "history" && <HistoryScreen data={data} />}
        </div>
      </main>
    </div>
  );
}
