"use client";

import { useEffect, useRef, useState } from "react";
import { agentLabel } from "./agent-scene";
import { pickHandoff } from "../lib/handoffs.mjs";
import styles from "./relay-desk.module.css";

type Source = { file_id: string; name: string; version_id: string; stale: boolean };
type Handoff = {
  id: string;
  status: "proposed" | "approved" | "rejected" | "superseded";
  summary: string;
  next_step: string;
  agent_id: string | null;
  created_at: string;
  decided_at: string | null;
  stale: boolean;
  auto_accepted: boolean;
  owner_checked: boolean;
  undone_at: string | null;
  sources: Source[];
};
type Grant = { id: string; name: string };
type Chat = { agent_id: string; client: string };
type Project = { id: string; name: string; role: string };
type Mode = "waiting" | "unchecked" | "queued" | "empty";

const decisionErrors: Record<string, string> = {
  stale_sources: "A file this handoff relied on changed since, so it cannot be approved. Ask the assistant to re-read and record a new handoff.",
  already_decided: "This handoff was already decided elsewhere. The desk now shows its current state.",
  owner_required: "Only a project owner can approve or reject handoffs.",
};

const time = (iso: string | null) => {
  const date = iso ? new Date(iso) : null;
  return date && !Number.isNaN(date.getTime()) ? new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" }).format(date) : "";
};

const glyph = (client?: string) => (client === "codex" ? ">_" : client === "claude" ? "cc" : client ? client.slice(0, 2) : "·");

export default function RelayDesk({ workspace }: { workspace: Project }) {
  const base = `/api/workspaces/${encodeURIComponent(workspace.id)}`;
  const [handoffs, setHandoffs] = useState<Handoff[] | null>(null);
  const [grants, setGrants] = useState<Grant[]>([]);
  const [chats, setChats] = useState<Chat[]>([]);
  const [failed, setFailed] = useState(false);
  const [reload, setReload] = useState(0);
  const [busy, setBusy] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ text: string; error: boolean } | null>(null);
  // The handoff just approved stays on the desk while it is stamped and handed
  // on; reloads wait until that has played, so the card is never swapped mid-way.
  const [held, setHeld] = useState<Handoff | null>(null);
  const holding = useRef(false);
  // The button that was pressed goes away with the decision; keyboard focus moves to the headline that now says what happened.
  const title = useRef<HTMLHeadingElement>(null);
  const owner = workspace.role === "owner";

  useEffect(() => {
    const controller = new AbortController();
    const get = (path: string) => fetch(base + path, { cache: "no-store", signal: controller.signal }).then(async (r) => (r.ok ? r.json() : Promise.reject(r.status)));
    async function load() {
      if (holding.current) return;
      try {
        const h = await get("/handoffs");
        if (controller.signal.aborted) return;
        setHandoffs(Array.isArray(h?.handoffs) ? h.handoffs : []);
        setFailed(false);
      } catch { if (!controller.signal.aborted) setFailed(true); }
      // Names and assistants only label the desk; the desk works without them.
      get("/agents").then((a) => { if (!controller.signal.aborted && Array.isArray(a?.grants)) setGrants(a.grants); }).catch(() => {});
      get("/chats").then((c) => { if (!controller.signal.aborted && Array.isArray(c?.chats)) setChats(c.chats); }).catch(() => {});
    }
    void load();
    const timer = setInterval(() => { if (document.visibilityState === "visible") void load(); }, 15000);
    return () => { controller.abort(); clearInterval(timer); };
  }, [base, reload]);

  useEffect(() => {
    const refresh = () => setReload((n) => n + 1);
    window.addEventListener("aidrive:review-changed", refresh);
    return () => window.removeEventListener("aidrive:review-changed", refresh);
  }, []);

  const openAccess = () => window.dispatchEvent(new CustomEvent("aidrive:open-access", { detail: workspace.id }));

  async function act(h: Handoff, path: string, body: object, done: string) {
    setBusy(h.id); setNotice(null);
    try {
      const response = await fetch(`${base}/handoffs/${h.id}/${path}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body) });
      const result = await response.json().catch(() => null);
      if (!response.ok) { setNotice({ text: decisionErrors[result?.error] ?? "The decision was not confirmed. Refresh before trying again.", error: true }); return; }
      setNotice({ text: done, error: false });
      setTimeout(() => title.current?.focus(), 0);
      const announce = () => { setReload((n) => n + 1); window.dispatchEvent(new Event("aidrive:review-changed")); };
      if (path === "decision" && (body as { decision: string }).decision === "approved") {
        holding.current = true;
        setHeld({ ...h, status: "approved", decided_at: new Date().toISOString() });
        const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
        setTimeout(() => { holding.current = false; setHeld(null); announce(); }, reduce ? 0 : 1700);
      } else announce();
    } catch {
      setNotice({ text: "Connection lost. The decision may not have been saved; refresh before trying again.", error: true });
    } finally { setBusy(null); }
  }

  const picked = handoffs ? pickHandoff(handoffs) : null;
  const mode = held ? "waiting" : (picked?.mode ?? "empty") as Mode;
  const handoff: Handoff | undefined = held ?? picked?.handoff;
  const more: number = held ? 0 : picked?.more ?? 0;
  const sender = handoff?.agent_id ? grants.find((g) => g.id === handoff.agent_id) : undefined;
  const senderClient = handoff?.agent_id ? chats.find((c) => c.agent_id === handoff.agent_id)?.client : undefined;
  const senderName = handoff ? (handoff.agent_id ? sender?.name ?? (senderClient ? agentLabel(senderClient) : "An assistant") : "You") : "";
  const nextClients = Array.from(new Set(chats.map((c) => c.client))).filter((c) => c !== senderClient);
  const nextName = nextClients.length === 1 ? agentLabel(nextClients[0]) : "Next assistant";
  const leaving = !!held;
  const cardInLane = mode === "queued";

  const headline = leaving ? <>Saved. <em>The next assistant can read this handoff.</em></>
    : mode === "waiting" ? <>{senderName} handed off work. <em>It’s on your desk.</em></>
    : mode === "unchecked" ? <>{senderName}’s handoff was accepted <em>automatically.</em></>
    : mode === "queued" ? <>The latest handoff is <em>available to the next assistant.</em></>
    : <>Your desk is <em>clear.</em></>;
  const lead = leaving ? "It picks this handoff up, with the same pinned files, the next time it starts in this project." : mode === "waiting" ? "It carries the files it relied on, pinned at the versions it read. It stays here until you look and decide; only then is it passed on."
    : mode === "unchecked" ? "Nothing it relied on had changed, so it became current at once. Keep it, or undo it."
    : mode === "queued" ? "Ask the next assistant to read the handoff and check its pinned file versions."
    : "When an assistant finishes a piece of work it records a handoff, and it lands here for you to look at first.";

  const card = handoff && <article key={handoff.id} className={styles.card} data-arrive={mode === "waiting" && !leaving} data-leaving={leaving} aria-label={`Handoff from ${senderName}`}>
    {handoff.sources.length > 0 && <div className={styles.tabs}>{handoff.sources.slice(0, 2).map((s) => <span key={s.file_id} className={styles.tab} data-stale={s.stale} title={`${s.name}: ${s.stale ? "changed since the handoff" : "pinned at the version it read"}`}><i aria-hidden="true" /><span className={styles.tabName}>{s.name}</span><span className="sr-only">{s.stale ? ", changed since" : ", pinned"}</span></span>)}{handoff.sources.length > 2 && <span className={styles.tab}>+{handoff.sources.length - 2}</span>}</div>}
    <span className={styles.kind}>Handoff · {time(handoff.created_at)}</span>
    <h3 className={styles.summary}>{handoff.summary}</h3>
    {handoff.next_step && <p className={styles.next}><span>Next:</span> {handoff.next_step}</p>}
    {handoff.sources.length > 0 && <p className={styles.files}><span>Files:</span> {handoff.sources.map((x) => x.name).join(" · ")}{handoff.sources.some((x) => x.stale) ? " (one changed since)" : ""}</p>}
    {mode === "waiting" && !leaving && (owner
      ? <div className={styles.actions}>
          <button type="button" className={styles.primary} disabled={busy !== null || handoff.stale} onClick={() => act(handoff, "decision", { decision: "approved" }, "Saved. The next assistant can read this handoff.")}>{busy === handoff.id ? "Approving…" : "Approve"}</button>
          <button type="button" className={styles.quiet} disabled={busy !== null} onClick={() => act(handoff, "decision", { decision: "rejected" }, "Rejected. Nothing was passed on.")}>Reject</button>
          <a className={styles.link} href="#panel-handoffs">Details</a>
        </div>
      : <p className={styles.note}>Waiting for the project owner to decide.</p>)}
    {mode === "waiting" && handoff.stale && <p className={styles.note}>A file it relied on changed since, so it cannot be approved as it is.</p>}
    {mode === "unchecked" && owner && <div className={styles.actions}>
      <button type="button" className={styles.primary} disabled={busy !== null} onClick={() => act(handoff, "keep", {}, "Kept. It stays the current handoff.")}>Keep</button>
      <button type="button" className={styles.quiet} disabled={busy !== null} onClick={() => act(handoff, "undo", {}, "Undone. It is no longer the current handoff.")}>Undo</button>
    </div>}
    {(mode === "queued" || leaving) && <span className={styles.ok}>Approved {time(handoff.decided_at)} · saved</span>}
    <span className={styles.stamp} data-on={leaving} aria-hidden="true">APPROVED</span>
  </article>;

  return <section className={styles.desk} aria-label={`Handoff desk for ${workspace.name}`} data-mode={mode}>
    <div className={styles.copy}>
      <p className={styles.label}>{workspace.name}{handoff ? ` · ${time(handoff.created_at)}` : ""}</p>
      <h2 ref={title} tabIndex={-1} className={styles.headline}>{handoffs === null && !failed ? "Loading your desk…" : headline}</h2>
      <p className={styles.lead}>{failed ? "Handoffs could not be loaded. The rest of the workspace still works." : lead}</p>
      <div className={styles.copyActions}>
        <a className={styles.ghost} href="#panel-handoffs">All handoffs</a>
        {more > 0 && <a className={styles.ghost} href="#panel-handoffs">{more} more waiting</a>}
        {mode === "empty" && owner && !chats.length && <button type="button" className={styles.solid} onClick={openAccess}>Connect an assistant</button>}
        {failed && <button type="button" className={styles.ghost} onClick={() => setReload((n) => n + 1)}>Try again</button>}
      </div>
      <p className={styles.status} role="status" aria-live="polite" data-error={notice?.error}>{notice?.text}</p>
    </div>
    <div className={styles.lanes}>
      <div className={styles.lane}>
        <header><span className={styles.glyph} data-client={senderClient}>{handoff ? (handoff.agent_id ? glyph(senderClient) : "You") : "·"}</span><div><b>{handoff ? senderName : "Assistants"}</b><small>{handoff ? `Sent ${time(handoff.created_at)}` : "Nothing sent yet"}</small></div></header>
        {handoff && <p className={styles.receipt}><b>Sent to your desk</b>{handoff.sources.length} file{handoff.sources.length === 1 ? "" : "s"} · {time(handoff.created_at)}</p>}
      </div>
      <div className={styles.lane} data-you>
        <header><span className={styles.glyph}>You</span><div><b>Your desk</b><small>{mode === "waiting" && !leaving ? (more ? `${more + 1} handoffs waiting` : "1 handoff waiting") : mode === "unchecked" ? "Accepted, not checked yet" : "Nothing waiting"}</small></div></header>
        {!cardInLane && card}
        {mode === "empty" && <div className={styles.slot}><b>Handoffs land here</b><small>You look, then decide.</small></div>}
        {mode === "queued" && <div className={styles.record}>Approved {time(handoff?.decided_at ?? null)}<small>Kept in the project history</small></div>}
        <footer>Nothing moves on without you.</footer>
      </div>
      <div className={styles.lane}>
        <header><span className={styles.glyph} data-client={nextClients.length === 1 ? nextClients[0] : undefined}>{nextClients.length === 1 ? glyph(nextClients[0]) : "→"}</span><div><b>{nextName}</b><small>{cardInLane || leaving ? "Can read the saved handoff" : nextClients.length ? "Ready" : "Connect an assistant"}</small></div></header>
        {cardInLane ? card : <div className={styles.slot}><small>{nextClients.length ? "Reads the approved handoff when it starts" : "Connect Claude Code or Codex to hand work on"}</small>{!nextClients.length && owner && <button type="button" className={styles.inline} onClick={openAccess}>Open AI access</button>}</div>}
      </div>
    </div>
  </section>;
}
