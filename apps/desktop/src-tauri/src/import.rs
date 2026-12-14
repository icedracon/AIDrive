// "Import my existing AIDrive": this app takes over an AIDrive the owner
// already runs, by hand-made launchers or the `aidrive up` command-line
// install, instead of creating a new database. Nothing in the old cluster is
// changed by the import itself; the old stack must be stopped first; a copy of
// the stopped cluster is kept; a dry run starts it once and checks both
// passwords before anything is switched. Undo: quit the app and start the old
// launchers again (the app-role password is kept as it was).
use crate::{
    probe,
    stack::{self, Adopted, Config, Paths},
};
use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Child,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub pg_data: PathBuf,
    pub pg_port: u16,
    pub database: String,
    pub superuser: String,
    pub superuser_password: String,
    pub app_password: String,
    pub api_port: u16,
    pub api_data: PathBuf,
    #[serde(default = "yes")]
    pub backup: bool,
}

fn yes() -> bool {
    true
}

// The `aidrive up` install keeps everything under %LOCALAPPDATA%\AIDrive:
// aidrive.json (ports), postgres\data, postgres\superuser.pw and app.pw.
// `root` is that folder; None when there is no such install.
pub fn detect_cli_install(root: &Path) -> Option<Request> {
    #[derive(Deserialize)]
    struct Cli {
        api_port: u16,
        pg_port: u16,
    }
    let cli: Cli =
        serde_json::from_str(&fs::read_to_string(root.join("aidrive.json")).ok()?).ok()?;
    let pg = root.join("postgres");
    let read = |name: &str| {
        fs::read_to_string(pg.join(name))
            .ok()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
    };
    let pg_data = pg.join("data");
    pg_data.join("PG_VERSION").is_file().then_some(Request {
        pg_data,
        pg_port: cli.pg_port,
        database: stack::DATABASE.into(),
        superuser: "postgres".into(),
        superuser_password: read("superuser.pw")?,
        app_password: read("app.pw")?,
        api_port: cli.api_port,
        api_data: root.to_owned(),
        backup: true,
    })
}

// The same rule aidrive-db applies to the database name.
fn valid_database(name: &str) -> bool {
    (name == "aidrive" || name.starts_with("aidrive_"))
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn major_of(text: &str) -> Option<u32> {
    text.split(|c: char| !c.is_ascii_digit())
        .find(|p| !p.is_empty())?
        .parse()
        .ok()
}

fn bundled_major(paths: &Paths) -> Result<u32, String> {
    let out = crate::win::hidden(paths.pg_bin("postgres.exe"))
        .arg("--version")
        .output()
        .map_err(|e| format!("cannot run the bundled PostgreSQL: {e}"))?;
    // "postgres (PostgreSQL) 17.12"
    let text = String::from_utf8_lossy(&out.stdout);
    major_of(text.rsplit(' ').next().unwrap_or(""))
        .ok_or("cannot read the bundled PostgreSQL version".into())
}

pub fn check(paths: &Paths, req: &Request) -> Result<(), String> {
    if !valid_database(&req.database) {
        return Err(format!(
            "database {:?} is not an AIDrive database name (aidrive or aidrive_...)",
            req.database
        ));
    }
    let version = fs::read_to_string(req.pg_data.join("PG_VERSION"))
        .map_err(|_| format!("{} is not a PostgreSQL data folder", req.pg_data.display()))?;
    let theirs = major_of(&version).ok_or("cannot read the cluster's PG_VERSION")?;
    let ours = bundled_major(paths)?;
    if theirs != ours {
        return Err(format!(
            "the existing database is PostgreSQL {theirs}; this app runs PostgreSQL {ours}. Upgrade it with pg_upgrade first"
        ));
    }
    if !probe::port_free(req.pg_port) {
        return Err(format!(
            "the existing PostgreSQL is still running on port {}; stop the old AIDrive processes first",
            req.pg_port
        ));
    }
    if !probe::port_free(req.api_port) {
        return Err(format!(
            "port {} is still in use (the old AIDrive service?); stop it first",
            req.api_port
        ));
    }
    if req.superuser.is_empty() || req.superuser_password.is_empty() || req.app_password.is_empty()
    {
        return Err(
            "the administrator name, its password and the app password are all needed".into(),
        );
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path, bytes: &mut u64) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("cannot create {}: {e}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|e| format!("cannot read {}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &target, bytes)?;
        } else if entry.file_name() != "postmaster.pid" {
            *bytes += fs::copy(entry.path(), &target)
                .map_err(|e| format!("cannot copy {}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

// A copy of the stopped cluster, which is a complete backup of it.
pub fn backup(paths: &Paths, req: &Request) -> Result<(PathBuf, u64), String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dir = paths.data.join("backups").join(format!("import-{stamp}"));
    let mut bytes = 0;
    copy_tree(&req.pg_data, &dir.join("data"), &mut bytes)?;
    Ok((dir, bytes))
}

fn psql_ok(
    paths: &Paths,
    port: u16,
    user: &str,
    password: &str,
    database: &str,
    log: &Path,
) -> Result<(), String> {
    let mut psql = crate::win::hidden(paths.pg_bin("psql.exe"));
    stack::clean(&mut psql);
    psql.args([
        "-X",
        "-q",
        "-At",
        "-o",
        "NUL",
        "-h",
        "127.0.0.1",
        "-c",
        "select 1",
        "-U",
        user,
        "-d",
        database,
    ])
    .arg("-p")
    .arg(port.to_string())
    .env("PGPASSWORD", password)
    .env("PGCONNECT_TIMEOUT", "5");
    stack::run(
        psql,
        log,
        &format!("Signing in to the database as {user}"),
        Duration::from_secs(20),
    )
}

// Starts the cluster once on its own port, checks the administrator and the
// app role can sign in, and stops it again.
pub fn dry_run(paths: &Paths, req: &Request) -> Result<(), String> {
    let log = paths.log("import.log");
    let mut postgres = crate::win::hidden(paths.pg_bin("postgres.exe"));
    stack::clean(&mut postgres);
    postgres
        .arg("-D")
        .arg(&req.pg_data)
        .arg("-p")
        .arg(req.pg_port.to_string())
        .args(["-c", "listen_addresses=127.0.0.1"]);
    stack::with_log(&mut postgres, &paths.log("import-postgres.log"))?;
    let mut child: Child = postgres
        .spawn()
        .map_err(|e| format!("cannot start the existing database: {e}"))?;
    let result = (|| {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            match probe::postgres(req.pg_port) {
                Ok(()) => break,
                Err(_)
                    if Instant::now() < deadline && child.try_wait().ok().flatten().is_none() =>
                {
                    thread::sleep(Duration::from_millis(500))
                }
                Err(e) => {
                    return Err(format!(
                        "the existing database did not start ({e}); see {}",
                        paths.log("import-postgres.log").display()
                    ));
                }
            }
        }
        psql_ok(
            paths,
            req.pg_port,
            &req.superuser,
            &req.superuser_password,
            "postgres",
            &log,
        )
        .map_err(|_| "the administrator name or password is wrong".to_owned())?;
        psql_ok(
            paths,
            req.pg_port,
            "aidrive_app",
            &req.app_password,
            &req.database,
            &log,
        )
        .map_err(|_| "the app password is wrong, or the database name is".to_owned())
    })();
    let mut pg_ctl = crate::win::hidden(paths.pg_bin("pg_ctl.exe"));
    stack::clean(&mut pg_ctl);
    pg_ctl
        .arg("stop")
        .arg("-D")
        .arg(&req.pg_data)
        .args(["-m", "fast", "-w", "-t", "60"]);
    let _ = stack::run(
        pg_ctl,
        &paths.log("pgctl.log"),
        "pg_ctl stop",
        Duration::from_secs(70),
    );
    let _ = stack::wait(
        &mut child,
        &paths.pg_bin("postgres.exe"),
        &log,
        "PostgreSQL",
        Duration::from_secs(10),
    );
    let _ = child.kill();
    result
}

// Points the app at the existing install. The app's own cluster, if it made
// one, stays in pg\data with its passwords moved to own.*.pw.
pub fn switch(paths: &Paths, req: &Request, backup: Option<PathBuf>) -> Result<Adopted, String> {
    let pg = paths.pg();
    fs::create_dir_all(&pg).map_err(|e| e.to_string())?;
    if paths.adopted.is_none() {
        for name in ["superuser.pw", "app.pw"] {
            if pg.join(name).is_file() {
                fs::rename(pg.join(name), pg.join(format!("own.{name}")))
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    fs::write(pg.join("superuser.pw"), &req.superuser_password).map_err(|e| e.to_string())?;
    fs::write(pg.join("app.pw"), &req.app_password).map_err(|e| e.to_string())?;
    let adopted = Adopted {
        pg_data: req.pg_data.clone(),
        database: req.database.clone(),
        superuser: req.superuser.clone(),
        api_data: req.api_data.clone(),
        backup,
    };
    let file = paths.data.join("adopted.json");
    let tmp = file.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&adopted).unwrap())
        .and_then(|()| fs::rename(&tmp, &file))
        .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    let overlays = Config::load_or_create(paths).ok().and_then(|c| c.overlays);
    Config {
        api_port: req.api_port,
        pg_port: req.pg_port,
        overlays,
    }
    .save(paths)?;
    Ok(adopted)
}

// The whole import, step by step; `say` gets one line per step.
pub fn run(paths: &Paths, req: &Request, say: &dyn Fn(&str)) -> Result<Adopted, String> {
    say("Checking the existing AIDrive");
    check(paths, req)?;
    let backup = if req.backup {
        say("Copying a backup of the database");
        let (dir, bytes) = backup(paths, req)?;
        say(&format!(
            "Backup copied ({} MB) to {}",
            bytes / 1_000_000,
            dir.display()
        ));
        Some(dir)
    } else {
        None
    };
    say("Starting the database once and checking the passwords");
    dry_run(paths, req)?;
    say("Switching the app to the existing AIDrive");
    let adopted = switch(paths, req, backup)?;
    say("Done: AIDrive now runs from the desktop app");
    Ok(adopted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_names_follow_the_migration_tool() {
        for ok in ["aidrive", "aidrive_dev", "aidrive_2"] {
            assert!(valid_database(ok), "{ok}");
        }
        for bad in ["postgres", "aidrive-dev", "Aidrive", "aidrive-extra", ""] {
            assert!(!valid_database(bad), "{bad}");
        }
    }

    #[test]
    fn versions_read_their_major() {
        assert_eq!(major_of("17\n"), Some(17));
        assert_eq!(major_of("17.12"), Some(17));
        assert_eq!(major_of("x"), None);
    }

    #[test]
    fn the_command_line_install_is_found_with_its_secrets() {
        let root = std::env::temp_dir().join(format!("aidrive-cli-{}", std::process::id()));
        assert_eq!(detect_cli_install(&root), None);
        fs::create_dir_all(root.join("postgres").join("data")).unwrap();
        fs::write(
            root.join("aidrive.json"),
            r#"{"api_port":7480,"pg_port":7481,"projects":[]}"#,
        )
        .unwrap();
        fs::write(root.join("postgres").join("superuser.pw"), "su\n").unwrap();
        fs::write(root.join("postgres").join("app.pw"), "app").unwrap();
        assert_eq!(detect_cli_install(&root), None, "no cluster yet");
        fs::write(
            root.join("postgres").join("data").join("PG_VERSION"),
            "17\n",
        )
        .unwrap();
        let found = detect_cli_install(&root).unwrap();
        assert_eq!((found.api_port, found.pg_port), (7480, 7481));
        assert_eq!(
            (
                found.superuser_password.as_str(),
                found.app_password.as_str()
            ),
            ("su", "app")
        );
        assert_eq!(
            (found.database.as_str(), found.superuser.as_str()),
            ("aidrive", "postgres")
        );
        assert_eq!(found.api_data, root);
        let _ = fs::remove_dir_all(&root);
    }
}
