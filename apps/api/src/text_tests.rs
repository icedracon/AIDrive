fn text_request(n: u32) -> String {
    format!("67000000-0000-4000-8000-{n:012}")
}

async fn drain_text_jobs(db: &sqlx::PgPool) -> usize {
    let mut ran = 0;
    while crate::text::run_one(db).await.expect("text job runs") {
        ran += 1;
        assert!(ran < 50, "the queue should drain");
    }
    ran
}

// Needs the helper and PDFium: AIDRIVE_EXTRACT_BIN and AIDRIVE_PDFIUM_DLL
// (scripts/api-check.sh sets both).
#[tokio::test]
#[ignore = "scripts/api-check.sh supplies a private PostgreSQL instance and the extraction helper"]
async fn text_extraction_against_live_database() {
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
    let creds = |email: &str| format!(r#"{{"email":"{email}","password":"correct horse battery staple"}}"#);
    let (status, _, cookie) = call(&state, "POST", "/auth/register", None, Some(&creds("text-owner@live.test"))).await;
    assert_eq!(status, StatusCode::CREATED);
    let cookie = cookie.unwrap();
    let (_, body, _) = call(&state, "POST", "/workspaces", Some(&cookie), Some(r#"{"name":"Texts"}"#)).await;
    let ws = json_field(&body, "id");
    let files = format!("/workspaces/{ws}/files");
    let agent_files = format!("/agent/workspaces/{ws}/files");
    let mut tokens = Vec::new();
    for (n, scope) in [(1, "files:read"), (2, "files:write")] {
        let payload = format!(r#"{{"request_id":"{}","name":"text agent {n}","scope":"{scope}"}}"#, text_request(n));
        let (status, body, _) = call(&state, "POST", &format!("/workspaces/{ws}/agents"), Some(&cookie), Some(&payload)).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        tokens.push(serde_json::from_str::<serde_json::Value>(&body).unwrap()["token"].as_str().unwrap().to_owned());
    }
    let (reader, writer) = (tokens[0].clone(), tokens[1].clone());
    let upload = |n: u32, name: &str, bytes: Vec<u8>| {
        let (state, cookie, url) = (state.clone(), cookie.clone(), format!("{files}/upload?name={name}&request_id={}", text_request(n)));
        async move {
            let (status, _, body) = raw_send(&state, "POST", &url, ("cookie", &cookie), bytes).await;
            assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
            let v = json(&body);
            (v["file_id"].as_str().unwrap().to_owned(), v["version_id"].as_str().unwrap().to_owned())
        }
    };
    let get = |url: String, auth: (&'static str, String)| {
        let state = state.clone();
        async move {
            let (status, _, body) = raw_send(&state, "GET", &url, (auth.0, &auth.1), vec![]).await;
            (status, serde_json::from_slice::<serde_json::Value>(&body).unwrap_or(serde_json::Value::Null))
        }
    };
    let owner = || ("cookie", cookie.clone());

    let (report, report_v1) = upload(10, "report.pdf", include_bytes!("../../extract/tests/corpus/p1-report.pdf").to_vec()).await;
    let (sheet, sheet_v) = upload(11, "budget.xlsx", include_bytes!("../../extract/tests/corpus/x2-hidden.xlsx").to_vec()).await;
    let (locked, locked_v) = upload(12, "locked.xlsx", include_bytes!("../../extract/tests/corpus/x4-protected.xlsx").to_vec()).await;
    let (scan, scan_v) = upload(13, "scan.pdf", include_bytes!("../../extract/tests/corpus/p3-scan.pdf").to_vec()).await;
    let (logo, logo_v) = upload(14, "logo.png", include_bytes!("../testdata/tiny.png").to_vec()).await;
    let text_url = |f: &str, v: &str| format!("{files}/{f}/versions/{v}/text");
    let (status, before) = get(text_url(&report, &report_v1), owner()).await;
    assert_eq!((status, before["status"].as_str()), (StatusCode::OK, Some("queued")), "{before}");
    assert!(drain_text_jobs(&db).await >= 4);
    println!("PASS T-API01 a new PDF or XLSX version queues its text; the worker reads each one in the helper");

    let (status, page) = get(text_url(&report, &report_v1), owner()).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!((page["status"].as_str(), page["trust"].as_str()), (Some("done"), Some("untrusted_document")));
    let text = page["text"].as_str().unwrap();
    assert!(text.starts_with("[page 1]\n") && text.contains("ZEPHYRQUOTA") && text.contains("[page 2]"), "{text}");
    assert_eq!(page["coverage"]["pages_total"], 3);
    let (_, small) = get(format!("{}?limit=40", text_url(&report, &report_v1)), owner()).await;
    let next = small["next_offset"].as_u64().unwrap();
    assert!(small["text"].as_str().unwrap().len() <= 40);
    let (_, rest) = get(format!("{}?offset={next}&limit=32768", text_url(&report, &report_v1)), owner()).await;
    assert_eq!(format!("{}{}", small["text"].as_str().unwrap(), rest["text"].as_str().unwrap()), text, "windows join without gaps");
    assert!(rest["next_offset"].is_null());
    let (_, two) = get(format!("{}?page=2", text_url(&report, &report_v1)), owner()).await;
    let two = two["text"].as_str().unwrap();
    assert!(two.contains("MERIDIANFALCON") && !two.contains("ZEPHYRQUOTA"), "{two}");
    println!("PASS T-API02 text comes back in windows by byte offset, page by page, marked as untrusted document text");

    let (_, workbook) = get(text_url(&sheet, &sheet_v), owner()).await;
    assert_eq!(workbook["status"], "done", "{workbook}");
    assert!(workbook["text"].as_str().unwrap().contains("[sheet Public, rows 1-1]\nrow 1: A=Visible value PUBLICTOKEN"));
    assert!(!workbook["text"].as_str().unwrap().contains("HIDDENSECRET"));
    assert_eq!(workbook["coverage"]["hidden_sheets"], serde_json::json!(["Secret"]));
    let (_, password) = get(text_url(&locked, &locked_v), owner()).await;
    assert_eq!((password["status"].as_str(), password["text"].as_str()), (Some("password"), Some("")));
    let (_, empty) = get(text_url(&scan, &scan_v), owner()).await;
    assert_eq!(empty["status"], "empty", "{empty}");
    let (status, png) = get(text_url(&logo, &logo_v), owner()).await;
    assert_eq!((status, png["error"].as_str()), (StatusCode::UNSUPPORTED_MEDIA_TYPE, Some("text_unsupported")));
    println!("PASS T-API03 hidden sheets are left out and named; encrypted files say so; scans have no text; other files have no text route");

    let search = |q: &str| format!("{files}/search?q={q}");
    let (status, hits) = get(search("zephyrquota"), owner()).await;
    assert_eq!(status, StatusCode::OK, "{hits}");
    let first = &hits["hits"][0];
    assert_eq!((first["name"].as_str(), first["locator"].clone(), first["version_id"].as_str()), (Some("report.pdf"), serde_json::json!({"page": 1}), Some(report_v1.as_str())));
    assert!(first["snippet"].as_str().unwrap().contains("«ZEPHYRQUOTA»"), "{first}");
    let (_, hidden) = get(search("HIDDENSECRET"), owner()).await;
    assert_eq!(hidden["hits"].as_array().unwrap().len(), 0, "hidden sheets are not searchable");
    for bad in ["", "%20%20", &"q".repeat(201)] {
        let (status, _) = get(search(bad), owner()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}");
    }
    println!("PASS T-API04 search finds extracted text by page with a highlighted snippet; hidden sheets stay unsearchable; bad queries are refused");

    let long = include_bytes!("../../extract/tests/corpus/p4-long.pdf").to_vec();
    let put = format!("{files}/{report}/content?base_version_id={report_v1}&request_id={}", text_request(20));
    let (status, _, body) = raw_send(&state, "PUT", &put, ("cookie", &cookie), long).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let report_v2 = json(&body)["version_id"].as_str().unwrap().to_owned();
    assert_eq!(drain_text_jobs(&db).await, 1);
    let (_, old) = get(search("zephyrquota"), owner()).await;
    assert_eq!(old["hits"].as_array().unwrap().len(), 0, "search covers the current version only");
    let (_, now) = get(search("longpage30"), owner()).await;
    assert_eq!(now["hits"][0]["version_id"].as_str(), Some(report_v2.as_str()));
    let (_, v1_text) = get(text_url(&report, &report_v1), owner()).await;
    assert!(v1_text["text"].as_str().unwrap().contains("ZEPHYRQUOTA"), "an older version keeps its text");
    let restore = serde_json::json!({"request_id": text_request(21), "base_version_id": report_v2, "source_version_id": report_v1}).to_string();
    let (status, body, _) = call(&state, "POST", &format!("{files}/{report}/restore"), Some(&cookie), Some(&restore)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(drain_text_jobs(&db).await, 0, "restored bytes reuse the text extracted before");
    let (_, back) = get(search("zephyrquota"), owner()).await;
    assert_eq!(back["hits"].as_array().unwrap().len(), 1);
    println!("PASS T-API05 a new version is extracted and searched instead of the old one; a restore reuses the text it already had");

    let (status, body, viewer) = call(&state, "POST", "/auth/register", None, Some(&creds("text-viewer@live.test"))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let viewer = viewer.unwrap();
    let (status, body, _) = call(&state, "POST", &format!("/workspaces/{ws}/members"), Some(&cookie), Some(r#"{"email":"text-viewer@live.test","role":"viewer"}"#)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let (status, _) = get(text_url(&sheet, &sheet_v), ("cookie", viewer.clone())).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = get(search("publictoken"), ("cookie", viewer.clone())).await;
    assert_eq!(status, StatusCode::OK);
    let extract = |f: &str, v: &str| format!("{files}/{f}/versions/{v}/extract");
    let (status, _, _) = raw_send(&state, "POST", &extract(&sheet, &sheet_v), ("cookie", &viewer), vec![]).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "viewers do not queue work");
    let (status, _, body) = raw_send(&state, "POST", &extract(&sheet, &sheet_v), ("cookie", &cookie), vec![]).await;
    assert_eq!((status, json(&body)["status"].as_str()), (StatusCode::ACCEPTED, Some("done")), "a finished job is not redone");
    let (status, _, body) = raw_send(&state, "POST", &extract(&logo, &logo_v), ("cookie", &cookie), vec![]).await;
    assert_eq!((status, json(&body)["error"].as_str()), (StatusCode::UNSUPPORTED_MEDIA_TYPE, Some("text_unsupported")));
    println!("PASS T-API06 viewers read and search text but cannot queue extraction; Extract text keeps a finished job; other files are refused");

    let (status, _, _) = call(&state, "POST", "/auth/register", None, Some(&creds("text-outsider@live.test"))).await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, _, outsider) = call(&state, "POST", "/auth/login", None, Some(&creds("text-outsider@live.test"))).await;
    let outsider = outsider.unwrap();
    let (status, _) = get(text_url(&report, &report_v1), ("cookie", outsider.clone())).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = get(search("zephyrquota"), ("cookie", outsider.clone())).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, body, _) = call(&state, "POST", "/workspaces", Some(&outsider), Some(r#"{"name":"Elsewhere"}"#)).await;
    let other = json_field(&body, "id");
    let (status, foreign) = get(format!("/workspaces/{other}/files/search?q=zephyrquota"), ("cookie", outsider.clone())).await;
    assert_eq!((status, foreign["hits"].as_array().map(Vec::len)), (StatusCode::OK, Some(0)), "another space finds nothing of this one");
    let (status, _) = get(format!("/workspaces/{other}/files/{report}/versions/{report_v1}/text"), ("cookie", outsider)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    println!("PASS T-API07 text and search stay inside their space");

    let (status, agent_page) = get(format!("{agent_files}/{report}/versions/{report_v1}/text"), ("bearer", reader.clone())).await;
    assert_eq!((status, agent_page["trust"].as_str()), (StatusCode::OK, Some("untrusted_document")));
    let (status, agent_hits) = get(format!("{agent_files}/search?q=publictoken"), ("bearer", reader.clone())).await;
    assert_eq!((status, agent_hits["hits"].as_array().map(Vec::len)), (StatusCode::OK, Some(1)));
    let agent_extract = format!("{agent_files}/{scan}/versions/{scan_v}/extract");
    let (status, _, body) = raw_send(&state, "POST", &agent_extract, ("bearer", &reader), vec![]).await;
    assert_eq!((status, json(&body)["error"].as_str()), (StatusCode::FORBIDDEN, Some("insufficient_scope")));
    let (status, _, _) = raw_send(&state, "POST", &agent_extract, ("bearer", &writer), vec![]).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    println!("PASS T-API08 assistants read text and search with files:read; queuing extraction needs files:write");
}
