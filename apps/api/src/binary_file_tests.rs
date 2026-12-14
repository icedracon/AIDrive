async fn raw_send(
    state: &AppState,
    method: &str,
    uri: &str,
    auth: (&str, &str),
    body: Vec<u8>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/octet-stream")
        .header("content-length", body.len());
    if auth.0 == "cookie" {
        builder = builder.header("cookie", auth.1).header("sec-fetch-site", "same-origin");
    } else if !auth.1.is_empty() {
        builder = builder.header("authorization", format!("Bearer {}", auth.1));
    }
    let response = app(state.clone())
        .oneshot(builder.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, headers, bytes.to_vec())
}

fn json(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes).unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(bytes)))
}

fn binary_request(n: u32) -> String {
    format!("66000000-0000-4000-8000-{n:012}")
}

#[tokio::test]
#[ignore = "scripts/api-check.sh supplies a private PostgreSQL instance"]
async fn binary_files_flow_against_live_database() {
    let db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&std::env::var("AIDRIVE_LIVE_TEST_URL").unwrap())
        .await
        .unwrap();
    let state = AppState {
        db: Some(db.clone()),
        web_origin: "http://localhost:3000".into(),
        allow_signup: true,
    };
    let creds = r#"{"email":"blob-owner@live.test","password":"correct horse battery staple"}"#;
    let (status, body, cookie) = call(&state, "POST", "/auth/register", None, Some(creds)).await;
    assert_eq!(status, StatusCode::CREATED);
    let owner = json_field(&body, "id");
    let cookie = cookie.unwrap();
    let (_, body, _) = call(&state, "POST", "/workspaces", Some(&cookie), Some(r#"{"name":"Blobs"}"#)).await;
    let ws = json_field(&body, "id");
    let mut tokens = Vec::new();
    for (n, scope) in [(1, "files:read"), (2, "files:write")] {
        let payload = format!(r#"{{"request_id":"{}","name":"blob agent {n}","scope":"{scope}"}}"#, binary_request(n));
        let (status, body, _) = call(&state, "POST", &format!("/workspaces/{ws}/agents"), Some(&cookie), Some(&payload)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let body: serde_json::Value = serde_json::from_str(&body).unwrap();
        tokens.push(body["token"].as_str().unwrap().to_owned());
    }
    let (reader, writer) = (tokens[0].as_str(), tokens[1].as_str());
    let files = format!("/workspaces/{ws}/files");
    let agent_files = format!("/agent/workspaces/{ws}/files");

    let pdf: Vec<u8> = b"%PDF-1.7\n\x00\xff\xfe<script>alert(1)</script>".to_vec();
    let upload = |n: u32, name: &str| format!("{files}/upload?name={name}&request_id={}", binary_request(n));
    let (status, _, body) = raw_send(&state, "POST", &upload(10, "contract%20v1.pdf"), ("cookie", &cookie), pdf.clone()).await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
    let v1 = json(&body);
    assert_eq!(v1["name"], "contract v1.pdf");
    assert_eq!(v1["kind"], "binary");
    assert_eq!(v1["content_type"], "application/pdf");
    assert_eq!(v1["byte_size"], pdf.len());
    assert!(v1["content"].is_null());
    assert_eq!(v1["actor_id"], owner.as_str());
    let file = v1["file_id"].as_str().unwrap().to_owned();
    let first = v1["version_id"].as_str().unwrap().to_owned();
    let (status, _, again) = raw_send(&state, "POST", &upload(10, "contract%20v1.pdf"), ("cookie", &cookie), pdf.clone()).await;
    assert_eq!((status, json(&again)["version_id"].clone()), (StatusCode::CREATED, v1["version_id"].clone()));
    println!("PASS B-API01 raw upload stores a PDF with type, size and owner; a retry returns the same version");

    let (status, headers, bytes) = raw_send(&state, "GET", &format!("{files}/{file}/versions/{first}/download"), ("cookie", &cookie), vec![]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, pdf);
    assert_eq!(headers["content-type"], "application/octet-stream");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(headers["content-security-policy"], "sandbox");
    assert!(headers["content-disposition"].to_str().unwrap().starts_with("attachment;"));
    println!("PASS B-API02 download returns the exact bytes as an attachment that browsers never render");

    let replace = |n: u32, base: &str| format!("{agent_files}/{file}/content?base_version_id={base}&request_id={}", binary_request(n));
    let (status, _, body) = raw_send(&state, "PUT", &replace(11, &first), ("bearer", reader), vec![1, 2, 3]).await;
    assert_eq!((status, json(&body)["error"].clone()), (StatusCode::FORBIDDEN, "insufficient_scope".into()));
    let (status, _, body) = raw_send(&state, "PUT", &replace(12, &first), ("bearer", ""), vec![1, 2, 3]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{}", String::from_utf8_lossy(&body));
    let (status, _, body) = raw_send(&state, "PUT", &replace(13, &first), ("bearer", writer), vec![1, 2, 3]).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let v2 = json(&body);
    assert_eq!((v2["revision"].as_i64(), v2["agent_id"].as_str(), v2["byte_size"].as_i64()), (Some(2), Some(binary_request(2).as_str()), Some(3)));
    let (status, _, body) = raw_send(&state, "PUT", &replace(14, &first), ("bearer", writer), vec![9]).await;
    assert_eq!((status, json(&body)["error"].clone()), (StatusCode::CONFLICT, "version_conflict".into()));
    let (status, _, bytes) = raw_send(&state, "GET", &format!("{agent_files}/{file}/versions/{}/download", v2["version_id"].as_str().unwrap()), ("bearer", reader), vec![]).await;
    assert_eq!((status, bytes), (StatusCode::OK, vec![1, 2, 3]));
    println!("PASS B-API03 agents upload new versions with attribution, stale bases conflict, readers download but cannot write, no token is refused");

    let restore = serde_json::json!({"request_id": binary_request(15), "base_version_id": v2["version_id"], "source_version_id": first}).to_string();
    let (status, body, _) = call(&state, "POST", &format!("{files}/{file}/restore"), Some(&cookie), Some(&restore)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v3: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!((v3["revision"].as_i64(), v3["sha256"].clone(), v3["byte_size"].as_u64()), (Some(3), v1["sha256"].clone(), Some(pdf.len() as u64)));
    let (_, body, _) = call(&state, "GET", &format!("{files}/{file}/versions"), Some(&cookie), None).await;
    let history: serde_json::Value = serde_json::from_str(&body).unwrap();
    let sizes: Vec<_> = history["versions"].as_array().unwrap().iter().map(|v| v["byte_size"].as_u64().unwrap()).collect();
    assert_eq!(sizes, vec![pdf.len() as u64, 3, pdf.len() as u64]);
    let (_, body, _) = call(&state, "GET", &files, Some(&cookie), None).await;
    let listed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(listed["files"][0]["kind"], "binary");
    assert_eq!(listed["files"][0]["content_type"], "application/pdf");
    assert_eq!(listed["max_file_bytes"], 25 * 1024 * 1024);
    println!("PASS B-API04 restore brings back the PDF; history and list show kind, type and size per version");

    assert_eq!((v2["agent_name"].as_str(), v2["actor_email"].as_str()), (Some("blob agent 2"), Some("blob-owner@live.test")));
    let authors: Vec<_> = history["versions"].as_array().unwrap().iter().map(|v| (v["actor_email"].as_str(), v["agent_name"].as_str())).collect();
    assert_eq!(authors, vec![(Some("blob-owner@live.test"), None), (Some("blob-owner@live.test"), Some("blob agent 2")), (Some("blob-owner@live.test"), None)]);
    let head = &listed["files"][0];
    assert_eq!((head["actor_email"].as_str(), head["agent_name"].as_str(), head["agent_id"].as_str()), (Some("blob-owner@live.test"), None, None));
    assert_eq!((head["updated_at"].clone(), head["actor_id"].clone()), (v3["created_at"].clone(), owner.as_str().into()));
    let (status, _, body) = raw_send(&state, "GET", &format!("{agent_files}/{file}/versions"), ("bearer", reader), vec![]).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(json(&body)["versions"][1]["agent_name"], "blob agent 2");
    println!("PASS B-API06 list, version and history name the person (email) and the assistant key, for people and agents; the list says when the head was saved");

    let (status, _, body) = raw_send(&state, "POST", &upload(16, "notes.md"), ("cookie", &cookie), vec![0xff, 0xfe]).await;
    assert_eq!((status, json(&body)["error"].clone()), (StatusCode::UNPROCESSABLE_ENTITY, "invalid_text".into()));
    let (status, _, body) = raw_send(&state, "POST", &upload(17, "notes.md"), ("cookie", &cookie), "Բարեւ".as_bytes().to_vec()).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!((json(&body)["kind"].clone(), json(&body)["content"].clone()), ("text".into(), "Բարեւ".into()));
    let (status, _, body) = raw_send(&state, "POST", &upload(18, "x%2Fy.pdf"), ("cookie", &cookie), vec![1]).await;
    assert_eq!((status, json(&body)["error"].clone()), (StatusCode::UNPROCESSABLE_ENTITY, "invalid_filename".into()));
    let big = vec![0u8; 25 * 1024 * 1024 + 1];
    let (status, _, body) = raw_send(&state, "POST", &upload(19, "huge.zip"), ("cookie", &cookie), big).await;
    assert_eq!((status, json(&body)["error"].clone()), (StatusCode::PAYLOAD_TOO_LARGE, "file_too_large".into()));
    let exact = vec![7u8; 25 * 1024 * 1024];
    let (status, _, body) = raw_send(&state, "POST", &upload(20, "exact.zip"), ("cookie", &cookie), exact).await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
    println!("PASS B-API05 .md uploads must be UTF-8 text, names cannot hold slashes, 25 MiB is the default limit");

    let png = include_bytes!("../testdata/tiny.png").to_vec();
    let posted = |n: u32, name: &str, bytes: Vec<u8>| {
        let (state, cookie, url) = (state.clone(), cookie.clone(), upload(n, name));
        async move {
            let (status, _, body) = raw_send(&state, "POST", &url, ("cookie", &cookie), bytes).await;
            assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
            let v = json(&body);
            (v["file_id"].as_str().unwrap().to_owned(), v["version_id"].as_str().unwrap().to_owned())
        }
    };
    let preview = |ws: &str, f: &str, v: &str| format!("/workspaces/{ws}/files/{f}/versions/{v}/preview");
    let (img, img_v) = posted(21, "logo%20%22one%22.png", png.clone()).await;
    let (status, headers, bytes) = raw_send(&state, "GET", &preview(&ws, &img, &img_v), ("cookie", &cookie), vec![]).await;
    assert_eq!((status, bytes), (StatusCode::OK, png.clone()));
    assert_eq!(headers["content-type"], "image/png");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert_eq!(headers["content-security-policy"], "default-src 'none'; sandbox");
    assert_eq!(headers["cache-control"], "private, no-store");
    assert_eq!(headers["content-disposition"], "inline; filename=\"logo _one_.png\"");
    let (_, headers, _) = raw_send(&state, "GET", &format!("{files}/{img}/versions/{img_v}/download"), ("cookie", &cookie), vec![]).await;
    assert_eq!((headers["content-type"].to_str().unwrap(), headers["cache-control"].to_str().unwrap()), ("application/octet-stream", "no-store"));
    for (n, name, bytes, kind) in [
        (30, "photo.jpeg", include_bytes!("../testdata/tiny.jpg").to_vec(), "image/jpeg"),
        (31, "banner.webp", include_bytes!("../testdata/tiny.webp").to_vec(), "image/webp"),
        (32, "photo-without-extension", include_bytes!("../testdata/tiny.jpg").to_vec(), "image/jpeg"),
    ] {
        let (f, v) = posted(n, name, bytes.clone()).await;
        let (status, headers, body) = raw_send(&state, "GET", &preview(&ws, &f, &v), ("cookie", &cookie), vec![]).await;
        assert_eq!((status, headers["content-type"].to_str().unwrap(), body), (StatusCode::OK, kind, bytes), "{name}");
    }
    println!("PASS B-API07 real PNG, JPEG and WebP images preview inline as their own image type, in a sandbox, private and unsniffable; downloads stay octet-stream attachments");

    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"/>"#.to_vec();
    let refused = [
        ("disguised.png", svg),
        ("disguised.jpg", pdf.clone()),
        ("cut.png", png[..png.len() - 4].to_vec()),
        ("empty.png", vec![]),
        ("drawing.svg", br#"<svg xmlns="http://www.w3.org/2000/svg"/>"#.to_vec()),
    ];
    for (n, (name, bytes)) in (22u32..).zip(refused) {
        let (f, v) = posted(n, name, bytes).await;
        let (status, headers, body) = raw_send(&state, "GET", &preview(&ws, &f, &v), ("cookie", &cookie), vec![]).await;
        assert_eq!((status, json(&body)["error"].clone()), (StatusCode::UNSUPPORTED_MEDIA_TYPE, "preview_unavailable".into()), "{name}");
        assert_ne!(headers["content-type"], "image/svg+xml");
    }
    let (status, _, body) = raw_send(&state, "GET", &preview(&ws, &file, &first), ("cookie", &cookie), vec![]).await;
    assert_eq!((status, json(&body)["error"].clone()), (StatusCode::UNSUPPORTED_MEDIA_TYPE, "preview_unavailable".into()));
    println!("PASS B-API08 SVG, a script disguised as .png, a PDF named .jpg, a truncated PNG, an empty file and a real PDF are never previewed");

    let other = r#"{"email":"blob-other@live.test","password":"correct horse battery staple"}"#;
    let (status, _, other_cookie) = call(&state, "POST", "/auth/register", None, Some(other)).await;
    assert_eq!(status, StatusCode::CREATED);
    let other_cookie = other_cookie.unwrap();
    let (_, body, _) = call(&state, "POST", "/workspaces", Some(&other_cookie), Some(r#"{"name":"Elsewhere"}"#)).await;
    let other_ws = json_field(&body, "id");
    let (status, _, _) = raw_send(&state, "GET", &preview(&ws, &img, &img_v), ("cookie", &other_cookie), vec![]).await;
    assert!(matches!(status, StatusCode::NOT_FOUND | StatusCode::FORBIDDEN), "outsider got {status}");
    let (status, _, _) = raw_send(&state, "GET", &preview(&other_ws, &img, &img_v), ("cookie", &other_cookie), vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = raw_send(&state, "GET", &preview(&ws, &img, &img_v), ("bearer", ""), vec![]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    println!("PASS B-API09 a preview is refused outside its space: to another account, through another space's path, and without a session");

    // A viewer reads everything but writes nothing, and write access is
    // checked before an upload body is read (files.rs preflight).
    let viewer_creds = r#"{"email":"blob-viewer@live.test","password":"correct horse battery staple"}"#;
    let (status, _, viewer) = call(&state, "POST", "/auth/register", None, Some(viewer_creds)).await;
    assert_eq!(status, StatusCode::CREATED);
    let viewer = viewer.unwrap();
    let add_viewer = r#"{"email":"blob-viewer@live.test","role":"viewer"}"#;
    let (status, body, _) = call(&state, "POST", &format!("/workspaces/{ws}/members"), Some(&cookie), Some(add_viewer)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    for url in [
        files.clone(),
        format!("{files}/{img}/versions"),
        format!("{files}/{img}/versions/{img_v}/download"),
        preview(&ws, &img, &img_v),
    ] {
        let (status, _, _) = raw_send(&state, "GET", &url, ("cookie", &viewer), vec![]).await;
        assert_eq!(status, StatusCode::OK, "viewer GET {url}");
    }
    let img_put = |n: u32, base: &str| format!("{files}/{img}/content?base_version_id={base}&request_id={}", binary_request(n));
    for (method, url) in [("POST", upload(40, "viewer.pdf")), ("PUT", img_put(41, &img_v))] {
        let (status, _, body) = raw_send(&state, method, &url, ("cookie", &viewer), vec![1, 2, 3]).await;
        assert_eq!((status, json(&body)["error"].clone()), (StatusCode::FORBIDDEN, "read_only".into()), "viewer {method}");
    }
    let restore_img = serde_json::json!({"request_id": binary_request(42), "base_version_id": img_v, "source_version_id": img_v}).to_string();
    let (status, body, _) = call(&state, "POST", &format!("{files}/{img}/restore"), Some(&viewer), Some(&restore_img)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let oversized = vec![0u8; 25 * 1024 * 1024 + 1];
    let (status, _, body) = raw_send(&state, "POST", &upload(43, "big.zip"), ("cookie", &viewer), oversized.clone()).await;
    assert_eq!((status, json(&body)["error"].clone()), (StatusCode::FORBIDDEN, "read_only".into()), "viewer is refused before the body counts");
    let (status, _, _) = raw_send(&state, "POST", &upload(44, "big.zip"), ("cookie", &other_cookie), oversized).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a non-member is refused before the body counts");
    println!("PASS B-API10 a viewer lists, downloads and previews but cannot upload, replace or restore; access is refused before an oversized body is read");

    // Downloads, new versions and restores stay inside their space.
    let other_files = format!("/workspaces/{other_ws}/files");
    for (who, url) in [
        (&other_cookie, format!("{files}/{file}/versions/{first}/download")),
        (&cookie, format!("{other_files}/{file}/versions/{first}/download")),
        (&cookie, format!("{other_files}/{img}/versions/{img_v}/preview")),
    ] {
        let (status, _, _) = raw_send(&state, "GET", &url, ("cookie", who), vec![]).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "GET {url}");
    }
    let foreign_put = format!("{other_files}/{img}/content?base_version_id={img_v}&request_id={}", binary_request(45));
    let (status, _, _) = raw_send(&state, "PUT", &foreign_put, ("cookie", &other_cookie), vec![9]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "another space's path cannot reach this file");
    let (status, _, _) = raw_send(&state, "PUT", &img_put(46, &img_v), ("cookie", &other_cookie), vec![9]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a non-member cannot add a version");
    let (status, body, _) = call(&state, "POST", &format!("{other_files}/{img}/restore"), Some(&other_cookie), Some(&restore_img)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    println!("PASS B-API11 downloads, previews, new versions and restores are refused to non-members and through another space's path");

    // Without Content-Length the limit still holds while the body is read.
    let response = app(state.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(upload(47, "unsized.zip"))
                .header("cookie", &cookie)
                .header("sec-fetch-site", "same-origin")
                .header("content-type", "application/octet-stream")
                .body(Body::from(vec![1u8; 25 * 1024 * 1024 + 1]))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!((status, json(&bytes)["error"].clone()), (StatusCode::PAYLOAD_TOO_LARGE, "file_too_large".into()));
    let (status, _, body) = raw_send(&state, "POST", &format!("{files}/upload?name=x.pdf&request_id=nope"), ("cookie", &cookie), vec![1]).await;
    assert_eq!((status, json(&body)["error"].clone()), (StatusCode::UNPROCESSABLE_ENTITY, "invalid_request_id".into()));
    let (status, _, _) = raw_send(&state, "POST", &format!("{files}/upload?request_id={}", binary_request(48)), ("cookie", &cookie), vec![1]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a missing name is refused");
    println!("PASS B-API12 a body over the limit without Content-Length is refused; a bad request ID or a missing name is refused");

    // Retrying a new version is safe; reusing its request ID for other bytes is not.
    let jpeg = include_bytes!("../testdata/tiny.jpg").to_vec();
    let (status, _, body) = raw_send(&state, "PUT", &img_put(49, &img_v), ("cookie", &cookie), jpeg.clone()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let img_v2 = json(&body)["version_id"].as_str().unwrap().to_owned();
    let (status, _, body) = raw_send(&state, "PUT", &img_put(49, &img_v), ("cookie", &cookie), jpeg.clone()).await;
    assert_eq!((status, json(&body)["version_id"].as_str()), (StatusCode::OK, Some(img_v2.as_str())));
    let (status, _, body) = raw_send(&state, "PUT", &img_put(49, &img_v), ("cookie", &cookie), png.clone()).await;
    assert_eq!((status, json(&body)["error"].clone()), (StatusCode::CONFLICT, "request_conflict".into()));
    let (status, _, body) = raw_send(&state, "GET", &format!("{files}/{img}/versions"), ("cookie", &cookie), vec![]).await;
    assert_eq!((status, json(&body)["versions"].as_array().map(Vec::len)), (StatusCode::OK, Some(2)));
    println!("PASS B-API13 retrying a new version returns the same version; the same request ID with other bytes is refused and adds nothing");

    // Text stays text and binary stays binary, whichever route writes.
    let (plan, plan_v) = posted(50, "plan.md", b"first".to_vec()).await;
    let plan_put = |n: u32, base: &str| format!("{files}/{plan}/content?base_version_id={base}&request_id={}", binary_request(n));
    let (status, _, body) = raw_send(&state, "PUT", &plan_put(51, &plan_v), ("cookie", &cookie), vec![0xff, 0xfe]).await;
    assert_eq!((status, json(&body)["error"].clone()), (StatusCode::UNPROCESSABLE_ENTITY, "invalid_text".into()));
    let (status, _, body) = raw_send(&state, "PUT", &plan_put(52, &plan_v), ("cookie", &cookie), "second".as_bytes().to_vec()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((json(&body)["kind"].clone(), json(&body)["content"].clone(), json(&body)["revision"].clone()), ("text".into(), "second".into(), 2.into()));
    let edit = serde_json::json!({"request_id": binary_request(53), "base_version_id": img_v2, "content": "not an image"}).to_string();
    let (status, body, _) = call(&state, "PUT", &format!("{files}/{img}"), Some(&cookie), Some(&edit)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, _, body) = raw_send(&state, "GET", &preview(&ws, &plan, &plan_v), ("cookie", &cookie), vec![]).await;
    assert_eq!((status, json(&body)["error"].clone()), (StatusCode::UNSUPPORTED_MEDIA_TYPE, "preview_unavailable".into()));
    let (status, _, _) = raw_send(&state, "GET", &format!("{agent_files}/{img}/versions/{img_v}/preview"), ("bearer", reader), vec![]).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "assistants have no preview route");
    println!("PASS B-API14 raw new versions of a text file must be UTF-8 and stay text; a binary file refuses a text edit; text files and assistants get no preview");

    // Non-ASCII names: an ASCII fallback plus the exact UTF-8 name.
    let (report, report_v) = posted(54, "%D0%BE%D1%82%D1%87%D1%91%D1%82%20Q4.pdf", pdf.clone()).await;
    let (_, headers, _) = raw_send(&state, "GET", &format!("{files}/{report}/versions/{report_v}/download"), ("cookie", &cookie), vec![]).await;
    assert_eq!(
        headers["content-disposition"],
        "attachment; filename=\"_____ Q4.pdf\"; filename*=UTF-8''%D0%BE%D1%82%D1%87%D1%91%D1%82%20Q4.pdf"
    );
    assert_eq!(headers["content-security-policy"], "sandbox");
    println!("PASS B-API15 a download names a non-ASCII file with an ASCII fallback and its exact UTF-8 name");

    // History pages hold 50 versions, newest first.
    let (paged, mut head) = posted(55, "paged.bin", vec![0]).await;
    for n in 1..52u32 {
        let url = format!("{files}/{paged}/content?base_version_id={head}&request_id={}", binary_request(100 + n));
        let (status, _, body) = raw_send(&state, "PUT", &url, ("cookie", &cookie), vec![n as u8]).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        head = json(&body)["version_id"].as_str().unwrap().to_owned();
    }
    let (_, _, body) = raw_send(&state, "GET", &format!("{files}/{paged}/versions"), ("cookie", &cookie), vec![]).await;
    let page = json(&body);
    let revisions: Vec<i64> = page["versions"].as_array().unwrap().iter().map(|v| v["revision"].as_i64().unwrap()).collect();
    assert_eq!((revisions.len(), revisions[0], revisions[49], page["next_before"].as_i64()), (50, 52, 3, Some(3)));
    let (_, _, body) = raw_send(&state, "GET", &format!("{files}/{paged}/versions?before=3"), ("cookie", &cookie), vec![]).await;
    let rest = json(&body);
    let revisions: Vec<i64> = rest["versions"].as_array().unwrap().iter().map(|v| v["revision"].as_i64().unwrap()).collect();
    assert_eq!((revisions, rest["next_before"].clone()), (vec![2, 1], serde_json::Value::Null));
    println!("PASS B-API16 version history pages hold 50 versions, newest first, and before= reaches the oldest");

    // A revoked key reads nothing.
    let (status, body, _) = call(&state, "DELETE", &format!("/workspaces/{ws}/agents/{}", binary_request(2)), Some(&cookie), None).await;
    assert!(status.is_success(), "{status} {body}");
    let (status, _, body) = raw_send(&state, "GET", &format!("{agent_files}/{file}/versions/{first}/download"), ("bearer", writer), vec![]).await;
    assert_eq!((status, json(&body)["error"].clone()), (StatusCode::UNAUTHORIZED, "invalid_agent_token".into()));
    let (status, _, _) = raw_send(&state, "POST", &format!("{agent_files}/upload?name=late.pdf&request_id={}", binary_request(56)), ("bearer", writer), vec![1]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    println!("PASS B-API17 a revoked assistant key can no longer download or upload");
}
