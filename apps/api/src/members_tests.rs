// What a client does to pair: returns its own secret and the code a person approves.
async fn start_test_pairing(state: &AppState, n: u32) -> (String, String) {
    let token = format!("aidrive_agent_{n:064x}");
    let hash: String = crate::auth::token_hash(&token).iter().map(|b| format!("{b:02x}")).collect();
    let body = format!(r#"{{"pairing_id":"{}","client_name":"Client {n}","token_sha256":"{hash}"}}"#, request_uuid(n));
    let (status, started) = plain_post(state, "/agent/pairing", body, None).await;
    assert_eq!(status, StatusCode::CREATED, "{started}");
    (token, started["user_code"].as_str().unwrap().to_owned())
}

#[tokio::test]
#[ignore = "scripts/api-check.sh supplies a private, empty PostgreSQL database"]
async fn members_flow_against_live_database() {
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect(&std::env::var("AIDRIVE_LIVE_TEST_URL").unwrap())
        .await
        .unwrap();
    let admin = PgPool::connect(&std::env::var("AIDRIVE_FIXTURE_ADMIN_URL").unwrap()).await.unwrap();
    let open = AppState { db: Some(db.clone()), web_origin: "http://localhost:3000".into(), allow_signup: true };
    let state = AppState { allow_signup: false, ..open.clone() };
    let password = "correct horse battery staple";
    let creds = |email: &str| format!(r#"{{"email":"{email}","password":"{password}"}}"#);
    let error = |body: &str| json_field(body, "error");

    // The first account owns the installation; sign-up is off from here on.
    let (_, body, cookie) = call(&open, "POST", "/auth/register", None, Some(&creds("m-owner@live.test"))).await;
    let (owner_id, owner) = (json_field(&body, "id"), cookie.unwrap());
    let mut people = Vec::new();
    for email in ["m-editor@live.test", "m-viewer@live.test", "m-outsider@live.test"] {
        let (status, body, _) = call(&state, "POST", "/auth/register", None, Some(&creds(email))).await;
        assert_eq!((status, error(&body).as_str()), (StatusCode::FORBIDDEN, "signup_disabled"));
        let (status, body, cookie) = call(&state, "POST", "/accounts", Some(&owner), Some(&creds(email))).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert!(cookie.is_none(), "creating an account must not sign the caller in as it");
        assert!(!body.contains(password) && !body.contains("argon2"));
        let id = json_field(&body, "id");
        let (status, _, cookie) = call(&state, "POST", "/auth/login", None, Some(&creds(email))).await;
        assert_eq!(status, StatusCode::OK, "the new account signs in");
        people.push((id, cookie.unwrap()));
    }
    let [(editor_id, editor), (viewer_id, viewer), (outsider_id, outsider)] = <[(String, String); 3]>::try_from(people).unwrap();

    // Owning a space does not make someone the installation's owner.
    let (status, body, _) = call(&state, "POST", "/workspaces", Some(&outsider), Some(r#"{"name":"Other space"}"#)).await;
    assert_eq!(status, StatusCode::CREATED);
    let other_ws = json_field(&body, "id");
    let (status, body, _) = call(&state, "POST", "/accounts", Some(&outsider), Some(&creds("m-new@live.test"))).await;
    assert_eq!((status, error(&body).as_str()), (StatusCode::FORBIDDEN, "owner_required"));
    let (status, _, _) = call(&state, "POST", "/accounts", None, Some(&creds("m-new@live.test"))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    for (payload, expected, code) in [
        (creds("M-Editor@live.test "), StatusCode::CONFLICT, "email_taken"),
        (creds("not-an-email"), StatusCode::UNPROCESSABLE_ENTITY, "invalid_email"),
        (r#"{"email":"m-new@live.test","password":"short"}"#.into(), StatusCode::UNPROCESSABLE_ENTITY, "password_too_short"),
    ] {
        let (status, body, _) = call(&state, "POST", "/accounts", Some(&owner), Some(&payload)).await;
        assert_eq!((status, error(&body).as_str()), (expected, code));
    }
    println!("PASS accounts: only the installation's first account creates one, with sign-up off and no session switch; space owners and anonymous callers refused");

    let (_, body, _) = call(&state, "POST", "/workspaces", Some(&owner), Some(r#"{"name":"Members"}"#)).await;
    let ws = json_field(&body, "id");
    let members = format!("/workspaces/{ws}/members");
    let add = |email: &str, role: &str| format!(r#"{{"email":"{email}","role":"{role}"}}"#);
    let role = |role: &str| format!(r#"{{"role":"{role}"}}"#);
    let (status, body, _) = call(&state, "POST", &members, Some(&owner), Some(&add(" M-Editor@live.test", "editor"))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!((json_field(&body, "user_id"), json_field(&body, "email"), json_field(&body, "role")),
        (editor_id.clone(), "m-editor@live.test".into(), "editor".into()));
    let (status, _, _) = call(&state, "POST", &members, Some(&owner), Some(&add("m-viewer@live.test", "viewer"))).await;
    assert_eq!(status, StatusCode::CREATED);
    for (payload, expected, code) in [
        (add("m-editor@live.test", "viewer"), StatusCode::CONFLICT, "already_member"),
        (add("nobody@live.test", "viewer"), StatusCode::NOT_FOUND, "account_not_found"),
        (add("m-outsider@live.test", "admin"), StatusCode::UNPROCESSABLE_ENTITY, "invalid_role"),
    ] {
        let (status, body, _) = call(&state, "POST", &members, Some(&owner), Some(&payload)).await;
        assert_eq!((status, error(&body).as_str()), (expected, code));
    }

    // Members who are not owners get 403; people outside the space get the
    // same 404 as for a space that does not exist.
    for (who, cookie, expected, code) in [
        ("editor", &editor, StatusCode::FORBIDDEN, "owner_required"),
        ("viewer", &viewer, StatusCode::FORBIDDEN, "owner_required"),
        ("another space's owner", &outsider, StatusCode::NOT_FOUND, "not_found"),
    ] {
        for (method, uri, payload) in [
            ("POST", members.clone(), Some(add("m-outsider@live.test", "owner"))),
            ("PATCH", format!("{members}/{viewer_id}"), Some(role("owner"))),
            ("PATCH", format!("{members}/{editor_id}"), Some(role("owner"))),
            ("DELETE", format!("{members}/{owner_id}"), None),
            ("DELETE", format!("{members}/{viewer_id}"), None),
        ] {
            let (status, body, _) = call(&state, method, &uri, Some(cookie), payload.as_deref()).await;
            assert_eq!((status, error(&body).as_str()), (expected, code), "{who} {method} {uri}");
        }
    }
    for uri in [format!("{members}/{outsider_id}"), format!("{members}/not-a-uuid")] {
        let (status, _, _) = call(&state, "PATCH", &uri, Some(&owner), Some(&role("viewer"))).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "the target must be a member of this space");
        let (status, _, _) = call(&state, "DELETE", &uri, Some(&owner), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    println!("PASS members: the owner adds an existing account with a role; editors, viewers and another space's owner cannot add, change or remove");

    for (method, payload) in [("PATCH", Some(role("editor"))), ("DELETE", None)] {
        let (status, body, _) = call(&state, method, &format!("{members}/{owner_id}"), Some(&owner), payload.as_deref()).await;
        assert_eq!((status, error(&body).as_str()), (StatusCode::CONFLICT, "last_owner"), "{method}");
    }
    println!("PASS last owner: cannot be demoted or removed");

    // Pairing approvals: each role up to its cap and not above it.
    let decide = |workspace: &str, scope: &str| format!(r#"{{"decision":"approved","workspace_id":"{workspace}","scope":"{scope}"}}"#);
    let files = format!("/agent/workspaces/{ws}/files");
    let new_file = |n: u32| Some(format!(r#"{{"request_id":"{}","name":"m{n}.md","content":"x"}}"#, request_uuid(n)));
    let (viewer_key, code) = start_test_pairing(&state, 901).await;
    let approve = format!("/pairing/{code}/decision");
    for scope in ["files:write", "review:accept", "grand"] {
        let (status, body, _) = call(&state, "POST", &approve, Some(&viewer), Some(&decide(&ws, scope))).await;
        assert_eq!((status, error(&body).as_str()), (StatusCode::FORBIDDEN, "scope_above_role"), "viewer {scope}");
    }
    let (status, body, _) = call(&state, "POST", &approve, Some(&viewer), Some(&format!(r#"{{"decision":"approved","workspace_id":"{ws}"}}"#))).await;
    assert_eq!((status, error(&body).as_str()), (StatusCode::FORBIDDEN, "scope_above_role"), "the default scope is not lowered silently");
    let (status, body, _) = call(&state, "POST", &approve, Some(&outsider), Some(&decide(&ws, "workspace:read"))).await;
    assert_eq!((status, error(&body).as_str()), (StatusCode::FORBIDDEN, "member_required"), "another space's member");
    let (status, body, _) = call(&state, "POST", &approve, Some(&viewer), Some(&decide(&other_ws, "files:read"))).await;
    assert_eq!((status, error(&body).as_str()), (StatusCode::FORBIDDEN, "member_required"), "into a space they do not belong to");
    let (status, body, _) = call(&state, "POST", &approve, Some(&viewer), Some(&decide(&ws, "files:read"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = agent_send(&state, "GET", &files, &viewer_key, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = agent_send(&state, "POST", &files, &viewer_key, new_file(911)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a viewer's key is read-only");

    let (editor_key, code) = start_test_pairing(&state, 902).await;
    let approve = format!("/pairing/{code}/decision");
    for scope in ["review:accept", "grand"] {
        let (status, body, _) = call(&state, "POST", &approve, Some(&editor), Some(&decide(&ws, scope))).await;
        assert_eq!((status, error(&body).as_str()), (StatusCode::FORBIDDEN, "scope_above_role"), "editor {scope}");
    }
    let (status, body, _) = call(&state, "POST", &approve, Some(&editor), Some(&decide(&ws, "files:write"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = agent_send(&state, "POST", &files, &editor_key, new_file(912)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, _) = agent_send(&state, "GET", &format!("/agent/workspaces/{other_ws}/files"), &editor_key, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "the key works in its own space only");

    let (grand_key, code) = start_test_pairing(&state, 903).await;
    let (status, body, _) = call(&state, "POST", &format!("/pairing/{code}/decision"), Some(&owner), Some(&decide(&ws, "grand"))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let direct = format!(r#"{{"request_id":"{}","name":"Direct","scope":"files:read"}}"#, request_uuid(904));
    let (status, _, _) = call(&state, "POST", &format!("/workspaces/{ws}/agents"), Some(&editor), Some(&direct)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "issuing a key directly stays owner-only");
    for (method, uri) in [("POST", members.clone()), ("DELETE", format!("{members}/{viewer_id}")), ("POST", "/accounts".into())] {
        let (status, _) = agent_call(&state, method, &uri, &grand_key).await;
        assert!(matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::UNSUPPORTED_MEDIA_TYPE), "{method} {uri}: {status}");
    }
    let mut tx = db.begin().await.unwrap();
    let context: Option<String> = sqlx::query_scalar("SELECT app.begin_agent_request($1::uuid, $2, 'grand')::text")
        .bind(&ws).bind(crate::auth::token_hash(&grand_key)).fetch_one(&mut *tx).await.unwrap();
    assert!(context.is_some());
    let refused = sqlx::query("SELECT app.remove_member($1::uuid, $2::uuid)").bind(&ws).bind(&viewer_id).execute(&mut *tx).await.unwrap_err();
    assert_eq!(refused.as_database_error().unwrap().code().as_deref(), Some("42501"), "the strongest assistant key cannot change members");
    tx.rollback().await.unwrap();
    println!("PASS pairing: a viewer approves read-only keys, an editor up to files:write, the owner any; nobody into a space they are not in; direct issue stays owner-only");

    // The role is checked on every use, not only when the key was issued.
    let mut tx = admin.begin().await.unwrap();
    sqlx::query("SET LOCAL session_replication_role = replica").execute(&mut *tx).await.unwrap();
    sqlx::query("UPDATE memberships SET role = 'viewer' WHERE workspace_id = $1::uuid AND user_id = $2::uuid")
        .bind(&ws).bind(&editor_id).execute(&mut *tx).await.unwrap();
    tx.commit().await.unwrap();
    let (status, _) = agent_send(&state, "GET", &files, &editor_key, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "a files:write key is dead while its issuer is a viewer, even without the trigger");
    let (_, listing, _) = call(&state, "GET", &format!("/workspaces/{ws}/agents"), Some(&owner), None).await;
    assert_eq!(listing.matches("issuer_unavailable").count(), 1, "{listing}");
    let (status, _, _) = call(&state, "PATCH", &format!("{members}/{editor_id}"), Some(&owner), Some(&role("editor"))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = agent_send(&state, "GET", &files, &editor_key, None).await;
    assert_eq!(status, StatusCode::OK);

    // Demotion revokes for good.
    let (status, body, _) = call(&state, "PATCH", &format!("{members}/{editor_id}"), Some(&owner), Some(&role("viewer"))).await;
    assert_eq!((status, json_field(&body, "role").as_str()), (StatusCode::OK, "viewer"));
    let (_, _, _) = call(&state, "PATCH", &format!("{members}/{editor_id}"), Some(&owner), Some(&role("editor"))).await;
    let (status, _) = agent_send(&state, "GET", &files, &editor_key, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "a later promotion does not revive the key");

    // A promotion keeps the person's keys at the scope they have.
    let (status, _, _) = call(&state, "PATCH", &format!("{members}/{viewer_id}"), Some(&owner), Some(&role("editor"))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = agent_send(&state, "GET", &files, &viewer_key, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = agent_send(&state, "POST", &files, &viewer_key, new_file(913)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Removal revokes that person's keys in this space and nobody else's.
    let (elsewhere_key, code) = start_test_pairing(&state, 905).await;
    let (status, _, _) = call(&state, "POST", &format!("/workspaces/{other_ws}/members"), Some(&outsider), Some(&add("m-viewer@live.test", "viewer"))).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _, _) = call(&state, "POST", &format!("/pairing/{code}/decision"), Some(&viewer), Some(&decide(&other_ws, "files:read"))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(&state, "DELETE", &format!("{members}/{viewer_id}"), Some(&owner), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = agent_send(&state, "GET", &files, &viewer_key, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "the removed member's key is revoked");
    let (status, _, _) = call(&state, "GET", &format!("/workspaces/{ws}"), Some(&viewer), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the removed member no longer sees the space");
    let (status, _) = agent_send(&state, "GET", &format!("/agent/workspaces/{other_ws}/files"), &elsewhere_key, None).await;
    assert_eq!(status, StatusCode::OK, "their key in another space still works");
    let (status, _) = agent_send(&state, "GET", &files, &grand_key, None).await;
    assert_eq!(status, StatusCode::OK, "other people's keys still work");
    let (status, _, _) = call(&state, "POST", &members, Some(&owner), Some(&add("m-viewer@live.test", "owner"))).await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = agent_send(&state, "GET", &files, &viewer_key, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "rejoining does not revive the key");
    println!("PASS keys: capped by the issuer's current role on every use; revoked for good by demotion or removal, in that space only");

    // Two owners removing each other at the same moment leave exactly one.
    let (remove_viewer, remove_owner) = (format!("{members}/{viewer_id}"), format!("{members}/{owner_id}"));
    let (a, b) = tokio::join!(
        call(&state, "DELETE", &remove_viewer, Some(&owner), None),
        call(&state, "DELETE", &remove_owner, Some(&viewer), None),
    );
    let mut results = [a.0, b.0];
    results.sort();
    assert_eq!(results[0], StatusCode::NO_CONTENT);
    assert!(matches!(results[1], StatusCode::FORBIDDEN | StatusCode::NOT_FOUND), "{results:?}");
    let owners: i64 = sqlx::query_scalar("SELECT count(*) FROM memberships WHERE workspace_id = $1::uuid AND role = 'owner'")
        .bind(&ws).fetch_one(&admin).await.unwrap();
    assert_eq!(owners, 1);
    println!("PASS two owners removing each other at once leave exactly one owner");
    db.close().await;
    admin.close().await;
}
