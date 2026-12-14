// What the API's own records say about a message on its way to an assistant:
// sent, collected by a chat (a delivery receipt), answered (a reply to it in
// the loaded list). A Codex queue receipt adds a note. Nothing is inferred.
const queueNotes = {
  prepared: "Being queued as a turn in its Codex chat.",
  queued: "Queued as a turn in its Codex chat.",
  rate_limited: "Not queued as a turn: that chat had too many recent turns. It waits for the chat to check for messages.",
  failed: "Codex could not be reached to queue it. It waits for the chat to check for messages.",
  abandoned: "Not queued as a turn. It waits for the chat to check for messages.",
  needs_reconciliation: "Codex did not confirm the queued turn. Check that chat before sending it again.",
  retrieved_before_queue: "The chat picked it up before it was queued.",
  cancelled_after_retrieval: "The chat picked it up, so the queued turn was cancelled.",
};

const senderOf = (m) => m.from_agent_id ?? `person:${m.from_email ?? ""}`;

export function deliveryOf(message, all) {
  if (message.to === "owner" || message.deliveries === undefined) return null;
  const picked = message.deliveries[0] ?? null;
  const reply = all
    .filter((r) => r.reply_to === message.id && senderOf(r) !== senderOf(message))
    .sort((a, b) => a.created_at.localeCompare(b.created_at))[0] ?? null;
  const queue = message.codex_queue
    ? { state: message.codex_queue.state, note: queueNotes[message.codex_queue.state] ?? `Codex queue: ${message.codex_queue.state}.` }
    : null;
  return { stage: reply ? "replied" : picked ? "picked" : "sent", picked, pickedCount: message.deliveries.length, reply, queue };
}
