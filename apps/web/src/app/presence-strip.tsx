"use client";

import { useEffect, useState } from "react";
import { describePresence } from "../lib/presence.mjs";

type Line = { key: string; kind: "waiting" | "saved" | "active"; text: string };

// A quiet line or two above the desk: who is waiting for you, who saved what,
// who is connected. It only reads data the desk already reads; a part that
// fails to load is left out rather than reported.
export default function PresenceStrip({ workspace }: { workspace: { id: string } }) {
  const [lines, setLines] = useState<Line[]>([]);

  useEffect(() => {
    const base = `/api/workspaces/${workspace.id}`;
    const controller = new AbortController();
    const get = (path: string) => fetch(base + path, { cache: "no-store", signal: controller.signal }).then((r) => (r.ok ? r.json() : null)).catch(() => null);
    async function load() {
      if (document.visibilityState !== "visible") return;
      const [handoffs, activity, chats, agents] = await Promise.all([get("/handoffs"), get("/activity?limit=30"), get("/chats"), get("/agents")]);
      if (controller.signal.aborted) return;
      setLines(describePresence({
        handoffs: handoffs?.handoffs ?? [],
        activity: activity?.events ?? [],
        chats: chats?.chats ?? [],
        grants: agents?.grants ?? [],
      }) as Line[]);
    }
    void load();
    const timer = setInterval(() => void load(), 10000);
    return () => { controller.abort(); clearInterval(timer); };
  }, [workspace.id]);

  if (lines.length === 0) return null;
  return (
    <ul className="presence" aria-label="Who is doing what" aria-live="polite">
      {lines.map((line) => <li key={line.key} data-kind={line.kind}><span className="presence-dot" aria-hidden="true" />{line.text}</li>)}
    </ul>
  );
}
