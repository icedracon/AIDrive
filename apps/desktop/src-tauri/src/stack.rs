// The AIDrive stack as supervisor services: a private PostgreSQL cluster in
// the app's data folder and aidrive-api in front of it, which also serves
// the dashboard. First run: initdb, then db/bootstrap.sql and the migration
// tool, the same path an operator follows by hand (README, db/bootstrap.sql).
use crate::{
    probe,
    supervisor::Service,
    win::{self, CREATE_NO_WINDOW},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

pub const DATABASE: &str = "aidrive";
const SUPERUSER: &str = "postgres";
const DEFAULT_API_PORT: u16 = 8180;
const DEFAULT_PG_PORT: u16 = 55440;

// An existing AIDrive this app took over (see import.rs), kept in
// adopted.json: its cluster stays where it was, under its own database
// name and administrator, and the API keeps its data folder (local.key),
// so assistants connected to it keep working.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Adopted {
    pub pg_data: PathBuf,
    pub database: String,
    pub superuser: String,
    pub api_data: PathBuf,
    pub backup: Option<PathBuf>,
}

#[derive(Clone)]
pub struct Paths {
    pub data: PathBuf,
    pub stack: PathBuf,
    pub adopted: Option<Adopted>,
}

impl Paths {
    pub fn load(data: PathBuf, stack: PathBuf) -> Result<Paths, String> {
        let file = data.join("adopted.json");
        let adopted = match fs::read_to_string(&file) {
            Ok(text) => Some(
                serde_json::from_str(&text)
                    .map_err(|e| format!("{} is not valid: {e}", file.display()))?,
            ),
            Err(_) => None,
        };
        Ok(Paths {
            data: ascii_path(data)?,
            stack: ascii_path(stack)?,
            adopted,
        })
    }
    pub fn database(&self) -> &str {
        self.adopted.as_ref().map_or(DATABASE, |a| &a.database)
    }
    pub fn superuser(&self) -> &str {
        self.adopted.as_ref().map_or(SUPERUSER, |a| &a.superuser)
    }
    pub fn logs(&self) -> PathBuf {
        self.data.join("logs")
    }
    pub(crate) fn log(&self, name: &str) -> PathBuf {
        self.logs().join(name)
    }
    // Secrets (superuser.pw, app.pw) and the app's own cluster.
    pub(crate) fn pg(&self) -> PathBuf {
        self.data.join("pg")
    }
    pub(crate) fn pg_data(&self) -> PathBuf {
        self.adopted
            .as_ref()
            .map_or_else(|| self.pg().join("data"), |a| a.pg_data.clone())
    }
    pub(crate) fn pg_bin(&self, exe: &str) -> PathBuf {
        self.stack.join("pgsql").join("bin").join(exe)
    }
    pub(crate) fn bin(&self, exe: &str) -> PathBuf {
        self.stack.join("bin").join(exe)
    }
    // The API's own data root (AIDRIVE_DATA_DIR): it writes local.key there.
    pub fn api_data(&self) -> PathBuf {
        self.adopted
            .as_ref()
            .map_or_else(|| self.data.join("api"), |a| a.api_data.clone())
    }
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Config {
    pub api_port: u16,
    pub pg_port: u16,
    // An administrator's word on extension overlays; unset, the extension decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlays: Option<bool>,
}

impl Config {
    // Ports are chosen once, on the first run, and kept: the API's address is
    // what connected assistants remember.
    pub fn save(&self, paths: &Paths) -> Result<(), String> {
        let path = paths.data.join("desktop.json");
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_string_pretty(self).unwrap())
            .and_then(|()| fs::rename(&tmp, &path))
            .map_err(|e| format!("cannot write {}: {e}", path.display()))
    }

    pub fn load_or_create(paths: &Paths) -> Result<Config, String> {
        let path = paths.data.join("desktop.json");
        if let Ok(text) = fs::read_to_string(&path) {
            return serde_json::from_str(&text)
                .map_err(|e| format!("{} is not valid: {e}", path.display()));
        }
        let pick = |start: u16, avoid: u16| {
            (start..start.saturating_add(50)).find(|p| *p != avoid && probe::port_free(*p))
        };
        let api_port = pick(DEFAULT_API_PORT, 0).ok_or("no free port for the AIDrive API")?;
        let pg_port = pick(DEFAULT_PG_PORT, api_port).ok_or("no free port for PostgreSQL")?;
        let config = Config {
            api_port,
            pg_port,
            overlays: None,
        };
        fs::create_dir_all(&paths.data).map_err(|e| e.to_string())?;
        fs::write(&path, serde_json::to_string_pretty(&config).unwrap())
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        Ok(config)
    }

    pub fn web_origin(&self) -> String {
        format!("http://localhost:{}", self.api_port)
    }
}

// Percent-encoding for a URL's user-info and path: an imported password is
// whatever its owner chose.
pub(crate) fn url_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// The data folder inherits the user-only ACL of %LOCALAPPDATA%.
pub(crate) fn secret(path: &Path) -> Result<String, String> {
    if let Ok(existing) = fs::read_to_string(path) {
        let existing = existing.trim().to_owned();
        if !existing.is_empty() {
            return Ok(existing);
        }
    }
    let value = win::random_hex(24)?;
    fs::write(path, &value).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(value)
}

// PostgreSQL reads paths in the Windows ANSI code page, so a folder name with
// letters outside it (a user name in Armenian or Cyrillic on an English
// Windows) breaks initdb. Such a folder is used through its 8.3 short form,
// which is plain ASCII.
pub(crate) fn ascii_path(path: PathBuf) -> Result<PathBuf, String> {
    if path.to_string_lossy().is_ascii() {
        return Ok(path);
    }
    fs::create_dir_all(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    match crate::win::short_path(&path) {
        Some(short) if short.to_string_lossy().is_ascii() => Ok(short),
        _ => Err(format!(
            "the folder {} has letters the bundled database cannot read, and Windows keeps no short name for it",
            path.display()
        )),
    }
}

fn log_file(path: &Path) -> Result<File, String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))
}

// Output goes to a file, never a pipe: pg_ctl's background postmaster keeps
// an inherited pipe open and the caller would wait forever.
pub(crate) fn with_log(command: &mut Command, log: &Path) -> Result<(), String> {
    let out = log_file(log)?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    command
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .creation_flags(CREATE_NO_WINDOW);
    Ok(())
}

// Settings from the owner's shell must not reach the services.
pub(crate) fn clean(command: &mut Command) {
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy().to_ascii_uppercase();
        if key.starts_with("AIDRIVE_") || key.starts_with("PG") || key == "DATABASE_URL" {
            command.env_remove(&key);
        }
    }
}

// Runs a one-shot tool to completion; the caller has already cleaned and
// set its environment.
pub(crate) fn run(
    mut command: Command,
    log: &Path,
    what: &str,
    timeout: Duration,
) -> Result<(), String> {
    with_log(&mut command, log)?;
    let program = PathBuf::from(command.get_program());
    let mut child = command.spawn().map_err(|e| {
        let why = crate::diagnose::spawn_reason(&e);
        format!("{what} could not be started: {why}")
    })?;
    wait(&mut child, &program, log, what, timeout)
}

// initdb into a scratch folder that is renamed only on success, so a failed
// first run never leaves a half-made cluster behind. The builtin C.UTF-8
// provider keeps the cluster independent of Windows locale names (the
// API's readiness check needs case folding beyond ASCII).
fn init_cluster(paths: &Paths) -> Result<(), String> {
    let data = paths.pg_data();
    if data.join("PG_VERSION").is_file() {
        return Ok(());
    }
    if paths.adopted.is_some() {
        return Err(format!(
            "the imported database folder {} is missing; restore it from the backup",
            data.display()
        ));
    }
    fs::create_dir_all(paths.pg()).map_err(|e| e.to_string())?;
    let password = secret(&paths.pg().join("superuser.pw"))?;
    let scratch = paths.pg().join("data.partial");
    let _ = fs::remove_dir_all(&scratch);
    let pwfile = paths.pg().join("initdb.pw");
    fs::write(&pwfile, &password).map_err(|e| e.to_string())?;
    let mut initdb = crate::win::hidden(paths.pg_bin("initdb.exe"));
    clean(&mut initdb);
    initdb
        .arg("-D")
        .arg(&scratch)
        .args([
            "-U",
            "postgres",
            "--auth=scram-sha-256",
            "--encoding=UTF8",
            "--locale=C",
            "--locale-provider=builtin",
            "--builtin-locale=C.UTF-8",
        ])
        .arg(format!("--pwfile={}", pwfile.display()));
    let result = run(
        initdb,
        &paths.log("initdb.log"),
        "Creating the database (initdb)",
        Duration::from_secs(180),
    );
    let _ = fs::remove_file(&pwfile);
    result?;
    fs::rename(&scratch, &data).map_err(|e| format!("cannot move the new database into place: {e}"))
}

// Roles and database exactly as db/bootstrap.sql makes them, then the app
// role's password set to the one this app keeps; then the migration tool.
// Both are safe to repeat and run on every start, like `aidrive up` does.
fn bootstrap_and_migrate(paths: &Paths, config: Config) -> Result<(), String> {
    let superuser = secret(&paths.pg().join("superuser.pw"))?;
    let app = secret(&paths.pg().join("app.pw"))?;
    let db = paths.stack.join("db");
    let mut psql = crate::win::hidden(paths.pg_bin("psql.exe"));
    psql.args(["-X", "-q", "-h", "127.0.0.1", "-d", "postgres", "-U"])
        .arg(paths.superuser())
        .arg("-p")
        .arg(config.pg_port.to_string())
        .args(["-v", "ON_ERROR_STOP=1", "-v"])
        .arg(format!("db_name={}", paths.database()))
        .arg("-f")
        .arg(db.join("bootstrap.sql"))
        .arg("-f")
        .arg(db.join("app-password.sql"));
    clean(&mut psql);
    psql.env("PGPASSWORD", &superuser)
        .env("AIDRIVE_APP_PASSWORD", &app);
    run(
        psql,
        &paths.log("bootstrap.log"),
        "Setting up the database",
        Duration::from_secs(60),
    )?;
    let mut migrate = crate::win::hidden(paths.bin("aidrive-db.exe"));
    migrate.arg(&paths.stack);
    clean(&mut migrate);
    migrate
        .env("PGHOST", "127.0.0.1")
        .env("PGPORT", config.pg_port.to_string())
        .env("PGUSER", paths.superuser())
        .env("PGPASSWORD", &superuser)
        .env("PGDATABASE", paths.database());
    run(
        migrate,
        &paths.log("migrate.log"),
        "Updating the database schema",
        Duration::from_secs(300),
    )
}

// A failure names its cause first (the tray shows about 90 characters), then
// the log's own error line; "Show logs" opens the folder with that log.
pub(crate) fn wait(
    child: &mut Child,
    program: &Path,
    log: &Path,
    what: &str,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                let reason = crate::diagnose::exit_reason(status.code(), program);
                return Err(match crate::diagnose::log_hint(log) {
                    Some(hint) if !reason.starts_with("missing") => {
                        format!("{what} failed: {reason}: {hint}")
                    }
                    _ => format!("{what} failed: {reason}"),
                });
            }
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                return Err(format!(
                    "{what} did not finish in time; see {}",
                    log.display()
                ));
            }
            Ok(None) => thread::sleep(Duration::from_millis(200)),
            Err(e) => return Err(format!("{what}: {e}")),
        }
    }
}

// postmaster.pid line 1: only a server started from our data folder by us
// counts, never another PostgreSQL that took the port.
fn our_postmaster(paths: &Paths, pid: u32) -> bool {
    fs::read_to_string(paths.pg_data().join("postmaster.pid"))
        .ok()
        .and_then(|t| t.lines().next().map(|l| l.trim() == pid.to_string()))
        .unwrap_or(false)
}

pub fn services(paths: &Paths, config: Config) -> Vec<Service> {
    vec![postgres(paths.clone(), config), api(paths.clone(), config)]
}

fn postgres(paths: Paths, config: Config) -> Service {
    let (p1, p2, p3, p4) = (paths.clone(), paths.clone(), paths.clone(), paths.clone());
    Service {
        name: "PostgreSQL".into(),
        prepare: Box::new(move || {
            init_cluster(&p1)?;
            if !probe::port_free(config.pg_port) {
                return Err(format!(
                    "port {} is used by another program; change pg_port in {}",
                    config.pg_port,
                    p1.data.join("desktop.json").display()
                ));
            }
            Ok(())
        }),
        command: Box::new(move || {
            let mut c = crate::win::hidden(p2.pg_bin("postgres.exe"));
            c.arg("-D")
                .arg(p2.pg_data())
                .arg("-p")
                .arg(config.pg_port.to_string())
                .args(["-c", "listen_addresses=127.0.0.1"]);
            clean(&mut c);
            with_log(&mut c, &p2.log("postgres.log"))?;
            Ok(c)
        }),
        ready: Box::new(move |pid| {
            probe::postgres(config.pg_port)?;
            if our_postmaster(&p3, pid) {
                Ok(())
            } else {
                Err(format!(
                    "port {} is answered by another PostgreSQL",
                    config.pg_port
                ))
            }
        }),
        after_ready: Box::new(move || bootstrap_and_migrate(&p4, config)),
        // Fast shutdown through pg_ctl, which signals the postmaster the
        // Windows way; its output goes to a file (a pipe would hang).
        stop: Box::new(move |child: &mut Child| {
            let mut pg_ctl = crate::win::hidden(paths.pg_bin("pg_ctl.exe"));
            clean(&mut pg_ctl);
            pg_ctl
                .arg("stop")
                .arg("-D")
                .arg(paths.pg_data())
                .args(["-m", "fast", "-w", "-t", "30"]);
            let _ = run(
                pg_ctl,
                &paths.log("pgctl.log"),
                "pg_ctl stop",
                Duration::from_secs(35),
            );
            let _ = wait(
                child,
                &paths.pg_bin("postgres.exe"),
                &paths.log("postgres.log"),
                "PostgreSQL",
                Duration::from_secs(10),
            );
        }),
        start_timeout: Duration::from_secs(120),
    }
}

fn api(paths: Paths, config: Config) -> Service {
    let p1 = paths.clone();
    Service {
        name: "AIDrive API".into(),
        prepare: Box::new(move || {
            if probe::port_free(config.api_port) {
                Ok(())
            } else {
                Err(format!(
                    "port {} is used by another program; change api_port in {}",
                    config.api_port,
                    p1.data.join("desktop.json").display()
                ))
            }
        }),
        command: Box::new(move || {
            let app = secret(&paths.pg().join("app.pw"))?;
            fs::create_dir_all(paths.api_data()).map_err(|e| e.to_string())?;
            let mut c = crate::win::hidden(paths.bin("aidrive-api.exe"));
            clean(&mut c);
            c.env(
                "DATABASE_URL",
                format!(
                    "postgres://aidrive_app:{}@127.0.0.1:{}/{}",
                    url_encode(&app),
                    config.pg_port,
                    url_encode(paths.database())
                ),
            )
            .env("AIDRIVE_API_ADDR", format!("127.0.0.1:{}", config.api_port))
            .env("AIDRIVE_WEB_DIR", paths.stack.join("web"))
            .env("AIDRIVE_WEB_ORIGIN", config.web_origin())
            .env("AIDRIVE_LOCAL_TRUST", "1")
            .env("AIDRIVE_DATA_DIR", paths.api_data())
            .env("AIDRIVE_LOG_FILE", paths.log("api.log"));
            with_log(&mut c, &paths.log("api.out.log"))?;
            Ok(c)
        }),
        ready: Box::new(move |_| probe::api_ready(config.api_port)),
        after_ready: Box::new(|| Ok(())),
        // The API keeps no state of its own outside PostgreSQL.
        stop: Box::new(|child: &mut Child| {
            let _ = child.kill();
        }),
        start_timeout: Duration::from_secs(60),
    }
}

#[cfg(test)]
mod tests {
    use super::{Adopted, Paths, url_encode};
    use std::path::PathBuf;

    #[test]
    fn passwords_survive_the_database_url() {
        assert_eq!(url_encode("ab12_-.~"), "ab12_-.~");
        assert_eq!(url_encode("p@ss:w/rd%"), "p%40ss%3Aw%2Frd%25");
    }

    #[test]
    fn an_adopted_install_keeps_its_own_locations() {
        let own = Paths {
            data: PathBuf::from(r"C:\d"),
            stack: PathBuf::from(r"C:\s"),
            adopted: None,
        };
        assert_eq!(own.pg_data(), PathBuf::from(r"C:\d\pg\data"));
        assert_eq!(own.api_data(), PathBuf::from(r"C:\d\api"));
        assert_eq!((own.database(), own.superuser()), ("aidrive", "postgres"));
        let adopted = Paths {
            adopted: Some(Adopted {
                pg_data: PathBuf::from(r"C:\old\data"),
                database: "aidrive_dev".into(),
                superuser: "admin".into(),
                api_data: PathBuf::from(r"C:\old\api"),
                backup: None,
            }),
            ..own
        };
        assert_eq!(adopted.pg_data(), PathBuf::from(r"C:\old\data"));
        assert_eq!(adopted.api_data(), PathBuf::from(r"C:\old\api"));
        assert_eq!(
            (adopted.database(), adopted.superuser()),
            ("aidrive_dev", "admin")
        );
        assert_eq!(
            adopted.pg(),
            PathBuf::from(r"C:\d\pg"),
            "secrets stay in the app's folder"
        );
    }
}
