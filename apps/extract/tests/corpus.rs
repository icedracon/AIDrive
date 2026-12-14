// Synthetic PDF and spreadsheet fixtures, exercised through the built helper.
// Set AIDRIVE_PDFIUM_DLL to include the PDF cases. Both encrypted fixtures use "fixture".
use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;

fn corpus(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("corpus")
        .join(name)
}

fn pdfium() -> Option<PathBuf> {
    std::env::var_os("AIDRIVE_PDFIUM_DLL").map(PathBuf::from)
}

fn run(file: &PathBuf) -> Value {
    let dll = pdfium().unwrap_or_else(|| PathBuf::from("missing-pdfium.dll"));
    let out = Command::new(env!("CARGO_BIN_EXE_aidrive-extract"))
        .arg("--pdfium")
        .arg(dll)
        .arg(file)
        .output()
        .expect("helper runs");
    assert!(
        out.status.success(),
        "helper failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("one JSON object")
}

fn text(v: &Value) -> String {
    v["units"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["text"].as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n")
}

macro_rules! needs_pdfium {
    () => {
        if pdfium().is_none() {
            eprintln!("SKIP: AIDRIVE_PDFIUM_DLL is not set");
            return;
        }
    };
}

#[test]
fn pdf_report_text_by_page() {
    needs_pdfium!();
    let v = run(&corpus("p1-report.pdf"));
    assert_eq!(
        (v["format"].as_str(), v["status"].as_str()),
        (Some("pdf"), Some("done")),
        "{v}"
    );
    assert_eq!(v["coverage"]["pages_total"], 3);
    let units = v["units"].as_array().unwrap();
    let page_of = |needle: &str| {
        units
            .iter()
            .find(|u| u["text"].as_str().unwrap().contains(needle))
            .map(|u| u["locator"]["page"].clone())
    };
    assert_eq!(page_of("ZEPHYRQUOTA"), Some(1.into()));
    assert_eq!(page_of("MERIDIANFALCON"), Some(2.into()));
    assert_eq!(page_of("next steps"), Some(3.into()));
    assert!(
        text(&v).contains("North") && text(&v).contains("120"),
        "table cells are text"
    );
}

#[test]
fn pdf_armenian_text_survives() {
    needs_pdfium!();
    let v = run(&corpus("p2-armenian.pdf"));
    assert_eq!(v["status"], "done", "{v}");
    let t = text(&v);
    assert!(t.contains("Բարեւ աշխարհ"), "{t}");
    assert!(t.contains("Hello world"));
}

#[test]
fn pdf_without_a_text_layer_is_empty_not_failed() {
    needs_pdfium!();
    let v = run(&corpus("p3-scan.pdf"));
    assert_eq!(v["status"], "empty", "{v}");
    assert_eq!(v["coverage"]["pages_without_text"], 1);
    assert!(
        v["detail"]
            .as_str()
            .unwrap()
            .contains("No extractable text")
    );
}

#[test]
fn pdf_every_page_of_a_long_document() {
    needs_pdfium!();
    let v = run(&corpus("p4-long.pdf"));
    assert_eq!(v["status"], "done", "{v}");
    assert_eq!(v["coverage"]["pages_total"], 30);
    let t = text(&v);
    assert!(t.contains("LONGPAGE1.") && t.contains("LONGPAGE30."));
}

#[test]
fn pdf_encrypted_needs_its_password() {
    needs_pdfium!();
    let v = run(&corpus("p5-encrypted.pdf"));
    assert_eq!(v["status"], "password", "{v}");
    assert!(v["units"].as_array().unwrap().is_empty());
}

#[test]
fn pdf_truncated_does_not_crash_the_helper() {
    needs_pdfium!();
    let bytes = std::fs::read(corpus("p1-report.pdf")).unwrap();
    let dir = std::env::temp_dir().join(format!("aidrive-extract-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cut = dir.join("cut.pdf");
    std::fs::write(&cut, &bytes[..bytes.len() / 3]).unwrap();
    let v = run(&cut);
    let status = v["status"].as_str().unwrap().to_owned();
    assert!(
        ["failed", "empty", "partial", "done"].contains(&status.as_str()),
        "{v}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn xlsx_values_with_formula_results_and_armenian() {
    let v = run(&corpus("x1-budget.xlsx"));
    assert_eq!(
        (v["format"].as_str(), v["status"].as_str()),
        (Some("xlsx"), Some("done")),
        "{v}"
    );
    let t = text(&v);
    assert!(t.contains("row 3: A=Ծրագրեր\tB=300"), "{t}");
    assert!(
        t.contains("row 4: A=Total\tB=1500"),
        "the stored formula result, not the formula: {t}"
    );
    assert!(!t.contains("SUM("));
    assert_eq!(
        v["units"][0]["locator"],
        serde_json::json!({"sheet": "Budget", "rows": [1, 4]})
    );
}

#[test]
fn xlsx_hidden_sheets_are_left_out_and_named() {
    let v = run(&corpus("x2-hidden.xlsx"));
    assert_eq!(v["status"], "done", "{v}");
    let t = text(&v);
    assert!(t.contains("PUBLICTOKEN"));
    assert!(
        !t.contains("HIDDENSECRET"),
        "hidden sheets are not extracted"
    );
    assert_eq!(
        v["coverage"]["hidden_sheets"],
        serde_json::json!(["Secret"])
    );
}

#[test]
fn xlsx_cell_comments_are_left_out() {
    let v = run(&corpus("x3-comments.xlsx"));
    assert_eq!(v["status"], "done", "{v}");
    let t = text(&v);
    assert!(t.contains("Commented cell"));
    assert!(!t.contains("NOTESECRET"));
    assert!(
        v["coverage"]["excluded"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e == "cell comments")
    );
}

#[test]
fn xlsx_with_a_password_is_reported_not_read() {
    let v = run(&corpus("x4-protected.xlsx"));
    assert_eq!(v["status"], "password", "{v}");
    assert!(v["units"].as_array().unwrap().is_empty());
}

#[test]
fn xlsx_stops_at_ten_thousand_rows_per_sheet() {
    let v = run(&corpus("x5-big.xlsx"));
    assert_eq!(v["status"], "partial", "{v}");
    assert_eq!(v["coverage"]["sheets"][0]["rows_read"], 10_000);
    assert_eq!(v["coverage"]["stopped_by"], "rows_per_sheet");
    let t = text(&v);
    assert!(t.contains("row 10000: A=row-item-10000") && !t.contains("row-item-10001"));
    assert!(
        v["units"]
            .as_array()
            .unwrap()
            .iter()
            .all(|u| u["text"].as_str().unwrap().len() <= 8192)
    );
}

#[test]
fn other_files_are_refused_by_signature() {
    let dir = std::env::temp_dir().join(format!("aidrive-extract-other-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = dir.join("looks-like.pdf");
    std::fs::write(&fake, b"<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
    let v = run(&fake);
    assert_eq!(v["status"], "unsupported", "{v}");
    let _ = std::fs::remove_dir_all(dir);
}
