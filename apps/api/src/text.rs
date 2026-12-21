// Text of PDF and XLSX files: extraction jobs, text windows and search.
//
// A new PDF/XLSX version queues a job (app.request_text, same transaction as
// the version). One worker task runs one job at a time: it copies the bytes
// to a private temporary file and runs the `aidrive-extract` helper next to
// this program. The helper parses the file with PDFium or calamine within
// fixed limits and prints JSON. On Windows it runs in a Job Object (memory
// cap, killed with the job); everywhere it gets a deadline. The output is
// checked again here and in app.finish_text_job before anything is stored.
// Extracted text is data written by whoever made the document: responses
// mark it `untrusted_document` so assistants treat it as data.
use crate::{
    AppState,
    auth::ApiError,
    files::{Principal, access, db_error, ids},
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::io::Read;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Names the extractor and its limits. Text from another profile is not
/// shown; changing the helper's behaviour means a new profile.
pub const PROFILE: &str = "pdfium-8206+calamine-0.40+l1";
const DEADLINE: Duration = Duration::from_secs(20);
#[cfg(windows)]
const MEMORY_LIMIT: usize = 384 * 1024 * 1024;
const MAX_OUTPUT: usize = 8 * 1024 * 1024;
const MAX_UNITS: usize = 2_000;
const MAX_UNIT_BYTES: usize = 8 * 1024;
const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;
const STALE: &str = "2 minutes";
const WINDOW_DEFAULT: usize = 8 * 1024;
const WINDOW_MAX: usize = 32 * 1024;

static WAKE: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Lets the worker know a job was queued.
pub fn wake() {
    WAKE.notify_one();
}

pub fn is_text_target(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".pdf") || lower.ends_with(".xlsx")
}

fn beside_this_program(name: &str) -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(|d| d.join(name))
}

fn helper() -> Option<PathBuf> {
    std::env::var_os("AIDRIVE_EXTRACT_BIN")
        .map(PathBuf::from)
        .or_else(|| {
            beside_this_program(if cfg!(windows) {
                "aidrive-extract.exe"
            } else {
                "aidrive-extract"
            })
        })
        .filter(|p| p.is_file())
}

fn pdfium() -> Option<PathBuf> {
    std::env::var_os("AIDRIVE_PDFIUM_DLL")
        .map(PathBuf::from)
        .or_else(|| {
            beside_this_program(if cfg!(windows) {
                "pdfium.dll"
            } else if cfg!(target_os = "macos") {
                "libpdfium.dylib"
            } else {
                "libpdfium.so"
            })
        })
}

pub fn start(db: PgPool) {
    tokio::spawn(async move {
        loop {
            match run_one(&db).await {
                Ok(true) => continue,
                Ok(false) => {
                    tokio::select! {
                        _ = WAKE.notified() => {}
                        _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "text extraction job failed to run");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    });
}

/// Runs the oldest queued job, if any. Returns whether there was one.
pub async fn run_one(db: &PgPool) -> Result<bool, String> {
    let job: Option<(String, Vec<u8>, Vec<u8>)> = sqlx::query_as(&format!(
        "SELECT workspace_id::text, blob_sha256, bytes FROM app.next_text_job($1, interval '{STALE}')"
    ))
    .bind(PROFILE)
    .fetch_optional(db)
    .await
    .map_err(|e| e.to_string())?;
    let Some((workspace, sha, bytes)) = job else {
        return Ok(false);
    };
    let result = tokio::task::spawn_blocking(move || extract(&bytes))
        .await
        .unwrap_or_else(|_| Outcome::failed("Extraction stopped unexpectedly."));
    sqlx::query_scalar::<_, bool>("SELECT app.finish_text_job($1::uuid, $2, $3, $4, $5, $6, $7)")
        .bind(&workspace)
        .bind(&sha)
        .bind(PROFILE)
        .bind(&result.status)
        .bind(&result.detail)
        .bind(&result.coverage)
        .bind(&result.units)
        .fetch_one(db)
        .await
        .map_err(|e| e.to_string())?;
    Ok(true)
}

pub struct Outcome {
    pub status: String,
    pub detail: Option<String>,
    pub coverage: serde_json::Value,
    pub units: serde_json::Value,
}

impl Outcome {
    fn failed(detail: &str) -> Outcome {
        Outcome {
            status: "failed".into(),
            detail: Some(detail.into()),
            coverage: serde_json::json!({}),
            units: serde_json::json!([]),
        }
    }
}

/// Stages the bytes in a private temporary file, runs the helper and checks
/// what it printed. Never panics; every problem becomes a "failed" outcome.
pub fn extract(bytes: &[u8]) -> Outcome {
    let Some(helper) = helper() else {
        return Outcome::failed("Text extraction is not installed with this AIDrive.");
    };
    let Some(pdfium) = pdfium() else {
        return Outcome::failed("Text extraction is not installed with this AIDrive.");
    };
    let mut name = [0u8; 12];
    if getrandom(&mut name).is_err() {
        return Outcome::failed("A temporary file could not be created.");
    }
    let staged = std::env::temp_dir().join(format!(
        "aidrive-extract-{}.bin",
        name.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged)
        .and_then(|mut f| std::io::Write::write_all(&mut f, bytes));
    if written.is_err() {
        let _ = std::fs::remove_file(&staged);
        return Outcome::failed("A temporary file could not be created.");
    }
    let outcome = run_helper(&helper, &pdfium, &staged);
    let _ = std::fs::remove_file(&staged);
    outcome
}

fn getrandom(buf: &mut [u8]) -> Result<(), ()> {
    // The API already depends on a CSPRNG through password-hash.
    use argon2::password_hash::rand_core::{OsRng, RngCore};
    OsRng.try_fill_bytes(buf).map_err(|_| ())
}

fn run_helper(
    helper: &std::path::Path,
    pdfium: &std::path::Path,
    input: &std::path::Path,
) -> Outcome {
    // console::command starts it without a console window on Windows.
    let mut command = crate::console::command(helper);
    command
        .arg("--pdfium")
        .arg(pdfium)
        .arg(input)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    let job = match job::Job::new(MEMORY_LIMIT) {
        Some(j) => j,
        None => return Outcome::failed("The extraction sandbox could not be set up."),
    };
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(_) => return Outcome::failed("Text extraction could not start."),
    };
    #[cfg(windows)]
    if !job.assign(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Outcome::failed("The extraction sandbox could not be set up.");
    }
    let mut stdout = child.stdout.take().expect("piped stdout");
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = (&mut stdout)
            .take(MAX_OUTPUT as u64 + 1)
            .read_to_end(&mut out);
        out
    });
    let started = Instant::now();
    let exited = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < DEADLINE => {
                std::thread::sleep(Duration::from_millis(50))
            }
            _ => break None,
        }
    };
    let Some(status) = exited else {
        let _ = child.kill();
        let _ = child.wait();
        return Outcome::failed("Extraction stopped at the time limit.");
    };
    let out = reader.join().unwrap_or_default();
    if !status.success() {
        return Outcome::failed(
            "This file could not be parsed (the reader stopped, possibly at the memory limit).",
        );
    }
    if out.len() > MAX_OUTPUT {
        return Outcome::failed("The extracted text is larger than allowed.");
    }
    validate(&out)
}

/// Checks the helper's JSON: known status, bounded chunks and locators.
pub fn validate(out: &[u8]) -> Outcome {
    #[derive(Deserialize)]
    struct Unit {
        locator: serde_json::Value,
        text: String,
    }
    #[derive(Deserialize)]
    struct Printed {
        status: String,
        detail: Option<String>,
        coverage: serde_json::Value,
        units: Vec<Unit>,
    }
    let Ok(printed) = serde_json::from_slice::<Printed>(out) else {
        return Outcome::failed("The text reader returned no usable result.");
    };
    if ![
        "done",
        "partial",
        "empty",
        "password",
        "unsupported",
        "failed",
    ]
    .contains(&printed.status.as_str())
    {
        return Outcome::failed("The text reader returned no usable result.");
    }
    if printed.units.len() > MAX_UNITS
        || printed.units.iter().any(|u| {
            u.text.is_empty() || u.text.len() > MAX_UNIT_BYTES || u.locator.to_string().len() > 600
        })
        || printed.units.iter().map(|u| u.text.len()).sum::<usize>() > MAX_TEXT_BYTES
        || printed.coverage.to_string().len() > 65_536
    {
        return Outcome::failed("The extracted text broke the size limits.");
    }
    Outcome {
        status: printed.status,
        detail: printed.detail.map(|d| d.chars().take(500).collect()),
        coverage: printed.coverage,
        units: serde_json::Value::Array(
            printed
                .units
                .into_iter()
                .map(|u| serde_json::json!({"locator": u.locator, "text": u.text}))
                .collect(),
        ),
    }
}

#[cfg(windows)]
mod job {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
        JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    /// A Job Object that caps the helper's memory, allows it no child
    /// processes, and kills it when the job handle closes.
    pub struct Job(HANDLE);

    impl Job {
        pub fn new(memory: usize) -> Option<Job> {
            // SAFETY: plain Win32 calls; the handle is owned by Job and closed in Drop.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return None;
                }
                let job = Job(handle);
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY
                    | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                    | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
                    | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                info.BasicLimitInformation.ActiveProcessLimit = 1;
                info.ProcessMemoryLimit = memory;
                let ok = SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                (ok != 0).then_some(job)
            }
        }

        pub fn assign(&self, child: &std::process::Child) -> bool {
            use std::os::windows::io::AsRawHandle;
            // SAFETY: the child's process handle is valid while `child` lives.
            unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as HANDLE) != 0 }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: the handle came from CreateJobObjectW and is closed once.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

// ---- Routes ----------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    offset: Option<usize>,
    limit: Option<usize>,
    page: Option<u32>,
    sheet: Option<String>,
}

#[derive(Serialize)]
pub struct TextWindow {
    file_id: String,
    name: String,
    version_id: String,
    profile: &'static str,
    status: String,
    detail: Option<String>,
    coverage: serde_json::Value,
    trust: &'static str,
    text: String,
    offset: usize,
    next_offset: Option<usize>,
    total_bytes: usize,
}

fn unsupported() -> ApiError {
    ApiError(StatusCode::UNSUPPORTED_MEDIA_TYPE, "text_unsupported")
}

fn header(locator: &serde_json::Value) -> String {
    match (
        locator.get("page"),
        locator.get("sheet"),
        locator.get("rows"),
    ) {
        (Some(p), _, _) => format!("[page {p}]\n"),
        (_, Some(serde_json::Value::String(s)), Some(r)) => {
            format!("[sheet {s}, rows {}-{}]\n", r[0], r[1])
        }
        _ => String::new(),
    }
}

/// Cuts `text[offset..]` to at most `limit` bytes on character boundaries.
pub fn window(text: &str, offset: usize, limit: usize) -> (&str, usize, Option<usize>) {
    let mut start = offset.min(text.len());
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (start + limit).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let next = (end < text.len()).then_some(end);
    (&text[start..end], start, next)
}

pub async fn read_text(
    State(state): State<AppState>,
    principal: Principal,
    Path((workspace, file, version)): Path<(String, String, String)>,
    Query(query): Query<Window>,
) -> Result<Json<TextWindow>, ApiError> {
    ids(&[&file, &version])?;
    let limit = query.limit.unwrap_or(WINDOW_DEFAULT).clamp(1, WINDOW_MAX);
    let mut tx = access(&state, &principal, &workspace, false).await?;
    let row: Option<(String, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT f.name, v.blob_sha256 FROM file_versions v JOIN files f ON f.workspace_id=v.workspace_id AND f.id=v.file_id \
         WHERE v.workspace_id=$1::uuid AND v.file_id=$2::uuid AND v.id=$3::uuid",
    )
    .bind(&workspace)
    .bind(&file)
    .bind(&version)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let Some((name, Some(sha))) = row else {
        return Err(match row {
            None => ApiError(StatusCode::NOT_FOUND, "not_found"),
            Some(_) => unsupported(),
        });
    };
    if !is_text_target(&name) {
        return Err(unsupported());
    }
    let job: Option<(String, Option<String>, serde_json::Value)> = sqlx::query_as(
        "SELECT status, detail, coverage FROM file_texts WHERE workspace_id=$1::uuid AND blob_sha256=$2 AND profile=$3",
    )
    .bind(&workspace)
    .bind(&sha)
    .bind(PROFILE)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db_error)?;
    let chunks: Vec<(serde_json::Value, String)> = sqlx::query_as(
        "SELECT locator, text FROM file_text_chunks WHERE workspace_id=$1::uuid AND blob_sha256=$2 AND profile=$3 \
         AND ($4::int IS NULL OR (locator->>'page')::int = $4) AND ($5::text IS NULL OR locator->>'sheet' = $5) ORDER BY ordinal",
    )
    .bind(&workspace)
    .bind(&sha)
    .bind(PROFILE)
    .bind(query.page.map(|p| p as i32))
    .bind(&query.sheet)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    let mut full = String::new();
    let mut last: Option<serde_json::Value> = None;
    for (locator, text) in chunks {
        if last.as_ref() != Some(&locator) {
            if !full.is_empty() {
                full.push('\n');
            }
            full.push_str(&header(&locator));
            last = Some(locator);
        }
        full.push_str(&text);
    }
    let (text, offset, next_offset) = window(&full, query.offset.unwrap_or(0), limit);
    let (status, detail, coverage) =
        job.unwrap_or(("not_requested".into(), None, serde_json::json!({})));
    Ok(Json(TextWindow {
        file_id: file,
        name,
        version_id: version,
        profile: PROFILE,
        status,
        detail,
        coverage,
        trust: "untrusted_document",
        text: text.to_owned(),
        offset,
        next_offset,
        total_bytes: full.len(),
    }))
}

#[derive(Serialize)]
pub struct Requested {
    status: String,
}

pub async fn request(
    State(state): State<AppState>,
    principal: Principal,
    Path((workspace, file, version)): Path<(String, String, String)>,
) -> Result<(StatusCode, Json<Requested>), ApiError> {
    ids(&[&file, &version])?;
    let mut tx = access(&state, &principal, &workspace, true).await?;
    let belongs: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM file_versions WHERE workspace_id=$1::uuid AND file_id=$2::uuid AND id=$3::uuid)",
    )
    .bind(&workspace)
    .bind(&file)
    .bind(&version)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    if !belongs {
        return Err(ApiError(StatusCode::NOT_FOUND, "not_found"));
    }
    let status: String =
        sqlx::query_scalar("SELECT app.request_text($1::uuid, $2::uuid, $3, true)")
            .bind(&workspace)
            .bind(&version)
            .bind(PROFILE)
            .fetch_one(&mut *tx)
            .await
            .map_err(text_error)?;
    tx.commit().await.map_err(db_error)?;
    wake();
    Ok((StatusCode::ACCEPTED, Json(Requested { status })))
}

fn text_error(error: sqlx::Error) -> ApiError {
    if error.as_database_error().and_then(|d| d.code()).as_deref() == Some("AD415") {
        return unsupported();
    }
    db_error(error)
}

/// Queues the text of a new version written in `tx`, if it is a PDF or XLSX.
pub async fn queue_new_version(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    workspace: &str,
    version: &str,
) -> Result<(), ApiError> {
    sqlx::query("SELECT app.request_text($1::uuid, $2::uuid, $3, false)")
        .bind(workspace)
        .bind(version)
        .bind(PROFILE)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchQuery {
    q: String,
}

#[derive(Serialize)]
pub struct Hit {
    file_id: String,
    name: String,
    version_id: String,
    locator: serde_json::Value,
    snippet: String,
    trust: &'static str,
}

#[derive(Serialize)]
pub struct Hits {
    hits: Vec<Hit>,
    profile: &'static str,
}

pub async fn search(
    State(state): State<AppState>,
    principal: Principal,
    Path(workspace): Path<String>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Hits>, ApiError> {
    let q = query.q.trim();
    if q.is_empty() || q.chars().count() > 200 {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_query"));
    }
    let mut tx = access(&state, &principal, &workspace, false).await?;
    let rows: Vec<(String, String, String, serde_json::Value, String)> = sqlx::query_as(
        "WITH query AS (SELECT websearch_to_tsquery('simple', $2) AS tsq) \
         SELECT f.id::text, f.name, v.id::text, c.locator, \
                left(ts_headline('simple', c.text, query.tsq, 'MaxFragments=2, MinWords=8, MaxWords=24, StartSel=«, StopSel=»'), 1024) \
         FROM query, file_text_chunks c \
         JOIN files f ON f.workspace_id = c.workspace_id \
         JOIN file_versions v ON v.workspace_id = f.workspace_id AND v.id = f.current_version_id AND v.blob_sha256 = c.blob_sha256 \
         WHERE c.workspace_id = $1::uuid AND c.profile = $3 AND c.tsv @@ query.tsq \
         ORDER BY ts_rank(c.tsv, query.tsq) DESC, f.name, c.ordinal LIMIT 20",
    )
    .bind(&workspace)
    .bind(q)
    .bind(PROFILE)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Json(Hits {
        hits: rows
            .into_iter()
            .map(|(file_id, name, version_id, locator, snippet)| Hit {
                file_id,
                name,
                version_id,
                locator,
                snippet,
                trust: "untrusted_document",
            })
            .collect(),
        profile: PROFILE,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_cut_on_characters_and_report_the_next_offset() {
        let text = "Բարեւ world";
        assert_eq!(window(text, 0, 3), ("Բ", 0, Some(2)));
        assert_eq!(
            window(text, 1, 4),
            ("Բա", 0, Some(4)),
            "an offset inside a character moves back"
        );
        assert_eq!(window(text, 0, 1000), (text, 0, None));
        assert_eq!(window(text, 5000, 10), ("", text.len(), None));
    }

    #[test]
    fn helper_output_is_checked_again() {
        let ok = serde_json::json!({"format":"pdf","status":"done","coverage":{},"units":[{"locator":{"page":1},"text":"hi"}]});
        assert_eq!(validate(ok.to_string().as_bytes()).status, "done");
        for bad in [
            serde_json::json!({"status":"weird","coverage":{},"units":[]}),
            serde_json::json!({"status":"done","coverage":{},"units":[{"locator":{"page":1},"text":"x".repeat(8193)}]}),
            serde_json::json!({"status":"done","coverage":{},"units":[{"locator":{"page":1},"text":""}]}),
            serde_json::json!({"status":"done","coverage":{},"units":[{"locator":{"p":"x".repeat(700)},"text":"a"}]}),
        ] {
            assert_eq!(
                validate(bad.to_string().as_bytes()).status,
                "failed",
                "{bad}"
            );
        }
        assert_eq!(validate(b"not json").status, "failed");
        let many: Vec<_> = (0..2001)
            .map(|_| serde_json::json!({"locator":{"page":1},"text":"a"}))
            .collect();
        assert_eq!(
            validate(
                serde_json::json!({"status":"done","coverage":{},"units":many})
                    .to_string()
                    .as_bytes()
            )
            .status,
            "failed"
        );
    }

    #[test]
    fn only_pdf_and_xlsx_names_are_text_targets() {
        assert!(is_text_target("Report.PDF") && is_text_target("budget.xlsx"));
        assert!(
            !is_text_target("old.xls") && !is_text_target("deck.pptx") && !is_text_target("pdf")
        );
    }
}
