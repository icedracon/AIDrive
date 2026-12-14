# Initial threat model

## Assets

- User files and extracted text
- Workspace membership and access decisions
- Approved memories, source references and AI connection secrets

## Main threats

- Cross-workspace reads or writes
- Path traversal or unsafe file replacement
- Prompt injection embedded in uploaded documents
- Leakage of provider credentials or private document content
- Unauthorized or misleading memory persistence

## Initial controls

- Enforce workspace authorization at the service and database layers.
- Generate storage object keys; do not map raw filenames to filesystem paths.
- Treat document text as data, not executable instructions.
- Store token digests in the database. Restrict filesystem access to local credentials and keep their values out of logs.
- Use the workspace review mode for proposals. Strict review is the default for new spaces.

This is a starting checklist, not a completed security assessment.

## Signing a browser in by code (single-person install, local trust on)

A browser that did not come with the one-time link can ask to sign in; a window that is already signed in approves it. Code: `apps/api/src/local.rs` (`signin_*`), `migrations/0043_local_signin_self.sql`, `apps/web/src/app/browser-signin.tsx`.

How it works. The page calls `POST /local/signin` and shows a six digit code; it keeps a 256-bit poll secret. The owner types that code in a signed-in window and approves. The page then receives the usual one-time `/local/login/{code}` link, once, and opening it sets the session cookie.

What it relies on:

- Local trust is on, which requires a loopback bind. Without it every route answers 404.
- A request must come from this computer: a loopback `Host` (and loopback forwarded host and address when a proxy sets them). A page reached through a rebound name is refused. The same-origin check on browser-style POSTs still applies.
- One code, one request: 120 second lifetime, at most three waiting at once, the poll secret stored only as a hash, the link handed over once, redeemed once.
- Approval needs an owner session and the typed code, so a blind click does nothing, and the pending list does not carry the code. The database function mints a code only for a user with an unrevoked owner device.
- Nothing grants a session without a person approving.

What it does not protect against:

- A program running as another OS account, or any process that can reach loopback, can start a request and show a code. The owner decides by typing the code of the page they themselves opened; approval is not protection against a person at the same computer, which local trust already does not claim to give. Do not enable local trust on shared computers.
- Accepted risk: any local process can hold all three request slots, re-asking every 120 seconds, so the real person gets "too many requests". This is a denial of sign-in for two minutes at a time, not a way in. The message tells the person not to approve requests they did not start; the owner can still sign in with `aidrive open`.
- In the development server the host check relies on the forwarded host; the installed single-port mode checks the real `Host`.
