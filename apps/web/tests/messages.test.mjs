import assert from "node:assert/strict";
import test from "node:test";
import { deliveryOf } from "../src/lib/messages.mjs";

const msg = (over) => ({ id: "m1", to: "agent", from_email: "o@x.test", from_agent_id: null, reply_to: null, created_at: "2026-12-10T10:00:00Z", deliveries: [], ...over });
const d = (chat_id, at) => ({ chat_id, client: "codex", cwd: null, wake: false, delivered_at: at });

test("a message nobody collected yet is only sent", () => {
  assert.equal(deliveryOf(msg(), [])?.stage, "sent");
});

test("the first chat to collect it is the one shown, with the count", () => {
  const r = deliveryOf(msg({ deliveries: [d("c1", "2026-12-10T10:01:00Z"), d("c2", "2026-12-10T10:02:00Z")] }), []);
  assert.equal(r?.stage, "picked");
  assert.equal(r?.picked?.chat_id, "c1");
  assert.equal(r?.pickedCount, 2);
});

test("a reply from someone else marks it answered; the sender's own follow-up does not", () => {
  const m = msg({ deliveries: [d("c1", "2026-12-10T10:01:00Z")] });
  const own = msg({ id: "m2", reply_to: "m1", created_at: "2026-12-10T10:02:00Z" });
  assert.equal(deliveryOf(m, [m, own])?.stage, "picked");
  const late = msg({ id: "m4", reply_to: "m1", from_agent_id: "a1", from_email: null, created_at: "2026-12-10T10:09:00Z" });
  const first = msg({ id: "m3", reply_to: "m1", from_agent_id: "a1", from_email: null, created_at: "2026-12-10T10:03:00Z" });
  const r = deliveryOf(m, [late, m, own, first]);
  assert.equal(r?.stage, "replied");
  assert.equal(r?.reply?.id, "m3");
});

test("a Codex queue receipt adds a note; unknown states are shown as they are", () => {
  assert.match(deliveryOf(msg({ codex_queue: { state: "rate_limited" } }), [])?.queue?.note ?? "", /too many recent turns/);
  assert.equal(deliveryOf(msg({ codex_queue: { state: "new_state" } }), [])?.queue?.note, "Codex queue: new_state.");
});

test("messages for the owner, or without delivery records, have no track", () => {
  assert.equal(deliveryOf(msg({ to: "owner" }), []), null);
  assert.equal(deliveryOf(msg({ deliveries: undefined }), []), null);
});
