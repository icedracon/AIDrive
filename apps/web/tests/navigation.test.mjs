import assert from "node:assert/strict";
import test from "node:test";
import { MORE, PRIMARY, VIEWS, moreViews, viewFromHash } from "../src/lib/navigation.mjs";

test("the surface has three nouns and Settings", () => {
  assert.deepEqual(PRIMARY.map(([label]) => label), ["Files", "Handoffs", "Assistants", "Settings"]);
});

test("every item leads to a page that exists, and nothing is listed twice", () => {
  const ids = [...PRIMARY, ...MORE].map(([, id]) => id);
  assert.equal(new Set(ids).size, ids.length);
  for (const id of ids) assert.ok(VIEWS.includes(id), id);
});

test("memory, proposals and the other tools are under More", () => {
  const labels = MORE.map(([label]) => label);
  for (const wanted of ["Memory", "Review", "Chats", "Projects", "Map", "Activity", "Sessions"]) assert.ok(labels.includes(wanted), wanted);
  assert.deepEqual(moreViews(), MORE.map(([, id]) => id));
});

test("old addresses still open something sensible", () => {
  assert.equal(viewFromHash("#panel-handoffs"), "overview", "the handoff list moved under the desk");
  assert.equal(viewFromHash("panel-files"), "files");
  assert.equal(viewFromHash("#account"), "account");
  assert.equal(viewFromHash("#create-space"), "create-space");
  assert.equal(viewFromHash("#panel-assistants"), "assistants");
  assert.equal(viewFromHash("#nonsense"), "overview");
  assert.equal(viewFromHash(undefined), "overview");
});
