# AIDrive 0.0.2

## What changed since 0.0.1

- **A handoff desk on the Workspace overview.** Three lanes: the assistant that sent a handoff, your desk, and the assistant that picks it up next. The card on the desk is the project's real handoff: its summary, next step and the files it relied on, marked pinned or changed since.
- **Decide on the desk.** Approve a handoff and the desk records the decision and makes the handoff available. A handoff that was accepted automatically offers Keep and Undo. The human desk requires owner access. The API also supports delegated review according to key role. A saved handoff can be retrieved with `get_latest_handoff`.
- **No approving stale work.** If a file a handoff relied on has changed since, Approve is disabled and the desk says why.
- **Keyboard and motion.** After a decision, keyboard focus moves to the headline that says what happened. Animations run only when the system allows motion.
- **A first-run screen.** With no project yet, a welcome screen shows the same desk empty, with three steps to start.
- **Dropping a file with a name already in use** now offers to save it as that file's next version, instead of showing an error.
- **A new brand mark** in the sidebar.
- **Sign in a browser with a code.** A browser on this computer that is not signed in now shows a button, "Sign in on this computer", and a six digit code. In an AIDrive window you are already signed in to, type that code and press Approve; the page signs in by itself. No terminal command is needed. The request lasts two minutes, at most three can wait at once, and approving without the right code does nothing, so a click on a request you did not start cannot let it in. Only the owner can approve. This is meant for a computer only you use.
- **Four top-level destinations.** The top bar now shows Files, Handoffs, Assistants and Settings. Chats, Projects, Memory, Map, Review, Activity and Sessions are under More. Links to the older section names still open the right place.
- **Who is waiting, who saved what, who is connected.** One line above the handoff desk: which assistant is waiting for your OK, files saved in the last 15 minutes and by whom, and assistants connected in the last 5 minutes.
- **A timeline for each file.** Open a text file with more than one version and drag the slider to move through its saved versions. For each one you see who saved it and when, and the lines added and removed since the version before. One button brings that version back as a new version; nothing is overwritten. A file that is not text shows its size and author without a comparison, and a very large text file says it is too large to compare line by line.

- **PDF and spreadsheet text.** Search text from PDF pages and visible XLSX cells. Formulas use stored results. Hidden sheets and comments are excluded. Coverage identifies empty, partial, locked and failed extractions.

## Desktop app

- **Approve from a Windows notification.** When an assistant hands off work, the tray app shows a notification such as "Codex handed off brief.md, v2" with Approve and Review. Approve appears only while every file the handoff relied on is unchanged; if one changed, the notification offers Review, which opens that project's handoff desk. Approving here is the same decision as approving on the desk.
- **The installer connects your assistants.** The welcome page offers Claude Code, Codex and OpenCode, ticked when each is found on the computer. AIDrive connects the ones you keep ticked to a space called "Personal" the first time it starts, tells you in one notification, and tries again at the next start if one failed.
- **Strict review by default.** A new space now waits for you to approve every handoff and every lasting fact. Review by exception is still available for a space, in its Review settings. The Personal space starts strict. A space that already exists keeps the review setting it has.

## Windows package and verification

The Windows setup attached to this release, `AIDrive_0.0.2_x64-setup.exe` (30,994,465 bytes), was built on 14 December 2026 from commit `c734e2a` of the release branch; this snapshot differs from that commit only in this paragraph. Its SHA-256 is `5cee428c7700f518c4223b70a5714b11a40c37e1dcf3b70d51c15210f99d8c1e`, and the same value is in `SHA256SUMS.txt` on the release. It includes the registration error fix described above. The setup is built with the local `apps/desktop/scripts/build.ps1` path, which stages the pinned PDFium distribution, PostgreSQL, helper binaries and static web app, then builds the per-user Tauri NSIS installer. The tag workflow packages the CLI and does not provision Windows PDFium or build NSIS.

The setup is not code-signed, so Windows may show a SmartScreen warning. Start AIDrive from the Start menu as your usual Windows user: its database does not run in a session started as administrator, and the app stops with a first-start note that says so.

Run `Get-FileHash -Algorithm SHA256 -LiteralPath .\AIDrive_0.0.2_x64-setup.exe` and compare the complete value with the release checksum for that filename before opening it. See [installation and client setup](../README.md#install).
