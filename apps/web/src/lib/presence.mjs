// Who is doing what, from signals AIDrive already has: handoffs waiting for
// the owner, the latest file save by each assistant, and when each assistant's
// chat was last seen. The wording claims no more than the signal shows
// ("saved", not "editing").

const MINUTE = 60_000;
const SAVE_WINDOW = 15 * MINUTE;
const SEEN_WINDOW = 5 * MINUTE;
const SAVE_VERBS = { "file.create": "added", "file.update": "saved", "file.restore": "restored" };

export function ago(then, now = Date.now()) {
  const ms = now - Date.parse(then);
  if (!Number.isFinite(ms) || ms < 0) return "just now";
  if (ms < 45_000) return "just now";
  const minutes = Math.round(ms / MINUTE);
  if (minutes < 60) return `${Math.max(minutes, 1)} min ago`;
  return `${Math.round(minutes / 60)} h ago`;
}

export function describePresence({ handoffs = [], activity = [], chats = [], grants = [], now = Date.now() } = {}) {
  const names = new Map();
  for (const g of grants) if (g?.id && g?.name) names.set(g.id, g.name);
  for (const c of chats) if (c?.agent_id && c?.agent_name && !names.has(c.agent_id)) names.set(c.agent_id, c.agent_name);
  const nameOf = (id, fallback) => names.get(id) ?? fallback ?? "An assistant";

  const lines = [];
  const covered = new Set();

  const waiting = new Set();
  for (const h of handoffs) {
    if (h?.status !== "proposed" || waiting.has(h.agent_id ?? "")) continue;
    waiting.add(h.agent_id ?? "");
    covered.add(h.agent_id);
    lines.push({ key: `wait-${h.id}`, kind: "waiting", text: `${nameOf(h.agent_id)} is waiting for your OK`, at: h.created_at });
  }

  const seen = new Set();
  for (const e of activity) {
    const verb = SAVE_VERBS[e?.kind];
    if (!verb || !e.agent_id || !e.subject || seen.has(e.agent_id)) continue;
    const age = now - Date.parse(e.at);
    if (!(age <= SAVE_WINDOW)) continue;
    seen.add(e.agent_id);
    covered.add(e.agent_id);
    lines.push({ key: `save-${e.agent_id}`, kind: "saved", text: `${nameOf(e.agent_id, e.agent_name)} ${verb} ${e.subject} · ${ago(e.at, now)}`, at: e.at });
  }

  const active = new Set();
  for (const c of chats) {
    if (!c?.agent_id || covered.has(c.agent_id) || active.has(c.agent_id)) continue;
    const age = now - Date.parse(c.last_seen);
    if (!(age <= SEEN_WINDOW)) continue;
    active.add(c.agent_id);
    lines.push({ key: `seen-${c.agent_id}`, kind: "active", text: `${nameOf(c.agent_id, c.agent_name)} is connected · active ${ago(c.last_seen, now)}`, at: c.last_seen });
  }

  const rank = { waiting: 0, saved: 1, active: 2 };
  return lines.sort((a, b) => rank[a.kind] - rank[b.kind] || Date.parse(b.at) - Date.parse(a.at)).slice(0, 4);
}
