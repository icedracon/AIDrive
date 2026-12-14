use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

struct Fixture {
    root: PathBuf,
    source: PathBuf,
    server: TcpListener,
}

const UPSERT: (&str, u16, &str) = (
    "POST /agent/workspaces/ws/sessions ",
    200,
    r#"{"session_id":"sid"}"#,
);
const EVENTS: &str = "POST /agent/workspaces/ws/sessions/sid/events ";
const PROBE: &str = "GET /agent/workspaces/ws/sessions/capture-authorization?session=sid ";
const INVALID: (&str, u16, &str) = (EVENTS, 422, r#"{"error":"invalid_session"}"#);

impl Fixture {
    fn new(case: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("aidrive-retry-{case}-{}", std::process::id()));
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        server.set_nonblocking(true).unwrap();
        let source = root.join(".claude/projects/example/session.jsonl");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        let profiles = root.join("AIDrive/profiles");
        fs::create_dir_all(&profiles).unwrap();
        let folder = if cfg!(windows) {
            r"\example"
        } else {
            "/example"
        };
        fs::write(
            profiles.join("bindings.json"),
            json!({"claude":{(folder):"fixture"}}).to_string(),
        )
        .unwrap();
        fs::write(profiles.join("fixture.json"), json!({
            "api_url": format!("http://{}",server.local_addr().unwrap()), "workspace_id":"ws", "workspace_name":"ws",
            "scope":"files:write", "token":"fixture-secret"
        }).to_string()).unwrap();
        fs::write(&source, r#"{"type":"user","cwd":"/example","sessionId":"child","uuid":"e","message":{"content":"hello"}}"#).unwrap();
        Self {
            root,
            source,
            server,
        }
    }

    fn run(&self, explicit: bool, steps: &[(&str, u16, &str)]) -> String {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_aidrive-mcp-server"));
        cmd.args(["watch", "--once"]);
        if explicit {
            cmd.arg("--retry");
        }
        for var in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
            cmd.env(var, &self.root);
        }
        let mut child = cmd
            .env("NO_PROXY", "127.0.0.1")
            .current_dir(&self.root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut requests = Vec::new();
        let start = Instant::now();
        loop {
            if let Ok((mut conn, _)) = self.server.accept() {
                conn.set_nonblocking(false).unwrap();
                conn.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut input = BufReader::new(&conn);
                let mut request = String::new();
                input.read_line(&mut request).unwrap();
                let mut len = 0;
                for line in input.by_ref().lines() {
                    let line = line.unwrap();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        len = n.trim().parse().unwrap();
                    }
                }
                input.read_exact(&mut vec![0; len]).unwrap();
                let (_, status, body) = steps
                    .get(requests.len())
                    .copied()
                    .unwrap_or(("", 500, "{}"));
                requests.push(request);
                if status != 0 {
                    write!(conn, "HTTP/1.1 {status} fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                }
            }
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if start.elapsed() > Duration::from_secs(20) {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("watch --once hung");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(requests.len(), steps.len(), "{requests:?}, {out:?}");
        for (request, (prefix, _, _)) in requests.iter().zip(steps) {
            assert!(request.starts_with(prefix), "{request:?} expected {prefix}");
        }
        String::from_utf8(out.stdout).unwrap()
    }

    fn refusal(&self) -> (PathBuf, Value) {
        let path = fs::read_dir(self.root.join("AIDrive/capture-refusals"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|e| e == "json"))
            .unwrap();
        let state = fs::read_to_string(&path).unwrap();
        assert!(!state.contains("fixture-secret"));
        (path, serde_json::from_str(&state).unwrap())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn deterministic_refusal_survives_restart_and_retries_changed_input_or_explicit_request() {
    let f = Fixture::new("invalid");
    let lines: Vec<_> = (0..201)
        .map(|n| {
            json!({"type":"user","cwd":"/example","sessionId":"child",
        "uuid":format!("event-{n}"),"message":{"content":"fixture event"}})
            .to_string()
        })
        .collect();
    fs::write(&f.source, lines.join("\n")).unwrap();
    let steps = [UPSERT, (EVENTS, 200, r#"{"inserted":200}"#), INVALID];
    assert!(f.run(false, &steps).contains("invalid_session"));
    let (_, refusal) = f.refusal();
    assert_eq!(
        std::path::Path::new(refusal["source"].as_str().unwrap()),
        f.source
    );
    assert_eq!(refusal["profile"], "fixture");
    assert_eq!(refusal["failed"]["batch"], "200#0..200#0");
    assert!(refusal["at"].as_u64().unwrap() > 0);
    assert!(!f.root.join("AIDrive/capture-cursor.json").exists());
    f.run(false, &[]);
    assert!(!f.run(true, &steps).contains("invalid_session"));
    fs::OpenOptions::new()
        .append(true)
        .open(&f.source)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    f.run(false, &steps);
    f.run(false, &[]);
    let path = f.root.join("AIDrive/profiles/fixture.json");
    let mut profile: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    profile["token"] = "replacement-credential".into();
    fs::write(path, profile.to_string()).unwrap();
    f.run(false, &steps);
}

#[test]
fn watcher_retries_after_the_owner_authorizes_this_capture_agent() {
    let f = Fixture::new("authorization");
    f.run(
        false,
        &[
            UPSERT,
            (
                EVENTS,
                422,
                r#"{"error":"recapture_authorization_required"}"#,
            ),
        ],
    );
    f.run(false, &[(PROBE, 200, "false")]);
    f.run(false, &[(PROBE, 503, "{}")]);
    f.run(false, &[]);
    let (path, mut refusal) = f.refusal();
    assert_eq!(refusal["probe_failures"], 1);
    refusal["next_probe"] = 0.into();
    fs::write(path, refusal.to_string()).unwrap();
    f.run(
        false,
        &[
            (PROBE, 200, "true"),
            UPSERT,
            (EVENTS, 200, r#"{"inserted":0}"#),
            (
                "POST /agent/workspaces/ws/files ",
                200,
                r#"{"file_id":"file","version_id":"ver"}"#,
            ),
        ],
    );
    assert!(
        !fs::read_dir(f.root.join("AIDrive/capture-refusals"))
            .unwrap()
            .any(|e| e.unwrap().path().extension().is_some_and(|e| e == "json"))
    );
    let cursors: Value =
        serde_json::from_slice(&fs::read(f.root.join("AIDrive/capture-cursor.json")).unwrap())
            .unwrap();
    assert!(
        cursors
            .as_object()
            .unwrap()
            .iter()
            .any(|(k, v)| k.starts_with("v4:fixture:child:") && *v == 1)
    );
}

#[test]
fn transport_and_server_failures_wait_for_backoff() {
    for (case, status) in [("disconnect", 0), ("unavailable", 503)] {
        let f = Fixture::new(case);
        let failure = (EVENTS, status, r#"{"error":"unavailable"}"#);
        f.run(false, &[UPSERT, failure]);
        f.run(false, &[]);
        let (path, mut refusal) = f.refusal();
        assert_eq!(refusal["attempts"], 1);
        refusal["at"] = 0.into();
        fs::write(path, refusal.to_string()).unwrap();
        f.run(false, &[UPSERT, failure]);
        assert_eq!(f.refusal().1["attempts"], 2);
        f.run(false, &[]);
    }
}
