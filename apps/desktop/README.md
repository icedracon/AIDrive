# AIDrive Desktop (Windows)

A Windows app that runs AIDrive on this computer: install it, double-click
the icon, and the dashboard opens. It keeps a private PostgreSQL and the
AIDrive API running in the background, shows their health in the tray, and
restarts them when they crash.

## What it does

- **Installer** (Tauri NSIS, per user, no admin): Start menu entry, app
  icon, uninstaller, and a "Start AIDrive when I sign in to Windows" checkbox
  on the welcome page (`src-tauri/installer-hooks.nsh`).
- **Tray**: the app icon with a green dot when PostgreSQL and the API are
  healthy, amber while they start, red with the reason in the tooltip and the
  menu when they fail. Menu: Open AIDrive, Restart services, Start with
  Windows (checkbox), Show logs, Quit AIDrive (stops what the app started).
- **Window**: the dashboard, signed in as the owner with no password (the
  API's local-trust device flow, the same as `aidrive open`). Closing the
  window keeps AIDrive in the tray.
- **Services** (`src/supervisor.rs`, `src/stack.rs`): an ordered list of
  child processes, each with a readiness check. A service starts once the ones
  before it are healthy. A crash or a hang longer than 45 s is restarted with
  backoff (1 s, doubling, at most 60 s). All services run in a Windows job
  object that closes with the app, so a killed app never leaves orphans.
  The supervisor knows nothing about PostgreSQL or the API, so more services
  can be added to the list without changing it.

| Service    | Process                         | Healthy when                                         |
|------------|---------------------------------|------------------------------------------------------|
| PostgreSQL | `postgres.exe` (bundled, 17.x)  | a startup message is answered with an auth request, and `postmaster.pid` names our child |
| AIDrive API | `aidrive-api.exe` (no embedded DB) | `GET /readyz` returns 200 (database, role and schema checks) |

First run (and every start, since it is idempotent): `initdb` into the app's
data folder (builtin `C.UTF-8` provider, SCRAM, random superuser password),
then `db/bootstrap.sql` through `psql` (roles `aidrive_owner` and
`aidrive_app`, database `aidrive`), the app role's password set from the
app's own file (`stack/db/app-password.sql`), then `aidrive-db` applies
`migrations/`. The API connects as `aidrive_app`, as in every other setup.

## The dashboard: static export, served by the API

`apps/web` already builds as a static export (`AIDRIVE_WEB_EXPORT=1`,
`output: "export"`), and `aidrive-api` serves it from `AIDRIVE_WEB_DIR`,
answering the API under `/api` on the same origin. This is the path the
release archive (`scripts/package-release.sh`) uses. So the desktop app ships
the exported files and bundles no Node.js. The window loads
`http://localhost:<api_port>`. The trade-off: the dashboard is an ordinary
local web page that any browser on this computer can open (it still needs a
session cookie), not a page sealed inside the app. A small bundled page
(`splash/`) shows progress until the services are ready.

## Data and ports

Everything lives in `%LOCALAPPDATA%\io.github.icedracon.aidrive\`, the folder
the uninstaller's "Delete the application data" checkbox removes:

```
desktop.json        ports, chosen once on the first run (default API 8180, PostgreSQL 55440,
                    the next free one if taken)
pg\data             the PostgreSQL cluster
pg\superuser.pw     random, user-only folder
pg\app.pw           aidrive_app's password, random
api\local.key       the API's local-trust key (AIDRIVE_DATA_DIR of the API)
device.token        the app's owner device token (sent only as its SHA-256 to claim)
logs\               postgres.log, api.log, initdb.log, bootstrap.log, migrate.log, pgctl.log
EBWebView\          the window's browser profile (session cookie)
```

`AIDRIVE_DESKTOP_DATA_DIR` and `AIDRIVE_DESKTOP_STACK_DIR` override the data
folder and the bundled programs, for development.

## Build

Needs Rust 1.92+, Node.js 20.9+ and an EDB PostgreSQL 17 Windows folder
(`-PgSql`, default `%USERPROFILE%\.aidrive\pgsql`; the folder from the EDB
zip, PostgreSQL License, whose notice ships in `stack\licenses`).

```powershell
apps\desktop\scripts\build.ps1
```

This exports the dashboard, builds `aidrive-api` without the embedded
database and `aidrive-db`, stages them with PostgreSQL's server programs
(`postgres`, `pg_ctl`, `initdb`, `psql` and their DLLs, `lib\*.dll`, `share`
without translations) into `stage\stack`, and runs `tauri build`. The
installer lands in `src-tauri\target\release\bundle\nsis\`.

Development run against a staged folder (debug builds keep a console):

```powershell
$env:AIDRIVE_DESKTOP_STACK_DIR = "$PWD\apps\desktop\stage\stack"
$env:AIDRIVE_DESKTOP_DATA_DIR = "$env:TEMP\aidrive-desktop-dev"
cargo run --manifest-path apps\desktop\src-tauri\Cargo.toml
```

`src-tauri` is its own Cargo workspace, so Tauri's dependencies stay out of
the server's lockfile and `cargo test --workspace`.

## Embedding

The crate is a library (`aidrive_desktop::run(context, extension)`) and a
one-line binary that passes `NoExtension`. An app that embeds AIDrive Desktop
is its own small binary crate with its own `tauri.conf.json` (name,
identifier, icons, the same `stack/` resources) that implements
`extension::Extension`:

Depend on the library with `default-features = false` (optionally
`features = ["custom-protocol"]`): the `app` feature, on by default, makes
this crate's build script run `tauri-build`, which stages `stack/` into
`target/<profile>/stack` and embeds the Windows resources. With it off, the
embedding app's own `tauri-build` is the single owner of `stack/` and the
resources, and parallel builds no longer race over the same folder.

The app shell takes its name from the embedding app's `productName`: the
tray tooltip and menu ("Open …", "Quit …", the status line), window titles,
message boxes and the first-start report all use it ("AIDrive" when it is
unset). Texts about the bundled stack itself, such as "the AIDrive API",
keep that name.

- `services()`: more supervised services, started after PostgreSQL and the API.
- `setup(app, host)`: create extra windows, such as a click-through,
  always-on-top overlay (`decorations(false)`, `transparent(true)`,
  `always_on_top(true)`, `skip_taskbar(true)`, `set_ignore_cursor_events(true)`).
- `on_event(event)`: the feed. Each event has a `Domain` (`security`,
  `review`, `approval`, `outage`, `activity`, `goal`, `handoff`, `file`),
  a `kind` and a one-line summary. The app emits `outage` events when the
  services fail or recover; an extension adds its own through `host.emit`.
- `overlays_by_policy()`: whether overlays may show at all (default: no).
  `"overlays": true|false` in `desktop.json` lets an administrator override it.
- `on_signals(signals, visible)`: `fullscreen` (Windows reports a full-screen
  app, game or presentation in front, checked every 2 s) and `quiet` (the
  tray's "Quiet mode", shown only when overlays are allowed). `visible` is
  policy and not quiet and not full-screen.

## Importing an existing AIDrive

The tray offers "Import my existing AIDrive" when there is one: the
command-line install (`aidrive up`, found by itself, its passwords included),
or a hand-run stack described in `import-candidate.json` in the data folder:

```json
{ "pg_data": "C:\\path\\to\\data", "pg_port": 5433, "database": "aidrive_dev",
  "superuser": "postgres", "app_password": "...", "api_port": 8080,
  "api_data": "D:\\AIDriveData" }
```

The window (`splash/import.html`) asks for the administrator password, keeps
a backup copy, checks both passwords on the stopped cluster, then restarts the
app's services on it with its own ports, so connected assistants keep their
address. The same import runs without a window as
`AIDrive.exe --import <request.json>`; `scripts/test-import.py` tests it end to
end on a throwaway copy.

The cluster stays in its own folder and must have the bundled server's major
version. `adopted.json` in the data folder records where it is, and the API
keeps its old data folder, so `local.key` stays where assistants look. The
database's passwords are not changed. A command-line install is stopped by
the app; a hand-run stack must be stopped, and its startup entries removed, by
its owner. To undo, quit the app and start the old launchers. If the app
applied newer migrations, an older `aidrive up` or `aidrive-db` refuses that
database; go back to the backup copy then. That copy is in `backups\` in the
data folder, so the uninstaller's "Delete the application data" deletes it too.

## When it does not start

- Our programs link the C runtime statically; PostgreSQL's ship with
  Microsoft's app-local Visual C++ runtime DLLs in `stack\pgsql\bin`.
  `stage.ps1` fails the build if any shipped program or DLL imports a DLL
  that is neither bundled nor part of Windows (the repository's `scripts/pe-imports.ps1`).
  PL/Perl, PL/Python and PL/Tcl are left out: they need Perl, Python or Tcl.
- A service that cannot start names the reason in the tray and on the
  starting window: a missing DLL by name, a block by Smart App Control or
  Windows Security, a busy port, or the last error line of its log. Windows'
  own error dialogs are off for the services, so nothing waits on a hidden
  dialog. "Show logs" opens the logs folder with the newest log selected.
- Started as administrator, or without the WebView2 Runtime, AIDrive says so
  and stops. The installer adds WebView2 when it is missing and online.
- A data or install folder with letters outside the Windows ANSI code page
  (a user name in Armenian or Cyrillic on an English Windows) is used through
  its 8.3 short name, since PostgreSQL cannot read such paths.
- Until the first healthy start, the reason and the end of each log go to
  `%LOCALAPPDATA%\AIDrive\logs\first-start.txt` (passwords in connection
  URLs masked), a file a pilot user can send back.

## Known limits (v1)

- The installer offers to connect selected assistants to Personal. The helper is installed at `stack\bin\aidrive-mcp-server.exe` beside the app. Use the [manual connection commands](../../README.md#install) to retry.

  The device key is one file per Windows user, so connecting to the desktop
  app replaces the one for another AIDrive on the same account.
- Windows puts a new tray icon in the hidden overflow (the `^` by the clock)
  until it is dragged out.
- PostgreSQL refuses to run from an elevated (administrator) process, so the
  app must be started normally, not "as administrator".
- Unsigned installer: SmartScreen warns on the first run of the setup file.
- Logs are appended and not rotated.
- The API is stopped by terminating it (it keeps no state outside
  PostgreSQL). PostgreSQL gets a fast shutdown through `pg_ctl stop`.
