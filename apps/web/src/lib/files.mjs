export const isTextName = (name) => /\.(txt|md)$/i.test(name);

// A file dropped where nothing handles it would make the browser (or the
// desktop app's webview) open that file in place of AIDrive. One window-level
// guard, installed by the root layout for every page, stops that everywhere.
// While the Files view can upload it registers a handler for its own element:
// a drop anywhere inside that element uploads like a drop on the box, and a
// drop anywhere else does nothing. Before the guard is installed (while the
// page loads), a small inline script in the layout cancels file drops; it
// steps aside once `__aidriveDropGuard` is set.
export const dropGuardFlag = "__aidriveDropGuard";
export const earlyDropGuard = `(function(){function g(e){if(window.${dropGuardFlag})return;var t=e.dataTransfer;if(t&&Array.prototype.indexOf.call(t.types||[],"Files")>=0){e.preventDefault();t.dropEffect="none";}}window.addEventListener("dragover",g);window.addEventListener("drop",g);})();`;

const isFileDrag = (event) => Array.from(event.dataTransfer?.types ?? []).includes("Files");
let dropTarget = null;

export function setFileDropHandler(handler, within) {
  const entry = { handler, within };
  dropTarget = entry;
  return () => {
    if (dropTarget === entry) dropTarget = null;
  };
}

function acceptingHandler(event) {
  if (!dropTarget) return null;
  const inside = dropTarget.within && event.target && dropTarget.within.contains(event.target);
  return inside ? dropTarget.handler : null;
}

export function guardFileDrops(target) {
  const over = (event) => {
    if (!isFileDrag(event)) return;
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = acceptingHandler(event) ? "copy" : "none";
  };
  const drop = (event) => {
    if (!isFileDrag(event)) return;
    // The drop box handles its own drops (and prevents the default first).
    const handled = event.defaultPrevented;
    event.preventDefault();
    const handler = acceptingHandler(event);
    const files = event.dataTransfer?.files;
    if (!handled && handler && files?.length) handler(files);
  };
  target.addEventListener("dragover", over);
  target.addEventListener("drop", drop);
  target[dropGuardFlag] = true;
  return () => {
    target.removeEventListener("dragover", over);
    target.removeEventListener("drop", drop);
    target[dropGuardFlag] = false;
  };
}

// Uploads of one Files panel. Reading a dropped file takes time; if the panel
// goes away meanwhile (another project was opened, the page is closing), the
// bytes must not be sent to the project that is no longer shown. `send` runs
// only while the gate is open; `reading` counts files still being read so the
// panel can warn before leaving.
/** @param {(reading: number) => void} [onChange] */
export function uploadGate(onChange = () => {}) {
  let open = true;
  let reading = 0;
  return {
    get reading() { return reading; },
    get open() { return open; },
    close() { open = false; },
    async readThenSend(file, send) {
      if (!open) return { cancelled: true };
      reading += 1;
      onChange(reading);
      let bytes;
      try {
        bytes = await file.arrayBuffer();
      } finally {
        reading -= 1;
        onChange(reading);
      }
      if (!open) return { cancelled: true };
      return { value: await send(bytes) };
    },
  };
}

// PDF and XLSX files get their text extracted for search.
export const isTextTargetName = (name) => /\.(pdf|xlsx)$/i.test(name);

export const textPending = (status) => status === "queued" || status === "running";

/** @param {{ status: string, detail?: string | null, coverage?: any }} t */
export function textStatusLabel(t) {
  const c = t.coverage ?? {};
  const hidden = Array.isArray(c.hidden_sheets) && c.hidden_sheets.length ? ` Hidden sheets left out: ${c.hidden_sheets.join(", ")}.` : "";
  const reason = t.detail ? ` ${t.detail}` : "";
  switch (t.status) {
    case "not_requested": return "Text not extracted yet.";
    case "queued": return "Text indexing queued.";
    case "running": return "Text indexing in progress.";
    case "done":
      if (typeof c.pages_total === "number") return `Searchable · ${c.pages_total} ${c.pages_total === 1 ? "page" : "pages"}.`;
      if (typeof c.rows_read === "number") return `Searchable · ${c.rows_read.toLocaleString("en-US")} ${c.rows_read === 1 ? "row" : "rows"} with values.${hidden}`;
      return "Searchable.";
    case "partial":
      if (typeof c.pages_total === "number") return `Partially searchable · ${c.pages_read ?? 0} of ${c.pages_total} pages read.${reason}`;
      return `Partially searchable · ${(c.rows_read ?? 0).toLocaleString("en-US")} rows read.${reason}${hidden}`;
    case "empty": return "No extractable text found (the pages may be scanned images).";
    case "password": return "Password required: AIDrive can't read the text of an encrypted file.";
    case "unsupported": return "This file's text can't be extracted (not a PDF or XLSX inside).";
    case "failed": return `Text could not be extracted.${reason}`;
    default: return "";
  }
}

/** @param {{ page?: number, sheet?: string, rows?: number[] }} locator */
export function locatorLabel(locator) {
  if (typeof locator?.page === "number") return `page ${locator.page}`;
  if (locator?.sheet) return Array.isArray(locator.rows) ? `${locator.sheet}, rows ${locator.rows[0]}–${locator.rows[1]}` : locator.sheet;
  return "";
}

// Names worth asking the preview route for. The server decides from the bytes
// and refuses anything that is not really PNG, JPEG or WebP.
export const isPreviewName = (name) => /\.(png|jpe?g|webp)$/i.test(name);

// Big originals are not fetched on their own: a thumbnail would cost the
// whole file, so large versions get no thumbnail and the main view asks first.
export const previewLimits = { thumbnail: 1024 * 1024, auto: 8 * 1024 * 1024 };

// The preview's states: "show" (an <img>), "ask" (a Show preview button),
// "checking" (an <img> error is being explained), "unsupported" (the route
// refused the bytes with 415) and "failed" (anything else; Try again shows it
// once more).
export function previewStart(size, small) {
  return (size ?? 0) > (small ? previewLimits.thumbnail : previewLimits.auto) ? "ask" : "show";
}

export function previewNext(state, event) {
  switch (event.type) {
    case "show":
    case "retry":
      return "show";
    case "error":
      return "checking";
    case "explained":
      return event.status === 415 ? "unsupported" : "failed";
    case "unreachable":
      return "failed";
    default:
      return state;
  }
}

const labels = {
  pdf: "PDF", docx: "Word", doc: "Word", xlsx: "Excel", xls: "Excel", pptx: "PowerPoint", ppt: "PowerPoint",
  odt: "Document", ods: "Spreadsheet", png: "PNG image", jpg: "JPEG image", jpeg: "JPEG image", gif: "GIF image",
  webp: "WebP image", svg: "SVG image", zip: "ZIP", gz: "Archive", tar: "Archive", "7z": "Archive",
  csv: "CSV", json: "JSON", md: "Markdown", txt: "Text", mp3: "Audio", wav: "Audio", mp4: "Video", mov: "Video",
};

export function typeLabel(name) {
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) return "File";
  const ext = name.slice(dot + 1).toLowerCase();
  return labels[ext] ?? `${ext.toUpperCase()} file`;
}

export function formatSize(n) {
  if (n < 1024) return `${n.toLocaleString("en-US")} ${n === 1 ? "byte" : "bytes"}`;
  const units = ["KB", "MB", "GB"];
  let value = n / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) { value /= 1024; unit += 1; }
  return `${value.toLocaleString("en-US", { maximumFractionDigits: 1 })} ${units[unit]}`;
}

export const uploadUrl = (endpoint, name, requestId) =>
  `${endpoint}/upload?name=${encodeURIComponent(name)}&request_id=${encodeURIComponent(requestId)}`;

export const replaceUrl = (endpoint, fileId, baseVersionId, requestId) =>
  `${endpoint}/${fileId}/content?base_version_id=${encodeURIComponent(baseVersionId)}&request_id=${encodeURIComponent(requestId)}`;

export const tooLarge = (file, limit) =>
  file.size > limit ? `${file.name} is ${formatSize(file.size)}; the limit is ${formatSize(limit)}.` : null;

const rawMessages = {
  version_conflict: "Someone saved a newer version while you were uploading. Your file was not saved. Download the latest version or upload again on top of it.",
  request_conflict: "This upload ID was already used for different bytes. Choose the file again.",
  invalid_filename: "Choose a name without slashes or control characters (up to 255 characters).",
  file_too_large: "This file is larger than the space allows.",
  invalid_text: "This .md or .txt file is not valid UTF-8 text.",
  name_taken: "A file with this name already exists. Open it and upload a new version instead.",
  read_only: "You can download files in this space but not upload.",
  not_found: "This file or space is unavailable to your account.",
  unauthenticated: "Your session ended. Sign in again, then upload again.",
};

export async function sendRaw(fetcher, url, method, bytes) {
  try {
    const response = await fetcher(url, { method, headers: { "content-type": "application/octet-stream" }, body: bytes });
    const body = await response.json().catch(() => null);
    if (response.ok && body?.version_id) return { value: body, ambiguous: false };
    const ambiguous = response.status >= 500 || response.ok;
    return {
      error: ambiguous ? "Upload was not confirmed. Retry: the same upload will not create a second version." : rawMessages[body?.error] ?? "The upload was rejected.",
      code: ambiguous ? undefined : body?.error,
      ambiguous,
    };
  } catch {
    return { error: "Connection lost. The upload may have been saved. Retry: the same upload will not create a second version.", ambiguous: true };
  }
}

// Who saved a version: the assistant key's name, else the person's email.
// Older APIs return only IDs, so those stay as the fallback.
export function authorName(v) {
  if (v.agent_id) return v.agent_name || `an assistant (key ${v.agent_id.slice(0, 8)})`;
  return v.actor_email || `a person (${v.actor_id.slice(0, 8)})`;
}

export function formatWhen(iso, now = Date.now()) {
  const at = Date.parse(iso);
  if (Number.isNaN(at)) return "";
  const seconds = Math.max(0, Math.round((now - at) / 1000));
  if (seconds < 60) return "just now";
  if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`;
  if (seconds < 86400) return `${Math.floor(seconds / 3600)} h ago`;
  const days = Math.floor(seconds / 86400);
  if (days === 1) return "yesterday";
  if (days < 7) return `${days} days ago`;
  return new Date(at).toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" });
}
