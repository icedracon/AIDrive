// A line diff for the version timeline: no dependency, bounded cost.

function splitLines(text) {
  const normal = String(text ?? "").replace(/\r\n/g, "\n");
  if (normal === "") return [];
  const lines = normal.split("\n");
  if (lines[lines.length - 1] === "") lines.pop();
  return lines;
}

// Returns [{type: "same" | "add" | "del", text}], or null when the part that
// differs is too big to compare line by line (cells = lines before x lines after).
export function diffLines(before, after, { maxCells = 1_000_000 } = {}) {
  const a = splitLines(before);
  const b = splitLines(after);
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start++;
  let endA = a.length;
  let endB = b.length;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) { endA--; endB--; }
  const left = a.slice(start, endA);
  const right = b.slice(start, endB);
  const n = left.length;
  const m = right.length;
  if (n * m > maxCells) return null;
  const width = m + 1;
  const table = new Uint32Array((n + 1) * width);
  for (let i = n - 1; i >= 0; i--) {
    for (let j = m - 1; j >= 0; j--) {
      table[i * width + j] = left[i] === right[j]
        ? table[(i + 1) * width + j + 1] + 1
        : Math.max(table[(i + 1) * width + j], table[i * width + j + 1]);
    }
  }
  const out = a.slice(0, start).map((text) => ({ type: "same", text }));
  let i = 0;
  let j = 0;
  while (i < n && j < m) {
    if (left[i] === right[j]) { out.push({ type: "same", text: left[i] }); i++; j++; }
    else if (table[(i + 1) * width + j] >= table[i * width + j + 1]) out.push({ type: "del", text: left[i++] });
    else out.push({ type: "add", text: right[j++] });
  }
  while (i < n) out.push({ type: "del", text: left[i++] });
  while (j < m) out.push({ type: "add", text: right[j++] });
  for (let k = endA; k < a.length; k++) out.push({ type: "same", text: a[k] });
  return out;
}

export function countChanges(diff) {
  let added = 0;
  let removed = 0;
  for (const line of diff ?? []) {
    if (line.type === "add") added++;
    else if (line.type === "del") removed++;
  }
  return { added, removed };
}

// Long unchanged stretches become one {type: "skip", count} marker; `context`
// unchanged lines stay on each side of a change.
export function collapse(diff, context = 3) {
  const keep = new Array(diff.length).fill(false);
  diff.forEach((line, index) => {
    if (line.type === "same") return;
    for (let k = Math.max(0, index - context); k <= Math.min(diff.length - 1, index + context); k++) keep[k] = true;
  });
  const out = [];
  let skipped = 0;
  diff.forEach((line, index) => {
    if (keep[index]) {
      if (skipped) { out.push({ type: "skip", count: skipped }); skipped = 0; }
      out.push(line);
    } else skipped++;
  });
  if (skipped) out.push({ type: "skip", count: skipped });
  return out;
}
