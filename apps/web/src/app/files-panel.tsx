"use client";

import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { isTextTargetName, locatorLabel, textPending, textStatusLabel, setFileDropHandler, uploadGate, authorName, formatSize, formatWhen, isPreviewName, isTextName, replaceUrl, sendRaw, tooLarge, typeLabel, uploadUrl, previewNext, previewStart } from "../lib/files.mjs";
import VersionTimeline from "./version-timeline";

type Names = { actor_email?: string | null; agent_name?: string | null };
type Summary = Names & { id: string; name: string; current_version_id: string; byte_size: number; kind?: "text" | "binary"; content_type?: string; updated_at?: string; actor_id?: string; agent_id?: string | null };
type Version = Names & { file_id: string; name: string; version_id: string; revision: number; content: string; sha256: string; actor_id: string; agent_id?: string | null; created_by: string; created_at: string; current_version_id: string; operation: string; kind?: "text" | "binary"; byte_size?: number };
type HistoryItem = Names & { id: string; revision: number; actor_id: string; agent_id?: string | null; created_at: string; operation: string; sha256?: string; byte_size?: number; restored_from?: string | null };
type Pending = { url: string; method: string; body: string };
type RawPending = { url: string; method: string; bytes: ArrayBuffer; name: string };
const limit = 4194304;
const defaultFileLimit = 25 * 1024 * 1024;
const middle = (name: string) => (name.length > 48 ? `${name.slice(0, 30)}…${name.slice(-15)}` : name);
const size = formatSize;
const shortHash = (h?: string) => (h ? `${h.slice(0, 8)}…${h.slice(-4)}` : "");
const author = authorName;
// One shared minute clock, so "3 min ago" keeps moving while the panel stays open.
const clock = { now: Date.now(), subscribers: new Set<() => void>(), timer: undefined as ReturnType<typeof setInterval> | undefined };
function subscribeClock(notify: () => void) {
  clock.subscribers.add(notify);
  if (clock.subscribers.size === 1) {
    clock.now = Date.now();
    clock.timer = setInterval(() => { clock.now = Date.now(); clock.subscribers.forEach((f) => f()); }, 30_000);
  }
  return () => { clock.subscribers.delete(notify); if (clock.subscribers.size === 0) clearInterval(clock.timer); };
}
const readClock = () => clock.now;
function When({ at }: { at: string }) {
  const now = useSyncExternalStore(subscribeClock, readClock, readClock);
  return <time dateTime={at} title={new Date(at).toLocaleString()}>{formatWhen(at, now)}</time>;
}
const isBinary = (f: { kind?: string; name: string }) => (f.kind ? f.kind === "binary" : !isTextName(f.name));
const extension = (name: string) => { const dot = name.lastIndexOf("."); return dot > 0 && dot < name.length - 1 ? name.slice(dot + 1, dot + 5).toUpperCase() : "FILE"; };

// The server sends an image only when its bytes are PNG, JPEG or WebP; the
// state rules (size thresholds, 415 vs other failures) are in lib/files.mjs.
type PreviewState = "show" | "ask" | "checking" | "unsupported" | "failed";

function ImagePreview({ src, name, size, small }: { src: string; name: string; size?: number; small?: boolean }) {
  const [state, setState] = useState<PreviewState>(() => previewStart(size, small) as PreviewState);
  const move = (event: { type: string; status?: number }) => setState((s) => previewNext(s, event) as PreviewState);
  const [attempt, setAttempt] = useState(0);
  // An <img> error does not say why: ask the route whether it refused the bytes
  // (415) or the request failed, which is worth another try.
  async function explain() {
    move({ type: "error" });
    try {
      const response = await fetch(src, { method: "HEAD", cache: "no-store" });
      move({ type: "explained", status: response.status });
    } catch {
      move({ type: "unreachable" });
    }
  }
  if (small) {
    if (state !== "show") return null;
    // eslint-disable-next-line @next/next/no-img-element -- private bytes behind the session; Next's image optimizer must not fetch or cache them
    return <img className="version-thumb" src={src} alt="" loading="lazy" decoding="async" onError={() => move({ type: "unreachable" })} />;
  }
  if (state === "ask") return <p className="preview-failed"><button className="secondary-button" type="button" onClick={() => move({ type: "show" })}>Show preview ({formatSize(size ?? 0)})</button></p>;
  if (state === "checking") return null;
  if (state === "unsupported") return <p className="preview-failed" role="note">No preview: the saved bytes are not a PNG, JPEG or WebP image. Download it to view.</p>;
  if (state === "failed") return <p className="preview-failed" role="status">The preview could not load. <button className="link-button" type="button" onClick={() => { setAttempt((a) => a + 1); move({ type: "retry" }); }}>Try again</button></p>;
  // eslint-disable-next-line @next/next/no-img-element -- private bytes behind the session; Next's image optimizer must not fetch or cache them
  return <img key={attempt} className="file-image-preview" src={src} alt={name} loading="lazy" decoding="async" onError={explain} />;
}

function TypeBadge({ name }: { name: string }) {
  return <span className={`type-badge${isTextName(name) ? " is-text" : ""}`} aria-hidden="true">{extension(name)}</span>;
}

// fetch has no upload progress; XHR does. Returns a Response so sendRaw stays testable.
function progressFetch(onProgress: (fraction: number) => void) {
  return (url: string, init: { method: string; headers: Record<string, string>; body: BodyInit }) => new Promise<Response>((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open(init.method, url);
    for (const [k, v] of Object.entries(init.headers)) xhr.setRequestHeader(k, v);
    xhr.upload.onprogress = (e) => { if (e.lengthComputable) onProgress(e.loaded / e.total); };
    xhr.onload = () => resolve(new Response(xhr.responseText, { status: xhr.status }));
    xhr.onerror = () => reject(new TypeError("network"));
    xhr.send(init.body as XMLHttpRequestBodyInit);
  });
}
const unsavedEditors = new Set<symbol>();

export function confirmFileNavigation() {
  return unsavedEditors.size === 0 || window.confirm("You have unsaved text, an unconfirmed save or an upload that has not started yet. Leave and discard it?");
}

function useDraftGuard(unsaved: boolean) {
  const id = useRef(Symbol("draft"));
  useEffect(() => {
    if (!unsaved) return;
    const token = id.current;
    unsavedEditors.add(token);
    const warn = (event: BeforeUnloadEvent) => { event.preventDefault(); };
    window.addEventListener("beforeunload", warn);
    return () => { unsavedEditors.delete(token); window.removeEventListener("beforeunload", warn); };
  }, [unsaved]);
}
const messages: Record<string, string> = {
  version_conflict: "Another version was saved first. Your draft is kept. Compare with the latest version before saving again.",
  request_conflict: "This request ID was already used with different content. Refresh before trying again.",
  invalid_filename: "Choose a .txt or .md name without slashes or control characters (up to 255 characters).",
  file_too_large: "The UTF-8 content must be at most 4 MiB.",
  invalid_text: "This file contains a NUL character, which is not supported.",
  read_only: "You no longer have permission to edit this space.",
  not_found: "This file or space is unavailable to your account.",
  unauthenticated: "Your session ended. Sign in again. Your draft is still here.",
};

async function send(pending: Pending): Promise<{ value?: Version; error?: string; ambiguous: boolean }> {
  try {
    const response = await fetch(pending.url, { method: pending.method, headers: { "content-type": "application/json" }, body: pending.body });
    const body = await response.json().catch(() => null);
    if (response.ok && body?.version_id) return { value: body, ambiguous: false };
    const ambiguous = response.status >= 500 || response.ok;
    return { error: ambiguous ? "Save was not confirmed. Retry the same request to find out whether it committed." : messages[body?.error] ?? "The request was rejected. Your text has been kept.", ambiguous };
  } catch {
    return { error: "Connection lost. Save may have committed. Retry the same request; it will not create another version.", ambiguous: true };
  }
}

function FileEditor({ endpoint, file, writable, onSaved }: { endpoint: string; file: Summary; writable: boolean; onSaved: () => void }) {
  const [current, setCurrent] = useState<Version | null>(null);
  const [draft, setDraft] = useState("");
  const [preview, setPreview] = useState<Version | null>(null);
  const [history, setHistory] = useState<HistoryItem[]>([]);
  const [before, setBefore] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [pending, setPending] = useState<Pending | null>(null);
  const [refresh, setRefresh] = useState(0);
  const fileUrl = `${endpoint}/${file.id}`;
  const dirty = current !== null && draft !== current.content;
  useDraftGuard(dirty || pending !== null);

  useEffect(() => {
    const controller = new AbortController();
    fetch(fileUrl, { cache: "no-store", signal: controller.signal }).then(async (r) => {
      const body = await r.json().catch(() => null);
      if (controller.signal.aborted) return;
      if (!r.ok || !body?.version_id) { setError(messages[body?.error] ?? "File could not be loaded."); return; }
      setCurrent(body); setDraft(body.content);
    }).catch(() => { if (!controller.signal.aborted) setError("File could not be loaded."); });
    return () => controller.abort();
  }, [fileUrl]);

  useEffect(() => {
    const controller = new AbortController();
    fetch(`${fileUrl}/versions`, { cache: "no-store", signal: controller.signal }).then(async (r) => {
      const body = await r.json().catch(() => null);
      if (controller.signal.aborted) return;
      if (r.ok && Array.isArray(body?.versions)) { setHistory(body.versions); setBefore(body.next_before); }
      else setError("Version history could not be loaded.");
    }).catch(() => { if (!controller.signal.aborted) setError("Version history could not be loaded."); });
    return () => controller.abort();
  }, [fileUrl, refresh]);

  async function save(source?: string) {
    if (!current) return;
    if (!pending && !source && new TextEncoder().encode(draft).length > limit) { setError(messages.file_too_large); return; }
    const request = pending ?? { url: source ? `${fileUrl}/restore` : fileUrl, method: source ? "POST" : "PUT", body: JSON.stringify({ request_id: crypto.randomUUID(), base_version_id: current.version_id, ...(source ? { source_version_id: source } : { content: draft }) }) };
    setBusy(true); setError(null); setPending(request);
    const result = await send(request);
    if (!result.ambiguous) setPending(null);
    if (result.value) { setCurrent(result.value); setDraft(result.value.content); setPreview(null); setRefresh((n) => n + 1); onSaved(); }
    else setError(result.error ?? "Save failed.");
    setBusy(false);
  }

  async function inspect(id?: string) {
    setBusy(true); setError(null);
    try {
      const r = await fetch(id ? `${fileUrl}/versions/${id}` : fileUrl, { cache: "no-store" });
      const body = await r.json().catch(() => null);
      if (r.ok && body?.version_id) setPreview(body);
      else setError(messages[body?.error] ?? "Version could not be loaded.");
    } catch { setError("Version could not be loaded. Your draft is kept."); }
    finally { setBusy(false); }
  }

  async function older() {
    setBusy(true);
    try {
      const r = await fetch(`${fileUrl}/versions?before=${before}`, { cache: "no-store" });
      const body = await r.json().catch(() => null);
      if (r.ok && Array.isArray(body?.versions)) { setHistory((items) => [...items, ...body.versions]); setBefore(body.next_before); }
      else setError("Older versions could not be loaded.");
    } catch { setError("Older versions could not be loaded."); }
    finally { setBusy(false); }
  }

  return <section className="file-editor" aria-label={`Edit ${file.name}`}>
    <h3 className="file-title">{file.name}</h3>
    <p>Keep or copy unsaved text before switching files or spaces.</p>
    {error && <p role="alert" className="auth-error">{error}</p>}
    {!current ? <p>Loading file…</p> : <>
      <p className="auth-hint">v{current.revision}{history.length > 0 && ` of ${history[0].revision}`} · <When at={current.created_at} /> · {current.operation} by {author(current)}</p>
      {current.version_id !== current.current_version_id && <p role="status">This saved result is an older version. Compare with the latest version before editing.</p>}
      <label>Text<textarea className="file-text" value={draft} readOnly={!writable || pending !== null} disabled={busy} onChange={(e) => setDraft(e.target.value)} spellCheck={false} /></label>
      <p className="auth-hint">{new TextEncoder().encode(draft).length.toLocaleString()} / 4,194,304 UTF-8 bytes · {dirty ? "Unsaved draft" : "Saved version"}</p>
      <div className="auth-actions">
        {writable && <button className="primary-button" type="button" disabled={busy || (!dirty && !pending)} onClick={() => save()}>{busy ? "Working…" : pending ? "Retry same save" : "Save new version"}</button>}
        <button className="secondary-button" type="button" disabled={busy} onClick={() => inspect()}>Compare with latest</button>
        <a className="secondary-button" href={`${fileUrl}/versions/${current.version_id}/download`}>Download saved version</a>
      </div>
      <details><summary>Review saved text and provenance</summary><pre className="file-preview">{current.content}</pre><p className="file-metadata">Creator: {current.created_by}<br />Version author: {author(current)} ({current.agent_id ? `key ${current.agent_id}` : current.actor_id})<br />SHA-256: {current.sha256}</p></details>
      {preview && <div className="file-comparison">
        <h4>Compare version {preview.revision} with your draft</h4>
        <div className="file-compare-grid"><div><strong>Stored version</strong><pre className="file-preview">{preview.content}</pre></div><div><strong>Your draft</strong><pre className="file-preview">{draft}</pre></div></div>
        {writable && <div className="auth-actions">
          <button className="secondary-button" type="button" disabled={busy || !!pending || preview.version_id !== preview.current_version_id} onClick={() => { setCurrent(preview); setPreview(null); }}>Use this base, keep my draft</button>
          <button className="secondary-button" type="button" disabled={busy || !!pending || dirty || preview.version_id === current.version_id} onClick={() => save(preview.version_id)}>Restore this text as a new version</button>
        </div>}
        {dirty && <p>Save your draft before restoring another version.</p>}
      </div>}
      <VersionTimeline fileUrl={fileUrl} items={history} hasOlder={before !== null} authorOf={(v) => author(v as unknown as HistoryItem)} currentVersionId={current.current_version_id}
        canRestore={writable && !busy && !pending && !dirty}
        restoreBlockedReason={!writable ? "You have read-only access to this project." : dirty ? "Save your draft before restoring another version." : pending ? "Finish the pending save first." : null}
        onRestore={(id) => save(id)} />
      <h4>Version history</h4>
      <ol className="file-history">{history.map((v) => <li key={v.id}><button type="button" className="secondary-button" disabled={busy} onClick={() => inspect(v.id)}>Version {v.revision} · {v.operation}</button><small><When at={v.created_at} /> · by {author(v)}</small></li>)}</ol>
      {before !== null && <button className="secondary-button" type="button" disabled={busy} onClick={older}>Older versions</button>}
    </>}
  </section>;
}

type TextState = { status: string; detail?: string | null; coverage?: Record<string, unknown> };

// Text status of a PDF/XLSX version, with "Extract text" for writers when
// there is none yet or it failed. Polls while the job is queued or running.
function TextStatus({ versionUrl, writable }: { versionUrl: string; writable: boolean }) {
  const [state, setState] = useState<TextState | null>(null);
  const [checks, setChecks] = useState(0);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    const controller = new AbortController();
    fetch(`${versionUrl}/text?limit=1`, { cache: "no-store", signal: controller.signal }).then(async (r) => {
      const body = await r.json().catch(() => null);
      if (controller.signal.aborted) return;
      if (r.ok && body?.status) setState(body); else setProblem("Text status could not be loaded.");
    }).catch(() => { if (!controller.signal.aborted) setProblem("Text status could not be loaded."); });
    return () => controller.abort();
  }, [versionUrl, checks]);
  useEffect(() => {
    if (!state || !textPending(state.status) || checks >= 40) return;
    const timer = setTimeout(() => setChecks((n) => n + 1), 3000);
    return () => clearTimeout(timer);
  }, [state, checks]);
  async function extract() {
    setBusy(true); setProblem(null);
    try {
      const r = await fetch(`${versionUrl}/extract`, { method: "POST" });
      if (!r.ok) setProblem(r.status === 403 ? "Only editors can start text extraction." : "Text extraction could not start.");
      setChecks(0);
      setState(null);
      setTimeout(() => setChecks((n) => n + 1), 300);
    } catch { setProblem("Text extraction could not start."); }
    finally { setBusy(false); }
  }
  if (problem) return <p className="text-status" role="status">{problem}</p>;
  if (!state) return <p className="text-status" aria-busy="true">Checking text…</p>;
  const canExtract = writable && (state.status === "not_requested" || state.status === "failed");
  return <p className="text-status" role="status">{textStatusLabel(state)}{canExtract && <> <button className="link-button" type="button" disabled={busy} onClick={extract}>Extract text</button></>}</p>;
}

type Hit = { file_id: string; name: string; version_id: string; locator: { page?: number; sheet?: string; rows?: number[] }; snippet: string };

// Searches inside the text of PDF and XLSX files (current versions) with the
// words typed in the file search box; the box itself filters by name.
function TextSearch({ endpoint, query, onOpen }: { endpoint: string; query: string; onOpen: (hit: Hit) => void }) {
  const [result, setResult] = useState<{ q: string; hits: Hit[] } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const q = query.trim().slice(0, 200);
  async function search() {
    if (!q) return;
    setProblem(null); setBusy(true);
    try {
      const r = await fetch(`${endpoint}/search?q=${encodeURIComponent(q)}`, { cache: "no-store" });
      const body = await r.json().catch(() => null);
      if (r.ok && Array.isArray(body?.hits)) setResult({ q, hits: body.hits }); else setProblem("Search failed. Try other words.");
    } catch { setProblem("Search failed. Try again."); }
    finally { setBusy(false); }
  }
  if (!q) return null;
  const shown = result && result.q === q ? result.hits : null;
  return <div className="text-search">
    <button className="link-button" type="button" disabled={busy} onClick={search}>{busy ? "Searching…" : `Search inside PDF and XLSX text for “${q}”`}</button>
    {problem && <p role="alert" className="auth-error">{problem}</p>}
    {shown && (shown.length === 0 ? <p className="empty-line">No PDF or XLSX text matches.</p> : <ul className="text-hits" aria-label="Matches inside PDF and XLSX files">{shown.map((h, i) => <li key={`${h.version_id}-${i}`}>
      <button className="link-button" type="button" onClick={() => onOpen(h)}>{h.name}</button> <small>{locatorLabel(h.locator)}</small>
      <p className="text-snippet">{h.snippet}</p></li>)}</ul>)}
  </div>;
}

function BinaryFile({ endpoint, file, writable, fileLimit, onSaved }: { endpoint: string; file: Summary; writable: boolean; fileLimit: number; onSaved: () => void }) {
  const [current, setCurrent] = useState<Version | null>(null);
  const [history, setHistory] = useState<HistoryItem[]>([]);
  const [before, setBefore] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<number | null>(null);
  const [pending, setPending] = useState<RawPending | null>(null);
  const [pendingRestore, setPendingRestore] = useState<Pending | null>(null);
  const [refresh, setRefresh] = useState(0);
  const chooser = useRef<HTMLInputElement>(null);
  const fileUrl = `${endpoint}/${file.id}`;
  useDraftGuard(pending !== null || pendingRestore !== null || progress !== null);

  useEffect(() => {
    const controller = new AbortController();
    Promise.all([fetch(fileUrl, { cache: "no-store", signal: controller.signal }), fetch(`${fileUrl}/versions`, { cache: "no-store", signal: controller.signal })]).then(async ([r, h]) => {
      const body = await r.json().catch(() => null);
      const versions = await h.json().catch(() => null);
      if (controller.signal.aborted) return;
      if (!r.ok || !body?.version_id) { setError(messages[body?.error] ?? "File could not be loaded."); return; }
      setCurrent(body);
      if (h.ok && Array.isArray(versions?.versions)) { setHistory(versions.versions); setBefore(versions.next_before); }
      else setError("Version history could not be loaded.");
    }).catch(() => { if (!controller.signal.aborted) setError("File could not be loaded."); });
    return () => controller.abort();
  }, [fileUrl, refresh]);

  async function run(request: RawPending) {
    setBusy(true); setError(null); setPending(request); setProgress(0);
    const result = await sendRaw(progressFetch(setProgress), request.url, request.method, request.bytes);
    if (!result.ambiguous) setPending(null);
    if (result.value) { setCurrent(result.value); setRefresh((n) => n + 1); onSaved(); }
    else {
      setError(result.error ?? "Upload failed.");
      // A conflict means the head moved: load it so the next upload goes on top of it.
      if (!result.ambiguous) setRefresh((n) => n + 1);
    }
    setBusy(false); setProgress(null);
    if (chooser.current) chooser.current.value = "";
  }

  async function uploadVersion(chosen?: File) {
    if (!chosen || !current) return;
    const big = tooLarge(chosen, fileLimit);
    if (big) { setError(big); return; }
    run({ url: replaceUrl(endpoint, file.id, current.current_version_id, crypto.randomUUID()), method: "PUT", bytes: await chosen.arrayBuffer(), name: chosen.name });
  }

  async function restore(source?: string) {
    if (!current) return;
    const request = pendingRestore ?? { url: `${fileUrl}/restore`, method: "POST", body: JSON.stringify({ request_id: crypto.randomUUID(), base_version_id: current.current_version_id, source_version_id: source }) };
    setBusy(true); setError(null); setPendingRestore(request);
    const result = await send(request);
    if (!result.ambiguous) setPendingRestore(null);
    if (result.value) { setCurrent(result.value); setRefresh((n) => n + 1); onSaved(); }
    else { setError(result.error ?? "Restore failed."); if (!result.ambiguous) setRefresh((n) => n + 1); }
    setBusy(false);
  }

  async function older() {
    setBusy(true);
    try {
      const r = await fetch(`${fileUrl}/versions?before=${before}`, { cache: "no-store" });
      const body = await r.json().catch(() => null);
      if (r.ok && Array.isArray(body?.versions)) { setHistory((items) => [...items, ...body.versions]); setBefore(body.next_before); }
      else setError("Older versions could not be loaded.");
    } catch { setError("Older versions could not be loaded."); }
    finally { setBusy(false); }
  }

  return <section className="file-editor binary-file" aria-label={`File ${file.name}`}>
    <div className="binary-head">
      <TypeBadge name={file.name} />
      <div><h3 className="file-title">{file.name}</h3>
        {current && <p className="file-metadata">{typeLabel(file.name)} · {size(current.byte_size ?? file.byte_size)} · v{current.revision}{history.length > 0 && ` of ${history[0].revision}`} · SHA-256 <code title={current.sha256}>{shortHash(current.sha256)}</code></p>}</div>
    </div>
    <p className="not-indexed" role="note">{isTextTargetName(file.name)
      ? "AIDrive extracts the text of PDF and XLSX files for search and for assistants (read_file text=true). It is not shown here; download the file to view it."
      : isPreviewName(file.name)
        ? "Not indexed for search: text in this image is not searchable in AIDrive. A valid PNG, JPEG or WebP image shows a preview here; download it for the original file."
        : "Not indexed for search: AIDrive extracts text from PDF and XLSX files only. Download it to view: AIDrive previews only PNG, JPEG and WebP images."}</p>
    {error && <p role="alert" className="auth-error">{error}</p>}
    {!current ? (error ? null : <p>Loading file…</p>) : <>
      <div className="auth-actions">
        <a className="primary-button" href={`${fileUrl}/versions/${current.current_version_id}/download`} download>Download</a>
        {writable && <label className={`secondary-button file-pick${busy ? " is-disabled" : ""}`}>{pending ? "Choose the file again to retry" : "Upload new version"}<input ref={chooser} type="file" hidden disabled={busy} onChange={(e) => uploadVersion(e.target.files?.[0])} /></label>}
        {pending && !busy && <button className="secondary-button" type="button" onClick={() => run(pending)}>Retry same upload</button>}
        {pendingRestore && !busy && <button className="secondary-button" type="button" onClick={() => restore()}>Retry same restore</button>}
      </div>
      {isTextTargetName(file.name) && <TextStatus key={current.current_version_id} versionUrl={`${fileUrl}/versions/${current.current_version_id}`} writable={writable} />}
      {isPreviewName(file.name) && <ImagePreview key={current.current_version_id} src={`${fileUrl}/versions/${current.current_version_id}/preview`} name={file.name} size={current.byte_size ?? file.byte_size} />}
      {progress !== null && <div className="upload-progress" role="progressbar" aria-label={`Uploading ${pending?.name ?? "file"}`} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(progress * 100)}><span style={{ width: `${Math.round(progress * 100)}%` }} /></div>}
      <h4>Versions</h4>
      <ol className="file-history version-list">{history.map((v) => <li key={v.id} className={isPreviewName(file.name) ? "has-thumb" : undefined}>
        {isPreviewName(file.name) && <ImagePreview key={v.id} src={`${fileUrl}/versions/${v.id}/preview`} name={`${file.name}, version ${v.revision}`} size={v.byte_size} small />}
        <span className="version-main"><strong>v{v.revision}</strong> · {v.restored_from ? `restore of v${history.find((h) => h.id === v.restored_from)?.revision ?? "?"}` : v.operation} · by {author(v)}{v.id === current.current_version_id && <span className="count-pill muted">current</span>}</span>
        <small><When at={v.created_at} /> · {v.byte_size !== undefined ? size(v.byte_size) : ""} · <code title={v.sha256}>{shortHash(v.sha256)}</code></small>
        <span className="version-actions"><a className="secondary-button" href={`${fileUrl}/versions/${v.id}/download`} download>Download</a>
          {writable && v.id !== current.current_version_id && <button className="secondary-button" type="button" disabled={busy || !!pending || !!pendingRestore} onClick={() => restore(v.id)}>Restore</button>}</span>
      </li>)}</ol>
      {before !== null && <button className="secondary-button" type="button" disabled={busy} onClick={older}>Older versions</button>}
    </>}
  </section>;
}

export default function FilesPanel({ workspace, active = true }: { workspace: { id: string; name: string; role: string }; active?: boolean }) {
  const endpoint = `/api/workspaces/${workspace.id}/files`;
  const [items, setItems] = useState<Summary[] | null>(null);
  const [after, setAfter] = useState<string | null>(null);
  const [selected, setSelected] = useState<Summary | null>(null);
  const [name, setName] = useState("notes.md");
  const [content, setContent] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [pending, setPending] = useState<Pending | null>(null);
  const [reload, setReload] = useState(0);
  const [fileLimit, setFileLimit] = useState(defaultFileLimit);
  const [dragging, setDragging] = useState(false);
  const [uploads, setUploads] = useState<{ id: string; name: string; progress: number }[]>([]);
  const [retries, setRetries] = useState<RawPending[]>([]);
  const [reading, setReading] = useState(0);
  // A dropped file whose name is already taken: offer to save it as that file's next version.
  const [clashes, setClashes] = useState<{ id: string; name: string; bytes: ArrayBuffer }[]>([]);
  const [query, setQuery] = useState("");
  // A file dragged over the open file: offer it as that file's next version, or as a new file.
  const [viewerDrag, setViewerDrag] = useState(false);
  const chooser = useRef<HTMLInputElement>(null);
  const writable = workspace.role !== "viewer";
  useDraftGuard(content !== "" || pending !== null || retries.length > 0 || uploads.length > 0 || reading > 0);
  // Created per mount: when this panel goes away (another project, page
  // closing), files still being read are never sent to this project.
  const gate = useRef<ReturnType<typeof uploadGate> | null>(null);
  useEffect(() => {
    const current = uploadGate(setReading);
    gate.current = current;
    return () => current.close();
  }, [endpoint]);

  useEffect(() => {
    const controller = new AbortController();
    fetch(endpoint, { cache: "no-store", signal: controller.signal }).then(async (r) => {
      const body = await r.json().catch(() => null);
      if (controller.signal.aborted) return;
      if (r.ok && Array.isArray(body?.files)) { setItems(body.files); setAfter(body.next_after); if (typeof body.max_file_bytes === "number") setFileLimit(body.max_file_bytes); }
      else setError(messages[body?.error] ?? "Files could not be loaded.");
    }).catch(() => { if (!controller.signal.aborted) setError("Files could not be loaded."); });
    return () => controller.abort();
  }, [endpoint, reload]);

  async function more() {
    setBusy(true);
    try {
      const r = await fetch(`${endpoint}?after=${after}`, { cache: "no-store" });
      const body = await r.json().catch(() => null);
      if (r.ok && Array.isArray(body?.files)) { setItems((rows) => [...(rows ?? []), ...body.files]); setAfter(body.next_after); }
      else setError("More files could not be loaded.");
    } catch { setError("More files could not be loaded."); }
    finally { setBusy(false); }
  }

  async function uploadOne(request: RawPending) {
    const id = crypto.randomUUID();
    setUploads((u) => [...u, { id, name: request.name, progress: 0 }]);
    const result = await sendRaw(progressFetch((p) => setUploads((u) => u.map((x) => (x.id === id ? { ...x, progress: p } : x)))), request.url, request.method, request.bytes);
    setUploads((u) => u.filter((x) => x.id !== id));
    if (result.value) {
      const v = result.value;
      setRetries((r) => r.filter((x) => x.url !== request.url));
      setSelected((current) => current ?? { id: v.file_id, name: v.name, current_version_id: v.current_version_id, byte_size: v.byte_size ?? 0, kind: v.kind });
      setReload((n) => n + 1);
      return null;
    }
    if (result.ambiguous) setRetries((r) => [...r.filter((x) => x.url !== request.url), request]);
    else setRetries((r) => r.filter((x) => x.url !== request.url));
    if (result.code === "name_taken" && request.method === "POST") {
      setClashes((c) => [...c.filter((x) => x.name !== request.name), { id: crypto.randomUUID(), name: request.name, bytes: request.bytes }]);
      return null;
    }
    return `${request.name}: ${result.error ?? "upload failed."}`;
  }

  async function dropAsNextVersion(list: FileList, target: Summary) {
    setViewerDrag(false);
    const files = Array.from(list);
    if (files.length !== 1) { setError(`Drop one file to save it as the next version of ${target.name}.`); return; }
    const f = files[0];
    const big = tooLarge(f, isTextName(target.name) ? Math.min(limit, fileLimit) : fileLimit);
    if (big) { setError(big); return; }
    if (!gate.current) return;
    setError(null);
    const sent = await gate.current.readThenSend(f, (bytes: ArrayBuffer) => uploadOne({ url: replaceUrl(endpoint, target.id, target.current_version_id, crypto.randomUUID()), method: "PUT", bytes, name: target.name }));
    if (sent.value) setError(sent.value);
  }

  async function saveAsNextVersion(clash: { id: string; name: string; bytes: ArrayBuffer }, existing: Summary) {
    setClashes((c) => c.filter((x) => x.id !== clash.id));
    const problem = await uploadOne({ url: replaceUrl(endpoint, existing.id, existing.current_version_id, crypto.randomUUID()), method: "PUT", bytes: clash.bytes, name: clash.name });
    if (problem) setError(problem);
  }

  async function uploadFiles(list: FileList | File[] | null | undefined) {
    const files = Array.from(list ?? []);
    if (!files.length || !writable) return;
    setError(null);
    const problems: string[] = [];
    await Promise.all(files.map(async (f) => {
      const big = tooLarge(f, isTextName(f.name) ? Math.min(limit, fileLimit) : fileLimit);
      if (big) { problems.push(big); return; }
      if (!gate.current) return;
      const sent = await gate.current.readThenSend(f, (bytes: ArrayBuffer) => uploadOne({ url: uploadUrl(endpoint, f.name, crypto.randomUUID()), method: "POST", bytes, name: f.name }));
      if (sent.value) problems.push(sent.value);
    }));
    if (chooser.current) chooser.current.value = "";
    if (problems.length) setError(problems.join(" "));
  }
  // A drop anywhere on the Files view uploads like a drop on the box.
  const latestUpload = useRef(uploadFiles);
  useEffect(() => { latestUpload.current = uploadFiles; });
  const panel = useRef<HTMLElement>(null);
  useEffect(() => (active && writable && panel.current ? setFileDropHandler((files: FileList) => { latestUpload.current(files); }, panel.current) : undefined), [active, writable]);

  async function create() {
    if (!pending && new TextEncoder().encode(content).length > limit) { setError(messages.file_too_large); return; }
    const request = pending ?? { url: endpoint, method: "POST", body: JSON.stringify({ request_id: crypto.randomUUID(), name, content }) };
    setBusy(true); setError(null); setPending(request);
    const result = await send(request);
    if (!result.ambiguous) setPending(null);
    if (result.value) {
      const v = result.value;
      setContent(""); setSelected((current) => current ?? { id: v.file_id, name: v.name, current_version_id: v.current_version_id, byte_size: new TextEncoder().encode(v.content).length, kind: "text" });
      setReload((n) => n + 1);
    } else setError(result.error ?? "File could not be saved.");
    setBusy(false);
  }

  // The open file follows the list, so a new version shows once it is saved.
  const open = selected ? items?.find((f) => f.id === selected.id) ?? selected : null;
  const shownFiles = (items ?? []).filter((f) => f.name.toLowerCase().includes(query.trim().toLowerCase()));

  return <section ref={panel} className="files-panel" aria-label={`Files in ${workspace.name}`}>
    <div className="panel-head">
      <h3>Files {items && items.length > 0 && <span className="count-pill muted">{items.length}{after !== null ? "+" : ""}</span>}</h3>
      <button className="secondary-button" type="button" disabled={busy} onClick={() => { setError(null); setReload((n) => n + 1); }}>Refresh</button>
    </div>
    <p className="panel-intro">Any file type, up to {size(fileLimit)} each (.md and .txt notes up to 4 MB). Every change keeps its previous version, with who made it.</p>
    {writable && <div className={`drop-zone${dragging ? " is-dragging" : ""}`}
      onDragEnter={(e) => { e.preventDefault(); setDragging(true); }}
      onDragOver={(e) => { e.preventDefault(); e.dataTransfer.dropEffect = "copy"; }}
      onDragLeave={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node)) setDragging(false); }}
      onDrop={(e) => { e.preventDefault(); setDragging(false); uploadFiles(e.dataTransfer.files); }}>
      <p><strong>{dragging ? "Drop to upload" : "Drop any file here"}</strong> or <label className="link-button file-pick">choose file<input ref={chooser} type="file" multiple hidden onChange={(e) => uploadFiles(e.target.files)} /></label></p>
      <small>PDF, Word, Excel, PowerPoint, images, ZIP and more · up to {size(fileLimit)}</small>
    </div>}
    {!writable && <p className="auth-hint">You have read-only access to this space: you can download files but not upload or restore.</p>}
    {uploads.map((u) => <div key={u.id} className="upload-row"><TypeBadge name={u.name} /><span className="file-name">{middle(u.name)}</span><div className="upload-progress" role="progressbar" aria-label={`Uploading ${u.name}`} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(u.progress * 100)}><span style={{ width: `${Math.round(u.progress * 100)}%` }} /></div></div>)}
    {error && <p className="auth-error" role="alert">{error}</p>}
    {clashes.map((c) => {
      const existing = items?.find((f) => f.name.toLowerCase() === c.name.toLowerCase());
      return <div key={c.id} className="name-clash" role="status"><p><strong>{c.name}</strong> already exists in this project. {existing ? "Save what you dropped as its next version? Every earlier version stays." : "Open it and upload a new version instead."}</p>
        <div className="auth-actions">{existing && <button className="primary-button" type="button" onClick={() => saveAsNextVersion(c, existing)}>Save as its next version</button>}<button className="secondary-button" type="button" onClick={() => setClashes((x) => x.filter((y) => y.id !== c.id))}>{existing ? "Cancel" : "Dismiss"}</button></div></div>;
    })}
    {retries.map((r) => <p key={r.url} role="status">{r.name} may not have been saved. <button className="secondary-button" type="button" disabled={uploads.some((u) => u.name === r.name)} onClick={() => uploadOne(r).then((p) => p && setError(p))}>Retry same upload</button></p>)}
    {items !== null && items.length > 0 && <label className="file-search"><span className="sr-only">Search files by name</span><svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="m20 20-3.5-3.5"/></svg><input type="search" value={query} onChange={(e) => setQuery(e.target.value)} placeholder="Search files by name" /></label>}
    {query && items && <p className="file-search-count" role="status">{shownFiles.length} of {items.length} loaded files match{after !== null ? "; load more to search the rest" : ""}.</p>}
    <TextSearch endpoint={endpoint} query={query} onOpen={(hit) => { if (selected?.id === hit.file_id || confirmFileNavigation()) setSelected(items?.find((f) => f.id === hit.file_id) ?? { id: hit.file_id, name: hit.name, current_version_id: hit.version_id, byte_size: 0, kind: "binary" }); }} />
    {items === null ? (error ? null : <p aria-busy="true" className="panel-loading">Loading files…</p>) : items.length === 0 ? <p className="empty-line">No files yet. {writable ? "Drop one above, or" : "An editor can upload one, or"} let an assistant add one with <code>create_file</code>.</p> : <ul className="file-list">{shownFiles.map((f) => <li key={f.id} className={selected?.id === f.id ? "is-selected" : undefined}><button className="file-row" type="button" aria-current={selected?.id === f.id ? "true" : undefined} onClick={() => { if (selected?.id === f.id || confirmFileNavigation()) setSelected(f); }}><TypeBadge name={f.name} /><span className="file-name" title={f.name.length > 48 ? f.name : undefined}>{middle(f.name)}<span className="file-type">{typeLabel(f.name)}{isBinary(f) && (isTextTargetName(f.name) ? <span className="not-indexed-tag"> · text searchable</span> : <span className="not-indexed-tag"> · not indexed for search</span>)}</span></span><span className="file-row-meta"><small>{size(f.byte_size)}</small>{f.actor_id && <small className="file-row-author" title={author({ ...f, actor_id: f.actor_id })}>{author({ ...f, actor_id: f.actor_id })}</small>}{f.updated_at && <small><When at={f.updated_at} /></small>}</span></button></li>)}</ul>}
    {after !== null && <div className="list-more"><button className="secondary-button" type="button" disabled={busy} onClick={more}>{busy ? "Loading…" : "More files"}</button></div>}
    {writable && <details><summary>Write a new text note</summary><form onSubmit={(e) => { e.preventDefault(); create(); }}>
      <label>Filename<input required maxLength={255} value={name} disabled={busy || !!pending} onChange={(e) => setName(e.target.value)} /></label>
      <label>Text<textarea className="file-text" value={content} disabled={busy || !!pending} onChange={(e) => setContent(e.target.value)} spellCheck={false} /></label>
      <button className="primary-button" type="submit" disabled={busy}>{busy ? "Working…" : pending ? "Retry same upload" : "Save file"}</button>
    </form></details>}
    {open && <div className="file-viewer" data-dragging={viewerDrag}
      onDragEnter={(e) => { if (writable && Array.from(e.dataTransfer.types).includes("Files")) setViewerDrag(true); }}
      onDragLeave={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node)) setViewerDrag(false); }}>
      {isBinary(open)
        ? <BinaryFile key={`${open.id}:${open.current_version_id}`} endpoint={endpoint} file={open} writable={writable} fileLimit={fileLimit} onSaved={() => setReload((n) => n + 1)} />
        : <FileEditor key={open.id} endpoint={endpoint} file={open} writable={writable} onSaved={() => setReload((n) => n + 1)} />}
      {viewerDrag && <div className="file-drop-choices" role="group" aria-label={`Drop on ${open.name}`}>
        <div className="drop-choice is-primary" onDragOver={(e) => { e.preventDefault(); e.dataTransfer.dropEffect = "copy"; }} onDrop={(e) => { e.preventDefault(); void dropAsNextVersion(e.dataTransfer.files, open); }}>
          <strong>Save as the next version of {open.name}</strong><span>Every earlier version stays, and you can restore any of them.</span>
        </div>
        <div className="drop-choice" onDragOver={(e) => { e.preventDefault(); e.dataTransfer.dropEffect = "copy"; }} onDrop={(e) => { e.preventDefault(); setViewerDrag(false); void uploadFiles(e.dataTransfer.files); }}>
          <strong>Add as a new file</strong><span>It keeps its own name.</span>
        </div>
      </div>}
    </div>}
  </section>;
}
