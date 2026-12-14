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
