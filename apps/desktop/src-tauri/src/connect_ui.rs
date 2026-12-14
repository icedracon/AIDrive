// The installer's "Connect the assistants found on this PC" boxes. Installing
// cannot connect anything (the database is created at the first start), so
// the installer leaves the choice in HKCU\Software\AIDrive\Desktop
// ConnectClients ("claude,codex," or "none"); at the first healthy start this
// runs `aidrive-mcp-server connect --no-project` for each one into the
// "Personal" space, through the same local trust the API grants this computer,
// then reports in one notification. A client that failed stays listed and is
// tried again at the next start.
use crate::{desktop, role_ui, win};
use std::{
    io::Read,
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use tauri::AppHandle;

pub const KEY: &str = r"Software\AIDrive\Desktop";
pub const VALUE: &str = "ConnectClients";
pub const SPACE: &str = "Personal";
const CLIENTS: [&str; 3] = ["claude", "codex", "opencode"];
const TIMEOUT: Duration = Duration::from_secs(90);

static STARTED: AtomicBool = AtomicBool::new(false);

/// The clients still to connect, in a fixed order, from the registry value.
pub fn pending(value: Option<&str>) -> Vec<&'static str> {
    let Some(value) = value else {
        return Vec::new();
    };
    let asked: Vec<&str> = value.split(',').map(str::trim).collect();
    CLIENTS.into_iter().filter(|c| asked.contains(c)).collect()
}

pub fn display(client: &str) -> &'static str {
    match client {
        "claude" => "Claude Code",
        "codex" => "Codex",
        _ => "OpenCode",
    }
}

fn join(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// The one notification after the connect step.
pub fn report(connected: &[&str], failed: &[(&str, String)]) -> String {
    let ok: Vec<&str> = connected.iter().map(|c| display(c)).collect();
    let mut text = String::new();
    if !ok.is_empty() {
        text = format!(
            "{} {} connected to your {SPACE} space. Ask {} to hand off its work; you approve it here.",
            join(&ok),
            if ok.len() == 1 { "is" } else { "are" },
            if ok.len() == 1 { "it" } else { "one" },
        );
    }
    for (client, why) in failed {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&format!("{} was not connected: {why}", display(client)));
    }
    text
}

/// What to write back: the clients that still need connecting, or None to clear.
pub fn remaining(failed: &[(&str, String)]) -> Option<String> {
    (!failed.is_empty()).then(|| {
        failed
            .iter()
            .map(|(c, _)| format!("{c},"))
            .collect::<String>()
    })
}

/// Called on every healthy status; does its work once per run of the app.
pub fn on_healthy(app: &AppHandle) {
    let todo = pending(win::user_value(KEY, VALUE).as_deref());
    if todo.is_empty() || STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    thread::spawn(move || {
        let mut connected = Vec::new();
        let mut failed = Vec::new();
        for client in todo {
            match connect(&app, client) {
                Ok(()) => connected.push(client),
                Err(why) => failed.push((client, why)),
            }
        }
        role_ui::log(
            &app,
            &format!("connect at first start: ok={connected:?} failed={failed:?}"),
        );
        match remaining(&failed) {
            Some(rest) => {
                let _ = win::set_user_value(KEY, VALUE, &rest);
            }
            None => {
                let _ = win::delete_user_value(KEY, VALUE);
            }
        }
        role_ui::notice(&app, &report(&connected, &failed));
    });
}

fn connect(app: &AppHandle, client: &str) -> Result<(), String> {
    let desktop = desktop(app);
    let paths = desktop.paths();
    let program = paths.bin("aidrive-mcp-server.exe");
    if !program.is_file() {
        return Err("this AIDrive does not include aidrive-mcp-server".into());
    }
    let api = format!("http://127.0.0.1:{}", desktop.config().api_port);
    let mut child = win::hidden(&program)
        .args([
            "connect",
            "--client",
            client,
            "--space",
            SPACE,
            "--no-project",
            "--no-browser",
            "--review",
            "strict",
            "--api",
            &api,
        ])
        .env("AIDRIVE_DATA_DIR", paths.api_data())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start aidrive-mcp-server ({e})"))?;
    let mut stderr = child.stderr.take().expect("piped stderr");
    let reader = thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < TIMEOUT => thread::sleep(Duration::from_millis(200)),
            _ => {
                let _ = child.kill();
                return Err("it took longer than 90 seconds".into());
            }
        }
    };
    if status.success() {
        return Ok(());
    }
    let err = reader.join().unwrap_or_default();
    Err(err
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("aidrive-mcp-server stopped with an error")
        .chars()
        .take(160)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_clients_are_connected_in_a_fixed_order() {
        assert_eq!(pending(Some("codex,claude,")), vec!["claude", "codex"]);
        assert_eq!(
            pending(Some("opencode,rm -rf,claude")),
            vec!["claude", "opencode"]
        );
        assert!(pending(Some("none")).is_empty());
        assert!(pending(Some("")).is_empty());
        assert!(pending(None).is_empty());
    }

    #[test]
    fn the_report_names_the_space_and_what_failed() {
        assert_eq!(
            report(&["claude", "codex"], &[]),
            "Claude Code and Codex are connected to your Personal space. Ask one to hand off its work; you approve it here."
        );
        assert_eq!(
            report(
                &["claude"],
                &[("opencode", "opencode was not found".into())]
            ),
            "Claude Code is connected to your Personal space. Ask it to hand off its work; you approve it here. OpenCode was not connected: opencode was not found"
        );
    }

    #[test]
    fn failures_stay_listed_for_the_next_start() {
        assert_eq!(remaining(&[]), None);
        assert_eq!(
            remaining(&[("codex", "x".into()), ("opencode", "y".into())]).as_deref(),
            Some("codex,opencode,")
        );
    }
}
