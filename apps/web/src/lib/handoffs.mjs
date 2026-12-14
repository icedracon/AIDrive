// Which handoff belongs on the owner's desk: one that waits for a decision
// first, then one accepted automatically and not checked yet, else the latest
// approved one (queued for whichever assistant starts next). Undone handoffs
// never come back to the desk.
export function pickHandoff(handoffs) {
  const live = handoffs.filter((h) => !h.undone_at).sort((a, b) => b.created_at.localeCompare(a.created_at));
  const waiting = live.filter((h) => h.status === "proposed");
  if (waiting.length) return { mode: "waiting", handoff: waiting[0], more: waiting.length - 1 };
  const unchecked = live.filter((h) => h.status === "approved" && h.auto_accepted && !h.owner_checked);
  if (unchecked.length) return { mode: "unchecked", handoff: unchecked[0], more: unchecked.length - 1 };
  const approved = live.find((h) => h.status === "approved");
  return approved ? { mode: "queued", handoff: approved, more: 0 } : { mode: "empty", handoff: undefined, more: 0 };
}
