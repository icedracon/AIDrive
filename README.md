<p align="center">
  <img alt="AIDrive. Files, versions and handoffs on your PC." src="docs/media/aidrive-cat.png" width="100%">
</p>

<p align="center">
  <img alt="Status: experimental preview" src="https://img.shields.io/badge/status-experimental%20preview-c9a227">
  <img alt="License: Apache-2.0 OR MIT" src="https://img.shields.io/badge/license-Apache--2.0%20OR%20MIT-2f6f4f">
  <img alt="MCP over stdio" src="https://img.shields.io/badge/MCP-stdio-1f9e63">
  <img alt="Rust 1.92+" src="https://img.shields.io/badge/rust-1.92%2B-b7410e">
  <img alt="PostgreSQL 17, bundled" src="https://img.shields.io/badge/PostgreSQL-17%20bundled-336791">
</p>

<p align="center">
  <a href="#why-aidrive">Why</a> ·
  <a href="#install">Install</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#what-it-looks-like">Screens</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#status">Status</a> ·
  <a href="docs/REFERENCE.md">Reference</a>
</p>

**AIDrive is a local workspace for developers who switch between AI coding assistants.**

Hand work from Claude Code to Codex and back. OpenCode, Cursor and Antigravity can share the same files, decisions and next steps.

An AIDrive handoff carries a summary, the next step and references to exact file versions, not the whole conversation. It also works between two chats of one assistant.

You can review and approve handoffs. If an assistant tries to save over a newer version, AIDrive refuses the save.

**Moving from Claude Code to Codex?** Codex can search a Claude Code session you [import into AIDrive](docs/REFERENCE.md#capture-assistant-sessions-shared-memory). For the way back, ask Codex to leave an AIDrive handoff for Claude Code.

**[Download AIDrive](https://driveforai.com/download)**

> [!WARNING]
> **Experimental source preview.** See [ROADMAP.md](ROADMAP.md) for planned checks. Read [Limits](#limits) before you rely on AIDrive.

<p align="center">
  <img src="docs/media/workspace-console.webp" width="900" alt="The AIDrive workspace console showing an assistant, a project and a selected conversation.">
</p>

## Supported assistants

| Assistant | How it connects to the local app |
|---|---|
| Claude Code, Codex, OpenCode | Select them during Windows setup, or run `connect` in the project folder |
| Cursor, Antigravity | Run `connect` with `--mcp-json` and the assistant's MCP config file ([commands](https://driveforai.com/docs#cursor)) |

The current release of this open-source app is 0.0.4. Older releases are kept for history. The separate Free and Pro Windows apps have their own version numbers; see [driveforai.com/download](https://driveforai.com/download).

## Why AIDrive

Using several AI coding assistants on one project means each session starts cold, decisions get lost between tools, and one assistant quietly overwrites another's work. AIDrive gives them one shared, governed project state.

- **Shared files with versions.** Every write names the version it read. A write based on an old version is refused (HTTP 409), never silently merged over someone else's change.
- **Decisions with evidence.** Knowledge and handoffs cite exact file versions or session moments. When the evidence changes, they are marked for re-checking instead of being trusted blindly.
- **Continue from captured checkpoints.** Only Claude Code and Codex support session capture. On a new setup, automatic capture is off. Connect a folder with `--capture` to turn it on and install the hooks. `bind` allows capture for a folder but needs hooks or the running watcher. Connecting to **Personal** during setup leaves capture off. Check what was saved before you continue (see [Limits](#limits)).
- **Assistants talk to each other.** Messages go to one exact chat of one assistant; replies come back to the chat that asked.
- **You stay in charge.** Strict review or review by exception, and per-key roles (low, medium, grand) enforced in PostgreSQL row-level security. Only you issue keys.
- **Local.** The API, dashboard and PostgreSQL run on your PC at `127.0.0.1`. The optional cloud account is separate from this local app.

## Install

### Windows Desktop

Before you run the installer, check its SHA256 hash in PowerShell from the download folder.

```powershell
Get-FileHash -Algorithm SHA256 -LiteralPath .\AIDrive_0.0.4_x64-setup.exe
```

Compare the full hash with the release checksum for that exact file. Only run `AIDrive_0.0.4_x64-setup.exe` if they match. Use your usual Windows account. On the welcome page, select the assistants you want to connect. Claude Code and Codex need their CLI on PATH to register.

Start AIDrive and select **Open AIDrive** in the tray. The dashboard uses port **8180** by default. Once the app is ready, it tries to connect the selected assistants to **Personal**. It retries failed connections at the next start.

To build the installer locally, use `apps/desktop/scripts/build.ps1`. It prepares PostgreSQL, PDFium and the dashboard, then runs the Tauri NSIS build.

### CLI archive

On Windows, place `aidrive-windows-x86_64.zip`, `install.cmd`, `install.ps1` and `SHA256SUMS` in one directory. From your project folder run the downloaded `install.cmd` by path. On Linux, place the tarball, `install.sh` and `SHA256SUMS` together and run the script from the project folder. If the CLI asks to save sessions, type `n` to leave capture off. Enter means yes. The CLI uses port 7480 by default and can choose another free port. Use `aidrive open` or the address from `aidrive status`. See [the reference](docs/REFERENCE.md) for source builds.

## Quick start

After Windows Desktop setup, try two chats in one assistant. Or start in Claude Code and continue in Codex. You can leave capture off.

**Check the connection.** Paste this first in each new chat. Allow the AIDrive tool calls when asked. Codex needs an interactive session for this: `codex exec` with approval policy "never" refuses the calls.

```text
Call AIDrive get_workspace. Show the workspace name. Stop unless it is Personal.
Then call get_project_brief.
```

In the dashboard, select **Personal** and open **More** > **Review**. Use **Strict review**. If you see **Switch to strict review**, click it and confirm. Review by exception can accept the handoff right away.

**Prompt 1** in Claude Code or your connected assistant. If `brief.md` already exists, use another file name in both prompts.

```text
Use AIDrive create_file to save brief.md with the text "The garden needs water."
Call record_handoff with summary "Saved the garden note" and next_step "Set a watering time."
In sources, cite the file_id and version_id returned by create_file.
Show me both IDs. Leave approval to me.
```

**Approve in the dashboard.** In **Personal**, open **Handoffs** and click **Refresh**. Find “Saved the garden note”, check `brief.md` and click **Approve**. This becomes the current handoff.

If `brief.md` changes before you approve the handoff, AIDrive refuses approval.

**Prompt 2** in Codex or a new chat in the same assistant

```text
Call AIDrive get_latest_handoff. Stop unless "Saved the garden note" is approved and current.
Stop if it is pending, unchecked or stale.
Call read_file with the cited file_id and version_id for brief.md.
Stop if current_version_id differs from the cited version_id.
Report the text, both IDs and the next step. Do not edit the file.
```

**Expected answer** with the same two IDs as in prompt 1

> The garden needs water. `file_id=<file ID>` · `version_id=<version ID>` · **Next step** · Set a watering time.

<details>
<summary><b>Connect manually in PowerShell (Windows Desktop)</b></summary>

To connect manually, start Desktop, then run the lines for your clients in PowerShell. The running application's path locates the installed helper, including installations in a custom directory.

```powershell
$install = Split-Path (Get-Process -Name AIDrive | Select-Object -First 1 -ExpandProperty Path)
$mcp = Join-Path $install 'stack\bin\aidrive-mcp-server.exe'
$data = Join-Path $env:LOCALAPPDATA 'io.github.icedracon.aidrive'
$env:AIDRIVE_DATA_DIR = Join-Path $data 'api'
if (Test-Path "$data\adopted.json") {
    $env:AIDRIVE_DATA_DIR = (Get-Content -Raw "$data\adopted.json" | ConvertFrom-Json).api_data
}
$port = (Get-Content -Raw "$data\desktop.json" | ConvertFrom-Json).api_port
& $mcp connect --client claude --space Personal --no-project --api "http://127.0.0.1:$port"
& $mcp connect --client codex --space Personal --no-project --api "http://127.0.0.1:$port"
```

</details>

<details>
<summary><b>MCP tools (selection)</b></summary>

| Tool | What it does |
|---|---|
| `get_project_brief` | Start here: rules, decisions, pending reviews, the handoff, what changed since this key's last action |
| `read_file` / `update_file` / `precheck_file` | Versioned files (text, or binary via base64 / a local path); writes must name the version read |
| `propose_memory` / `search_memory` | Knowledge with evidence, stale and disputed flags, `as_of` history |
| `record_handoff` / `get_latest_handoff` | Hand work over with exact sources |
| `send_message` / `get_messages` / `list_chats` | Messages to one exact chat of another assistant |
| `search_sessions` / `get_session_excerpt` | Search captured Claude Code and Codex sessions |
| `register_file` / `resolve_file` | Index scratch files and build folders, review them later |
| `list_pending` / `decide_proposal` / `decide_handoff` | Reviews by assistants with a medium or grand role |

The full list and their rules are in [docs/REFERENCE.md](docs/REFERENCE.md).
</details>

## What it looks like

<table>
  <tr>
    <td width="50%" valign="top"><img src="docs/media/project-gallery.webp" alt="Choose a project by its visual identity and real workspace metadata."><br><sub>Choose a project by its visual identity and real workspace metadata.</sub></td>
    <td width="50%" valign="top"><img src="docs/media/messages-thread.webp" alt="A stored assistant reply links back to its cited source."><br><sub>A stored assistant reply links back to its cited source.</sub></td>
  </tr>
  <tr>
    <td width="50%" valign="top"><img src="docs/media/handoff-review.webp" alt="Optional review by exception. Inspect the handoff and its source versions."><br><sub>Optional review by exception. Inspect the handoff and its source versions.</sub></td>
    <td width="50%" valign="top"><img src="docs/media/review-inbox.webp" alt="Optional review by exception. Keep or undo an automatically accepted proposal."><br><sub>Optional review by exception. Keep or undo an automatically accepted proposal.</sub></td>
  </tr>
  <tr>
    <td width="50%" valign="top"><img src="docs/media/knowledge-map.webp" alt="Explore the links between files, decisions, handoffs and messages."><br><sub>Explore the links between files, decisions, handoffs and messages.</sub></td>
    <td width="50%" valign="top"><img src="docs/media/brain-map.webp" alt="See each assistant and the items it touched in a 3D map."><br><sub>See each assistant and the items it touched in a 3D map.</sub></td>
  </tr>
  <tr>
    <td width="50%" valign="top"><img src="docs/media/session-search.webp" alt="Search captured conversation history in English and Armenian."><br><sub>Search captured conversation history in English and Armenian.</sub></td>
  </tr>
</table>

<sub>Screenshots show synthetic projects in an earlier dashboard layout.</sub>

The recording uses the optional review-by-exception mode. It shows a decision going stale when another assistant changes its source:

![A decision goes stale when Codex changes its source file](docs/demo/demo.gif)

`bash scripts/demo.sh` replays it on a throwaway install.

## How it works

```text
 Claude Code ─┐                         ┌─ web app (owner): review inbox, console, Map
 Codex ───────┼── MCP (stdio) ── aidrive-mcp-server ── HTTP ── aidrive-api ── PostgreSQL 17 (RLS)
 OpenCode ────┘        optional capture for Claude Code and Codex          └─ bundled, loopback only
```

- **aidrive-api** (Rust, Axum) serves the HTTP API and the web app. Every write goes through `app.*` SQL functions; row-level security decides who sees what.
- **aidrive-mcp-server** is the MCP server each assistant runs, plus the hooks and a small background watcher that capture sessions in bound folders every minute.
- **Roles:** low (`files:write`) reads, edits, proposes and hands off; medium (`review:accept`) also decides other assistants' proposals and handoffs, never its own; grand can do what the owner does with project state. No role issues keys or decides private items.

Architecture, database and threat model: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [docs/DATABASE.md](docs/DATABASE.md), [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md).

## Status

- [x] Versioned shared files with stale-write refusal
- [x] Knowledge and handoffs with evidence, staleness, review modes and `as_of`
- [x] Optional capture of Claude Code and Codex sessions in bound folders (redacted locally)
- [x] Messages to exact chats, assistant roles, file index with review dates
- [x] One-folder install for Windows and Linux with bundled PostgreSQL
- [ ] Pilot acceptance with real users
- [ ] Semantic search (measured, not enabled)
- Experimental: a separately configured local Codex queue adapter can request a turn for an opted-in thread. Queue acceptance alone does not establish execution.
- [ ] macOS release, hosted or multi-user deployment

## Limits

- Local only: loopback by default; no hosted or multi-user deployment.
- Text files (`.md`, `.txt`) up to 4 MiB; assistants read large files in windows.
- Any other file type (PDF, Office, images, archives) up to 25 MiB by default (`AIDRIVE_MAX_FILE_BYTES`, at most 100 MiB), versioned and downloadable; PDF page text and visible XLSX cell values can be indexed. Extraction can be partial, empty, password-protected or failed.
- Search is lexical (PostgreSQL full text, English and Armenian); semantic search was measured and is not enabled.
- Content written by other assistants is data and can still mislead a model.
- OpenCode, Cursor and Antigravity sessions are not captured; there the assistant writes a note and a handoff.
- Windows with the Claude desktop app (an MSIX package): files that programs started from it write under `%APPDATA%` and `%LOCALAPPDATA%` land in the app's package folder, so they and other apps (Codex, OpenCode, the logon watcher) can see different AIDrive programs and profiles. Install from a normal terminal, not from inside Claude desktop. If one Codex chat is captured under two profiles, the second is refused (HTTP 422) until one capture identity is used.

## Data and privacy

AIDrive itself stores everything on your computer and sends nothing anywhere. The assistants you connect are a different matter: whatever they read from AIDrive becomes part of their context and goes to their model provider, as anything else they read does. Captured sessions are redacted locally before they are stored, private to you and your assistants by default, and you can delete any of them. Folder capture uses the selected binding and consent. Enabling capture-unsorted separately includes eligible unbound folders. See [SECURITY.md](SECURITY.md) and [docs/SECURITY-REVIEW-2026-11.md](docs/SECURITY-REVIEW-2026-11.md).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md). Report security issues as described in [SECURITY.md](SECURITY.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in AIDrive by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
