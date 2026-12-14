#[tokio::test]
#[ignore = "scripts/api-check.sh supplies a private PostgreSQL instance"]
async fn role_requests_against_live_database() {
    use sha2::Digest;
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect(&std::env::var("AIDRIVE_LIVE_TEST_URL").unwrap())
        .await
        .unwrap();
    let admin = sqlx::PgPool::connect(&std::env::var("AIDRIVE_FIXTURE_ADMIN_URL").unwrap())
        .await
        .unwrap();
    let state = AppState { db: Some(db.clone()), web_origin: "http://localhost:3000".into(), allow_signup: true };
    let mut cookies = Vec::new();
    for email in ["rr-owner@live.test", "rr-outsider@live.test"] {
        let creds = format!(r#"{{"email":"{email}","password":"correct horse battery staple"}}"#);
        let (_, _, cookie) = call(&state, "POST", "/auth/register", None, Some(&creds)).await;
        cookies.push(cookie.unwrap());
    }
    let (owner, outsider) = (&cookies[0], &cookies[1]);
    let (_, body, _) = call(&state, "POST", "/workspaces", Some(owner), Some(r#"{"name":"Role requests"}"#)).await;
    let ws = json_field(&body, "id");
    let agent = format!("/agent/workspaces/{ws}");
    let issue = |n: u32, scope: &str| format!(r#"{{"request_id":"{}","name":"key {n}","scope":"{scope}"}}"#, request_uuid(n));
    let mut keys = Vec::new();
    for (n, scope) in [(191, "files:write"), (192, "files:write")] {
        let (status, body, _) = call(&state, "POST", &format!("/workspaces/{ws}/agents"), Some(owner), Some(&issue(n, scope))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        keys.push((v["token"].as_str().unwrap().to_owned(), v["grant"]["id"].as_str().unwrap().to_owned()));
    }
    let ((key, key_id), (other, _)) = (&keys[0], &keys[1]);
    let mut chats = Vec::new();
    for session in ["chat-one", "chat-two"] {
        let body = format!(r#"{{"client":"claude","session_id":"{session}","cwd":"C:/work/app"}}"#);
        let (status, chat) = agent_send(&state, "POST", &format!("{agent}/chats"), key, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{chat}");
        chats.push(chat["chat_id"].as_str().unwrap().to_owned());
    }
    let scope_of = |token: &str| {
        let (state, path, token) = (&state, agent.clone(), token.to_owned());
        async move {
            let (status, v) = agent_send(state, "GET", &path, &token, None).await;
            (status, v["scope"].as_str().unwrap_or_default().to_owned())
        }
    };
    let ask = |chat: &str, role: &str, secret: &str| {
        let hash = format!("{:x}", sha2::Sha256::digest(secret.as_bytes()));
        Some(format!(r#"{{"chat_id":"{chat}","role":"{role}","reason":"Run the migration","label":"app (worktree brave-otter)","claim_sha256":"{hash}"}}"#))
    };
    let secret = |c: char| c.to_string().repeat(64);
    let claim = |secret: &str| Some(format!(r#"{{"claim_secret":"{secret}"}}"#));
    let decision = |approve: bool, minutes: &str| Some(format!(r#"{{"approve":{approve},"minutes":{minutes}}}"#));

    assert_eq!(scope_of(key).await, (StatusCode::OK, "files:write".to_owned()));

    // A request; one pending per chat.
    let (status, r1) = agent_send(&state, "POST", &format!("{agent}/role-requests"), key, ask(&chats[0], "grand", &secret('a'))).await;
    assert_eq!(status, StatusCode::CREATED, "{r1}");
    let r1 = r1["request_id"].as_str().unwrap().to_owned();
    let (status, again) = agent_send(&state, "POST", &format!("{agent}/role-requests"), key, ask(&chats[0], "medium", &secret('b'))).await;
    assert_eq!((status, again["error"].as_str()), (StatusCode::CONFLICT, Some("request_pending")));
    let (status, _) = agent_send(&state, "POST", &format!("{agent}/role-requests"), other, ask(&chats[1], "grand", &secret('c'))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a key asks only for its own chats");

    // Only the owner decides: never an assistant key, never another person.
    let path = format!("/workspaces/{ws}/role-requests/{r1}/decision");
    let (status, _, _) = call(&state, "POST", &path, None, decision(true, "60").as_deref()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "no session, no decision");
    let (status, _) = agent_send(&state, "POST", &format!("{agent}/role-requests/{r1}/decision"), key, decision(true, "60")).await;
    assert!(status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED, "no route lets a key decide: {status}");
    let (status, _, _) = call(&state, "POST", &path, Some(outsider), decision(true, "60").as_deref()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "another person cannot decide");
    let (_, listed, _) = call(&state, "GET", &format!("/workspaces/{ws}/role-requests"), Some(owner), None).await;
    let listed: serde_json::Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed["requests"][0]["chat_label"], "app (worktree brave-otter)", "{listed}");
    assert_eq!(listed["requests"][0]["role"], "grand");

    // A denied request changes nothing.
    let (_, r2) = agent_send(&state, "POST", &format!("{agent}/role-requests"), key, ask(&chats[1], "medium", &secret('d'))).await;
    let r2 = r2["request_id"].as_str().unwrap().to_owned();
    let (status, _, _) = call(&state, "POST", &format!("/workspaces/{ws}/role-requests/{r2}/decision"), Some(owner), decision(false, "null").as_deref()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = agent_send(&state, "POST", &format!("{agent}/role-requests/{r2}/claim"), key, claim(&secret('d'))).await;
    assert_eq!(status, StatusCode::CONFLICT, "nothing to claim after a denial");
    assert_eq!(scope_of(key).await.1, "files:write", "a denial leaves the role as it was");

    // Approved for one hour: only the holder of the secret gets the child token.
    let (status, _, _) = call(&state, "POST", &path, Some(owner), decision(true, "60").as_deref()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = agent_send(&state, "POST", &format!("{agent}/role-requests/{r1}/claim"), key, claim(&secret('9'))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a wrong secret claims nothing");
    let (status, child) = agent_send(&state, "POST", &format!("{agent}/role-requests/{r1}/claim"), key, claim(&secret('a'))).await;
    assert_eq!(status, StatusCode::OK, "{child}");
    let child_token = child["token"].as_str().unwrap().to_owned();
    assert!(child["expires_at"].is_string(), "one hour, not open-ended: {child}");
    let (status, _) = agent_send(&state, "POST", &format!("{agent}/role-requests/{r1}/claim"), key, claim(&secret('a'))).await;
    assert_eq!(status, StatusCode::CONFLICT, "claimed once only");
    assert_eq!(scope_of(&child_token).await.1, "grand", "the asking chat is grand");
    assert_eq!(scope_of(key).await.1, "files:write", "the key and its other chats keep their role");

    // The raised session really has the rights: it approves another key's
    // proposal, which its own key cannot.
    let propose = Some(format!(r#"{{"request_id":"{}","kind":"fact","topic":"t","statement":"We ship weekly"}}"#, request_uuid(193)));
    let (_, proposal) = agent_send(&state, "POST", &format!("{agent}/knowledge"), other, propose).await;
    let proposal = proposal["id"].as_str().unwrap().to_owned();
    let approve = Some(r#"{"decision":"approved"}"#.to_owned());
    let (status, _) = agent_send(&state, "POST", &format!("{agent}/knowledge/{proposal}/decision"), key, approve.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "the base key cannot approve");
    let (status, item) = agent_send(&state, "POST", &format!("{agent}/knowledge/{proposal}/decision"), &child_token, approve).await;
    assert_eq!((status, item["status"].as_str()), (StatusCode::OK, Some("approved")), "{item}");

    // A child token cannot ask for (or claim) another.
    let (status, nested) = agent_send(&state, "POST", &format!("{agent}/role-requests"), &child_token, ask(&chats[1], "grand", &secret('e'))).await;
    assert_eq!((status, nested["error"].as_str()), (StatusCode::FORBIDDEN, Some("elevated_session")));

    // The asking chat heard the outcome.
    let notices: i64 = sqlx::query_scalar("SELECT count(*) FROM messages WHERE to_chat = $1::uuid AND body LIKE '%approved for 1 hour%'")
        .bind(&chats[0]).fetch_one(&admin).await.unwrap();
    assert_eq!(notices, 1);

    // Revoke ends it now; the key still works.
    let (_, raised, _) = call(&state, "GET", &format!("/workspaces/{ws}/elevations"), Some(owner), None).await;
    let raised: serde_json::Value = serde_json::from_str(&raised).unwrap();
    let elevation = raised["elevations"][0]["id"].as_str().unwrap().to_owned();
    let (status, _, _) = call(&state, "POST", &format!("/workspaces/{ws}/elevations/{elevation}/revoke"), Some(owner), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(scope_of(&child_token).await.0, StatusCode::UNAUTHORIZED, "revoked");
    assert_eq!(scope_of(key).await.1, "files:write");

    // Expiry: an approval that has run out works no more.
    let (_, r3) = agent_send(&state, "POST", &format!("{agent}/role-requests"), key, ask(&chats[0], "medium", &secret('f'))).await;
    let r3 = r3["request_id"].as_str().unwrap().to_owned();
    call(&state, "POST", &format!("/workspaces/{ws}/role-requests/{r3}/decision"), Some(owner), decision(true, "60").as_deref()).await;
    let (_, child3) = agent_send(&state, "POST", &format!("{agent}/role-requests/{r3}/claim"), key, claim(&secret('f'))).await;
    let child3 = child3["token"].as_str().unwrap().to_owned();
    assert_eq!(scope_of(&child3).await.1, "review:accept");
    sqlx::query("UPDATE agent_elevations SET expires_at = clock_timestamp() - interval '1 second' WHERE request_id = $1::uuid")
        .bind(&r3).execute(&admin).await.unwrap();
    assert_eq!(scope_of(&child3).await.0, StatusCode::UNAUTHORIZED, "expired");

    // A request nobody answers ends after 24 hours.
    let (_, r4) = agent_send(&state, "POST", &format!("{agent}/role-requests"), key, ask(&chats[1], "grand", &secret('1'))).await;
    let r4 = r4["request_id"].as_str().unwrap().to_owned();
    sqlx::query("UPDATE role_requests SET expires_at = clock_timestamp() - interval '1 second' WHERE id = $1::uuid")
        .bind(&r4).execute(&admin).await.unwrap();
    let (status, _, _) = call(&state, "POST", &format!("/workspaces/{ws}/role-requests/{r4}/decision"), Some(owner), decision(true, "60").as_deref()).await;
    assert_eq!(status, StatusCode::CONFLICT, "too late to approve");

    // Revoking the parent key ends its child tokens.
    let (_, r5) = agent_send(&state, "POST", &format!("{agent}/role-requests"), key, ask(&chats[1], "grand", &secret('2'))).await;
    let r5 = r5["request_id"].as_str().unwrap().to_owned();
    call(&state, "POST", &format!("/workspaces/{ws}/role-requests/{r5}/decision"), Some(owner), decision(true, "null").as_deref()).await;
    let (_, child5) = agent_send(&state, "POST", &format!("{agent}/role-requests/{r5}/claim"), key, claim(&secret('2'))).await;
    assert!(child5["expires_at"].is_null(), "until revoked: {child5}");
    let child5 = child5["token"].as_str().unwrap().to_owned();
    assert_eq!(scope_of(&child5).await.1, "grand");
    let (status, _, _) = call(&state, "DELETE", &format!("/workspaces/{ws}/agents/{key_id}"), Some(owner), None).await;
    assert!(status.is_success(), "{status}");
    assert_eq!(scope_of(&child5).await.0, StatusCode::UNAUTHORIZED, "the parent key went, the child with it");

    // The timeline names each step.
    let (_, activity, _) = call(&state, "GET", &format!("/workspaces/{ws}/activity?limit=100"), Some(owner), None).await;
    for kind in ["role.requested", "role.approved", "role.denied", "role.revoked", "role.ended", "role.request_expired"] {
        assert!(activity.contains(kind), "{kind} missing from the timeline");
    }
    assert!(activity.contains("app (worktree brave-otter)"), "audit rows name the chat");
    println!("PASS role requests: owner-only decisions, per-chat child tokens, deny, revoke, expiry, parent revoke, no nesting, audit");
}
