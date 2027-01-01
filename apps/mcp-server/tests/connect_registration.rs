use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    process::Command,
    thread,
};

fn check_registration_failure(client: &str, failing_cli: bool) {
    let root =
        std::env::temp_dir().join(format!("aidrive-register-{client}-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let profile_dir = root.join("AIDrive/profiles");
    fs::create_dir_all(&profile_dir).unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let api = format!("http://{}", server.local_addr().unwrap());
    fs::write(
        root.join("AIDrive/device.json"),
        serde_json::json!({
            "api_url": api, "owner_email": "test@example.invalid", "token": "local-fixture"
        })
        .to_string(),
    )
    .unwrap();
    if failing_cli {
        install_failing_cli(&root, client);
    }
    let api_thread = thread::spawn(move || {
        let (mut connection, _) = server.accept().unwrap();
        let mut input = BufReader::new(&connection);
        let mut request = String::new();
        input.read_line(&mut request).unwrap();
        assert!(request.starts_with("POST /agent/local/connect "));
        let mut length = 0;
        loop {
            let mut line = String::new();
            input.read_line(&mut line).unwrap();
            if line.trim().is_empty() {
                break;
            }
            if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse().unwrap();
            }
        }
        input.read_exact(&mut vec![0; length]).unwrap();
        let body =
            r#"{"workspace_id":"fixture","workspace_name":"Personal","scope":"files:write"}"#;
        write!(connection, "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
    });
    let out = Command::new(env!("CARGO_BIN_EXE_aidrive-mcp-server"))
        .args([
            "connect",
            "--client",
            client,
            "--space",
            "Personal",
            "--api",
            &api,
            "--no-project",
            "--no-browser",
        ])
        .env("PATH", &root)
        .env("APPDATA", &root)
        .env("LOCALAPPDATA", &root)
        .env("HOME", &root)
        .env("NO_PROXY", "127.0.0.1")
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    api_thread.join().unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("Registration failed"));
    assert!(!String::from_utf8_lossy(&out.stdout).contains("Registered:"));
    let profile: serde_json::Value =
        serde_json::from_slice(&fs::read(profile_dir.join(format!("{client}.json"))).unwrap())
            .unwrap();
    assert_eq!(profile["workspace_name"], "Personal");
    if failing_cli {
        let calls = fs::read_to_string(root.join("calls.txt")).unwrap();
        assert!(calls.contains("mcp add"));
        assert!(!calls.contains("mcp remove"));
    }
    fs::remove_dir_all(root).unwrap();
}

#[cfg(windows)]
fn install_failing_cli(root: &Path, client: &str) {
    fs::write(
        root.join(format!("{client}.cmd")),
        "@echo off\r\necho %* >> calls.txt\r\necho fixture failure 1>&2\r\nexit /b 7\r\n",
    )
    .unwrap();
}

#[cfg(unix)]
fn install_failing_cli(root: &Path, client: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = root.join(client);
    fs::write(
        &path,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >>calls.txt\nexit 7\n",
    )
    .unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn connect_missing_cli_preserves_profile_and_returns_failure() {
    check_registration_failure("codex", false);
}

#[test]
fn connect_failing_cli_preserves_registration_and_returns_failure() {
    check_registration_failure("claude", true);
}

// The space a second `connect` without --space asks for, when the key of the
// first one is answered with `status`.
fn reconnect_space(label: &str, status: &str, extra: &[&str]) -> String {
    let root = std::env::temp_dir().join(format!("aidrive-again-{label}-{}", std::process::id()));
    let (profiles, project) = (root.join("AIDrive/profiles"), root.join("backend"));
    fs::create_dir_all(&profiles).unwrap();
    fs::create_dir_all(&project).unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let api = format!("http://{}", server.local_addr().unwrap());
    let write = |path: &Path, value: serde_json::Value| fs::write(path, value.to_string()).unwrap();
    write(
        &root.join("AIDrive/device.json"),
        serde_json::json!({"api_url": api, "owner_email": "test@example.invalid", "token": "local-fixture"}),
    );
    write(
        &profiles.join("claude.json"),
        serde_json::json!({"api_url": api, "workspace_id": "old", "workspace_name": "Personal", "scope": "files:write", "token": "ended"}),
    );
    let status = status.to_owned();
    let api_thread = thread::spawn(move || {
        loop {
            let (mut connection, _) = server.accept().unwrap();
            let mut input = BufReader::new(&connection);
            let mut request = String::new();
            input.read_line(&mut request).unwrap();
            let mut length = 0;
            loop {
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut sent = vec![0; length];
            input.read_exact(&mut sent).unwrap();
            if request.starts_with("GET /agent/workspaces/old ") {
                write!(
                    connection,
                    "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                )
                .unwrap();
                continue;
            }
            assert!(
                request.starts_with("POST /agent/local/connect "),
                "{request}"
            );
            let asked: serde_json::Value = serde_json::from_slice(&sent).unwrap();
            let space = asked["workspace_name"].as_str().unwrap().to_owned();
            let body = serde_json::json!({"workspace_id": "new", "workspace_name": space, "scope": "files:write"}).to_string();
            write!(connection, "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            return space;
        }
    });
    let out = Command::new(env!("CARGO_BIN_EXE_aidrive-mcp-server"))
        .args([
            "connect",
            "--client",
            "claude",
            "--no-register",
            "--no-browser",
            "--api",
            &api,
        ])
        .args(extra)
        .env("PATH", &root)
        .env("APPDATA", &root)
        .env("LOCALAPPDATA", &root)
        .env("HOME", &root)
        .env("NO_PROXY", "127.0.0.1")
        .current_dir(&project)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let space = api_thread.join().unwrap();
    fs::remove_dir_all(root).unwrap();
    space
}

#[test]
fn connecting_again_after_a_key_ended_returns_to_its_space() {
    assert_eq!(
        reconnect_space("ended", "401 Unauthorized", &[]),
        "Personal"
    );
    assert_eq!(reconnect_space("alive", "200 OK", &[]), "backend");
    assert_eq!(
        reconnect_space("named", "401 Unauthorized", &["--space", "Shop"]),
        "Shop"
    );
}
