// The "Import my existing AIDrive" window (splash/import.html), drawn to the
// three approved screens: found, importing, done. It runs import.rs, then
// restarts this app's services on the adopted cluster and ticks each step
// from what really happens. The administrator password travels from the page
// to the import once and is never logged or kept beyond the import itself
// (pg\superuser.pw, like the app's own cluster).
use crate::{
    desktop, import,
    stack::{Config, Paths},
    supervisor::{State, Status},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const LABEL: &str = "import";

// What can be imported, without the administrator password. An `aidrive up`
// install is found by itself; a hand-run stack is described in
// import-candidate.json in the app's data folder.
#[derive(Deserialize, Clone)]
struct Candidate {
    pg_data: PathBuf,
    pg_port: u16,
    database: String,
    superuser: String,
    app_password: String,
    api_port: u16,
    api_data: PathBuf,
    #[serde(default)]
    superuser_password: Option<String>,
    // The command-line install can stop itself (`aidrive down`).
    #[serde(skip)]
    cli: Option<PathBuf>,
}

fn cli_root() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("AIDrive"))
}

fn candidate(paths: &Paths) -> Option<Candidate> {
    if paths.adopted.is_some() {
        return None;
    }
    if let Some(root) = cli_root()
        && let Some(found) = import::detect_cli_install(&root)
    {
        return Some(Candidate {
            pg_data: found.pg_data,
            pg_port: found.pg_port,
            database: found.database,
            superuser: found.superuser,
            app_password: found.app_password,
            api_port: found.api_port,
            api_data: found.api_data,
            superuser_password: Some(found.superuser_password),
            cli: Some(root.join("bin").join("aidrive.exe")),
        });
    }
    let text = fs::read_to_string(paths.data.join("import-candidate.json")).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn available(paths: &Paths) -> bool {
    candidate(paths).is_some()
}

fn folder_bytes(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => folder_bytes(&e.path()),
            _ => e.metadata().map(|m| m.len()).unwrap_or(0),
        })
        .sum()
}

fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes.div_ceil(1_000_000))
}

#[derive(Serialize)]
pub struct CandidateView {
    database_folder: String,
    database_port: u16,
    database_name: String,
    service_address: String,
    database_size: String,
    password_known: bool,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Step {
    Pending,
    Active,
    Done,
}

#[derive(Serialize, Clone)]
pub struct Progress {
    phase: &'static str,
    steps: [Step; 5],
    backup_size: Option<String>,
    backup_location: Option<String>,
    error: Option<String>,
}

impl Default for Progress {
    fn default() -> Self {
        Progress {
            phase: "idle",
            steps: [Step::Pending; 5],
            backup_size: None,
            backup_location: None,
            error: None,
        }
    }
}

fn only_import_window(window: &WebviewWindow) -> Result<(), String> {
    if window.label() == LABEL {
        Ok(())
    } else {
        Err("not available here".into())
    }
}

pub fn open(app: &AppHandle) {
    if let Some(existing) = app.get_webview_window(LABEL) {
        let _ = existing.show();
        let _ = existing.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("import.html".into()))
        .title(crate::brand::name())
        .inner_size(1280.0, 840.0)
        .min_inner_size(720.0, 600.0)
        .build();
}

#[tauri::command]
pub fn import_candidate(
    app: AppHandle,
    window: WebviewWindow,
) -> Result<Option<CandidateView>, String> {
    only_import_window(&window)?;
    let paths = desktop(&app).paths();
    Ok(candidate(&paths).map(|c| CandidateView {
        database_folder: c.pg_data.display().to_string(),
        database_port: c.pg_port,
        database_name: c.database.clone(),
        service_address: format!("127.0.0.1:{}", c.api_port),
        database_size: megabytes(folder_bytes(&c.pg_data)),
        password_known: c.superuser_password.is_some(),
    }))
}

#[tauri::command]
pub fn import_progress(app: AppHandle, window: WebviewWindow) -> Result<Progress, String> {
    only_import_window(&window)?;
    Ok(desktop(&app).import_progress.lock().unwrap().clone())
}

#[tauri::command]
pub fn import_start(
    app: AppHandle,
    window: WebviewWindow,
    password: Option<String>,
    backup: bool,
) -> Result<(), String> {
    only_import_window(&window)?;
    let paths = desktop(&app).paths();
    let found = candidate(&paths).ok_or("nothing to import")?;
    let superuser_password = found
        .superuser_password
        .clone()
        .or(password.filter(|p| !p.is_empty()))
        .ok_or("enter the database administrator password")?;
    {
        let desktop = desktop(&app);
        let mut progress = desktop.import_progress.lock().unwrap();
        if progress.phase == "running" {
            return Err("the import is already running".into());
        }
        *progress = Progress {
            phase: "running",
            ..Progress::default()
        };
        progress.steps[0] = Step::Active;
    }
    let request = import::Request {
        pg_data: found.pg_data.clone(),
        pg_port: found.pg_port,
        database: found.database.clone(),
        superuser: found.superuser.clone(),
        superuser_password,
        app_password: found.app_password.clone(),
        api_port: found.api_port,
        api_data: found.api_data.clone(),
        backup,
    };
    thread::spawn(move || {
        let result = run(&app, &paths, &request, found.cli.as_deref());
        let desktop = desktop(&app);
        let mut progress = desktop.import_progress.lock().unwrap();
        match result {
            Ok(()) => progress.phase = "done",
            Err(e) => {
                progress.phase = "failed";
                progress.error = Some(e);
            }
        }
    });
    Ok(())
}

fn set(app: &AppHandle, f: impl FnOnce(&mut Progress)) {
    f(&mut desktop(app).import_progress.lock().unwrap());
}

fn run(
    app: &AppHandle,
    paths: &Paths,
    req: &import::Request,
    cli: Option<&Path>,
) -> Result<(), String> {
    // 1. Old AIDrive stopped: the command-line install stops itself; a
    // hand-run stack must already be stopped (the check says so).
    if let Some(cli) = cli.filter(|c| c.is_file()) {
        let _ = crate::win::hidden(cli).arg("down").status();
    }
    import::check(paths, req)?;
    set(app, |p| {
        p.steps[0] = Step::Done;
        p.steps[1] = Step::Active;
    });
    // 2. Backup copied.
    let backup = if req.backup {
        let (dir, bytes) = import::backup(paths, req)?;
        set(app, |p| {
            p.backup_size = Some(megabytes(bytes));
            p.backup_location = Some(dir.display().to_string());
        });
        Some(dir)
    } else {
        None
    };
    set(app, |p| {
        p.steps[1] = Step::Done;
        p.steps[2] = Step::Active;
    });
    // 3-5. The app's own services stop; the existing cluster is checked once,
    // adopted, and started by the app's supervisor.
    import::dry_run(paths, req)?;
    let desktop = desktop(app);
    desktop.supervisor().stop(crate::STOP_TIMEOUT);
    import::switch(paths, req, backup)?;
    let adopted = Paths::load(paths.data.clone(), paths.stack.clone())?;
    let config = Config::load_or_create(&adopted)?;
    crate::restart_stack(app, adopted, config);
    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let statuses = desktop.supervisor().statuses();
        let state = |name: &str| {
            statuses
                .iter()
                .find(|s: &&Status| s.name == name)
                .map(|s| s.state.clone())
        };
        let pg = state("PostgreSQL");
        let api = state("AIDrive API");
        let started = matches!(&pg, Some(State::Healthy))
            || matches!(&pg, Some(State::Starting(s)) if s.starts_with("Preparing"));
        let schema = matches!(pg, Some(State::Healthy));
        let ready = matches!(api, Some(State::Healthy));
        set(app, |p| {
            p.steps[2] = if started { Step::Done } else { Step::Active };
            p.steps[3] = if schema {
                Step::Done
            } else if started {
                Step::Active
            } else {
                Step::Pending
            };
            p.steps[4] = if ready {
                Step::Done
            } else if schema {
                Step::Active
            } else {
                Step::Pending
            };
        });
        if ready {
            return Ok(());
        }
        if let Some(State::Failing(why)) = pg.or(api) {
            if Instant::now() > deadline {
                return Err(why);
            }
        } else if Instant::now() > deadline {
            return Err("the imported AIDrive did not become ready in 5 minutes".into());
        }
        thread::sleep(Duration::from_millis(500));
    }
}

#[tauri::command]
pub fn import_open(app: AppHandle, window: WebviewWindow) -> Result<(), String> {
    only_import_window(&window)?;
    crate::open_dashboard(&app);
    let _ = window.close();
    Ok(())
}

#[tauri::command]
pub fn import_close(window: WebviewWindow) -> Result<(), String> {
    only_import_window(&window)?;
    let _ = window.close();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_like_the_screens() {
        assert_eq!(megabytes(412_000_000), "412 MB");
        assert_eq!(megabytes(1), "1 MB");
        assert_eq!(megabytes(0), "0 MB");
    }

    #[test]
    fn a_hand_run_stack_is_described_without_its_administrator_password() {
        let c: Candidate = serde_json::from_str(
            r#"{"pg_data":"C:\\d","pg_port":5433,"database":"aidrive_dev","superuser":"postgres",
                "app_password":"a","api_port":8080,"api_data":"C:\\a"}"#,
        )
        .unwrap();
        assert!(c.superuser_password.is_none() && c.cli.is_none());
        assert_eq!((c.pg_port, c.api_port), (5433, 8080));
    }
}
