// `aidrive-mcp-server watch`: background capture. Every minute it looks at the
// Claude Code and Codex transcripts changed in the last two days, including
// sub-agent transcripts, and uploads what is new in each one whose folder is
// bound to a space with capture on. Hooks capture at the end of a turn; the
// watcher also catches a long turn while it runs and a session cut off before
// its hooks could fire (usage limit, crash, closed window). Uploads are
// idempotent per event, so hooks and the watcher overlap safely.
//
// One watcher per profile folder (per user, and per sandboxed APPDATA/HOME):
// it listens on a loopback port derived from that folder and answers only
// callers that send the secret in watch.key, which lives in the user's own
// profile. So another user, or a test install with its own profile, cannot
// stop or fake this user's watcher (found by the block 5 cold installs,
// 2026-11-26). It starts at logon (install-watch: Windows Startup folder,
// Linux systemd user service or XDG autostart) and from the SessionStart hook
// when it is not running.

use crate::capture::{self, discover, parse_claude, parse_codex};
use crate::connect::{Profile, profile_dir};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

// Watchers before MCP 0.0.23 listened here and stopped on a bare "stop".
const LEGACY_PORT: u16 = 47821;
const RECENT: Duration = Duration::from_secs(48 * 3600);

fn log_path() -> PathBuf {
    profile_dir().with_file_name("watch.log")
}

fn log(line: &str) {
    let path = log_path();
    if fs::metadata(&path).is_ok_and(|m| m.len() > 1_000_000) {
        let _ = fs::rename(&path, path.with_extension("log.old"));
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "{now} {line}");
    }
}

// Lines worth logging: something was uploaded or failed.
fn notable(status: &str) -> bool {
    !(status.starts_with("not captured")
        || status == "up to date"
        || status == "nothing to capture")
}

#[derive(Clone, Serialize, Deserialize)]
struct Refusal {
    source: PathBuf,
    modified: SystemTime,
    length: u64,
    profile: String,
    authorization: String,
    cwd: String,
    cwds: Vec<(String, usize)>,
    started: Option<String>,
    cursor_key: String,
    events: usize,
    failed: capture::UploadFailure,
    at: u64,
    attempts: u32,
    probe_failures: u32,
    next_probe: u64,
}

impl Refusal {
    fn save(&self, path: &PathBuf) -> Result<(), String> {
        crate::connect::write_private(
            path,
            &serde_json::to_string(self).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("cannot persist refusal: {e}"))
    }
}

fn authorization(p: &Profile) -> String {
    format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&(&p.api_url, &p.workspace_id, &p.scope, &p.token))
                .expect("string tuple")
        )
    )
}

fn backoff(attempts: u32) -> u64 {
    (60_u64 << attempts.saturating_sub(1).min(6)).min(3600)
}

pub(crate) struct Attempt {
    source: PathBuf,
    modified: SystemTime,
    length: u64,
    state_path: PathBuf,
    previous: Option<Refusal>,
    explicit: bool,
    checked_authorization: Option<String>,
}

impl Attempt {
    fn load(
        source: &Path,
        modified: SystemTime,
        length: u64,
        state_path: PathBuf,
        explicit: bool,
    ) -> Result<Self, String> {
        let previous = match fs::read(&state_path) {
            Ok(bytes) => Some(
                serde_json::from_slice(&bytes)
                    .map_err(|e| format!("invalid capture refusal: {e}"))?,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot read capture refusal: {e}")),
        };
        Ok(Self {
            source: source.to_owned(),
            modified,
            length,
            state_path,
            previous,
            explicit,
            checked_authorization: None,
        })
    }

    async fn should_read(
        &mut self,
        http: &reqwest::Client,
        client: &str,
        cursors: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<bool, String> {
        let Some(prior) = &self.previous else {
            return Ok(true);
        };
        if prior.modified != self.modified || prior.length != self.length {
            return Ok(true);
        }
        let (route, _) =
            capture::automatic_route(client, &prior.cwd, &prior.cwds, prior.started.as_deref());
        let capture::Route::Space { profile: name, .. } = route else {
            return Ok(false);
        };
        if prior.profile == name
            && cursors
                .get(&prior.cursor_key)
                .and_then(|v| v.as_u64())
                .is_some_and(|n| n >= prior.events as u64)
        {
            return Ok(true);
        }
        let profile = crate::connect::load_profile(&name)?;
        if !self.permitted(http, &profile, &name).await? {
            return Ok(false);
        }
        self.checked_authorization = Some(authorization(&profile));
        Ok(true)
    }

    pub(crate) async fn permitted(
        &self,
        http: &reqwest::Client,
        profile: &Profile,
        name: &str,
    ) -> Result<bool, String> {
        let Some(prior) = &self.previous else {
            return Ok(true);
        };
        let auth = authorization(profile);
        if self.checked_authorization.as_ref() == Some(&auth)
            || self.explicit
            || prior.profile != name
            || prior.authorization != auth
        {
            return Ok(true);
        }
        if prior.failed.transient() {
            return Ok(crate::inbox::now() >= prior.at.saturating_add(backoff(prior.attempts)));
        }
        if prior.modified != self.modified || prior.length != self.length {
            return Ok(true);
        }
        let suffix = match prior.failed.code.as_str() {
            "recapture_authorization_required" => match &prior.failed.session_id {
                Some(sid) => format!("?session={}", crate::encode(sid)),
                None => return Ok(false),
            },
            "read_only" | "invalid_agent_token" | "insufficient_scope" => String::new(),
            _ => return Ok(false),
        };
        let now = crate::inbox::now();
        if now < prior.next_probe {
            return Ok(false);
        }
        let url = format!(
            "{}/agent/workspaces/{}/sessions/capture-authorization{suffix}",
            profile.api_url, profile.workspace_id
        );
        let response = http.get(url).bearer_auth(&profile.token).send().await;
        let allowed = match response {
            Ok(r) if r.status().is_success() => r.json::<bool>().await.ok(),
            Ok(r) if r.status().is_client_error() && !matches!(r.status().as_u16(), 408 | 429) => {
                Some(false)
            }
            _ => None,
        };
        if allowed.is_none() || (allowed == Some(false) && prior.probe_failures != 0) {
            let mut state = prior.clone();
            state.probe_failures = if allowed.is_none() {
                state.probe_failures.saturating_add(1)
            } else {
                0
            };
            state.next_probe = if allowed.is_none() {
                now.saturating_add(backoff(state.probe_failures))
            } else {
                0
            };
            state.save(&self.state_path)?;
        }
        Ok(allowed == Some(true))
    }

    pub(crate) fn refused(
        &self,
        profile: &Profile,
        name: &str,
        transcript: &capture::Transcript,
        failed: capture::UploadFailure,
    ) -> Result<Option<String>, String> {
        let auth = authorization(profile);
        let previous = self
            .previous
            .as_ref()
            .filter(|p| p.profile == name && p.authorization == auth);
        let repeated = previous.is_some_and(|p| p.failed == failed);
        let message = format!(
            "{} [{}; batch {}] {}",
            self.source.display(),
            name,
            failed.batch,
            failed.reason
        );
        let state = Refusal {
            source: self.source.clone(),
            modified: self.modified,
            length: self.length,
            profile: name.to_owned(),
            authorization: auth,
            cwd: transcript.cwd.clone(),
            cwds: transcript.cwds.clone(),
            started: transcript.started.clone(),
            cursor_key: capture::cursor_key(name, transcript),
            events: transcript.events.len(),
            failed,
            at: crate::inbox::now(),
            attempts: previous
                .filter(|p| p.failed.transient())
                .map_or(1, |p| p.attempts.saturating_add(1)),
            probe_failures: 0,
            next_probe: 0,
        };
        state
            .save(&self.state_path)
            .map_err(|e| format!("{message}; {e}"))?;
        if repeated { Ok(None) } else { Err(message) }
    }

    fn clear(&self) -> Result<(), String> {
        if self.previous.is_some() {
            match fs::remove_file(&self.state_path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("cannot clear capture refusal: {e}"));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

async fn pass(seen: &mut HashMap<PathBuf, SystemTime>, explicit: bool) -> Vec<String> {
    // A manual retry and the background watcher share refusal files.
    let dir = profile_dir().with_file_name("capture-refusals");
    let locked = fs::create_dir_all(&dir).and_then(|()| {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .truncate(false)
            .create(true)
            .open(dir.join("watch.lock"))?;
        file.lock()?;
        Ok(file)
    });
    let _lock = match locked {
        Ok(file) => file,
        Err(e) => return vec![format!("cannot lock capture refusals: {e}")],
    };
    let mut out = Vec::new();
    let http = match reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
    {
        Ok(http) => http,
        Err(e) => return vec![e.to_string()],
    };
    let cursors = capture::load_cursors();
    for client in ["claude", "codex"] {
        for file in discover(client) {
            let Ok(meta) = fs::metadata(&file) else {
                continue;
            };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if seen.get(&file) == Some(&modified) {
                continue;
            }
            let key = format!(
                "{:x}.json",
                Sha256::digest(file.as_os_str().as_encoded_bytes())
            );
            let state_path = dir.join(key);
            if modified.elapsed().is_ok_and(|e| e > RECENT) && !state_path.exists() {
                continue;
            }
            let mut attempt = match Attempt::load(&file, modified, meta.len(), state_path, explicit)
            {
                Ok(a) => a,
                Err(e) => {
                    out.push(e);
                    continue;
                }
            };
            match attempt.should_read(&http, client, &cursors).await {
                Ok(false) => continue,
                Err(e) => {
                    out.push(e);
                    continue;
                }
                Ok(true) => {}
            }
            let Ok(content) = fs::read_to_string(&file) else {
                continue;
            };
            let parsed = if client == "claude" {
                parse_claude(&content)
            } else {
                parse_codex(&content)
            };
            let Some((t, _)) = parsed else {
                if let Err(e) = attempt.clear() {
                    out.push(e);
                    continue;
                }
                seen.insert(file, modified);
                continue;
            };
            match capture::sync(client, &t, "", "Watch", Some(&attempt)).await {
                Ok(Some(status)) => {
                    if attempt.previous.is_some() && status.starts_with("not captured") {
                        continue;
                    }
                    if let Err(e) = attempt.clear() {
                        out.push(e);
                        continue;
                    }
                    if notable(&status) {
                        out.push(status);
                    }
                    seen.insert(file, modified);
                }
                Ok(None) => {}
                Err(e) => out.push(format!("{client} {}: {e}", t.external_id)),
            }
        }
    }
    out
}

/// The port of this profile's watcher: AIDRIVE_WATCH_PORT, or a stable value
/// in 47000-48999 derived from the profile folder.
fn port() -> u16 {
    if let Some(p) = std::env::var("AIDRIVE_WATCH_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
    {
        return p;
    }
    port_for(&profile_dir().display().to_string())
}

fn port_for(profile: &str) -> u16 {
    let mut h: u32 = 0x811c_9dc5;
    for b in profile.to_lowercase().bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    47000 + (h % 2000) as u16
}

fn key_path() -> PathBuf {
    profile_dir().with_file_name("watch.key")
}

fn read_key() -> Option<String> {
    fs::read_to_string(key_path())
        .ok()
        .map(|k| k.trim().to_owned())
        .filter(|k| k.len() >= 32)
}

/// What the watcher answers to one request line "<verb> <key>".
#[derive(Debug, PartialEq)]
enum Reply {
    Pong,
    Bye,
    Refused,
}

fn handle(line: &str, key: &str) -> Reply {
    let mut parts = line.split_whitespace();
    let (verb, given) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if given.len() != key.len()
        || given
            .bytes()
            .zip(key.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            != 0
    {
        return Reply::Refused;
    }
    match verb {
        "ping" => Reply::Pong,
        "stop" => Reply::Bye,
        _ => Reply::Refused,
    }
}

fn ask(verb: &str) -> Option<String> {
    let key = read_key()?;
    let mut s =
        TcpStream::connect_timeout(&([127, 0, 0, 1], port()).into(), Duration::from_millis(300))
            .ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    s.write_all(format!("{verb} {key}\n").as_bytes()).ok()?;
    let mut buf = [0u8; 16];
    let n = s.read(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf[..n]).trim().to_owned())
}

pub fn running() -> bool {
    ask("ping").is_some_and(|r| r == "pong")
}

pub fn stop() -> bool {
    ask("stop").is_some_and(|r| r == "bye")
}

/// Stops a watcher from before MCP 0.0.23 (bare "stop" on 47821), used once
/// when installing or removing so an update does not leave two running.
fn stop_legacy() {
    if let Ok(mut s) = TcpStream::connect_timeout(
        &([127, 0, 0, 1], LEGACY_PORT).into(),
        Duration::from_millis(300),
    ) {
        let _ = s.write_all(b"stop\n");
    }
}

/// Starts the watcher in the background when it is not running. Never fails.
pub fn ensure_running() {
    if running() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    #[cfg(windows)]
    {
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW, and
        // no inherited handles (crate::detach). Leave the hook's job object
        // when allowed, so the watcher outlives the session that started it;
        // otherwise start it inside the job.
        let flags = 0x0000_0008 | 0x0000_0200 | 0x0800_0000;
        if crate::detach::spawn(&exe, &["watch"], 0x0100_0000 | flags).is_err() {
            let _ = crate::detach::spawn(&exe, &["watch"], flags);
        }
    }
    #[cfg(not(windows))]
    {
        // Unix closes every other descriptor on exec (CLOEXEC).
        let _ = crate::console::command(exe)
            .arg("watch")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

pub async fn run(args: &[String]) -> Result<(), String> {
    if args.iter().any(|a| a == "--stop") {
        println!(
            "{}",
            if stop() {
                "AIDrive watch stopped."
            } else {
                "AIDrive watch is not running."
            }
        );
        return Ok(());
    }
    if args.iter().any(|a| a == "--status") {
        println!(
            "AIDrive watch is {}. Log: {}",
            if running() { "running" } else { "not running" },
            log_path().display()
        );
        return Ok(());
    }
    let interval = args
        .iter()
        .position(|a| a == "--interval")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(60)
        .clamp(15, 3600);
    let mut seen = HashMap::new();
    let explicit = args.iter().any(|a| a == "--retry");
    if args.iter().any(|a| a == "--once") || explicit {
        let lines = pass(&mut seen, explicit).await;
        for l in &lines {
            println!("{l}");
        }
        if lines.is_empty() {
            println!("Nothing new to capture.");
        }
        return Ok(());
    }
    if running() {
        return Err("AIDrive watch is already running".to_owned());
    }
    let listener = TcpListener::bind(("127.0.0.1", port())).map_err(|_| {
        format!(
            "port {} is taken; set AIDRIVE_WATCH_PORT to another free port",
            port()
        )
    })?;
    let key = match read_key() {
        Some(k) => k,
        None => {
            let k = crate::connect::random_hex(32)?;
            crate::connect::write_private(&key_path(), &k)
                .map_err(|e| format!("cannot write watch.key: {e}"))?;
            k
        }
    };
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 128];
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let Ok(n) = stream.read(&mut buf) else {
                continue;
            };
            match handle(&String::from_utf8_lossy(&buf[..n]), &key) {
                Reply::Pong => {
                    let _ = stream.write_all(b"pong\n");
                }
                Reply::Bye => {
                    let _ = stream.write_all(b"bye\n");
                    log("stopped");
                    std::process::exit(0);
                }
                Reply::Refused => {
                    let _ = stream.write_all(b"no\n");
                }
            }
        }
    });
    log(&format!("started, every {interval}s"));
    let mut last_index: Option<std::time::Instant> = None;
    loop {
        for line in pass(&mut seen, false).await {
            log(&line);
        }
        if last_index.is_none_or(|t| t.elapsed() >= Duration::from_secs(rescan_secs())) {
            last_index = Some(std::time::Instant::now());
            for line in index_build_dirs().await {
                log(&line);
            }
        }
        tokio::time::sleep(Duration::from_secs(interval)).await;
    }
}

/// Hourly, or every 10 minutes while the disk is low.
fn rescan_secs() -> u64 {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    match crate::disk::free_space(&home) {
        Some((free, total)) if crate::disk::is_low(free, total) => 600,
        _ => 3600,
    }
}

/// One machine-wide scan: build and package folders in every bound folder
/// and Claude Code scratchpads, measured and kept locally (disk-scan.json)
/// for the prompt hook and the brief. Measuring needs no capture consent;
/// only folders inside a bound folder with capture on are registered with
/// that folder's space, as "refresh" entries: a known folder only updates its
/// size, so review dates and decisions stay. New folders get a 7-day review
/// date. Nothing is deleted.
pub async fn index_build_dirs() -> Vec<String> {
    use crate::connect::{capture_allowed, load_bindings, load_consent, load_profile};
    let bindings = load_bindings();
    let consent = load_consent();
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut targets: Vec<(String, String)> = Vec::new();
    for (client, folders) in &bindings {
        for (folder, profile) in folders {
            let root = PathBuf::from(folder);
            if !roots.contains(&root) {
                roots.push(root);
            }
            if capture_allowed(&consent, client, folder)
                && !targets.iter().any(|(f, _)| f == folder)
            {
                targets.push((folder.clone(), profile.clone()));
            }
        }
    }
    let scratch = crate::disk::scratch_dirs(&std::env::temp_dir());
    let found = tokio::task::spawn_blocking(move || crate::disk::scan(&roots, &scratch))
        .await
        .unwrap_or_default();
    crate::disk::save_scan(&found, crate::inbox::now());
    let mut out = vec![format!(
        "measured {} build, package or scratch folder(s) on this computer ({})",
        found.len(),
        crate::disk::human(found.iter().map(|f| f.size).sum())
    )];
    let http = match reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
    {
        Ok(h) => h,
        Err(_) => return out,
    };
    let host = crate::index::host();
    for (folder, name) in targets {
        let mine: Vec<&crate::disk::Found> = found
            .iter()
            .filter(|f| f.kind != "scratch" && crate::capture::within(&f.path, &folder))
            .collect();
        if mine.is_empty() {
            continue;
        }
        let Ok(profile) = load_profile(&name) else {
            continue;
        };
        let (mut ok, mut total) = (0, 0u64);
        for f in &mine {
            let (abs, worktree, branch) = crate::index::locate(&f.path);
            let body = serde_json::json!({
                "path": abs, "host": host, "worktree": worktree, "branch": branch, "purpose": f.purpose,
                "keep_days": 7, "kind": f.kind, "size_bytes": f.size, "session": "aidrive watch", "refresh": true,
            });
            let sent = http
                .post(format!(
                    "{}/agent/workspaces/{}/artifacts",
                    profile.api_url, profile.workspace_id
                ))
                .bearer_auth(&profile.token)
                .json(&body)
                .send()
                .await;
            if sent.is_ok_and(|r| r.status().is_success()) {
                ok += 1;
                total += f.size;
            }
        }
        out.push(format!(
            "indexed {ok}/{} build or package folder(s) under {folder} ({}) into \"{}\"",
            mine.len(),
            crate::disk::human(total),
            profile.workspace_name
        ));
    }
    out
}

fn startup_script() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| {
        PathBuf::from(a)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Startup")
            .join("aidrive-watch.vbs")
    })
}

// `install-watch [--remove]`: start the watcher at logon (Windows Startup
// folder, hidden window) and now.
// Silent: no dialog when the binary is missing or mid-update.
fn startup_vbs(exe: &str) -> String {
    format!(
        "On Error Resume Next\r\nexe = \"{exe}\"\r\nIf CreateObject(\"Scripting.FileSystemObject\").FileExists(exe) Then CreateObject(\"WScript.Shell\").Run \"\"\"\" & exe & \"\"\" watch\", 0, False\r\n"
    )
}

pub fn install(args: &[String]) -> Result<(), String> {
    let remove = args.iter().any(|a| a == "--remove");
    let script = startup_script().filter(|_| cfg!(windows));
    if remove {
        if let Some(s) = &script {
            let _ = fs::remove_file(s);
        }
        #[cfg(not(windows))]
        linux_autostart(None);
        stop();
        stop_legacy();
        println!(
            "AIDrive watch removed from logon and stopped. Hooks still capture at the end of each turn."
        );
        return Ok(());
    }
    // Point logon at the installed binary, never at a build output that a
    // rebuild replaces (that left a dialog at logon, 2026-11-24).
    let installed = std::env::var_os("LOCALAPPDATA")
        .map(|d| {
            PathBuf::from(d)
                .join("AIDrive")
                .join("bin")
                .join("aidrive-mcp-server.exe")
        })
        .filter(|p| p.exists());
    let exe = match installed {
        Some(p) => p,
        None => std::env::current_exe().map_err(|e| e.to_string())?,
    };
    match script {
        Some(s) => {
            let body = startup_vbs(&exe.display().to_string());
            if let Some(parent) = s.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            fs::write(&s, body).map_err(|e| format!("cannot write {}: {e}", s.display()))?;
            println!("AIDrive watch starts at logon ({}).", s.display());
        }
        None => {
            #[cfg(not(windows))]
            println!("{}", linux_autostart(Some(&exe)));
            #[cfg(windows)]
            println!(
                "Add \"{} watch\" to your login items to start it at logon.",
                exe.display()
            );
        }
    }
    stop_legacy();
    ensure_running();
    println!(
        "It captures every bound session, sub-agents included, once a minute. Status: aidrive-mcp-server watch --status; log: {}",
        log_path().display()
    );
    Ok(())
}

// Used by linux_autostart (not built on Windows) and the tests.
#[cfg_attr(windows, allow(dead_code))]
fn systemd_unit(exe: &str) -> String {
    format!(
        "[Unit]\nDescription=AIDrive background capture\n\n[Service]\nExecStart=\"{exe}\" watch\nRestart=on-failure\nRestartSec=30\n\n[Install]\nWantedBy=default.target\n"
    )
}

// Used by linux_autostart (not built on Windows) and the tests.
#[cfg_attr(windows, allow(dead_code))]
fn xdg_desktop(exe: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=AIDrive watch\nExec=\"{exe}\" watch\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n"
    )
}

/// Linux logon start: a systemd user service when systemd is available,
/// otherwise an XDG autostart entry. None removes both.
#[cfg(not(windows))]
fn linux_autostart(exe: Option<&std::path::Path>) -> String {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let unit = config
        .join("systemd")
        .join("user")
        .join("aidrive-watch.service");
    let desktop = config.join("autostart").join("aidrive-watch.desktop");
    let systemctl = |args: &[&str]| {
        crate::console::command("systemctl")
            .arg("--user")
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    let Some(exe) = exe else {
        if unit.exists() {
            systemctl(&["disable", "aidrive-watch.service"]);
            let _ = fs::remove_file(&unit);
            systemctl(&["daemon-reload"]);
        }
        let _ = fs::remove_file(&desktop);
        return String::new();
    };
    let exe = exe.display().to_string();
    if let Some(dir) = unit.parent()
        && fs::create_dir_all(dir).is_ok()
        && fs::write(&unit, systemd_unit(&exe)).is_ok()
        && systemctl(&["daemon-reload"])
        && systemctl(&["enable", "aidrive-watch.service"])
    {
        return format!(
            "AIDrive watch starts at logon (systemd user service {}).",
            unit.display()
        );
    }
    let _ = fs::remove_file(&unit);
    match desktop.parent().map(fs::create_dir_all) {
        Some(Ok(())) if fs::write(&desktop, xdg_desktop(&exe)).is_ok() => {
            format!(
                "AIDrive watch starts at desktop logon ({}).",
                desktop.display()
            )
        }
        _ => format!("Add \"{exe} watch\" to your login items to start it at logon."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_retry_delay_doubles_and_caps_at_one_hour() {
        let delays: Vec<_> = (1..=9).map(backoff).collect();
        assert_eq!(delays, [60, 120, 240, 480, 960, 1920, 3600, 3600, 3600]);
        assert_eq!(backoff(u32::MAX), 3600);
    }

    #[test]
    fn watcher_port_is_per_profile_and_in_range() {
        let a = port_for("D:\\Profiles\\alice\\AIDrive\\profiles");
        let b = port_for("D:\\Profiles\\bob\\AIDrive\\profiles");
        assert!((47000..49000).contains(&a) && (47000..49000).contains(&b));
        assert_ne!(a, b);
        assert_eq!(
            a,
            port_for("d:\\profiles\\ALICE\\aidrive\\profiles"),
            "case-insensitive"
        );
    }

    #[test]
    fn only_the_key_holder_can_ping_or_stop() {
        let key = "a".repeat(64);
        assert_eq!(handle(&format!("ping {key}\n"), &key), Reply::Pong);
        assert_eq!(handle(&format!("stop {key}"), &key), Reply::Bye);
        assert_eq!(
            handle("stop\n", &key),
            Reply::Refused,
            "a bare stop (the old protocol) is refused"
        );
        assert_eq!(
            handle(&format!("stop {}", "b".repeat(64)), &key),
            Reply::Refused
        );
        assert_eq!(handle(&format!("halt {key}"), &key), Reply::Refused);
    }

    #[test]
    fn linux_logon_entries_run_the_watcher() {
        assert!(
            systemd_unit("/opt/aidrive/aidrive-mcp-server")
                .contains("ExecStart=\"/opt/aidrive/aidrive-mcp-server\" watch")
        );
        assert!(xdg_desktop("/opt/a").contains("Exec=\"/opt/a\" watch"));
    }

    #[test]
    fn logon_script_is_silent_and_checks_the_binary() {
        let v = startup_vbs("C:\\A\\aidrive-mcp-server.exe");
        assert!(v.starts_with("On Error Resume Next\r\n"));
        assert!(v.contains("FileExists(exe) Then"));
        assert!(v.contains("Run \"\"\"\" & exe & \"\"\" watch\", 0, False"));
    }

    #[test]
    fn only_uploads_and_failures_are_logged() {
        assert!(!notable("up to date"));
        assert!(!notable("nothing to capture"));
        assert!(!notable(
            "not captured: C:\\x is not inside a folder bound to an AIDrive space"
        ));
        assert!(notable(
            "captured 3 new event(s) of session s into \"A\" (3 stored)"
        ));
    }
}
