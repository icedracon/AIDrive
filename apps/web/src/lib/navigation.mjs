// What the console's top bar shows, and where an address (#hash) leads.
// Three nouns and Settings on the surface; everything else under More.

// [label, view id, icon]
export const PRIMARY = [
  ["Files", "files", "file"],
  ["Handoffs", "overview", "handoff"],
  ["Assistants", "assistants", "chat"],
  ["Settings", "account", "settings"],
];

export const MORE = [
  ["Chats", "messages", "chat"],
  ["Projects", "spaces", "drive"],
  ["Memory", "knowledge", "memory"],
  ["Map", "map", "map"],
  ["Review", "review", "review"],
  ["Activity", "activity", "activity"],
  ["Sessions", "sessions", "sessions"],
];

export const VIEWS = ["overview", "assistants", "messages", "spaces", "create-space", "knowledge", "account", "map", "review", "files", "activity", "sessions"];

// "#panel-handoffs" (the old address of the handoff list) opens the desk page, which now holds the list.
export function viewFromHash(hash) {
  const id = String(hash ?? "").replace(/^#/, "").replace(/^panel-/, "");
  if (id === "handoffs") return "overview";
  return VIEWS.includes(id) ? id : "overview";
}

// The More button counts as current on any page it leads to.
export const moreViews = () => MORE.map(([, id]) => id);
