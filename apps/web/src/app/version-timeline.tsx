"use client";

import { useEffect, useMemo, useRef, useState } from "react";
import { collapse, countChanges, diffLines } from "../lib/diff.mjs";
import { ago } from "../lib/presence.mjs";

export type TimelineItem = { id: string; revision: number; created_at: string; operation: string; actor_id: string; agent_id?: string | null; byte_size?: number };

type Body = { ok: true; content: string | null; binary: boolean } | { ok: false };
type Row = { type: string; text?: string; count?: number };

// Scrub through a file's saved versions: who saved each, when, what changed
// since the one before, and one button to bring the shown version back as a
// new version. `items` is newest first, as the history list loads them.
export default function VersionTimeline({ fileUrl, items, hasOlder, authorOf, currentVersionId, canRestore, restoreBlockedReason, onRestore }: {
  fileUrl: string;
  items: TimelineItem[];
  hasOlder: boolean;
  authorOf: (item: TimelineItem) => string;
  currentVersionId: string;
  canRestore: boolean;
  restoreBlockedReason: string | null;
  onRestore: (versionId: string) => void;
}) {
  const ordered = useMemo(() => [...items].reverse(), [items]);
  const last = ordered.length - 1;
  // The handle rests on the newest version until the person moves it.
  const [picked, setPicked] = useState<number | null>(null);
  const index = picked === null ? last : Math.min(picked, last);
  const [bodies, setBodies] = useState<Record<string, Body>>({});
  const asked = useRef<Set<string>>(new Set());

  const here = ordered[index];
  const before = index > 0 ? ordered[index - 1] : undefined;

  useEffect(() => {
    const controller = new AbortController();
    for (const item of [here, before]) {
      if (!item || asked.current.has(item.id)) continue;
      asked.current.add(item.id);
      fetch(`${fileUrl}/versions/${item.id}`, { cache: "no-store", signal: controller.signal })
        .then(async (r) => {
          const body = await r.json().catch(() => null);
          if (!r.ok || !body) throw new Error("load");
          const binary = body.kind === "binary" || typeof body.content !== "string";
          setBodies((all) => ({ ...all, [item.id]: { ok: true, content: binary ? null : body.content, binary } }));
        })
        .catch(() => {
          if (controller.signal.aborted) { asked.current.delete(item.id); return; }
          setBodies((all) => ({ ...all, [item.id]: { ok: false } }));
        });
    }
    return () => controller.abort();
  }, [fileUrl, here?.id, before?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  if (ordered.length < 2 || !here) return null;

  const now = bodies[here.id];
  const prev = before ? bodies[before.id] : undefined;
  let change: React.ReactNode = <p className="timeline-note" aria-busy="true">Loading this version…</p>;
  if (now?.ok === false || prev?.ok === false) {
    change = <p className="timeline-note" role="status">This version could not be loaded.</p>;
  } else if (now?.ok && (!before || prev?.ok)) {
    if (now.binary || (prev?.ok && prev.binary)) {
      change = <p className="timeline-note">Not a text file: there is no line comparison. Size {here.byte_size?.toLocaleString() ?? "unknown"} bytes.</p>;
    } else {
      const diff = diffLines(prev?.ok ? prev.content ?? "" : "", now.content ?? "");
      if (diff === null) change = <p className="timeline-note">Too large to compare line by line.</p>;
      else {
        const { added, removed } = countChanges(diff);
        const rows = collapse(diff, 3) as Row[];
        change = added + removed === 0
          ? <p className="timeline-note">No text changed from the version before.</p>
          : <>
              <p className="timeline-note">{before ? `Since version ${before.revision}` : "First version"}: <strong>+{added}</strong> / <strong>−{removed}</strong> lines</p>
              <pre className="timeline-diff" aria-label="Changed lines">{rows.map((row, i) => row.type === "skip"
                ? <span key={i} className="diff-skip">… {row.count} unchanged lines …{"\n"}</span>
                : <span key={i} className={`diff-${row.type}`}>{row.type === "add" ? "+ " : row.type === "del" ? "− " : "  "}{row.text}{"\n"}</span>)}</pre>
            </>;
      }
    }
  }

  const isCurrent = here.id === currentVersionId;
  return (
    <div className="version-timeline">
      <h4>Timeline</h4>
      <input type="range" min={0} max={last} step={1} value={index} onChange={(e) => setPicked(Number(e.target.value))}
        aria-label="Scrub through saved versions"
        aria-valuetext={`Version ${here.revision} of ${ordered[last].revision}, ${here.operation} by ${authorOf(here)}, ${ago(here.created_at)}`} />
      <p className="timeline-meta"><strong>Version {here.revision}</strong> · {here.operation} by {authorOf(here)} · {ago(here.created_at)}{isCurrent ? " · the current version" : ""}</p>
      {hasOlder && index === 0 && <p className="timeline-note">Older versions exist; load them below to go further back.</p>}
      {change}
      <div className="auth-actions">
        <button className="secondary-button" type="button" disabled={!canRestore || isCurrent} onClick={() => { setPicked(null); onRestore(here.id); }}>Restore version {here.revision} as a new version</button>
      </div>
      {!isCurrent && restoreBlockedReason && <p className="timeline-note">{restoreBlockedReason}</p>}
    </div>
  );
}
