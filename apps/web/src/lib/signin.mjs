// Browser sign-in by code (see apps/api/src/local.rs): pure helpers, so the
// wording and the state handling are tested without a browser.

export const formatCode = (code) => (/^\d{6}$/.test(String(code)) ? `${code.slice(0, 3)} ${code.slice(3)}` : String(code));

// What the page shows for the server's answer to a poll.
export function describeStatus(answer) {
  switch (answer?.state) {
    case "pending":
      return { kind: "waiting", seconds: Number.isFinite(answer.expires_in) ? answer.expires_in : null };
    case "approved": {
      // Only the sign-in path on this page's own origin is followed, so the
      // session cookie lands where the person is.
      const path = typeof answer.url === "string" ? answer.url.replace(/^https?:\/\/[^/]+/, "") : "";
      return /^\/api\/local\/login\/[0-9a-f]{64}$/.test(path)
        ? { kind: "signed-in", path }
        : { kind: "failed", text: "The sign-in answer was not understood. Try again." };
    }
    case "denied":
      return { kind: "failed", text: "The request was declined in AIDrive. Start again if it was you." };
    case "expired":
      return { kind: "failed", text: "The request ran out of time. Start again." };
    default:
      return { kind: "failed", text: "AIDrive could not be reached. Check that it is running, then try again." };
  }
}

// Requests the signed-in owner is asked to decide on.
export function describeRequests(list) {
  const requests = Array.isArray(list?.requests) ? list.requests : [];
  return requests
    .filter((r) => typeof r?.id === "string" && /^[0-9a-f]{16}$/.test(r.id))
    .map((r) => ({ id: r.id, seconds: Number.isFinite(r.expires_in) ? r.expires_in : 0 }));
}

// The code the owner typed, or null when it is not six digits.
export function typedCode(text) {
  const digits = String(text ?? "").replace(/\D/g, "");
  return digits.length === 6 ? digits : null;
}
