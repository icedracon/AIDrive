"use client";

import { useEffect, useRef, useState } from "react";
import { describeRequests, describeStatus, formatCode, typedCode } from "../lib/signin.mjs";

type Started = { id: string; code: string; secret: string };
type Phase = { kind: "idle" } | { kind: "starting" } | { kind: "waiting"; started: Started; seconds: number | null } | { kind: "failed"; text: string };

// The cold visit: this browser has no session. The button asks AIDrive for a
// request; a window that is already signed in approves it, and this page then
// follows the one-time link it receives.
export function BrowserSignin({ expired }: { expired?: boolean }) {
  const [phase, setPhase] = useState<Phase>(expired ? { kind: "failed", text: "That sign-in link was already used or has expired. Start a new one." } : { kind: "idle" });
  const startedRef = useRef<Started | null>(null);

  async function start() {
    setPhase({ kind: "starting" });
    try {
      const response = await fetch("/api/local/signin", { method: "POST", cache: "no-store" });
      const body = await response.json().catch(() => null);
      if (!response.ok || typeof body?.id !== "string") {
        setPhase({ kind: "failed", text: response.status === 429 ? "Other sign-in requests are waiting. If you did not start them, do not approve them. Wait two minutes, then try again." : "AIDrive could not start a sign-in. Check that it is running, then try again." });
        return;
      }
      startedRef.current = body as Started;
      setPhase({ kind: "waiting", started: body as Started, seconds: body.expires_in ?? null });
    } catch {
      setPhase({ kind: "failed", text: "AIDrive could not be reached. Check that it is running, then try again." });
    }
  }

  useEffect(() => {
    if (phase.kind !== "waiting") return;
    const { id, secret } = phase.started;
    let stopped = false;
    const timer = window.setInterval(async () => {
      try {
        const response = await fetch(`/api/local/signin/${id}/status`, { method: "POST", cache: "no-store", headers: { "content-type": "application/json" }, body: JSON.stringify({ secret }) });
        const shown = describeStatus(response.ok ? await response.json().catch(() => null) : null);
        if (stopped) return;
        if (shown.kind === "signed-in") { stopped = true; window.location.assign(shown.path ?? "/"); }
        else if (shown.kind === "failed") { stopped = true; setPhase({ kind: "failed", text: shown.text ?? "Try again." }); }
        else setPhase((now) => now.kind === "waiting" ? { ...now, seconds: shown.seconds } : now);
      } catch { /* a missed poll is retried */ }
    }, 1500);
    return () => { stopped = true; window.clearInterval(timer); };
  }, [phase.kind === "waiting" ? phase.started.id : null]); // eslint-disable-line react-hooks/exhaustive-deps

  return (
    <section className="auth-card signin-card" aria-labelledby="signin-title">
      <h2 id="signin-title">Sign in to AIDrive</h2>
      {phase.kind === "waiting" ? <>
        <p className="signin-code" aria-label={`Code ${formatCode(phase.started.code)}`}>{formatCode(phase.started.code)}</p>
        <ol className="signin-steps">
          <li>Open AIDrive from its tray icon (<em>Open AIDrive</em>).</li>
          <li>In the box at the top of its window, type this code and press Approve.</li>
          <li>This page signs in by itself.</li>
        </ol>
        <p className="auth-hint" role="status" aria-live="polite">Waiting for approval{phase.seconds != null ? `, ${phase.seconds} s left` : ""}.</p>
        <button className="secondary-button" type="button" onClick={() => setPhase({ kind: "idle" })}>Cancel</button>
      </> : <>
        <p>This browser is not signed in. AIDrive checks that you are on this computer: it shows a code here and asks you to approve it in AIDrive.</p>
        {phase.kind === "failed" && <p className="auth-error" role="alert">{phase.text}</p>}
        <button className="primary-button" type="button" disabled={phase.kind === "starting"} onClick={start}>{phase.kind === "starting" ? "Starting…" : "Sign in on this computer"}</button>
        <details className="signin-alt">
          <summary>No AIDrive window to approve from?</summary>
          <p>Run <code>aidrive open</code> in a terminal on this computer: it opens this page already signed in.</p>
        </details>
      </>}
    </section>
  );
}

// Shown at the top of a signed-in window: a browser asked to sign in.
export function SigninApprovals() {
  const [requests, setRequests] = useState<{ id: string; seconds: number }[]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [typed, setTyped] = useState<Record<string, string>>({});

  useEffect(() => {
    let stopped = false;
    const load = async () => {
      if (document.visibilityState === "hidden") return;
      try {
        const response = await fetch("/api/local/signin/pending", { cache: "no-store" });
        if (!stopped && response.ok) setRequests(describeRequests(await response.json().catch(() => null)));
      } catch { /* the next poll tries again */ }
    };
    load();
    const timer = window.setInterval(load, 2000);
    return () => { stopped = true; window.clearInterval(timer); };
  }, []);

  async function decide(id: string, approve: boolean) {
    const code = typedCode(typed[id]);
    if (approve && code === null) {
      setError("Type the six digit code shown on the page that asked to sign in.");
      return;
    }
    setBusy(id);
    setError(null);
    try {
      const response = await fetch(`/api/local/signin/${id}/decision`, { method: "POST", cache: "no-store", headers: { "content-type": "application/json" }, body: JSON.stringify(approve ? { approve, code } : { approve }) });
      if (response.status === 422) { setError("That is not the code on the page that asked. Check it and try again."); return; }
      if (!response.ok) setError("That request is gone or could not be decided. It may have expired.");
      setRequests((list) => list.filter((r) => r.id !== id));
    } catch {
      setError("AIDrive could not be reached.");
    } finally {
      setBusy(null);
    }
  }

  if (requests.length === 0 && !error) return null;
  return (
    <section className="signin-approvals" aria-label="Browser sign-in requests" role="region">
      {requests.map((r) => (
        <div key={r.id} className="signin-approval">
          <p><strong>A browser is asking to sign in on this computer.</strong> Open the page you just started signing in on, and type the code it shows. If you did not start a sign-in, choose Not me.</p>
          <label className="signin-typed">Code from that page
            <input inputMode="numeric" autoComplete="off" maxLength={8} placeholder="000 000" value={typed[r.id] ?? ""} onChange={(e) => setTyped((all) => ({ ...all, [r.id]: e.target.value }))} />
          </label>
          <div className="auth-actions">
            <button className="primary-button" type="button" disabled={busy === r.id} onClick={() => decide(r.id, true)}>Approve</button>
            <button className="secondary-button" type="button" disabled={busy === r.id} onClick={() => decide(r.id, false)}>Not me</button>
          </div>
        </div>
      ))}
      {error && <p className="auth-error" role="alert">{error}</p>}
    </section>
  );
}
