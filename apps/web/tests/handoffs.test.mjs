import { test } from "node:test";
import assert from "node:assert/strict";
import { pickHandoff } from "../src/lib/handoffs.mjs";

const h = (id, created_at, extra = {}) => ({ id, created_at, status: "approved", auto_accepted: false, owner_checked: true, undone_at: null, ...extra });

test("a handoff waiting for a decision takes the desk, newest first, and counts the rest", () => {
  const picked = pickHandoff([
    h("old", "2026-12-10T08:00:00Z", { status: "proposed" }),
    h("approved", "2026-12-10T10:00:00Z"),
    h("new", "2026-12-10T09:00:00Z", { status: "proposed" }),
  ]);
  assert.equal(picked.mode, "waiting");
  assert.equal(picked.handoff.id, "new");
  assert.equal(picked.more, 1);
});

test("an automatically accepted handoff nobody checked comes next", () => {
  const picked = pickHandoff([h("a", "2026-12-10T08:00:00Z"), h("auto", "2026-12-10T07:00:00Z", { auto_accepted: true, owner_checked: false })]);
  assert.equal(picked.mode, "unchecked");
  assert.equal(picked.handoff.id, "auto");
});

test("otherwise the latest approved handoff is queued for the next assistant", () => {
  const picked = pickHandoff([h("a", "2026-12-10T08:00:00Z"), h("b", "2026-12-10T09:00:00Z"), h("r", "2026-12-10T10:00:00Z", { status: "rejected" })]);
  assert.equal(picked.mode, "queued");
  assert.equal(picked.handoff.id, "b");
});

test("undone handoffs never return to the desk, and an empty list means a clear desk", () => {
  assert.equal(pickHandoff([h("u", "2026-12-10T08:00:00Z", { status: "proposed", undone_at: "2026-12-10T09:00:00Z" })]).mode, "empty");
  assert.equal(pickHandoff([]).mode, "empty");
});
