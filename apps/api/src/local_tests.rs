async fn local_request(
    state: &AppState,
    method: &str,
    uri: &str,
    body: Option<String>,
    bearer: Option<&str>,
    host: &str,
    origin: Option<&str>,
) -> (StatusCode, serde_json::Value, axum::http::HeaderMap) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", host)
        .header("content-type", "application/json");
    if let Some(token) = bearer {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    if let Some(origin) = origin {
        builder = builder.header("origin", origin);
    }
    if uri.starts_with("/local/signin") {
        // What a browser sends for a request made by the page itself.
        builder = builder.header("sec-fetch-site", "same-origin");
    }
    if uri == "/agent/local/claim" {
        builder = builder.header(crate::local::LOCAL_KEY_HEADER, "live-test-local-key");
    }
    let response = app(state.clone())
        .oneshot(builder.body(body.map(Body::from).unwrap_or_else(Body::empty)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null), headers)
}

fn secret(prefix: &str) -> (String, String) {
    let (raw, _) = crate::auth::new_token();
    let token = format!("{prefix}{raw}");
    let hash: String = crate::auth::token_hash(&token).iter().map(|b| format!("{b:02x}")).collect();
    (token, hash)
}

// Needs an empty database: scripts/api-check-private.sh gives it its own.
#[tokio::test]
#[ignore = "scripts/api-check.sh supplies a private, empty PostgreSQL database"]
async fn local_trust_flow_against_live_database() {
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&std::env::var("AIDRIVE_LIVE_TEST_URL").unwrap())
        .await
        .unwrap();
    let state = AppState {
        db: Some(db.clone()),
        web_origin: "http://localhost:3000".into(),
        allow_signup: true,
    };
    let local = "127.0.0.1:8080";
    crate::local::set_local_key_for_tests("live-test-local-key");
    let (device, device_hash) = secret(crate::local::DEVICE_PREFIX);
    let claim = |hash: &str| format!(r#"{{"token_sha256":"{hash}","label":"Test computer"}}"#);

    crate::local::FORCE_LOCAL_TRUST.store(false, std::sync::atomic::Ordering::SeqCst);
    let (status, _, _) = local_request(&state, "POST", "/agent/local/claim", Some(claim(&device_hash)), None, local, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "off unless AIDRIVE_LOCAL_TRUST=1");
    crate::local::FORCE_LOCAL_TRUST.store(true, std::sync::atomic::Ordering::SeqCst);

    let (status, _, _) = local_request(&state, "POST", "/agent/local/claim", Some(claim(&device_hash)), None, local, Some("https://evil.test")).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a web page cannot claim the owner");
    let (status, _, _) = local_request(&state, "POST", "/agent/local/claim", Some(claim(&device_hash)), None, "rebound.evil.test:8080", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "DNS rebinding is refused");

    let no_key = Request::builder().method("POST").uri("/agent/local/claim").header("host", local)
        .header("content-type", "application/json").body(Body::from(claim(&device_hash))).unwrap();
    let response = app(state.clone()).oneshot(no_key).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN, "a local program without local.key cannot claim the owner");
    let (status, body, _) = local_request(&state, "POST", "/agent/local/claim", Some(claim(&device_hash)), None, local, None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!((body["owner_email"].as_str(), body["created_owner"].as_bool()), (Some("owner@local.invalid"), Some(true)));
    let (status, _, _) = local_request(&state, "POST", "/agent/local/claim", Some(claim(&device_hash)), None, local, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "a device hash is used once");
    let (second_device, second_hash) = secret(crate::local::DEVICE_PREFIX);
    let (status, body, _) = local_request(&state, "POST", "/agent/local/claim", Some(claim(&second_hash)), None, local, None).await;
    assert_eq!((status, body["created_owner"].as_bool()), (StatusCode::CREATED, Some(false)), "same single owner");

    let (agent, agent_hash) = secret("aidrive_agent_");
    let connect = |hash: &str| format!(r#"{{"client_name":"Claude Code","token_sha256":"{hash}","workspace_name":" Side project "}}"#);
    let (status, _, _) = local_request(&state, "POST", "/agent/local/connect", Some(connect(&agent_hash)), Some(&format!("{}{}", crate::local::DEVICE_PREFIX, "0".repeat(64))), local, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "unknown device");
    let (status, body, _) = local_request(&state, "POST", "/agent/local/connect", Some(connect(&agent_hash)), Some(&agent), local, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "an agent key is not a device key: {body}");
    let (status, body, _) = local_request(&state, "POST", "/agent/local/connect", Some(connect(&agent_hash)), Some(&device), local, None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!((body["workspace_name"].as_str(), body["created_workspace"].as_bool(), body["scope"].as_str()), (Some("Side project"), Some(true), Some("files:write")));
    let workspace = body["workspace_id"].as_str().unwrap().to_owned();

    let (status, body, _) = local_request(&state, "GET", &format!("/agent/workspaces/{workspace}"), None, Some(&agent), local, None).await;
    assert_eq!((status, body["name"].as_str()), (StatusCode::OK, Some("Side project")), "the issued key works: {body}");

    let (codex, codex_hash) = secret("aidrive_agent_");
    let (status, body, _) = local_request(&state, "POST", "/agent/local/connect", Some(connect(&codex_hash)), Some(&second_device), local, None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!((body["workspace_id"].as_str(), body["created_workspace"].as_bool()), (Some(workspace.as_str()), Some(false)), "the second assistant joins the same space");
    let (status, _, _) = local_request(&state, "GET", &format!("/agent/workspaces/{workspace}"), None, Some(&codex), local, None).await;
    assert_eq!(status, StatusCode::OK);

    let (status, body, _) = local_request(&state, "POST", "/agent/local/login", None, Some(&device), local, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let url = body["url"].as_str().unwrap();
    let path = url.strip_prefix("http://localhost:3000/api").expect(url).to_owned();
    let (status, _, headers) = local_request(&state, "GET", &path, None, None, "localhost:3000", None).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "http://localhost:3000/"));
    let cookie = headers["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_owned();
    let (status, body, _) = call(&state, "GET", "/workspaces", Some(&cookie), None).await;
    assert!(status == StatusCode::OK && body.contains("Side project"), "signed in as the owner: {body}");
    let (status, _, headers) = local_request(&state, "GET", &path, None, None, "localhost:3000", None).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "http://localhost:3000/?signin=expired"), "single use");
    assert!(!headers.contains_key("set-cookie"));

    // Pilot review 2026-11: no owner session for a request that only looks
    // like the web page; the one-time link above is the way in.
    let forged = Request::builder().method("POST").uri("/local/session")
        .header("host", "localhost:7480").header("origin", "http://localhost:7480").header("sec-fetch-site", "same-origin")
        .body(Body::empty()).unwrap();
    let response = app(state.clone()).oneshot(forged).await.unwrap();
    assert!(response.status() == StatusCode::NOT_FOUND && !response.headers().contains_key("set-cookie"), "no automatic owner session");
    let (status, body, _) = call(&state, "GET", "/local/mode", None, None).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, r#"{"local":true}"#));
    println!("PASS local session: forged web-page headers get no owner session; claiming needs local.key");

    // Signing in from a browser that did not come with the one-time link: the
    // page asks, a signed-in window approves, and only the page that asked
    // receives the link.
    let web = "localhost:3000";
    let (status, _, _) = local_request(&state, "POST", "/local/signin", None, None, "rebound.evil.test:3000", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "DNS rebinding cannot start a sign-in");
    let (status, started, _) = local_request(&state, "POST", "/local/signin", None, None, web, None).await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let (id, poll_secret, code) = (
        started["id"].as_str().unwrap().to_owned(),
        started["secret"].as_str().unwrap().to_owned(),
        started["code"].as_str().unwrap().to_owned(),
    );
    assert!(code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()), "a six digit code: {code}");
    let poll_path = format!("/local/signin/{id}/status");
    let poll = |secret: &str| Some(format!(r#"{{"secret":"{secret}"}}"#));
    let (status, _, _) = local_request(&state, "POST", &poll_path, poll("wrong"), None, web, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "another page cannot poll this request");
    let (_, body, _) = local_request(&state, "POST", &poll_path, poll(&poll_secret), None, web, None).await;
    assert_eq!(body["state"].as_str(), Some("pending"));
    let (status, _, _) = call(&state, "GET", "/local/signin/pending", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "only a signed-in owner sees requests");
    let (status, listed, _) = call(&state, "GET", "/local/signin/pending", Some(&cookie), None).await;
    assert!(status == StatusCode::OK && listed.contains(&id) && !listed.contains(&code), "the owner sees the request but not its code: {listed}");
    let decision = format!("/local/signin/{id}/decision");
    let (status, _, _) = call(&state, "POST", &decision, None, Some(&format!(r#"{{"approve":true,"code":"{code}"}}"#))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "nobody else approves");
    let (status, _, _) = call(&state, "POST", &decision, Some(&cookie), Some(r#"{"approve":true}"#)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "approving without the typed code does nothing");
    let wrong = if code == "000000" { "111111" } else { "000000" };
    let (status, _, _) = call(&state, "POST", &decision, Some(&cookie), Some(&format!(r#"{{"approve":true,"code":"{wrong}"}}"#))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "approving with another code does nothing");

    let (_, body, _) = local_request(&state, "POST", &poll_path, poll(&poll_secret), None, web, None).await;
    assert_eq!(body["state"].as_str(), Some("pending"), "still waiting");
    let (status, body, _) = call(&state, "POST", &decision, Some(&cookie), Some(&format!(r#"{{"approve":true,"code":"{} {}"}}"#, &code[..3], &code[3..]))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _, _) = call(&state, "POST", &decision, Some(&cookie), Some(r#"{"approve":false}"#)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a decided request cannot be decided again");
    let (_, body, _) = local_request(&state, "POST", &poll_path, poll(&poll_secret), None, web, None).await;
    assert_eq!(body["state"].as_str(), Some("approved"), "{body}");
    let link = body["url"].as_str().unwrap().strip_prefix("http://localhost:3000/api").unwrap().to_owned();
    let (status, _, headers) = local_request(&state, "GET", &link, None, None, web, None).await;
    assert_eq!((status, headers["location"].to_str().unwrap()), (StatusCode::SEE_OTHER, "http://localhost:3000/"));
    assert!(headers.contains_key("set-cookie"), "the page that asked is signed in");
    let (_, body, _) = local_request(&state, "POST", &poll_path, poll(&poll_secret), None, web, None).await;
    assert_eq!(body["state"].as_str(), Some("expired"), "the link is handed over once");
    let (_, started, _) = local_request(&state, "POST", "/local/signin", None, None, web, None).await;
    let (denied_id, denied_secret) = (started["id"].as_str().unwrap().to_owned(), started["secret"].as_str().unwrap().to_owned());
    let (status, _, _) = call(&state, "POST", &format!("/local/signin/{denied_id}/decision"), Some(&cookie), Some(r#"{"approve":false}"#)).await;
    assert_eq!(status, StatusCode::OK);
    let (_, body, _) = local_request(&state, "POST", &format!("/local/signin/{denied_id}/status"), poll(&denied_secret), None, web, None).await;
    assert_eq!(body["state"].as_str(), Some("denied"));
    for _ in 0..3 {
        let _ = local_request(&state, "POST", "/local/signin", None, None, web, None).await;
    }
    let (status, _, _) = local_request(&state, "POST", "/local/signin", None, None, web, None).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "at most three requests wait at once");
    println!("PASS sign-in by code: rebinding refused, secret-bound polling, owner-only approval, one link once, deny, request cap");

    let creds = r#"{"email":"second@live.test","password":"correct horse battery staple"}"#;
    let (status, _, _) = call(&state, "POST", "/auth/register", None, Some(creds)).await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, third_hash) = secret(crate::local::DEVICE_PREFIX);
    let (status, body, _) = local_request(&state, "POST", "/agent/local/claim", Some(claim(&third_hash)), None, local, None).await;
    assert_eq!((status, body["error"].as_str()), (StatusCode::CONFLICT, Some("not_single_person_install")), "{body}");

    crate::local::FORCE_LOCAL_TRUST.store(false, std::sync::atomic::Ordering::SeqCst);
    let (status, _, _) = local_request(&state, "POST", "/agent/local/connect", Some(connect(&agent_hash)), Some(&device), local, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, body, _) = call(&state, "GET", "/local/mode", None, None).await;
    assert_eq!(body, r#"{"local":false}"#, "the web app keeps the password form");
    println!("PASS local trust: claim, connect, reuse, sign-in link, refusals");
}

// The desktop's Windows notifications: the device-token routes must work as
// the aidrive_app role (a direct read of agent_grants once returned 403 here).
// Works on a database whose owner is already claimed.
#[tokio::test]
#[ignore = "needs AIDRIVE_LIVE_TEST_URL as aidrive_app (scripts/api-check.sh or a test stack)"]
async fn desktop_handoff_notifications_against_live_database() {
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&std::env::var("AIDRIVE_LIVE_TEST_URL").unwrap())
        .await
        .unwrap();
    let state = AppState {
        db: Some(db.clone()),
        web_origin: "http://localhost:3000".into(),
        allow_signup: false,
    };
    let local = "127.0.0.1:8080";
    crate::local::set_local_key_for_tests("live-test-local-key");
    crate::local::FORCE_LOCAL_TRUST.store(true, std::sync::atomic::Ordering::SeqCst);
    let (device, device_hash) = secret(crate::local::DEVICE_PREFIX);
    let (status, _, _) = local_request(&state, "POST", "/agent/local/claim",
        Some(format!(r#"{{"token_sha256":"{device_hash}","label":"Notification test"}}"#)), None, local, None).await;
    assert_eq!(status, StatusCode::CREATED);
    let (agent, agent_hash) = secret("aidrive_agent_");
    let space = format!("Notify {}", &agent_hash[..8]);
    let (status, connected, _) = local_request(&state, "POST", "/agent/local/connect",
        Some(format!(r#"{{"client_name":"Codex","token_sha256":"{agent_hash}","workspace_name":"{space}"}}"#)),
        Some(&device), local, None).await;
    assert_eq!(status, StatusCode::CREATED, "{connected}");
    let ws = connected["workspace_id"].as_str().unwrap().to_owned();

    // No sources: the handoff waits for the owner in any review mode.
    let (status, created, _) = local_request(&state, "POST", &format!("/agent/workspaces/{ws}/handoffs"),
        Some(format!(r#"{{"request_id":"{}","summary":"Drafted the plan.","next_step":"Check it."}}"#, request_uuid(901))),
        Some(&agent), local, None).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();

    let (status, list, _) = local_request(&state, "GET", "/agent/local/handoffs", None, Some(&device), local, None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let ours = list["handoffs"].as_array().unwrap().iter().find(|h| h["id"] == id.as_str()).cloned()
        .expect("the waiting handoff is listed");
    assert_eq!(ours["agent_name"], "Codex");
    assert_eq!(ours["workspace_name"], space.as_str());
    assert_eq!(ours["stale"], false);

    let (status, _, _) = local_request(&state, "GET", "/agent/local/handoffs", None, Some(&agent), local, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "an assistant key is not the owner's device");

    let decide = format!("/agent/local/handoffs/{id}/decision");
    let (status, decided, _) = local_request(&state, "POST", &decide,
        Some(format!(r#"{{"workspace_id":"{ws}","decision":"approved"}}"#)), Some(&device), local, None).await;
    assert_eq!(status, StatusCode::OK, "{decided}");
    let (status, _, _) = local_request(&state, "POST", &decide,
        Some(format!(r#"{{"workspace_id":"{ws}","decision":"approved"}}"#)), Some(&device), local, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "decided once");
    let (_, list, _) = local_request(&state, "GET", "/agent/local/handoffs", None, Some(&device), local, None).await;
    assert!(list["handoffs"].as_array().unwrap().iter().all(|h| h["id"] != id.as_str()));
    crate::local::FORCE_LOCAL_TRUST.store(false, std::sync::atomic::Ordering::SeqCst);
}
