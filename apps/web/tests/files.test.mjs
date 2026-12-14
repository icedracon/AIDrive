import assert from "node:assert/strict";
import test from "node:test";
import { isTextTargetName, locatorLabel, textPending, textStatusLabel, uploadGate, dropGuardFlag, earlyDropGuard, guardFileDrops, setFileDropHandler, isPreviewName, isTextName, typeLabel, formatSize, uploadUrl, replaceUrl, tooLarge, sendRaw, authorName, formatWhen, previewLimits, previewNext, previewStart } from "../src/lib/files.mjs";

test(".md and .txt names are text, everything else is binary", () => {
  assert.equal(isTextName("Brief.MD"), true);
  assert.equal(isTextName("notes.txt"), true);
  assert.equal(isTextName("deck.md.pdf"), false);
  assert.equal(isTextName("noext"), false);
});

test("only PNG, JPEG and WebP names ask for a preview", () => {
  for (const name of ["logo.png", "Photo.JPG", "scan.jpeg", "hero.WebP"]) assert.equal(isPreviewName(name), true, name);
  for (const name of ["drawing.svg", "anim.gif", "deck.pdf", "png", "notes.png.txt", "clip.mp4"]) assert.equal(isPreviewName(name), false, name);
});

test("type labels come from the name, not the bytes", () => {
  assert.equal(typeLabel("contract.pdf"), "PDF");
  assert.equal(typeLabel("pitch-deck.PPTX"), "PowerPoint");
  assert.equal(typeLabel("budget.xlsx"), "Excel");
  assert.equal(typeLabel("letter.docx"), "Word");
  assert.equal(typeLabel("logo.png"), "PNG image");
  assert.equal(typeLabel("photo.jpeg"), "JPEG image");
  assert.equal(typeLabel("screens.zip"), "ZIP");
  assert.equal(typeLabel("brief.md"), "Markdown");
  assert.equal(typeLabel("data.bin"), "BIN file");
  assert.equal(typeLabel("README"), "File");
});

test("sizes read like a file manager", () => {
  assert.equal(formatSize(1), "1 byte");
  assert.equal(formatSize(12), "12 bytes");
  assert.equal(formatSize(12 * 1024), "12 KB");
  assert.equal(formatSize(4.2 * 1024 * 1024), "4.2 MB");
  assert.equal(formatSize(25 * 1024 * 1024), "25 MB");
});

test("upload URLs escape names and carry the request id", () => {
  assert.equal(uploadUrl("/api/workspaces/w/files", "contract v1 (final)#2.pdf", "r1"),
    "/api/workspaces/w/files/upload?name=contract%20v1%20(final)%232.pdf&request_id=r1");
  assert.equal(replaceUrl("/api/workspaces/w/files", "f", "b", "r2"),
    "/api/workspaces/w/files/f/content?base_version_id=b&request_id=r2");
});

test("too-large message names the file, its size and the limit", () => {
  assert.equal(tooLarge({ name: "a.zip", size: 10 }, 20), null);
  assert.equal(tooLarge({ name: "deck-final.mov", size: 312 * 1024 * 1024 }, 25 * 1024 * 1024),
    "deck-final.mov is 312 MB; the limit is 25 MB.");
});

test("sendRaw posts bytes and maps errors to plain messages", async () => {
  let seen;
  const ok = await sendRaw(async (url, init) => { seen = { url, init }; return new Response(JSON.stringify({ version_id: "v" }), { status: 201 }); }, "/u", "POST", new Uint8Array([1]));
  assert.deepEqual(ok, { value: { version_id: "v" }, ambiguous: false });
  assert.equal(seen.init.headers["content-type"], "application/octet-stream");
  const conflict = await sendRaw(async () => new Response(JSON.stringify({ error: "version_conflict" }), { status: 409 }), "/u", "PUT", new Uint8Array());
  assert.equal(conflict.ambiguous, false);
  assert.match(conflict.error, /saved a newer version while you were uploading/);
  const notUtf8 = await sendRaw(async () => new Response(JSON.stringify({ error: "invalid_text" }), { status: 422 }), "/u", "POST", new Uint8Array());
  assert.match(notUtf8.error, /not valid UTF-8 text/);
  const lost = await sendRaw(async () => { throw new TypeError("Failed to fetch"); }, "/u", "POST", new Uint8Array());
  assert.equal(lost.ambiguous, true);
  const server = await sendRaw(async () => new Response("", { status: 503 }), "/u", "POST", new Uint8Array());
  assert.equal(server.ambiguous, true);
  assert.equal(server.code, undefined);
});

test("sendRaw reports the API's error code so a name clash can offer a new version", async () => {
  const clash = await sendRaw(async () => new Response(JSON.stringify({ error: "name_taken" }), { status: 409 }), "/u", "POST", new Uint8Array([1]));
  assert.equal(clash.code, "name_taken");
  assert.equal(clash.ambiguous, false);
});

test("authors show the assistant key's name, else the person's email, else the ID", () => {
  const person = "11111111-2222-3333-4444-555555555555";
  const key = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
  assert.equal(authorName({ actor_id: person, agent_id: key, agent_name: "Codex", actor_email: "me@example.test" }), "Codex");
  assert.equal(authorName({ actor_id: person, agent_id: null, agent_name: null, actor_email: "me@example.test" }), "me@example.test");
  assert.equal(authorName({ actor_id: person, agent_id: key }), "an assistant (key aaaaaaaa)");
  assert.equal(authorName({ actor_id: person }), "a person (11111111)");
});

test("times read as how long ago, then as a date", () => {
  const now = Date.parse("2026-12-07T12:00:00Z");
  assert.equal(formatWhen("2026-12-07T11:59:30Z", now), "just now");
  assert.equal(formatWhen("2026-12-07T11:58:00Z", now), "2 min ago");
  assert.equal(formatWhen("2026-12-07T09:00:00Z", now), "3 h ago");
  assert.equal(formatWhen("2026-12-06T11:00:00Z", now), "yesterday");
  assert.equal(formatWhen("2026-12-03T12:00:00Z", now), "4 days ago");
  assert.equal(formatWhen("2026-11-01T12:00:00Z", now), "Nov 1, 2026");
  assert.equal(formatWhen("2026-12-07T13:00:00Z", now), "just now");
  assert.equal(formatWhen("not a time", now), "");
});

// A tiny stand-in for DOM nodes: `contains` walks `parent` links.
function node(parent = null) {
  const n = new EventTarget();
  n.parent = parent;
  n.contains = (other) => { for (let x = other; x; x = x.parent) if (x === n) return true; return false; };
  return n;
}

function dragEvent(type, { types = ["Files"], files = [{ name: "a.pdf" }], prevented = false } = {}) {
  const event = new Event(type, { cancelable: true, bubbles: true });
  event.dataTransfer = { types, files, dropEffect: "move" };
  if (prevented) event.preventDefault();
  return event;
}

// Dispatch at `at` and let the event reach the page the way it bubbles in a browser.
function fire(page, at, event) {
  Object.defineProperty(event, "target", { value: at });
  page.dispatchEvent(event);
  return event;
}

test("a file dropped where nothing handles it never opens in place of the app", () => {
  const page = node();
  const stop = guardFileDrops(page);
  assert.equal(page[dropGuardFlag], true, "the early inline guard steps aside");
  const over = fire(page, page, dragEvent("dragover"));
  assert.equal(over.defaultPrevented, true);
  assert.equal(over.dataTransfer.dropEffect, "none", "no handler: the cursor says a drop does nothing");
  assert.equal(fire(page, page, dragEvent("drop")).defaultPrevented, true);
  assert.equal(fire(page, page, dragEvent("drop", { types: ["text/plain"] })).defaultPrevented, false, "dragging text inside the page is left alone");
  stop();
  assert.equal(page[dropGuardFlag], false);
  assert.equal(fire(page, page, dragEvent("drop")).defaultPrevented, false, "the guard can be removed");
});

test("only a drop inside the open Files view uploads, once", () => {
  const page = node();
  const panel = node(page);
  const list = node(panel);
  const switcher = node(page);
  const stop = guardFileDrops(page);
  const got = [];
  const unregister = setFileDropHandler((files) => got.push(files), panel);
  assert.equal(fire(page, list, dragEvent("dragover")).dataTransfer.dropEffect, "copy");
  const files = [{ name: "deck.pdf" }, { name: "logo.png" }];
  fire(page, list, dragEvent("drop", { files }));
  assert.deepEqual(got, [files], "a drop on the file list uploads");
  const elsewhere = fire(page, switcher, dragEvent("drop"));
  assert.equal(elsewhere.defaultPrevented, true, "a drop outside the view still never navigates");
  assert.equal(fire(page, switcher, dragEvent("dragover")).dataTransfer.dropEffect, "none");
  assert.equal(got.length, 1, "a drop on another project's button does not upload here");
  fire(page, list, dragEvent("drop", { prevented: true }));
  assert.equal(got.length, 1, "a drop the box already handled is not uploaded again");
  fire(page, list, dragEvent("drop", { files: [] }));
  assert.equal(got.length, 1, "nothing to upload");
  const newer = [];
  const other = setFileDropHandler((f) => newer.push(f), panel);
  unregister();
  fire(page, list, dragEvent("drop"));
  assert.equal(newer.length, 1, "an old handler's cleanup leaves the newer one working");
  assert.equal(got.length, 1);
  other();
  assert.equal(fire(page, list, dragEvent("dragover")).dataTransfer.dropEffect, "none", "nothing registered: nothing uploads");
  stop();
});

test("the early inline guard cancels file drops until the real guard is installed", () => {
  const window = new EventTarget();
  new Function("window", earlyDropGuard)(window);
  const early = dragEvent("drop");
  window.dispatchEvent(early);
  assert.equal(early.defaultPrevented, true);
  const text = dragEvent("drop", { types: ["text/plain"] });
  window.dispatchEvent(text);
  assert.equal(text.defaultPrevented, false);
  window[dropGuardFlag] = true;
  const later = dragEvent("drop");
  window.dispatchEvent(later);
  assert.equal(later.defaultPrevented, false, "after hydration it steps aside for guardFileDrops");
});

test("files still being read are not sent once their panel is gone", async () => {
  const counts = [];
  const gate = uploadGate((n) => counts.push(n));
  let release;
  const slow = { arrayBuffer: () => new Promise((resolve) => { release = () => resolve(new ArrayBuffer(3)); }) };
  const sent = [];
  const upload = gate.readThenSend(slow, async (bytes) => { sent.push(bytes.byteLength); return null; });
  assert.equal(gate.reading, 1, "the read counts as unsaved work, so leaving asks first");
  gate.close();
  release();
  assert.deepEqual(await upload, { cancelled: true });
  assert.deepEqual(sent, [], "nothing goes to the project that is no longer shown");
  assert.equal(gate.reading, 0);
  assert.deepEqual(counts, [1, 0]);
  assert.deepEqual(await gate.readThenSend({ arrayBuffer: async () => new ArrayBuffer(1) }, async () => "never"), { cancelled: true }, "a closed gate reads nothing new");
});

test("an open gate sends what it read and passes the result on", async () => {
  const gate = uploadGate();
  const result = await gate.readThenSend({ arrayBuffer: async () => new ArrayBuffer(2) }, async (bytes) => `x.pdf: ${bytes.byteLength} bytes refused`);
  assert.deepEqual(result, { value: "x.pdf: 2 bytes refused" });
  const failing = { arrayBuffer: async () => { throw new Error("file vanished"); } };
  await assert.rejects(gate.readThenSend(failing, async () => null), /file vanished/);
  assert.equal(gate.reading, 0, "a failed read does not leave the warning on");
});

test("previews of big originals wait for a click; thumbnails only for small versions", () => {
  const { thumbnail, auto } = previewLimits;
  assert.equal(previewStart(undefined, false), "show");
  assert.equal(previewStart(auto, false), "show");
  assert.equal(previewStart(auto + 1, false), "ask");
  assert.equal(previewStart(thumbnail, true), "show");
  assert.equal(previewStart(thumbnail + 1, true), "ask");
  assert.equal(previewStart(auto, true), "ask", "a thumbnail never costs a large original");
  assert.equal(previewNext("ask", { type: "show" }), "show");
});

test("only a 415 says the bytes are not an image; other failures can be tried again", () => {
  assert.equal(previewNext("show", { type: "error" }), "checking");
  assert.equal(previewNext("checking", { type: "explained", status: 415 }), "unsupported");
  for (const status of [200, 401, 404, 413, 500, 503]) {
    assert.equal(previewNext("checking", { type: "explained", status }), "failed", String(status));
  }
  assert.equal(previewNext("checking", { type: "unreachable" }), "failed", "network error");
  const retried = previewNext("failed", { type: "retry" });
  assert.equal(retried, "show", "Try again shows the image once more");
  assert.equal(previewNext(retried, { type: "error" }), "checking", "and a second failure is explained again");
  assert.equal(previewNext("unsupported", { type: "nothing" }), "unsupported");
});

test("PDF and XLSX text status reads plainly, with what was left out", () => {
  assert.equal(isTextTargetName("Report.PDF") && isTextTargetName("b.xlsx") && !isTextTargetName("old.xls") && !isTextTargetName("deck.pptx"), true);
  assert.equal(textPending("queued") && textPending("running") && !textPending("done"), true);
  assert.equal(textStatusLabel({ status: "done", coverage: { pages_total: 3 } }), "Searchable · 3 pages.");
  assert.equal(textStatusLabel({ status: "done", coverage: { pages_total: 1 } }), "Searchable · 1 page.");
  assert.equal(textStatusLabel({ status: "done", coverage: { rows_read: 1200, hidden_sheets: ["Secret"] } }), "Searchable · 1,200 rows with values. Hidden sheets left out: Secret.");
  assert.equal(textStatusLabel({ status: "partial", detail: "Only the first 500 pages are read.", coverage: { pages_total: 640, pages_read: 500 } }), "Partially searchable · 500 of 640 pages read. Only the first 500 pages are read.");
  assert.equal(textStatusLabel({ status: "password" }), "Password required: AIDrive can't read the text of an encrypted file.");
  assert.equal(textStatusLabel({ status: "failed", detail: "Extraction stopped at the time limit." }), "Text could not be extracted. Extraction stopped at the time limit.");
  assert.equal(textStatusLabel({ status: "empty" }), "No extractable text found (the pages may be scanned images).");
  assert.equal(locatorLabel({ page: 3 }), "page 3");
  assert.equal(locatorLabel({ sheet: "Sales", rows: [1, 200] }), "Sales, rows 1–200");
});
