// `aidrive-mcp-server connect`: pair this machine's assistant with an
// AIDrive space without anyone copying a key. The secret is generated here
// and only its SHA-256 is sent; the owner approves a short code in the web
// app; the key is stored in a per-user profile file and the client is
// registered with its own `mcp add` command, pointing at `serve --profile`.
// When the local API runs with AIDRIVE_LOCAL_TRUST=1 the command needs no
// one: this computer claims an owner device key once (device.json) and uses
// it to create the space and issue the assistant's own key.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Serialize, Deserialize, Clone)]
pub struct Profile {
    pub api_url: String,
    pub workspace_id: String,
    pub workspace_name: String,
    pub scope: String,
    pub token: String,
    /// The MCP client this profile is for; older profiles name it only
    /// through their file name (`claude`, `codex-space`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct PendingPairing {
    pairing_id: String,
    token: String,
    api_url: String,
    started_at: u64,
}

#[derive(Serialize, Deserialize)]
struct Device {
    api_url: String,
    token: String,
    owner_email: String,
}

/// Assistants AIDrive connects; each has its own profiles, bindings and key.
pub const CLIENTS: [&str; 3] = ["claude", "codex", "opencode"];

pub fn is_client(name: &str) -> bool {
    CLIENTS.contains(&name)
}

/// Any MCP client connected with --mcp-json: 1-32 lowercase letters, digits
/// or hyphens (the chat registry's rule).
pub fn valid_client_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The client a profile belongs to: `opencode-sideproject` -> `opencode`.
pub fn client_of(profile: &str) -> &str {
    profile.split('-').next().unwrap_or(profile)
}

fn display_name(client: &str) -> String {
    match client {
        "claude" => "Claude Code".into(),
        "opencode" => "OpenCode".into(),
        "codex" => "Codex".into(),
        other => other.into(),
    }
}

/// Clients whose sessions AIDrive captures through their hooks. OpenCode
/// exposes plugin events, but the API stores only Claude Code and Codex
/// sessions, so OpenCode keeps state with session notes and handoffs.
pub fn captures(client: &str) -> bool {
    matches!(client, "claude" | "codex")
}

pub const OPENCODE_NOT_CAPTURED: &str = "OpenCode sessions are not captured automatically yet: before stopping, the assistant writes a session note (create_file, session-<topic>-<date>.md) and calls record_handoff citing it.";

const CLIENT_ERROR: &str = "--client must be claude, codex or opencode";

pub fn profile_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("AIDrive").join("profiles")
}

fn valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

// Claude desktop is an MSIX-packaged app: what it and every program it starts
// (WSL included) write to %APPDATA%\AIDrive lands in
// %LOCALAPPDATA%\Packages\<package>\LocalCache\Roaming\AIDrive, which
// programs outside the package (OpenCode, the Codex app) never see (observed
// 2026-11-25). So settings are read from the own folder first and then from
// Claude desktop's packaged copy; the own folder wins wherever both have an
// entry. Only packages signed by Anthropic count (SECURITY-REVIEW-2026-11
// N3): any MSIX app, a sandboxed Store app included, can write its own
// LocalCache, and a profile or binding planted there would send this
// computer's sessions to a server of its choosing.
fn packaged_profile_dirs() -> Vec<PathBuf> {
    let Some(local) = std::env::var_os("LOCALAPPDATA") else {
        return Vec::new();
    };
    claude_package_dirs(Path::new(&local))
        .into_iter()
        .map(|p| {
            p.join("LocalCache")
                .join("Roaming")
                .join("AIDrive")
                .join("profiles")
        })
        .filter(|p| p.is_dir())
        .collect()
}

/// Anthropic's MSIX publisher id, the suffix of every package family it signs
/// (`Claude_pzs8sxrjxfjjc`). Another publisher cannot get it without
/// Anthropic's signing certificate.
pub const CLAUDE_PUBLISHER_ID: &str = "pzs8sxrjxfjjc";

/// `%LOCALAPPDATA%\Packages` folders of packages signed by Anthropic.
pub fn claude_package_dirs(local_appdata: &Path) -> Vec<PathBuf> {
    let suffix = format!("_{CLAUDE_PUBLISHER_ID}");
    fs::read_dir(local_appdata.join("Packages"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.to_ascii_lowercase().ends_with(&suffix))
        })
        .map(|e| e.path())
        .collect()
}

/// The LocalCache of Claude desktop's package when this process's writes
/// are redirected into it. Processes Claude desktop starts (a terminal, an
/// assistant's shell) get the package's file redirection without reporting
/// a package identity (GetCurrentPackageFamilyName answers "no package",
/// observed 2026-12-04), so the redirection is tested directly: a probe
/// file written under %APPDATA% either appears in that LocalCache or not.
/// Only packages signed by Anthropic count (SECURITY-REVIEW-2026-11 N3).
pub fn redirected_cache() -> Option<PathBuf> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    let roaming = PathBuf::from(std::env::var_os("APPDATA")?);
    let packages = claude_package_dirs(&local);
    if packages.is_empty() {
        return None;
    }
    let name = format!(".aidrive-probe-{}", std::process::id());
    let probe = roaming.join(&name);
    fs::write(&probe, b"").ok()?;
    let found = packages
        .into_iter()
        .map(|p| p.join("LocalCache"))
        .find(|c| c.join("Roaming").join(&name).is_file());
    let _ = fs::remove_file(&probe);
    found
}

/// How a program outside the Claude desktop package (OpenCode, the Codex
/// app) must start this server: the executable's real path, and the APPDATA
/// where this process's writes (profiles, bindings) really landed.
#[derive(Debug, PartialEq, Eq)]
pub struct Outside {
    pub exe: PathBuf,
    pub appdata: Option<PathBuf>,
}

impl Outside {
    pub fn note(&self) -> Option<String> {
        self.appdata.as_ref().map(|a| {
            format!(
                "started from a packaged app (Claude desktop): the client runs {} with APPDATA={}, where this command's settings really are",
                self.exe.display(),
                a.display()
            )
        })
    }
}

/// `redirected`: the LocalCache this process's writes go to, if any (see
/// redirected_cache). Without one, a copy of `exe` in Claude desktop's own
/// LocalCache still counts (see opencode::outside_path).
pub fn outside(exe: &Path, local_appdata: Option<&Path>, redirected: Option<&Path>) -> Outside {
    let Some(local) = local_appdata else {
        return Outside {
            exe: exe.to_owned(),
            appdata: None,
        };
    };
    let cache = match redirected {
        Some(cache) => Some(cache.to_owned()),
        None => {
            let mapped = crate::opencode::outside_path(exe, local);
            if mapped == exe {
                None
            } else {
                claude_package_dirs(local)
                    .into_iter()
                    .map(|p| p.join("LocalCache"))
                    .find(|c| mapped.starts_with(c))
            }
        }
    };
    let Some(cache) = cache else {
        return Outside {
            exe: exe.to_owned(),
            appdata: None,
        };
    };
    let real = exe
        .strip_prefix(local)
        .ok()
        .map(|rel| cache.join("Local").join(rel))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| exe.to_owned());
    Outside {
        exe: real,
        appdata: Some(cache.join("Roaming")),
    }
}

pub fn outside_here(exe: &Path) -> Outside {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    outside(exe, local.as_deref(), redirected_cache().as_deref())
}

fn profile_dirs() -> Vec<PathBuf> {
    let own = profile_dir();
    let mut dirs = vec![own.clone()];
    dirs.extend(packaged_profile_dirs().into_iter().filter(|d| *d != own));
    dirs
}

fn read_layers<T: serde::de::DeserializeOwned>(file: &str) -> Vec<T> {
    profile_dirs()
        .iter()
        .filter_map(|d| fs::read_to_string(d.join(file)).ok())
        .filter_map(|t| serde_json::from_str(&t).ok())
        .collect()
}

/// client -> folder -> value maps, earlier layers winning per folder.
pub fn merge_layers<V>(
    layers: Vec<BTreeMap<String, BTreeMap<String, V>>>,
) -> BTreeMap<String, BTreeMap<String, V>> {
    let mut out: BTreeMap<String, BTreeMap<String, V>> = BTreeMap::new();
    for layer in layers {
        for (client, folders) in layer {
            let entry = out.entry(client).or_default();
            for (folder, value) in folders {
                entry.entry(folder).or_insert(value);
            }
        }
    }
    out
}

pub fn load_profile(name: &str) -> Result<Profile, String> {
    if !valid_profile_name(name) {
        return Err("Profile names use letters, digits, - and _ only".into());
    }
    let text = profile_dirs()
        .iter()
        .find_map(|d| fs::read_to_string(d.join(format!("{name}.json"))).ok())
        .ok_or_else(|| {
        format!(
            "AIDrive profile '{name}' not found. Run: aidrive-mcp-server connect --client {name}"
        )
    })?;
    serde_json::from_str(&text)
        .map_err(|_| format!("AIDrive profile '{name}' is unreadable; run connect again"))
}

// Project bindings: client -> folder -> profile name. A `serve --profile
// CLIENT` process uses the profile bound to the nearest enclosing folder of its
// working directory, so one computer can keep Claude or Codex connected to a
// different space per project instead of one space per client.
pub type Bindings = BTreeMap<String, BTreeMap<String, String>>;

fn bindings_path() -> PathBuf {
    profile_dir().join("bindings.json")
}

pub fn load_bindings() -> Bindings {
    merge_layers(read_layers("bindings.json"))
}

fn save_bindings(bindings: &Bindings) -> Result<(), String> {
    let path = bindings_path();
    write_private(&path, &serde_json::to_string_pretty(bindings).unwrap())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

// Capture consent: client -> folder -> on/off, set per project by
// `connect --capture` / `--no-capture` or `capture-consent`. The hooks are
// installed per user, so this list is what decides which projects' sessions
// leave the machine. Before this list existed, binding a folder was the
// consent, so a missing file starts with every bound folder switched on.
pub type Consent = BTreeMap<String, BTreeMap<String, bool>>;

fn consent_path() -> PathBuf {
    profile_dir().join("capture-consent.json")
}

pub fn load_consent() -> Consent {
    if consent_path().is_file() {
        return merge_layers(read_layers("capture-consent.json"));
    }
    let c = consent_from_bindings(&load_bindings());
    let _ = save_consent(&c);
    c
}

pub fn consent_from_bindings(bindings: &Bindings) -> Consent {
    bindings
        .iter()
        .map(|(client, folders)| {
            (
                client.clone(),
                folders.keys().map(|f| (f.clone(), true)).collect(),
            )
        })
        .collect()
}

fn save_consent(c: &Consent) -> Result<(), String> {
    let path = consent_path();
    write_private(&path, &serde_json::to_string_pretty(c).unwrap())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Capture is allowed for the bound folder only when it was switched on.
pub fn capture_allowed(c: &Consent, client: &str, bound_folder: &str) -> bool {
    c.get(client)
        .and_then(|f| f.get(bound_folder))
        .copied()
        .unwrap_or(false)
}

pub const RETENTION: &str = "Captured sessions stay in the space until someone deletes them (web app: Sessions, Delete); they are private to you unless you share them. Only what you and the assistant said and short tool notes are sent, after local redaction; tool output, model reasoning and system instructions stay on this computer.";

pub fn set_consent(client: &str, folder: &str, on: bool) -> Result<(), String> {
    let mut c = load_consent();
    c.entry(client.to_owned())
        .or_default()
        .insert(folder.to_owned(), on);
    save_consent(&c)
}

/// `aidrive-mcp-server capture-consent --client CLIENT [--project DIR] on|off`.
pub fn consent_command(args: &[String]) -> Result<(), String> {
    let (mut client, mut project, mut state) = (None, None, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--client" => client = it.next().cloned(),
            "--project" => project = it.next().map(PathBuf::from),
            "on" => state = Some(true),
            "off" => state = Some(false),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let usage = "usage: aidrive-mcp-server capture-consent --client claude|codex|opencode [--project DIR] on|off";
    let (client, on) = (client.ok_or(usage)?, state.ok_or(usage)?);
    if !is_client(&client) {
        return Err(CLIENT_ERROR.into());
    }
    if !captures(&client) {
        return Err(format!(
            "Not changed: capture-consent does not apply to {client}. {OPENCODE_NOT_CAPTURED}"
        ));
    }
    let project = match project {
        Some(p) => p,
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    let (_, folder) = resolve(&client, &project, &load_bindings());
    let folder =
        folder.ok_or("This folder is not bound to an AIDrive space; run connect first.")?;
    set_consent(&client, &folder, on)?;
    if on {
        println!("Automatic capture is on for {client} sessions in {folder}.\n{RETENTION}");
    } else {
        println!(
            "Automatic capture is off for {client} sessions in {folder}. Already captured sessions stay until deleted."
        );
    }
    Ok(())
}

// Windows paths compare case-insensitively and may carry the \\?\ prefix.
pub fn folder_key(path: &Path) -> String {
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let text = text.trim_end_matches(['\\', '/']);
    if cfg!(windows) {
        text.replace('/', "\\").to_lowercase()
    } else {
        text.to_owned()
    }
}

/// The profile used from `cwd`: the one bound to the nearest enclosing
/// folder for this client, otherwise, for a worktree, the one bound to its
/// repository, otherwise the client's own default profile.
pub fn resolve(client: &str, cwd: &Path, bindings: &Bindings) -> (String, Option<String>) {
    let nearest = |path: &Path| {
        let folders = bindings.get(client)?;
        path.ancestors().find_map(|dir| {
            let key = folder_key(dir);
            folders.get(&key).map(|name| (name.clone(), Some(key)))
        })
    };
    nearest(cwd)
        .or_else(|| worktree_of(cwd).and_then(|(repo, _)| nearest(&repo)))
        .unwrap_or_else(|| (client.to_owned(), None))
}

fn same_name(part: Option<&std::ffi::OsStr>, name: &str) -> bool {
    part.is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(name))
}

/// The repository a worktree was made from, and the worktree's name, so a
/// worktree's sessions file under the repository. Claude Code makes them at
/// `<repo>\.claude\worktrees\<name>`; any other git worktree (Codex, by hand)
/// has a `.git` file reading `gitdir: <repo>\.git\worktrees\<name>`.
/// None for an ordinary folder.
pub fn worktree_of(path: &Path) -> Option<(PathBuf, String)> {
    let parts: Vec<_> = path.components().collect();
    for i in 0..parts.len().saturating_sub(2) {
        if same_name(Some(parts[i].as_os_str()), ".claude")
            && same_name(Some(parts[i + 1].as_os_str()), "worktrees")
        {
            let repo: PathBuf = parts[..i].iter().collect();
            let name = parts[i + 2].as_os_str().to_string_lossy().into_owned();
            return (!repo.as_os_str().is_empty()).then_some((repo, name));
        }
    }
    for dir in path.ancestors() {
        let git = dir.join(".git");
        if git.is_dir() {
            return None;
        }
        if git.is_file() {
            let text = fs::read_to_string(&git).ok()?;
            let target = text.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
            let target = Path::new(target);
            let target = if target.is_absolute() {
                target.to_path_buf()
            } else {
                dir.join(target)
            };
            // <repo>/.git/worktrees/<name>; a submodule's .git/modules/<name> is not one.
            let name = target.file_name()?.to_string_lossy().into_owned();
            let worktrees = target.parent()?;
            let dot_git = worktrees.parent()?;
            if !same_name(worktrees.file_name(), "worktrees")
                || !same_name(dot_git.file_name(), ".git")
            {
                return None;
            }
            return Some((dot_git.parent()?.to_path_buf(), name));
        }
    }
    None
}

// Unsorted: sessions from folders not bound to any space, captured into a
// space named "Unsorted" once the owner switches it on for a client (the
// switch is the consent). client -> {"profile": name of its Unsorted profile}.
pub const UNSORTED_SPACE: &str = "Unsorted";

/// The Unsorted profile of a client and when it was switched on: only
/// sessions that started after that go to Unsorted, so switching it on never
/// sweeps up older history.
pub fn unsorted(client: &str) -> Option<(String, String)> {
    let all = merge_layers::<String>(read_layers("capture-unsorted.json"));
    let entry = all.get(client)?;
    Some((
        entry.get("profile")?.clone(),
        entry.get("since").cloned().unwrap_or_default(),
    ))
}

/// Now as UTC ISO 8601 (`2026-12-07T10:00:00Z`), comparable with transcript timestamps.
pub fn utc_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

fn save_unsorted(map: &BTreeMap<String, BTreeMap<String, String>>) -> Result<(), String> {
    let path = profile_dir().join("capture-unsorted.json");
    write_private(&path, &serde_json::to_string_pretty(map).unwrap())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// `aidrive-mcp-server capture-unsorted [--client claude|codex|all] on|off`.
pub async fn unsorted_command(args: &[String]) -> Result<(), String> {
    let (mut clients, mut state, mut api) = (vec!["claude", "codex"], None, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--client" => {
                clients = match it.next().map(String::as_str) {
                    Some("claude") => vec!["claude"],
                    Some("codex") => vec!["codex"],
                    Some("all") => vec!["claude", "codex"],
                    _ => return Err("--client must be claude, codex or all".into()),
                }
            }
            "--api" => api = it.next().cloned(),
            "on" => state = Some(true),
            "off" => state = Some(false),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let on = state.ok_or(
        "usage: aidrive-mcp-server capture-unsorted [--client claude|codex|all] [--api URL] on|off",
    )?;
    let path = profile_dir().join("capture-unsorted.json");
    let mut map: BTreeMap<String, BTreeMap<String, String>> = fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if !on {
        for client in &clients {
            map.remove(*client);
        }
        save_unsorted(&map)?;
        println!(
            "Sessions from unbound folders are no longer captured ({}). Sessions already in Unsorted stay until moved or deleted.",
            clients.join(", ")
        );
        return Ok(());
    }
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    for client in clients {
        let name = format!("{client}-unsorted");
        if load_profile(&name).is_err() {
            let api_url = api
                .clone()
                .or_else(|| load_profile(client).ok().map(|p| p.api_url))
                .or_else(|| std::env::var("AIDRIVE_API_URL").ok())
                .unwrap_or_else(|| "http://127.0.0.1:8080".into());
            let options = Options {
                client: client.to_owned(),
                mcp_json: None,
                name: display_name(client),
                api_url: api_url.clone(),
                register: false,
                browser: false,
                space_given: true,
                space: UNSORTED_SPACE.into(),
                local: true,
                project: PathBuf::new(),
                capture: None,
                no_project: true,
                review: None,
            };
            let Some((profile, _)) = connect_locally(&http, &options).await? else {
                return Err(format!(
                    "Not switched on: the AIDrive at {api_url} did not accept this computer without approval. Unsorted needs the AIDrive running on this computer (or give --api)."
                ));
            };
            let file = profile_dir().join(format!("{name}.json"));
            write_private(&file, &serde_json::to_string_pretty(&profile).unwrap())
                .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
        }
        let entry = map.entry(client.to_owned()).or_default();
        entry.insert("profile".into(), name);
        // Switching on again keeps the original start, never a later one.
        entry.entry("since".into()).or_insert_with(utc_now);
    }
    save_unsorted(&map)?;
    println!(
        "Sessions started from now on in folders not bound to a space are captured into the space \"{UNSORTED_SPACE}\"; earlier sessions are not. Move them to their project in the web app (Sessions, Move to project).\n{RETENTION}\nSwitch off with: aidrive-mcp-server capture-unsorted off"
    );
    Ok(())
}

/// What `serve --profile NAME` uses. A client name follows the folder
/// bindings; any other name is an explicit profile, used as given, and the
/// folder returned is only the one its client binds `cwd` to (for capture).
pub fn serve_profile(name: &str, cwd: &Path, bindings: &Bindings) -> (String, Option<String>) {
    if is_client(name) {
        return resolve(name, cwd, bindings);
    }
    (name.to_owned(), resolve(client_of(name), cwd, bindings).1)
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-')
        .chars()
        .take(24)
        .collect::<String>()
        .trim_end_matches('-')
        .to_owned()
}

/// Profile name for a newly connected space: the client's default name when
/// there is no default yet or it already points at this space, otherwise
/// `CLIENT-SPACE` (plus part of the space id if that name is taken), so a
/// second project never re-binds the first.
fn profile_name_for(
    client: &str,
    space: &str,
    workspace_id: &str,
    existing: impl Fn(&str) -> Option<String>,
) -> String {
    match existing(client) {
        None => return client.to_owned(),
        Some(id) if id == workspace_id => return client.to_owned(),
        Some(_) => {}
    }
    let id8: String = workspace_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    let base = match slug(space) {
        s if s.is_empty() => format!("{client}-{id8}"),
        s => format!("{client}-{s}"),
    };
    match existing(&base) {
        None => base,
        Some(id) if id == workspace_id => base,
        Some(_) => format!("{base}-{id8}"),
    }
}

/// `aidrive-mcp-server bind --client CLIENT --profile NAME [--project DIR]`.
pub fn bind(args: &[String]) -> Result<(), String> {
    let (mut client, mut name, mut project) = (None, None, None);
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--client" => client = it.next().cloned(),
            "--profile" => name = it.next().cloned(),
            "--project" => project = it.next().map(PathBuf::from),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let usage = "usage: aidrive-mcp-server bind --client claude|codex|opencode --profile NAME [--project DIR]";
    let (client, name) = (client.ok_or(usage)?, name.ok_or(usage)?);
    if !is_client(&client) {
        return Err(CLIENT_ERROR.into());
    }
    let project = match project {
        Some(p) => p,
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    println!("{}", bind_folder(&client, &name, &project)?);
    Ok(())
}

/// Binds `project` to profile `name` for `client` and switches automatic
/// capture on for it: binding a folder has always been the consent to capture
/// it, and a bound folder missing from the consent list would otherwise be
/// skipped silently.
pub fn bind_folder(client: &str, name: &str, project: &Path) -> Result<String, String> {
    if !is_client(client) {
        return Err("client must be claude, codex or opencode".into());
    }
    let profile = load_profile(name)?;
    let mut bindings = load_bindings();
    let key = folder_key(project);
    bindings
        .entry(client.to_owned())
        .or_default()
        .insert(key.clone(), name.to_owned());
    save_bindings(&bindings)?;
    if !captures(client) {
        return Ok(format!(
            "{client} sessions started in {key} now use profile \"{name}\" (space \"{}\").\n{OPENCODE_NOT_CAPTURED}",
            profile.workspace_name
        ));
    }
    set_consent(client, &key, true)?;
    Ok(format!(
        "{client} sessions started in {key} now use profile \"{name}\" (space \"{}\") and are captured automatically after every turn.\n{RETENTION}\nSwitch capture off with: aidrive-mcp-server capture-consent --client {client} --project \"{key}\" off",
        profile.workspace_name
    ))
}

/// `aidrive-mcp-server profiles`: profiles and bindings, never keys.
pub fn list() -> Result<(), String> {
    let mut names: Vec<String> = profile_dirs()
        .iter()
        .filter_map(|d| fs::read_dir(d).ok())
        .flatten()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter_map(|f| f.strip_suffix(".json").map(str::to_owned))
        .filter(|n| valid_profile_name(n) && n != "bindings")
        .collect();
    if names.is_empty() {
        return Err(
            "No AIDrive profiles yet. Run: aidrive-mcp-server connect --client claude".to_owned(),
        );
    }
    names.sort();
    names.dedup();
    println!("Profiles:");
    for name in &names {
        match load_profile(name) {
            Ok(p) => println!(
                "  {name}: space \"{}\" ({}), {}",
                p.workspace_name, p.scope, p.api_url
            ),
            Err(_) => println!("  {name}: not a connected profile"),
        }
    }
    println!("Project bindings:");
    let bindings = load_bindings();
    if bindings.values().all(BTreeMap::is_empty) {
        println!("  none (every session uses the client's default profile)");
    }
    for (client, folders) in &bindings {
        for (folder, name) in folders {
            println!("  {client} in {folder} -> {name}");
        }
    }
    Ok(())
}

pub(crate) fn write_private(path: &PathBuf, text: &str) -> std::io::Result<()> {
    fs::create_dir_all(path.parent().expect("profile path has a parent"))?;
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    }
    fs::rename(&tmp, path)
}

pub(crate) fn random_hex(bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; bytes];
    getrandom::getrandom(&mut buf).map_err(|_| "No secure random source available".to_owned())?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) fn uuid_v4() -> Result<String, String> {
    let h = random_hex(16)?;
    let mut b: Vec<char> = h.chars().collect();
    b[12] = '4';
    b[16] = ['8', '9', 'a', 'b'][(b[16].to_digit(16).unwrap_or(0) % 4) as usize];
    let h: String = b.into_iter().collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn open_browser(url: &str) -> bool {
    let status = if cfg!(windows) {
        crate::console::command("cmd")
            .args(["/C", "start", "", url])
            .status()
    } else if cfg!(target_os = "macos") {
        crate::console::command("open").arg(url).status()
    } else {
        crate::console::command("xdg-open").arg(url).status()
    };
    status.is_ok_and(|s| s.success())
}

// npm installs `claude`/`codex` as .cmd shims on Windows, which only cmd runs.
fn tool(program: &str, args: &[&str]) -> std::io::Result<std::process::Output> {
    if cfg!(windows) {
        let mut all = vec!["/C", program];
        all.extend_from_slice(args);
        crate::console::command("cmd").args(all).output()
    } else {
        crate::console::command(program).args(args).output()
    }
}

fn matches_claude_registration(details: &str, exe: &str) -> bool {
    let command = format!("Command: {exe}");
    let lines = || details.lines().map(str::trim);
    lines().any(|line| line.starts_with("Scope: User config"))
        && lines().any(|line| line == "Type: stdio")
        && lines().any(|line| line == command)
        && lines().any(|line| line == "Args: serve --profile claude")
}

fn register(client: &str) -> Result<String, String> {
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    if client == "opencode" {
        return crate::opencode::register(&outside_here(&current));
    }
    // Claude runs inside Claude desktop's package and sees its paths as they
    // are; any other client runs outside it.
    let launch = if client == "claude" {
        Outside {
            exe: current.clone(),
            appdata: None,
        }
    } else {
        outside_here(&current)
    };
    let exe = launch.exe.to_string_lossy().to_string();
    let env = launch
        .appdata
        .as_ref()
        .map(|a| format!("APPDATA={}", a.display()));
    let (program, add): (&str, Vec<&str>) = match client {
        "claude" => (
            "claude",
            vec![
                "mcp",
                "add",
                "--scope",
                "user",
                "--transport",
                "stdio",
                "aidrive",
                "--",
                &exe,
                "serve",
                "--profile",
                "claude",
            ],
        ),
        "codex" => {
            let mut add = vec!["mcp", "add", "aidrive"];
            if let Some(env) = &env {
                add.extend(["--env", env.as_str()]);
            }
            add.extend(["--", &exe, "serve", "--profile", "codex"]);
            ("codex", add)
        }
        _ => return Err("unsupported client".into()),
    };
    let output = tool(program, &add).map_err(|_| format!("`{program}` was not found on PATH"))?;
    if !output.status.success() {
        // Claude refuses duplicate names, including a repeat of the same registration.
        if client == "claude"
            && String::from_utf8_lossy(&output.stderr).contains("already exists in user config")
            && let Ok(existing) = tool(program, &["mcp", "get", "aidrive"])
            && existing.status.success()
            && matches_claude_registration(&String::from_utf8_lossy(&existing.stdout), &exe)
        {
            return Ok(format!("existing user registration for {exe}"));
        }
        return Err(format!(
            "`{program} mcp add` failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let mut done = format!("{program} mcp add aidrive -- {exe} serve --profile {client}");
    if let Some(note) = launch.note() {
        done.push_str(&format!("\n  ({note})"));
    }
    Ok(done)
}

pub struct Options {
    pub client: String,
    /// A JSON MCP config (`mcpServers`) to register this client in.
    pub mcp_json: Option<PathBuf>,
    pub name: String,
    pub api_url: String,
    pub register: bool,
    pub browser: bool,
    pub space: String,
    // --space was written; otherwise `space` is only the folder's name.
    pub space_given: bool,
    pub local: bool,
    pub project: PathBuf,
    // Some(true): capture this project's sessions automatically (and install
    // the client's hooks); Some(false): switch it off; None: leave as is.
    pub capture: Option<bool>,
    // --no-project (the desktop installer's connect): no folder is bound; the
    // profile named after the client serves every folder until one is bound.
    pub no_project: bool,
    // --review strict|exceptions: the review mode of a space connect creates.
    pub review: Option<String>,
}

fn device_path() -> PathBuf {
    profile_dir().with_file_name("device.json")
}

fn default_space(project: &Path) -> String {
    project
        .file_name()
        .map(|n| n.to_string_lossy().trim().to_owned())
        .filter(|n| !n.is_empty() && n.chars().count() <= 120)
        .unwrap_or_else(|| "My project".into())
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|n| {
            n.trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(60)
                .collect::<String>()
        })
        .filter(|n| !n.is_empty())
        .map(|n| format!("Computer {n}"))
        .unwrap_or_else(|| "This computer".into())
}

pub fn parse(args: &[String]) -> Result<Options, String> {
    let mut client = None;
    let mut name = None;
    let mut api_url =
        std::env::var("AIDRIVE_API_URL").unwrap_or_else(|_| "http://127.0.0.1:8080".into());
    let mut register = true;
    let mut browser = true;
    let mut space = None;
    let mut local = true;
    let mut project = None;
    let mut capture = None;
    let mut mcp_json = None;
    let mut no_project = false;
    let mut review = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--capture" => capture = Some(true),
            "--no-capture" => capture = Some(false),
            "--client" => client = it.next().cloned(),
            "--mcp-json" => {
                mcp_json = Some(PathBuf::from(it.next().ok_or("--mcp-json needs a file")?))
            }
            "--name" => name = it.next().cloned(),
            "--api" => api_url = it.next().cloned().ok_or("--api needs a URL")?,
            "--no-register" => register = false,
            "--no-browser" => browser = false,
            "--no-project" => no_project = true,
            "--review" => match it.next().map(String::as_str) {
                Some(m @ ("strict" | "exceptions")) => review = Some(m.to_owned()),
                _ => return Err("--review must be strict or exceptions".into()),
            },
            "--space" => space = Some(it.next().cloned().ok_or("--space needs a name")?),
            "--browser-approval" => local = false,
            "--project" => {
                project = Some(PathBuf::from(it.next().ok_or("--project needs a folder")?))
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let client = client.ok_or("usage: aidrive-mcp-server connect --client claude|codex|opencode|NAME [--mcp-json FILE] [--space NAME] [--project DIR] [--name NAME] [--api URL] [--no-register] [--no-browser] [--browser-approval] [--capture|--no-capture]")?;
    let project = match project {
        Some(p) => p,
        None => std::env::current_dir().map_err(|e| e.to_string())?,
    };
    if mcp_json.is_some() {
        if !valid_client_name(&client) {
            return Err(
                "--client NAME with --mcp-json is 1-32 lowercase letters, digits or hyphens".into(),
            );
        }
    } else if !is_client(&client) {
        return Err(format!(
            "{CLIENT_ERROR}; for any other MCP client add --mcp-json FILE"
        ));
    }
    if no_project && capture.is_some() {
        return Err("--capture and --no-capture are per project; bind a folder first, then set capture there".into());
    }
    if capture == Some(true) && !captures(&client) {
        return Err(format!(
            "Not connected: --capture is not available for {client}; run the same command without --capture. {OPENCODE_NOT_CAPTURED}"
        ));
    }
    let name = name.unwrap_or_else(|| display_name(&client));
    let space = space.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    Ok(Options {
        client,
        mcp_json,
        name,
        api_url: api_url.trim_end_matches('/').to_owned(),
        register,
        browser,
        space_given: space.is_some(),
        space: space.unwrap_or_else(|| default_space(&project)),
        local,
        project,
        capture,
        no_project,
        review,
    })
}

// Written by the API on every start (same folder rules as its data); a
// device can only be claimed by a program that can read it.
fn local_key() -> Option<String> {
    let root = std::env::var_os("AIDRIVE_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(|d| PathBuf::from(d).join("AIDrive"))
                .or_else(|| {
                    std::env::var_os("XDG_DATA_HOME").map(|d| PathBuf::from(d).join("AIDrive"))
                })
                .or_else(|| {
                    std::env::var_os("HOME").map(|h| {
                        PathBuf::from(h)
                            .join(".local")
                            .join("share")
                            .join("AIDrive")
                    })
                })
        })?;
    fs::read_to_string(root.join("local.key"))
        .ok()
        .map(|k| k.trim().to_owned())
        .filter(|k| !k.is_empty())
}

fn load_device(api_url: &str) -> Option<Device> {
    fs::read_to_string(device_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Device>(&t).ok())
        .filter(|d| d.api_url == api_url)
}

// Only a local API with AIDRIVE_LOCAL_TRUST=1 answers 201; anything else
// means "ask the owner in the browser instead".
async fn claim_device(http: &reqwest::Client, api_url: &str) -> Result<Option<Device>, String> {
    let token = format!("aidrive_device_{}", random_hex(32)?);
    let Some(key) = local_key() else {
        return Ok(None);
    };
    let Ok(response) = http
        .post(format!("{api_url}/agent/local/claim"))
        .header("x-aidrive-local-key", key)
        .json(&serde_json::json!({
            "token_sha256": sha256_hex(&token),
            "label": computer_name(),
        }))
        .send()
        .await
    else {
        return Err(format!("AIDrive API is unreachable at {api_url}"));
    };
    if response.status() != reqwest::StatusCode::CREATED {
        return Ok(None);
    }
    let body: serde_json::Value = response
        .json()
        .await
        .map_err(|_| "Unexpected response from AIDrive".to_owned())?;
    let device = Device {
        api_url: api_url.to_owned(),
        token,
        owner_email: body["owner_email"].as_str().unwrap_or_default().to_owned(),
    };
    let path = device_path();
    write_private(&path, &serde_json::to_string_pretty(&device).unwrap())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(Some(device))
}

async fn connect_locally(
    http: &reqwest::Client,
    options: &Options,
) -> Result<Option<(Profile, String)>, String> {
    let device = match load_device(&options.api_url) {
        Some(d) => d,
        None => match claim_device(http, &options.api_url).await? {
            Some(d) => d,
            None => return Ok(None),
        },
    };
    let token = format!("aidrive_agent_{}", random_hex(32)?);
    let response = http
        .post(format!("{}/agent/local/connect", options.api_url))
        .bearer_auth(&device.token)
        .json(&serde_json::json!({
            "client_name": options.name,
            "token_sha256": sha256_hex(&token),
            "workspace_name": options.space,
            "review": options.review,
        }))
        .send()
        .await
        .map_err(|_| format!("AIDrive API is unreachable at {}", options.api_url))?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        let _ = fs::rename(device_path(), device_path().with_extension("revoked.json"));
        return Ok(None);
    }
    if response.status() != reqwest::StatusCode::CREATED {
        return Ok(None);
    }
    let body: serde_json::Value = response
        .json()
        .await
        .map_err(|_| "Unexpected response from AIDrive".to_owned())?;
    let profile = Profile {
        api_url: options.api_url.clone(),
        workspace_id: body["workspace_id"].as_str().unwrap_or_default().to_owned(),
        workspace_name: body["workspace_name"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        scope: body["scope"].as_str().unwrap_or_default().to_owned(),
        token,
        client: Some(options.client.clone()),
    };
    let verb = if body["created_workspace"].as_bool() == Some(true) {
        "created"
    } else {
        "joined"
    };
    Ok(Some((
        profile,
        format!(
            "Connected on this computer without approval ({verb} the space; owner {}).",
            device.owner_email
        ),
    )))
}

fn finish(options: &Options, profile: &Profile, approved: &str) -> Result<(), String> {
    let name = profile_name_for(
        &options.client,
        &profile.workspace_name,
        &profile.workspace_id,
        |n| load_profile(n).ok().map(|p| p.workspace_id),
    );
    let profile_path = profile_dir().join(format!("{name}.json"));
    write_private(
        &profile_path,
        &serde_json::to_string_pretty(profile).unwrap(),
    )
    .map_err(|e| format!("cannot write {}: {e}", profile_path.display()))?;
    // Settle the one-time migration of older bindings before adding this one,
    // so a first connect without --capture does not switch capture on.
    let _ = load_consent();
    let folder = folder_key(&options.project);
    if !options.no_project {
        let mut bindings = load_bindings();
        bindings
            .entry(options.client.clone())
            .or_default()
            .insert(folder.clone(), name.clone());
        save_bindings(&bindings)?;
    }
    println!(
        "{approved} Space \"{}\" ({}).",
        profile.workspace_name, profile.scope
    );
    if options.no_project {
        println!(
            "Saved as profile \"{name}\"; {} uses it in every folder until you bind one (aidrive-mcp-server bind).",
            options.name
        );
    } else {
        println!(
            "Saved as profile \"{name}\"; {} sessions started in {folder} use it.",
            options.name
        );
    }
    if name != options.client {
        println!(
            "The default profile \"{}\" still points at its own space for other folders.",
            options.client
        );
    }
    match options.capture {
        Some(true) => {
            set_consent(&options.client, &folder, true)?;
            crate::capture::install_hooks_for(&options.client, false)?;
            println!(
                "Automatic capture is on for this project.\n{RETENTION}\nSwitch it off with: aidrive-mcp-server capture-consent --client {} --project \"{folder}\" off",
                options.client
            );
        }
        Some(false) => {
            set_consent(&options.client, &folder, false)?;
            println!("Automatic capture is off for this project.");
        }
        None if options.no_project => {}
        None if options.client == "opencode" => println!("{OPENCODE_NOT_CAPTURED}"),
        None if !captures(&options.client) => println!(
            "{} sessions are not captured automatically: before stopping, the assistant writes a session note (create_file) and calls record_handoff citing it.",
            options.name
        ),
        None if !capture_allowed(&load_consent(), &options.client, &folder) => println!(
            "Sessions in this project are not captured automatically. To capture every turn (and give new sessions the brief), run connect again with --capture."
        ),
        None => {}
    }
    if options.register {
        let registered = match &options.mcp_json {
            Some(file) => {
                let current = std::env::current_exe().map_err(|e| e.to_string())?;
                crate::mcp_json::register(file, &options.client, &name, &outside_here(&current))
            }
            None => register(&options.client),
        };
        let command = registered.map_err(|error| {
            format!("Saved profile '{name}'. Registration failed: {error}. Check the client CLI and retry connect.")
        })?;
        println!(
            "Registered: {command}\nStart a new {} session to use the AIDrive tools.",
            options.name
        );
        if options.client == "codex" {
            println!(
                "Allow the AIDrive tool calls when Codex asks. Non-interactive `codex exec` with approval policy \"never\" refuses them: MCP tool call requires approval, but approval policy is never"
            );
        }
    }
    Ok(())
}

// `aidrive-mcp-server open`: signs the owner into the web app with a
// one-time link minted by this computer's device key, so no password.
pub async fn open(args: &[String]) -> Result<(), String> {
    let mut api_url =
        std::env::var("AIDRIVE_API_URL").unwrap_or_else(|_| "http://127.0.0.1:8080".into());
    let mut browser = true;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--api" => api_url = it.next().cloned().ok_or("--api needs a URL")?,
            "--no-browser" => browser = false,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let api_url = api_url.trim_end_matches('/').to_owned();
    let device = load_device(&api_url).ok_or(
        "This computer has no AIDrive device key yet. Run: aidrive-mcp-server connect --client claude",
    )?;
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    let response = http
        .post(format!("{api_url}/agent/local/login"))
        .bearer_auth(&device.token)
        .send()
        .await
        .map_err(|_| format!("AIDrive API is unreachable at {api_url}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "AIDrive refused the sign-in link ({}).",
            response.status()
        ));
    }
    let body: serde_json::Value = response
        .json()
        .await
        .map_err(|_| "Unexpected response from AIDrive".to_owned())?;
    let url = body["url"]
        .as_str()
        .ok_or("Unexpected response from AIDrive")?;
    // The link is an owner sign-in: it goes straight to the browser and is
    // printed only on request (--no-browser), so it does not land in an
    // assistant's output or a captured transcript by accident.
    if browser {
        if open_browser(url) {
            println!("AIDrive opened in your browser, signed in.");
            return Ok(());
        }
        return Err("Could not open a browser. On a computer without one, run: aidrive-mcp-server open --no-browser".into());
    }
    println!("Open AIDrive (one-time owner sign-in link, 2 minutes, do not share):\n\n    {url}\n");
    Ok(())
}

// A key that ended is replaced in the space it opened. Without this, connect
// would make an empty space named after the folder, which looks like lost files.
async fn ended_space(http: &reqwest::Client, options: &Options) -> Option<String> {
    if options.space_given {
        return None;
    }
    let (name, _) = resolve(&options.client, &options.project, &load_bindings());
    let profile = load_profile(&name)
        .ok()
        .filter(|p| p.api_url == options.api_url)?;
    let reply = http
        .get(format!(
            "{}/agent/workspaces/{}",
            profile.api_url, profile.workspace_id
        ))
        .bearer_auth(&profile.token)
        .send()
        .await
        .ok()?;
    (reply.status() == reqwest::StatusCode::UNAUTHORIZED).then_some(profile.workspace_name)
}

pub async fn run(mut options: Options) -> Result<(), String> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?;
    if options.local
        && let Some(space) = ended_space(&http, &options).await
    {
        println!("The earlier key has ended. Connecting to the same space, \"{space}\".");
        options.space = space;
    }
    if options.local
        && let Some((profile, message)) = connect_locally(&http, &options).await?
    {
        return finish(&options, &profile, &message);
    }
    let dir = profile_dir();
    let pending_path = dir.join(format!("{}.pending.json", options.client));

    // Re-running within the code's lifetime resumes the same request, so a
    // shell timeout in the calling assistant does not strand the approval.
    let pending = fs::read_to_string(&pending_path)
        .ok()
        .and_then(|t| serde_json::from_str::<PendingPairing>(&t).ok())
        .filter(|p| p.api_url == options.api_url && now().saturating_sub(p.started_at) < 540);
    let pending = match pending {
        Some(p) => p,
        None => {
            let p = PendingPairing {
                pairing_id: uuid_v4()?,
                token: format!("aidrive_agent_{}", random_hex(32)?),
                api_url: options.api_url.clone(),
                started_at: now(),
            };
            write_private(&pending_path, &serde_json::to_string(&p).unwrap())
                .map_err(|e| format!("cannot write {}: {e}", pending_path.display()))?;
            p
        }
    };

    let started: serde_json::Value = http
        .post(format!("{}/agent/pairing", options.api_url))
        .json(&serde_json::json!({
            "pairing_id": pending.pairing_id,
            "client_name": options.name,
            "token_sha256": sha256_hex(&pending.token),
        }))
        .send()
        .await
        .map_err(|_| format!("AIDrive API is unreachable at {}", options.api_url))?
        .json()
        .await
        .map_err(|_| "Unexpected response from AIDrive".to_owned())?;
    let code = started["user_code"]
        .as_str()
        .ok_or_else(|| format!("AIDrive refused the request: {started}"))?;
    let url = started["verification_url"].as_str().unwrap_or_default();
    let shown = format!("{}-{}", &code[..4], &code[4..]);
    println!(
        "To connect {} to AIDrive, approve this code in your browser:\n\n    {shown}\n\n    {url}\n",
        options.name
    );
    println!(
        "Waiting for approval (up to 10 minutes). If this stops early, run the same command again to resume."
    );
    if options.browser && !open_browser(url) {
        println!("Could not open a browser automatically.");
    }

    let deadline = Instant::now() + Duration::from_secs(600);
    let status = loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let response = http
            .post(format!(
                "{}/agent/pairing/{}/status",
                options.api_url, pending.pairing_id
            ))
            .bearer_auth(&pending.token)
            .send()
            .await;
        if let Ok(response) = response
            && let Ok(body) = response.json::<serde_json::Value>().await
        {
            match body["status"].as_str() {
                Some("approved") => break body,
                Some("denied") => {
                    let _ = fs::remove_file(&pending_path);
                    return Err("The owner denied this connection.".into());
                }
                Some("expired") => {
                    let _ = fs::remove_file(&pending_path);
                    return Err("The code expired. Run the command again for a new code.".into());
                }
                _ => {}
            }
        }
        if Instant::now() > deadline {
            return Err(
                "Timed out waiting for approval. Run the command again to resume or restart."
                    .into(),
            );
        }
    };

    let profile = Profile {
        api_url: options.api_url.clone(),
        workspace_id: status["workspace_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        workspace_name: status["workspace_name"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        scope: status["scope"].as_str().unwrap_or_default().to_owned(),
        token: pending.token.clone(),
        client: Some(options.client.clone()),
    };
    let _ = fs::remove_file(&pending_path);
    finish(
        &options,
        &profile,
        &format!(
            "Approved by {}.",
            status["approver_email"].as_str().unwrap_or("the owner")
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_parse_and_validate() {
        let o = parse(&["--client".into(), "codex".into()]).unwrap();
        assert_eq!(
            (o.client.as_str(), o.name.as_str(), o.register),
            ("codex", "Codex", true)
        );
        assert!(parse(&["--client".into(), "other".into()]).is_err());
        assert!(parse(&[]).is_err());
        assert!(parse(&["--client".into(), "claude".into(), "--bogus".into()]).is_err());
        let o = parse(&["--client".into(), "claude".into(), "--capture".into()]).unwrap();
        assert_eq!(o.capture, Some(true));
        let o = parse(&["--client".into(), "codex".into(), "--no-capture".into()]).unwrap();
        assert_eq!(o.capture, Some(false));
        assert_eq!(
            parse(&["--client".into(), "codex".into()]).unwrap().capture,
            None
        );
        let o = parse(&[
            "--client".into(),
            "claude".into(),
            "--space".into(),
            " Side project ".into(),
        ])
        .unwrap();
        assert_eq!((o.space.as_str(), o.local), ("Side project", true));
        let o = parse(&[
            "--client".into(),
            "claude".into(),
            "--browser-approval".into(),
        ])
        .unwrap();
        assert!(!o.local && !o.space.is_empty());
        let o = parse(&[
            "--client".into(),
            "codex".into(),
            "--project".into(),
            "C:/work/TutorBook".into(),
        ])
        .unwrap();
        assert_eq!(
            o.space, "TutorBook",
            "the space defaults to the project folder name"
        );
    }

    #[test]
    fn capture_needs_consent_for_the_bound_folder_and_starts_from_existing_bindings() {
        let mut b = Bindings::new();
        b.entry("claude".into())
            .or_default()
            .insert(r"c:\p".into(), "claude-p".into());
        let c = consent_from_bindings(&b);
        assert!(capture_allowed(&c, "claude", r"c:\p"));
        assert!(!capture_allowed(&c, "claude", r"c:\q"));
        assert!(!capture_allowed(&c, "codex", r"c:\p"));
        let mut off = c.clone();
        off.get_mut("claude").unwrap().insert(r"c:\p".into(), false);
        assert!(!capture_allowed(&off, "claude", r"c:\p"));
    }

    #[test]
    fn sessions_use_the_profile_of_the_nearest_bound_folder() {
        let root = std::env::temp_dir().join("aidrive-bind-test");
        let (project, other) = (root.join("tutorbook"), root.join("elsewhere"));
        let mut bindings = Bindings::new();
        bindings
            .entry("claude".into())
            .or_default()
            .insert(folder_key(&project), "claude-tutorbook".into());
        let deep = project.join("apps").join("web");
        assert_eq!(
            resolve("claude", &deep, &bindings),
            ("claude-tutorbook".to_owned(), Some(folder_key(&project)))
        );
        assert_eq!(
            resolve("claude", &other, &bindings),
            ("claude".to_owned(), None)
        );
        assert_eq!(
            resolve("codex", &deep, &bindings),
            ("codex".to_owned(), None),
            "bindings are per client"
        );
        if cfg!(windows) {
            assert_eq!(
                folder_key(Path::new(r"\\?\C:\Work\TutorBook\")),
                folder_key(Path::new("c:/work/tutorbook"))
            );
        }
    }

    #[test]
    fn connecting_a_second_project_never_rebinds_the_first() {
        let existing = |defaults: Option<&'static str>, named: Option<&'static str>| {
            move |n: &str| {
                if n == "claude" {
                    defaults.map(str::to_owned)
                } else {
                    named.map(str::to_owned)
                }
            }
        };
        assert_eq!(
            profile_name_for("claude", "Sample project", "ws-1", existing(None, None)),
            "claude"
        );
        assert_eq!(
            profile_name_for(
                "claude",
                "Sample project",
                "ws-1",
                existing(Some("ws-1"), None)
            ),
            "claude"
        );
        assert_eq!(
            profile_name_for(
                "claude",
                "Side project",
                "ws-2",
                existing(Some("ws-1"), None)
            ),
            "claude-side-project"
        );
        assert_eq!(
            profile_name_for(
                "claude",
                "Side project",
                "ws-2abcdef99",
                existing(Some("ws-1"), Some("ws-9"))
            ),
            "claude-side-project-ws2abcde"
        );
        assert_eq!(
            profile_name_for(
                "codex",
                "Հայերեն նախագիծ",
                "1234abcd-0000",
                |n| (n == "codex").then(|| "x".to_owned())
            ),
            "codex-1234abcd"
        );
        assert!(valid_profile_name(&profile_name_for(
            "claude",
            &"x".repeat(80),
            "ws",
            existing(Some("other"), None)
        )));
    }

    #[test]
    fn review_sets_the_mode_of_a_created_space() {
        let strict = parse(&[
            "--client".into(),
            "claude".into(),
            "--review".into(),
            "strict".into(),
        ])
        .unwrap();
        assert_eq!(strict.review.as_deref(), Some("strict"));
        assert!(
            parse(&[
                "--client".into(),
                "claude".into(),
                "--review".into(),
                "lax".into()
            ])
            .is_err()
        );
        assert_eq!(
            parse(&["--client".into(), "claude".into()]).unwrap().review,
            None
        );
    }

    #[test]
    fn no_project_connects_without_binding_a_folder_or_capture() {
        let o = parse(&[
            "--client".into(),
            "claude".into(),
            "--no-project".into(),
            "--space".into(),
            "Personal".into(),
        ])
        .unwrap();
        assert!(o.no_project);
        assert_eq!(o.space, "Personal");
        assert!(
            parse(&[
                "--client".into(),
                "codex".into(),
                "--no-project".into(),
                "--capture".into()
            ])
            .is_err(),
            "capture is per folder"
        );
        assert!(
            !parse(&["--client".into(), "codex".into()])
                .unwrap()
                .no_project
        );
    }

    #[test]
    fn opencode_is_a_client_of_its_own() {
        let o = parse(&["--client".into(), "opencode".into()]).unwrap();
        let refused = parse(&["--client".into(), "opencode".into(), "--capture".into()])
            .err()
            .unwrap();
        assert!(refused.starts_with("Not connected") && refused.contains("without --capture"));
        assert_eq!(
            (o.client.as_str(), o.name.as_str()),
            ("opencode", "OpenCode")
        );
        assert!(is_client("opencode") && !is_client("claude-sample-project"));
        assert_eq!(client_of("opencode-sideproject"), "opencode");
        // Claude and Codex already hold profiles for the same space.
        let taken = |n: &str| {
            matches!(
                n,
                "claude" | "codex" | "codex-sideproject" | "claude-sideproject"
            )
            .then(|| "ws-side".to_owned())
        };
        assert_eq!(
            profile_name_for("opencode", "SideProject", "ws-side", taken),
            "opencode"
        );
        let opencode_elsewhere = |n: &str| match n {
            "opencode" => Some("ws-other".to_owned()),
            "codex" | "codex-sideproject" | "claude" => Some("ws-side".to_owned()),
            _ => None,
        };
        let name = profile_name_for("opencode", "SideProject", "ws-side", opencode_elsewhere);
        assert_eq!(name, "opencode-sideproject");
        for client in ["claude", "codex", "opencode"] {
            let name = profile_name_for(client, "SideProject", "ws-side", opencode_elsewhere);
            assert_eq!(client_of(&name), client, "{client} got {name}");
        }
    }

    #[test]
    fn only_packages_signed_by_anthropic_supply_settings() {
        let root = std::env::temp_dir().join(format!("aidrive-pkgs-{}", std::process::id()));
        for name in [
            "Claude_pzs8sxrjxfjjc",
            "Evil.StoreApp_8wekyb3d8bbwe",
            "Claude_attacker1234",
        ] {
            fs::create_dir_all(root.join("Packages").join(name)).unwrap();
        }
        let found = claude_package_dirs(&root);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].ends_with("Claude_pzs8sxrjxfjjc"), "{found:?}");
    }

    #[test]
    fn settings_written_inside_a_packaged_app_are_read_but_never_win() {
        let own: Bindings = serde_json::from_str(
            r#"{"opencode": {"c:/b": "opencode"}, "claude": {"c:/x": "claude-x"}}"#,
        )
        .unwrap();
        let packaged: Bindings = serde_json::from_str(
            r#"{"opencode": {"c:/b": "stale", "c:/t": "opencode-t"}, "codex": {"c:/y": "codex-y"}}"#,
        )
        .unwrap();
        let merged = merge_layers(vec![own, packaged]);
        assert_eq!(merged["opencode"]["c:/b"], "opencode", "own folder wins");
        assert_eq!(merged["opencode"]["c:/t"], "opencode-t");
        assert_eq!(merged["codex"]["c:/y"], "codex-y");
        assert_eq!(merged["claude"]["c:/x"], "claude-x");
    }

    #[test]
    fn an_explicit_serve_profile_is_used_as_given() {
        let root = std::env::temp_dir().join("aidrive-serve-test");
        let mut bindings = Bindings::new();
        bindings
            .entry("claude".into())
            .or_default()
            .insert(folder_key(&root), "claude-launch".into());
        let deep = root.join("src");
        assert_eq!(
            serve_profile("claude", &deep, &bindings),
            ("claude-launch".to_owned(), Some(folder_key(&root)))
        );
        assert_eq!(
            serve_profile("claude-sample-project", &deep, &bindings),
            ("claude-sample-project".to_owned(), Some(folder_key(&root)))
        );
        assert_eq!(
            serve_profile("opencode-x", &deep, &bindings),
            ("opencode-x".to_owned(), None)
        );
    }

    #[test]
    fn profile_names_cannot_escape_the_profile_directory() {
        assert!(valid_profile_name("claude"));
        assert!(!valid_profile_name("../secrets"));
        assert!(!valid_profile_name("a/b"));
        assert!(!valid_profile_name(""));
    }

    #[test]
    fn generated_secrets_are_hashed_like_the_server() {
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let id = uuid_v4().unwrap();
        assert_eq!((id.len(), &id[14..15]), (36, "4"));
    }

    // Inside Claude desktop's package, writes under %LOCALAPPDATA% and
    // %APPDATA% land in its LocalCache; a client outside must be given both.
    #[test]
    fn inside_a_package_the_real_exe_and_appdata_are_handed_out() {
        let root = std::env::temp_dir().join(format!("aidrive-outside-{}", std::process::id()));
        let exe = root.join("AIDrive").join("bin").join("a.exe");
        let cache = root
            .join("Packages")
            .join("Claude_pzs8sxrjxfjjc")
            .join("LocalCache");
        let real = cache
            .join("Local")
            .join("AIDrive")
            .join("bin")
            .join("a.exe");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, b"x").unwrap();
        let got = outside(&exe, Some(&root), Some(&cache));
        assert_eq!(got.exe, real);
        assert_eq!(got.appdata, Some(cache.join("Roaming")));
        // An exe installed outside the package keeps its path; APPDATA still
        // follows the package, where this run's profile was written.
        let elsewhere = std::env::temp_dir().join("aidrive-installed.exe");
        let got = outside(&elsewhere, Some(&root), Some(&cache));
        assert_eq!(got.exe, elsewhere);
        assert_eq!(got.appdata, Some(cache.join("Roaming")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn outside_any_package_nothing_changes() {
        let exe = PathBuf::from(r"C:\Program Files\AIDrive\a.exe");
        let none = Outside {
            exe: exe.clone(),
            appdata: None,
        };
        assert_eq!(outside(&exe, None, None), none);
        let empty = std::env::temp_dir().join(format!("aidrive-nopkg-{}", std::process::id()));
        assert_eq!(outside(&exe, Some(&empty), None), none);
        assert!(none.note().is_none());
    }

    // Run from a shell Claude desktop started, this finds its LocalCache;
    // from any other shell it finds nothing. Either way the probe is gone.
    #[test]
    fn the_redirection_probe_leaves_nothing_behind() {
        let found = redirected_cache();
        if let Some(cache) = &found {
            assert!(cache.ends_with("LocalCache"));
        }
        if let Some(roaming) = std::env::var_os("APPDATA") {
            let probe =
                PathBuf::from(roaming).join(format!(".aidrive-probe-{}", std::process::id()));
            assert!(!probe.exists());
        }
        println!("redirected to: {found:?}");
    }

    #[test]
    fn any_mcp_client_connects_with_an_mcp_json_file() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let o = parse(&args(&[
            "--client",
            "zed-ai",
            "--mcp-json",
            r"C:\cfg\mcp.json",
            "--project",
            r"C:\p",
        ]))
        .unwrap();
        assert_eq!(o.client, "zed-ai");
        assert_eq!(o.mcp_json, Some(PathBuf::from(r"C:\cfg\mcp.json")));
        assert_eq!(
            o.name, "zed-ai",
            "an unknown client is shown under its own name"
        );
        let known = parse(&args(&["--client", "codex", "--project", r"C:\p"])).unwrap();
        assert_eq!(
            (known.name.as_str(), known.mcp_json.is_none()),
            ("Codex", true)
        );
        let without = parse(&args(&["--client", "zed-ai", "--project", r"C:\p"]))
            .err()
            .unwrap();
        assert!(without.contains("--mcp-json"), "{without}");
        for bad in ["Zed", "zed_ai", "", "a-very-long-client-name-over-32-chars"] {
            assert!(
                parse(&args(&[
                    "--client",
                    bad,
                    "--mcp-json",
                    "x.json",
                    "--project",
                    r"C:\p"
                ]))
                .is_err(),
                "{bad}"
            );
        }
        assert!(
            parse(&args(&[
                "--client",
                "zed-ai",
                "--mcp-json",
                "x.json",
                "--capture",
                "--project",
                r"C:\p"
            ]))
            .is_err()
        );
    }

    #[test]
    fn client_names_follow_the_chat_registry_rule() {
        for ok in ["claude", "zed-ai", "a", "x1-2", &"a".repeat(32)] {
            assert!(valid_client_name(ok), "{ok}");
        }
        for bad in ["", "Zed", "zed_ai", "zed ai", &"a".repeat(33)] {
            assert!(!valid_client_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_profile_records_its_client_and_old_profiles_still_load() {
        let old: Profile = serde_json::from_str(
            r#"{"api_url":"u","workspace_id":"w","workspace_name":"n","scope":"s","token":"t"}"#,
        )
        .unwrap();
        assert_eq!(old.client, None);
        let new = Profile {
            client: Some("zed-ai".into()),
            ..old.clone()
        };
        let text = serde_json::to_string(&new).unwrap();
        assert!(text.contains(r#""client":"zed-ai""#));
        assert!(!serde_json::to_string(&old).unwrap().contains("client"));
    }
}

#[cfg(test)]
mod worktree_tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aidrive-wt-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_claude_worktree_belongs_to_its_repository() {
        let path = Path::new("C:/code/app/.claude/worktrees/brave-otter/src");
        let (repo, name) = worktree_of(path).unwrap();
        assert_eq!(repo, Path::new("C:/code/app"));
        assert_eq!(name, "brave-otter");
        assert_eq!(worktree_of(Path::new("C:/code/app/src")), None);
    }

    #[test]
    fn a_git_worktree_elsewhere_is_found_through_its_git_file() {
        let root = scratch("git");
        let main = root.join("main");
        fs::create_dir_all(main.join(".git").join("worktrees").join("feature")).unwrap();
        let tree = root.join("elsewhere").join("feature");
        fs::create_dir_all(tree.join("sub")).unwrap();
        let gitdir = main.join(".git").join("worktrees").join("feature");
        fs::write(tree.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
        // A submodule's .git file points into .git/modules: not a worktree.
        let module = root.join("main").join("vendored");
        fs::create_dir_all(&module).unwrap();
        fs::write(module.join(".git"), "gitdir: ../.git/modules/vendored\n").unwrap();

        let found = worktree_of(&tree.join("sub"));
        let in_main = worktree_of(&main);
        let in_module = worktree_of(&module);

        let mut bindings = Bindings::new();
        bindings
            .entry("codex".into())
            .or_default()
            .insert(folder_key(&main), "codex-main".into());
        let resolved = resolve("codex", &tree.join("sub"), &bindings);
        // A worktree bound on its own keeps its own binding.
        bindings
            .get_mut("codex")
            .unwrap()
            .insert(folder_key(&tree), "codex-feature".into());
        let own = resolve("codex", &tree.join("sub"), &bindings);
        let _ = fs::remove_dir_all(&root);

        assert_eq!(found, Some((main.clone(), "feature".into())));
        assert_eq!(in_main, None, "the main checkout is not a worktree");
        assert_eq!(in_module, None, "a submodule is not a worktree");
        assert_eq!(resolved, ("codex-main".into(), Some(folder_key(&main))));
        assert_eq!(own.0, "codex-feature");
    }
}
