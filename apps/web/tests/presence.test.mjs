import assert from "node:assert/strict";
import test from "node:test";
import { ago, describePresence } from "../src/lib/presence.mjs";

const now = Date.parse("2026-12-11T12:00:00Z");
const at = (secondsAgo) => new Date(now - secondsAgo * 1000).toISOString();
const grants = [{ id: "g1", name: "Codex" }, { id: "g2", name: "Claude Code" }];

test("times read as how long ago", () => {
  assert.equal(ago(at(10), now), "just now");
  assert.equal(ago(at(120), now), "2 min ago");
  assert.equal(ago(at(7200), now), "2 h ago");
  assert.equal(ago("not a time", now), "just now");
});

test("a proposed handoff says who is waiting for the owner, first", () => {
  const lines = describePresence({
    handoffs: [{ id: "h1", status: "proposed", agent_id: "g2", created_at: at(30) }, { id: "h0", status: "approved", agent_id: "g1", created_at: at(900) }],
    activity: [{ kind: "file.update", agent_id: "g1", subject: "brief.md", at: at(60) }],
    grants,
    now,
  });
  assert.deepEqual(lines.map((l) => l.text), ["Claude Code is waiting for your OK", "Codex saved brief.md · 1 min ago"]);
});

test("only the newest recent save of each assistant counts, and old ones do not", () => {
  const lines = describePresence({
    activity: [
      { kind: "file.update", agent_id: "g1", subject: "new.md", at: at(100) },
      { kind: "file.update", agent_id: "g1", subject: "older.md", at: at(400) },
      { kind: "file.create", agent_id: "g2", subject: "stale.md", at: at(4000) },
      { kind: "file.update", agent_id: null, subject: "person.md", at: at(10) },
      { kind: "message.sent", agent_id: "g1", subject: "hi", at: at(5) },
    ],
    grants,
    now,
  });
  assert.deepEqual(lines.map((l) => l.text), ["Codex saved new.md · 2 min ago"]);
});

test("a recently seen assistant with nothing else is shown as connected", () => {
  const lines = describePresence({
    chats: [{ agent_id: "g1", agent_name: "Codex", last_seen: at(90) }, { agent_id: "g2", agent_name: "Claude Code", last_seen: at(4000) }],
    now,
  });
  assert.deepEqual(lines.map((l) => l.text), ["Codex is connected · active 2 min ago"]);
});

test("an assistant is listed once, by the strongest signal", () => {
  const lines = describePresence({
    handoffs: [{ id: "h1", status: "proposed", agent_id: "g1", created_at: at(10) }],
    activity: [{ kind: "file.update", agent_id: "g1", subject: "a.md", at: at(20) }],
    chats: [{ agent_id: "g1", agent_name: "Codex", last_seen: at(5) }],
    grants,
    now,
  });
  assert.equal(lines.length, 2, "waiting and saved are different facts; the chat line is dropped");
  assert.deepEqual(lines.map((l) => l.kind), ["waiting", "saved"]);
});

test("nothing happening gives no lines, and bad input does not throw", () => {
  assert.deepEqual(describePresence({ now }), []);
  assert.deepEqual(describePresence({ handoffs: [null], activity: [undefined], chats: [{}], grants: [null], now }), []);
});
