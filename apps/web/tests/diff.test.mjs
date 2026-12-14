import assert from "node:assert/strict";
import test from "node:test";
import { collapse, countChanges, diffLines } from "../src/lib/diff.mjs";

const shape = (diff) => diff.map((l) => `${{ same: " ", add: "+", del: "-" }[l.type]}${l.text}`);

test("an added, a removed and an unchanged line", () => {
  assert.deepEqual(shape(diffLines("a\nb\nc\n", "a\nc\nd\n")), [" a", "-b", " c", "+d"]);
});

test("a changed line is a removal and an addition", () => {
  assert.deepEqual(shape(diffLines("one\ntwo\nthree", "one\n2\nthree")), [" one", "-two", "+2", " three"]);
});

test("identical text has no changes, empty text is fine", () => {
  assert.deepEqual(countChanges(diffLines("x\ny", "x\ny")), { added: 0, removed: 0 });
  assert.deepEqual(shape(diffLines("", "first\nsecond")), ["+first", "+second"]);
  assert.deepEqual(shape(diffLines("gone", "")), ["-gone"]);
  assert.deepEqual(diffLines("", ""), []);
});

test("Windows and Unix line endings compare equal", () => {
  assert.deepEqual(countChanges(diffLines("a\r\nb\r\n", "a\nb\n")), { added: 0, removed: 0 });
});

test("counts of changes", () => {
  assert.deepEqual(countChanges(diffLines("a\nb\nc", "a\nB\nc\nd")), { added: 2, removed: 1 });
});

test("a part too big to compare says so instead of freezing", () => {
  const big = Array.from({ length: 3000 }, (_, i) => `line ${i}`).join("\n");
  const other = Array.from({ length: 3000 }, (_, i) => `other ${i}`).join("\n");
  assert.equal(diffLines(big, other), null);
  assert.notEqual(diffLines(big, big + "\nmore"), null, "a long common part is not counted");
});

test("long unchanged stretches fold into one marker", () => {
  const lines = Array.from({ length: 20 }, (_, i) => `l${i}`);
  const changed = [...lines.slice(0, 10), "CHANGED", ...lines.slice(11)];
  const folded = collapse(diffLines(lines.join("\n"), changed.join("\n")), 2);
  assert.deepEqual(folded.map((l) => l.type), ["skip", "same", "same", "del", "add", "same", "same", "skip"]);
  assert.equal(folded[0].count, 8);
  assert.equal(folded[7].count, 7);
});
