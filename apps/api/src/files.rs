use crate::{
    AppState,
    agents::bearer_token,
    auth::{ApiError, CurrentUser, pool, token_hash, unavailable},
    workspaces::{is_uuid, scoped},
};
use axum::{
    Json, Router,
    body::Body,
    extract::{FromRequestParts, Path, Query, State},
    http::{StatusCode, header, request::Parts},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};

const MAX_BYTES: usize = 4194304;
const DEFAULT_MAX_FILE_BYTES: usize = 25 * 1024 * 1024;
const CEILING_FILE_BYTES: usize = 100 * 1024 * 1024;

pub fn max_file_bytes() -> usize {
    static LIMIT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| parse_limit(std::env::var("AIDRIVE_MAX_FILE_BYTES").ok().as_deref()))
}

fn parse_limit(raw: Option<&str>) -> usize {
    raw.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&v| v > 0)
        .map_or(DEFAULT_MAX_FILE_BYTES, |v| v.min(CEILING_FILE_BYTES))
}

pub fn is_text_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".txt") || lower.ends_with(".md")
}

// Raster images the dashboard may show inline, judged from the stored bytes
// (never the name). Each format's container is walked from start to end:
// every chunk or segment length must fit, the image data must be there and
// nothing may follow the end, so a truncated upload, a bare header or another
// format renamed to .png is not an image here. Pixel data is not decoded.
pub fn image_type(bytes: &[u8]) -> Option<&'static str> {
    if png_ok(bytes) {
        Some("image/png")
    } else if jpeg_ok(bytes) {
        Some("image/jpeg")
    } else if webp_ok(bytes) {
        Some("image/webp")
    } else {
        None
    }
}

fn be32(b: &[u8], at: usize) -> usize {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}

fn png_ok(b: &[u8]) -> bool {
    if !b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return false;
    }
    let (mut at, mut first, mut data) = (8usize, true, false);
    loop {
        if at + 12 > b.len() {
            return false;
        }
        let n = be32(b, at);
        let kind = &b[at + 4..at + 8];
        let Some(end) = at.checked_add(12).and_then(|e| e.checked_add(n)) else {
            return false;
        };
        if end > b.len() || (first && (kind != b"IHDR" || n != 13)) {
            return false;
        }
        first = false;
        data |= kind == b"IDAT" && n > 0;
        if kind == b"IEND" {
            return n == 0 && end == b.len() && data;
        }
        at = end;
    }
}

fn jpeg_ok(b: &[u8]) -> bool {
    if !b.starts_with(b"\xff\xd8") || !b.ends_with(b"\xff\xd9") {
        return false;
    }
    let (mut at, mut frame) = (2usize, false);
    loop {
        if at + 4 > b.len() || b[at] != 0xff {
            return false;
        }
        let marker = b[at + 1];
        match marker {
            0xff => {
                at += 1;
                continue;
            }
            0x01 | 0xd0..=0xd7 => {
                at += 2;
                continue;
            }
            0x00 | 0xd8 | 0xd9 => return false,
            _ => {}
        }
        let n = u16::from_be_bytes([b[at + 2], b[at + 3]]) as usize;
        let end = at + 2 + n;
        if n < 2 || end > b.len() {
            return false;
        }
        if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
            frame = frame || n >= 8;
        }
        if marker == 0xda {
            // Scan data follows the first scan header and runs to EOI.
            return frame && end + 2 < b.len();
        }
        at = end;
    }
}

fn webp_ok(b: &[u8]) -> bool {
    if b.len() < 20 || !b.starts_with(b"RIFF") || &b[8..12] != b"WEBP" {
        return false;
    }
    let riff = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize;
    if riff.checked_add(8) != Some(b.len()) {
        return false;
    }
    let (mut at, mut first, mut image) = (12usize, true, false);
    while at < b.len() {
        if at + 8 > b.len() {
            return false;
        }
        let kind = &b[at..at + 4];
        let n = u32::from_le_bytes([b[at + 4], b[at + 5], b[at + 6], b[at + 7]]) as usize;
        let Some(end) = (at + 8).checked_add(n).and_then(|e| e.checked_add(n & 1)) else {
            return false;
        };
        if end > b.len() {
            return false;
        }
        let payload = &b[at + 8..at + 8 + n];
        if first && !matches!(kind, b"VP8 " | b"VP8L" | b"VP8X") {
            return false;
        }
        first = false;
        image |= match kind {
            b"VP8 " => n >= 10 && payload[3..6] == [0x9d, 0x01, 0x2a],
            b"VP8L" => n >= 5 && payload[0] == 0x2f,
            b"ANMF" => n > 16,
            _ => false,
        };
        at = end;
    }
    image
}

// A display label only: downloads are always served as octet-stream.
pub fn content_type_for(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("pdf") => "application/pdf",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        Some("xlsx") => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        Some("pptx") => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        Some("doc") => "application/msword",
        Some("xls") => "application/vnd.ms-excel",
        Some("ppt") => "application/vnd.ms-powerpoint",
        Some("odt") => "application/vnd.oasis.opendocument.text",
        Some("ods") => "application/vnd.oasis.opendocument.spreadsheet",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("zip") => "application/zip",
        Some("gz") => "application/gzip",
        Some("tar") => "application/x-tar",
        Some("7z") => "application/x-7z-compressed",
        Some("csv") => "text/csv",
        Some("json") => "application/json",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("mp4") => "video/mp4",
        Some("mov") => "video/quicktime",
        _ => "application/octet-stream",
    }
}

pub fn db_error(error: sqlx::Error) -> ApiError {
    if let Some(db) = error.as_database_error() {
        match db.code().as_deref() {
            Some("42501") => return ApiError(StatusCode::FORBIDDEN, "read_only"),
            Some("P0002") => return missing(),
            Some("AD409") => return ApiError(StatusCode::CONFLICT, "request_conflict"),
            Some("AD412") => return ApiError(StatusCode::CONFLICT, "version_conflict"),
            Some("AD413") => return ApiError(StatusCode::CONFLICT, "name_taken"),
            Some("AD414") => return ApiError(StatusCode::PAYLOAD_TOO_LARGE, "file_too_large"),
            Some("AD403") => return ApiError(StatusCode::FORBIDDEN, "insufficient_scope"),
            Some("23514") => return ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_file"),
            _ => {}
        }
    }
    tracing::warn!(kind = crate::error_kind(&error), "file query failed");
    ApiError(StatusCode::SERVICE_UNAVAILABLE, "unavailable")
}

fn missing() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "not_found")
}
pub fn ids(values: &[&str]) -> Result<(), ApiError> {
    if values.iter().all(|v| is_uuid(v)) {
        Ok(())
    } else {
        Err(missing())
    }
}
fn request_id(id: &str) -> Result<(), ApiError> {
    if is_uuid(id) {
        Ok(())
    } else {
        Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request_id",
        ))
    }
}
fn text(content: &str) -> Result<(), ApiError> {
    if content.len() > MAX_BYTES {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, "file_too_large"));
    }
    if content.contains('\0') {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_text"));
    }
    Ok(())
}
fn filename(raw: &str) -> Result<String, ApiError> {
    let name = any_filename(raw)?;
    if !is_text_name(&name) {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_filename",
        ));
    }
    Ok(name)
}
fn any_filename(raw: &str) -> Result<String, ApiError> {
    let name = raw.trim();
    if name.is_empty()
        || name.chars().count() > 255
        || name
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\')
    {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_filename",
        ));
    }
    Ok(name.to_owned())
}
// The same handlers serve people (session cookie, /workspaces/...) and agents
// (bearer token, /agent/workspaces/...); only the request context differs.
pub enum Principal {
    User(String),
    Agent(String),
}

impl FromRequestParts<AppState> for Principal {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        if parts.uri.path().starts_with("/agent/") {
            bearer_token(&parts.headers).map(Principal::Agent)
        } else {
            CurrentUser::from_request_parts(parts, state)
                .await
                .map(|user| Principal::User(user.id))
        }
    }
}

pub async fn access(
    state: &AppState,
    principal: &Principal,
    workspace: &str,
    write: bool,
) -> Result<Transaction<'static, Postgres>, ApiError> {
    ids(&[workspace])?;
    let db = pool(state)?;
    let mut tx = match principal {
        Principal::User(id) => scoped(db, id, Some(workspace)).await?,
        Principal::Agent(token) => {
            let mut tx = db.begin().await.map_err(unavailable)?;
            let grant: Option<String> =
                sqlx::query_scalar("SELECT app.begin_agent_request($1::uuid, $2, $3)::text")
                    .bind(workspace)
                    .bind(token_hash(token))
                    .bind(if write { "files:write" } else { "files:read" })
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db_error)?;
            if grant.is_none() {
                return Err(ApiError(StatusCode::UNAUTHORIZED, "invalid_agent_token"));
            }
            tx
        }
    };
    sqlx::query("SELECT app.lock_file_access($1::uuid, false)")
        .bind(workspace)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    Ok(tx)
}

#[derive(Serialize)]
struct FileVersion {
    file_id: String,
    name: String,
    version_id: String,
    revision: i64,
    parent_version_id: Option<String>,
    restored_from: Option<String>,
    content: Option<String>,
    sha256: String,
    actor_id: String,
    agent_id: Option<String>,
    actor_email: Option<String>,
    agent_name: Option<String>,
    created_at: String,
    current_version_id: String,
    created_by: String,
    operation: String,
    kind: &'static str,
    content_type: String,
    byte_size: i64,
}
#[derive(Default, Clone)]
struct Author {
    actor_email: Option<String>,
    agent_name: Option<String>,
}
// Names for version authors, read through app.version_authors (migration 0041).
async fn authors(
    tx: &mut Transaction<'_, Postgres>,
    workspace: &str,
    versions: &[&str],
) -> Result<std::collections::HashMap<String, Author>, ApiError> {
    if versions.is_empty() {
        return Ok(Default::default());
    }
    let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT version_id::text, actor_email, agent_name FROM app.version_authors($1::uuid, $2::uuid[])",
    )
    .bind(workspace)
    .bind(versions)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(rows
        .into_iter()
        .map(|(id, actor_email, agent_name)| {
            (
                id,
                Author {
                    actor_email,
                    agent_name,
                },
            )
        })
        .collect())
}
type VersionRow = (
    String,
    String,
    String,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    String,
    i64,
);
const VERSION_SQL: &str = "SELECT f.id::text, f.name, v.id::text, v.revision, v.parent_version_id::text, v.restored_from::text, v.content, encode(v.content_hash, 'hex'), v.actor_id::text, v.agent_id::text, to_char(v.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'), f.current_version_id::text, f.created_by::text, a.operation, f.content_type, v.byte_size FROM files f JOIN file_versions v ON v.workspace_id=f.workspace_id AND v.file_id=f.id JOIN file_actions a ON a.version_id=v.id WHERE f.workspace_id=$1::uuid AND ($2::uuid IS NULL OR f.id=$2::uuid) AND v.id=coalesce($3::uuid,f.current_version_id)";
async fn version(
    tx: &mut Transaction<'_, Postgres>,
    workspace: &str,
    file: Option<&str>,
    id: Option<&str>,
) -> Result<FileVersion, ApiError> {
    let row: Option<VersionRow> = sqlx::query_as(VERSION_SQL)
        .bind(workspace)
        .bind(file)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?;
    let (
        file_id,
        name,
        version_id,
        revision,
        parent_version_id,
        restored_from,
        content,
        sha256,
        actor_id,
        agent_id,
        created_at,
        current_version_id,
        created_by,
        operation,
        content_type,
        byte_size,
    ) = row.ok_or_else(missing)?;
    let author = authors(tx, workspace, &[&version_id])
        .await?
        .remove(&version_id)
        .unwrap_or_default();
    Ok(FileVersion {
        actor_email: author.actor_email,
        agent_name: author.agent_name,
        kind: if content.is_some() { "text" } else { "binary" },
        content_type,
        byte_size,
        file_id,
        name,
        version_id,
        revision,
        parent_version_id,
        restored_from,
        content,
        sha256,
        actor_id,
        agent_id,
        created_at,
        current_version_id,
        created_by,
        operation,
    })
}

#[derive(Deserialize)]
struct Page {
    after: Option<String>,
}
#[derive(Serialize)]
struct FileSummary {
    id: String,
    name: String,
    current_version_id: String,
    byte_size: i64,
    kind: &'static str,
    content_type: String,
    updated_at: String,
    actor_id: String,
    agent_id: Option<String>,
    actor_email: Option<String>,
    agent_name: Option<String>,
}
type SummaryRow = (
    String,
    String,
    String,
    i64,
    bool,
    String,
    String,
    String,
    Option<String>,
);
#[derive(Serialize)]
struct FileList {
    files: Vec<FileSummary>,
    next_after: Option<String>,
    max_file_bytes: usize,
}
async fn list(
    State(state): State<AppState>,
    principal: Principal,
    Path(workspace): Path<String>,
    Query(page): Query<Page>,
) -> Result<Json<FileList>, ApiError> {
    if let Some(after) = &page.after {
        ids(&[after])?;
    }
    let mut tx = access(&state, &principal, &workspace, false).await?;
    let mut rows: Vec<SummaryRow> = sqlx::query_as("SELECT f.id::text,f.name,f.current_version_id::text,f.byte_size,f.object_key LIKE 'pg-blob/%',f.content_type,to_char(v.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'),v.actor_id::text,v.agent_id::text FROM files f JOIN file_versions v ON v.workspace_id=f.workspace_id AND v.id=f.current_version_id WHERE f.workspace_id=$1::uuid AND ($2::uuid IS NULL OR f.id>$2::uuid) ORDER BY f.id LIMIT 101")
        .bind(&workspace).bind(page.after).fetch_all(&mut *tx).await.map_err(db_error)?;
    let more = rows.len() > 100;
    rows.truncate(100);
    let next_after = if more {
        rows.last().map(|r| r.0.clone())
    } else {
        None
    };
    let heads: Vec<&str> = rows.iter().map(|r| r.2.as_str()).collect();
    let mut names = authors(&mut tx, &workspace, &heads).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(Json(FileList {
        files: rows
            .into_iter()
            .map(
                |(
                    id,
                    name,
                    current_version_id,
                    byte_size,
                    binary,
                    content_type,
                    updated_at,
                    actor_id,
                    agent_id,
                )| {
                    let author = names.remove(&current_version_id).unwrap_or_default();
                    FileSummary {
                        id,
                        name,
                        current_version_id,
                        byte_size,
                        kind: if binary { "binary" } else { "text" },
                        content_type,
                        updated_at,
                        actor_id,
                        agent_id,
                        actor_email: author.actor_email,
                        agent_name: author.agent_name,
                    }
                },
            )
            .collect(),
        next_after,
        max_file_bytes: max_file_bytes(),
    }))
}
async fn show(
    State(state): State<AppState>,
    principal: Principal,
    Path((workspace, file)): Path<(String, String)>,
) -> Result<Json<FileVersion>, ApiError> {
    ids(&[&file])?;
    let mut tx = access(&state, &principal, &workspace, false).await?;
    let result = version(&mut tx, &workspace, Some(&file), None).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(Json(result))
}
async fn show_version(
    State(state): State<AppState>,
    principal: Principal,
    Path((workspace, file, id)): Path<(String, String, String)>,
) -> Result<Json<FileVersion>, ApiError> {
    ids(&[&file, &id])?;
    let mut tx = access(&state, &principal, &workspace, false).await?;
    let result = version(&mut tx, &workspace, Some(&file), Some(&id)).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(Json(result))
}

#[derive(Deserialize)]
struct HistoryPage {
    before: Option<i64>,
}
#[derive(Serialize)]
struct VersionSummary {
    id: String,
    revision: i64,
    actor_id: String,
    agent_id: Option<String>,
    actor_email: Option<String>,
    agent_name: Option<String>,
    created_at: String,
    sha256: String,
    operation: String,
    restored_from: Option<String>,
    byte_size: i64,
}
#[derive(Serialize)]
struct History {
    versions: Vec<VersionSummary>,
    next_before: Option<i64>,
}
type HistoryRow = (
    String,
    i64,
    String,
    Option<String>,
    String,
    String,
    String,
    Option<String>,
    i64,
);
async fn history(
    State(state): State<AppState>,
    principal: Principal,
    Path((workspace, file)): Path<(String, String)>,
    Query(page): Query<HistoryPage>,
) -> Result<Json<History>, ApiError> {
    ids(&[&file])?;
    let mut tx = access(&state, &principal, &workspace, false).await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM files WHERE workspace_id=$1::uuid AND id=$2::uuid AND current_version_id IS NOT NULL)")
        .bind(&workspace).bind(&file).fetch_one(&mut *tx).await.map_err(db_error)?;
    if !exists {
        return Err(missing());
    }
    let mut rows: Vec<HistoryRow> = sqlx::query_as("SELECT v.id::text,v.revision,v.actor_id::text,v.agent_id::text,to_char(v.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'),encode(v.content_hash,'hex'),a.operation,v.restored_from::text,v.byte_size FROM file_versions v JOIN file_actions a ON a.version_id=v.id WHERE v.workspace_id=$1::uuid AND v.file_id=$2::uuid AND ($3::bigint IS NULL OR v.revision<$3) ORDER BY v.revision DESC LIMIT 51")
        .bind(&workspace).bind(&file).bind(page.before).fetch_all(&mut *tx).await.map_err(db_error)?;
    let more = rows.len() > 50;
    rows.truncate(50);
    let next_before = if more { rows.last().map(|r| r.1) } else { None };
    let ids: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    let mut names = authors(&mut tx, &workspace, &ids).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(Json(History {
        versions: rows
            .into_iter()
            .map(
                |(
                    id,
                    revision,
                    actor_id,
                    agent_id,
                    created_at,
                    sha256,
                    operation,
                    restored_from,
                    byte_size,
                )| {
                    let author = names.remove(&id).unwrap_or_default();
                    VersionSummary {
                        actor_email: author.actor_email,
                        agent_name: author.agent_name,
                        id,
                        revision,
                        actor_id,
                        agent_id,
                        created_at,
                        sha256,
                        operation,
                        restored_from,
                        byte_size,
                    }
                },
            )
            .collect(),
        next_before,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    request_id: String,
    name: String,
    content: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    request_id: String,
    base_version_id: String,
    content: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Restore {
    request_id: String,
    base_version_id: String,
    source_version_id: String,
}

struct Change<'a> {
    request: &'a str,
    operation: &'a str,
    file: Option<&'a str>,
    base: Option<&'a str>,
    name: Option<&'a str>,
    content: Option<&'a str>,
    bytes: Option<&'a [u8]>,
    source: Option<&'a str>,
}
async fn write(
    state: &AppState,
    principal: &Principal,
    workspace: &str,
    change: Change<'_>,
) -> Result<FileVersion, ApiError> {
    request_id(change.request)?;
    let mut tx = access(state, principal, workspace, true).await?;
    let content_type = change.name.map(content_type_for);
    let id: String = sqlx::query_scalar(
        "SELECT app.write_file($1::uuid,$2::uuid,$3,$4::uuid,$5::uuid,$6,$7,$8,$9::uuid,$10,$11)::text",
    )
    .bind(workspace)
    .bind(change.request)
    .bind(change.operation)
    .bind(change.file)
    .bind(change.base)
    .bind(change.name)
    .bind(change.content)
    .bind(change.bytes)
    .bind(change.source)
    .bind(content_type)
    .bind(max_file_bytes() as i64)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let result = version(&mut tx, workspace, change.file, Some(&id)).await?;
    let queued = result.kind == "binary" && crate::text::is_text_target(&result.name);
    if queued {
        crate::text::queue_new_version(&mut tx, workspace, &id).await?;
    }
    tx.commit().await.map_err(db_error)?;
    if queued {
        crate::text::wake();
    }
    Ok(result)
}
async fn create(
    State(state): State<AppState>,
    principal: Principal,
    Path(workspace): Path<String>,
    Json(body): Json<Create>,
) -> Result<(StatusCode, Json<FileVersion>), ApiError> {
    let name = filename(&body.name)?;
    text(&body.content)?;
    let result = write(
        &state,
        &principal,
        &workspace,
        Change {
            request: &body.request_id,
            operation: "create",
            file: None,
            base: None,
            name: Some(&name),
            content: Some(&body.content),
            bytes: None,
            source: None,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(result)))
}
async fn edit(
    State(state): State<AppState>,
    principal: Principal,
    Path((workspace, file)): Path<(String, String)>,
    Json(body): Json<Edit>,
) -> Result<Json<FileVersion>, ApiError> {
    ids(&[&file, &body.base_version_id])?;
    text(&body.content)?;
    Ok(Json(
        write(
            &state,
            &principal,
            &workspace,
            Change {
                request: &body.request_id,
                operation: "update",
                file: Some(&file),
                base: Some(&body.base_version_id),
                name: None,
                content: Some(&body.content),
                bytes: None,
                source: None,
            },
        )
        .await?,
    ))
}
async fn restore(
    State(state): State<AppState>,
    principal: Principal,
    Path((workspace, file)): Path<(String, String)>,
    Json(body): Json<Restore>,
) -> Result<Json<FileVersion>, ApiError> {
    ids(&[&file, &body.base_version_id, &body.source_version_id])?;
    Ok(Json(
        write(
            &state,
            &principal,
            &workspace,
            Change {
                request: &body.request_id,
                operation: "restore",
                file: Some(&file),
                base: Some(&body.base_version_id),
                name: None,
                content: None,
                bytes: None,
                source: Some(&body.source_version_id),
            },
        )
        .await?,
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    name: String,
    request_id: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replace {
    base_version_id: String,
    request_id: String,
}

fn too_large() -> ApiError {
    ApiError(StatusCode::PAYLOAD_TOO_LARGE, "file_too_large")
}

// Checks write access in its own short transaction before any body byte is
// read, so an unauthorized caller cannot make the API buffer an upload and a
// slow upload holds no locks. The write rechecks everything. Returns whether
// the target file is a text file.
async fn preflight(
    state: &AppState,
    principal: &Principal,
    workspace: &str,
    file: Option<&str>,
) -> Result<Option<bool>, ApiError> {
    let mut tx = access(state, principal, workspace, true).await?;
    sqlx::query("SELECT app.lock_file_access($1::uuid, true)")
        .bind(workspace)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let mut kind = None;
    if let Some(file) = file {
        let is_text: Option<bool> = sqlx::query_scalar("SELECT object_key NOT LIKE 'pg-blob/%' FROM files WHERE workspace_id=$1::uuid AND id=$2::uuid AND current_version_id IS NOT NULL")
            .bind(workspace).bind(file).fetch_optional(&mut *tx).await.map_err(db_error)?;
        kind = Some(is_text.ok_or_else(missing)?);
    }
    tx.commit().await.map_err(db_error)?;
    Ok(kind)
}

enum Payload {
    Text(String),
    Bytes(Vec<u8>),
}

async fn read_body(
    headers: &axum::http::HeaderMap,
    body: Body,
    as_text: bool,
) -> Result<Payload, ApiError> {
    let limit = max_file_bytes();
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > limit as u64) {
        return Err(too_large());
    }
    let bytes = axum::body::to_bytes(body, limit)
        .await
        .map_err(|_| too_large())?
        .to_vec();
    if !as_text {
        return Ok(Payload::Bytes(bytes));
    }
    let content = String::from_utf8(bytes)
        .map_err(|_| ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_text"))?;
    text(&content)?;
    Ok(Payload::Text(content))
}

impl Payload {
    fn parts(&self) -> (Option<&str>, Option<&[u8]>) {
        match self {
            Payload::Text(t) => (Some(t), None),
            Payload::Bytes(b) => (None, Some(b)),
        }
    }
}

async fn upload(
    State(state): State<AppState>,
    principal: Principal,
    Path(workspace): Path<String>,
    Query(query): Query<Upload>,
    headers: axum::http::HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<FileVersion>), ApiError> {
    let name = any_filename(&query.name)?;
    request_id(&query.request_id)?;
    preflight(&state, &principal, &workspace, None).await?;
    let payload = read_body(&headers, body, is_text_name(&name)).await?;
    let (content, bytes) = payload.parts();
    let result = write(
        &state,
        &principal,
        &workspace,
        Change {
            request: &query.request_id,
            operation: "create",
            file: None,
            base: None,
            name: Some(&name),
            content,
            bytes,
            source: None,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(result)))
}

async fn replace(
    State(state): State<AppState>,
    principal: Principal,
    Path((workspace, file)): Path<(String, String)>,
    Query(query): Query<Replace>,
    headers: axum::http::HeaderMap,
    body: Body,
) -> Result<Json<FileVersion>, ApiError> {
    ids(&[&file, &query.base_version_id])?;
    request_id(&query.request_id)?;
    let is_text = preflight(&state, &principal, &workspace, Some(&file))
        .await?
        .unwrap_or(false);
    let payload = read_body(&headers, body, is_text).await?;
    let (content, bytes) = payload.parts();
    Ok(Json(
        write(
            &state,
            &principal,
            &workspace,
            Change {
                request: &query.request_id,
                operation: "update",
                file: Some(&file),
                base: Some(&query.base_version_id),
                name: None,
                content,
                bytes,
                source: None,
            },
        )
        .await?,
    ))
}

fn ascii_fallback(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || ".-_ ()".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe.trim_matches(['.', ' ', '_']).is_empty() {
        "aidrive.bin".into()
    } else {
        safe
    }
}

async fn download(
    State(state): State<AppState>,
    principal: Principal,
    Path((workspace, file, id)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    ids(&[&file, &id])?;
    let mut tx = access(&state, &principal, &workspace, false).await?;
    let result = version(&mut tx, &workspace, Some(&file), Some(&id)).await?;
    let blob: Option<Vec<u8>> = match result.content {
        Some(_) => None,
        None => Some(
            sqlx::query_scalar("SELECT b.bytes FROM file_versions v JOIN file_blobs b ON b.workspace_id=v.workspace_id AND b.sha256=v.blob_sha256 WHERE v.workspace_id=$1::uuid AND v.file_id=$2::uuid AND v.id=$3::uuid")
                .bind(&workspace).bind(&file).bind(&id)
                .fetch_optional(&mut *tx).await.map_err(db_error)?
                .ok_or_else(missing)?,
        ),
    };
    tx.commit().await.map_err(db_error)?;
    let encoded: String = result
        .name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b".-_".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let (content_type, fallback, body) = match (blob, result.content) {
        (Some(bytes), _) => (
            "application/octet-stream",
            ascii_fallback(&result.name),
            Body::from(bytes),
        ),
        (None, content) => (
            "text/plain; charset=utf-8",
            "aidrive.txt".to_owned(),
            Body::from(content.unwrap_or_default()),
        ),
    };
    Ok((
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}"),
            ),
            (header::CONTENT_SECURITY_POLICY, "sandbox".to_owned()),
        ],
        body,
    )
        .into_response())
}
// An image version shown inline by the dashboard. Only bytes that are PNG,
// JPEG or WebP by signature are served, as that exact type, in a sandbox with
// no subresources; everything else is refused and stays download-only.
async fn preview(
    State(state): State<AppState>,
    principal: Principal,
    Path((workspace, file, id)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    ids(&[&file, &id])?;
    let unavailable = || ApiError(StatusCode::UNSUPPORTED_MEDIA_TYPE, "preview_unavailable");
    let mut tx = access(&state, &principal, &workspace, false).await?;
    let result = version(&mut tx, &workspace, Some(&file), Some(&id)).await?;
    if result.content.is_some() {
        return Err(unavailable());
    }
    let bytes: Vec<u8> = sqlx::query_scalar("SELECT b.bytes FROM file_versions v JOIN file_blobs b ON b.workspace_id=v.workspace_id AND b.sha256=v.blob_sha256 WHERE v.workspace_id=$1::uuid AND v.file_id=$2::uuid AND v.id=$3::uuid")
        .bind(&workspace).bind(&file).bind(&id)
        .fetch_optional(&mut *tx).await.map_err(db_error)?
        .ok_or_else(missing)?;
    tx.commit().await.map_err(db_error)?;
    if bytes.len() > max_file_bytes() {
        return Err(too_large());
    }
    let content_type = image_type(&bytes).ok_or_else(unavailable)?;
    Ok((
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("inline; filename=\"{}\"", ascii_fallback(&result.name)),
            ),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; sandbox".to_owned(),
            ),
            (header::CACHE_CONTROL, "private, no-store".to_owned()),
        ],
        Body::from(bytes),
    )
        .into_response())
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/workspaces/{id}/files", get(list).post(create))
        .route("/workspaces/{id}/files/{file}", get(show).put(edit))
        .route("/workspaces/{id}/files/{file}/versions", get(history))
        .route(
            "/workspaces/{id}/files/{file}/versions/{version}",
            get(show_version),
        )
        .route(
            "/workspaces/{id}/files/{file}/versions/{version}/download",
            get(download),
        )
        .route(
            "/workspaces/{id}/files/{file}/versions/{version}/preview",
            get(preview),
        )
        .route(
            "/workspaces/{id}/files/{file}/versions/{version}/text",
            get(crate::text::read_text),
        )
        .route(
            "/workspaces/{id}/files/{file}/versions/{version}/extract",
            post(crate::text::request),
        )
        .route("/workspaces/{id}/files/search", get(crate::text::search))
        .route(
            "/agent/workspaces/{id}/files/{file}/versions/{version}/text",
            get(crate::text::read_text),
        )
        .route(
            "/agent/workspaces/{id}/files/{file}/versions/{version}/extract",
            post(crate::text::request),
        )
        .route(
            "/agent/workspaces/{id}/files/search",
            get(crate::text::search),
        )
        .route("/workspaces/{id}/files/{file}/restore", post(restore))
        .route("/workspaces/{id}/files/upload", post(upload))
        .route("/workspaces/{id}/files/{file}/content", put(replace))
        .route("/agent/workspaces/{id}/files/upload", post(upload))
        .route("/agent/workspaces/{id}/files/{file}/content", put(replace))
        .route(
            "/agent/workspaces/{id}/files/{file}/versions/{version}/download",
            get(download),
        )
        .route("/agent/workspaces/{id}/files", get(list).post(create))
        .route("/agent/workspaces/{id}/files/{file}", get(show).put(edit))
        .route("/agent/workspaces/{id}/files/{file}/versions", get(history))
        .route(
            "/agent/workspaces/{id}/files/{file}/versions/{version}",
            get(show_version),
        )
        .layer(middleware::map_response(
            |mut response: Response| async move {
                response
                    .headers_mut()
                    .entry(header::CACHE_CONTROL)
                    .or_insert("no-store".parse().unwrap());
                response
                    .headers_mut()
                    .insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
                response
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_limit_defaults_to_25_mib_and_is_capped() {
        assert_eq!(parse_limit(None), 25 * 1024 * 1024);
        assert_eq!(parse_limit(Some("garbage")), 25 * 1024 * 1024);
        assert_eq!(parse_limit(Some("0")), 25 * 1024 * 1024);
        assert_eq!(parse_limit(Some(" 1048576 ")), 1048576);
        assert_eq!(parse_limit(Some("999999999999")), 100 * 1024 * 1024);
    }
    // Real images from a browser's encoders (2x2 pixels).
    const PNG: &[u8] = include_bytes!("../testdata/tiny.png");
    const JPEG: &[u8] = include_bytes!("../testdata/tiny.jpg");
    const WEBP: &[u8] = include_bytes!("../testdata/tiny.webp");
    fn without(b: &[u8], at: usize) -> Vec<u8> {
        let mut v = b.to_vec();
        v.remove(at);
        v
    }
    #[test]
    fn previews_trust_the_bytes_not_the_name() {
        assert_eq!(image_type(PNG), Some("image/png"));
        assert_eq!(image_type(JPEG), Some("image/jpeg"));
        assert_eq!(image_type(WEBP), Some("image/webp"));
        let lossless = b"RIFF\x12\0\0\0WEBPVP8L\x05\0\0\0\x2f\x01\0\0\0\0";
        assert_eq!(image_type(lossless), Some("image/webp"));
        // Other formats, whatever their name says.
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\" onload=\"alert(1)\"/>";
        assert_eq!(image_type(svg), None);
        assert_eq!(image_type(b"%PDF-1.7\n1 0 obj<<>>endobj\n%%EOF\n"), None);
        assert_eq!(image_type(b"GIF89a\x01\0\x01\0\0\0\0;"), None);
        // Empty, bare wrappers and missing image data.
        assert_eq!(image_type(b""), None);
        assert_eq!(image_type(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(image_type(b"\xff\xd8\xff\0\0\0\xff\xd9"), None);
        let png_no_data = [&PNG[..33], &PNG[PNG.len() - 12..]].concat();
        assert_eq!(image_type(&png_no_data), None);
        // The fixture's scan header and data are its last 36 bytes before EOI.
        let jpeg_no_scan = [&JPEG[..JPEG.len() - 2 - 36], b"\xff\xd9"].concat();
        assert_eq!(image_type(&jpeg_no_scan), None);
        let webp_icc_only = b"RIFF\x16\0\0\0WEBPVP8X\x0a\0\0\0\x20\0\0\0\x01\0\0\x01\0\0";
        assert_eq!(image_type(webp_icc_only), None);
        let webp_ghost = b"RIFF\x0c\0\0\0WEBPVP8L\xff\0\0\0";
        assert_eq!(image_type(webp_ghost), None);
        // Truncated at the end, or inside, with the ending kept.
        for (image, at) in [
            (PNG, 20),
            (PNG, 50),
            (JPEG, 30),
            (JPEG, 0x260),
            (WEBP, 40),
            (WEBP, 500),
        ] {
            assert_eq!(image_type(&image[..image.len() - 1]), None);
            assert_eq!(image_type(&without(image, at)), None, "byte {at} removed");
        }
        // A WebP missing a byte inside a chunk, with its RIFF size made to agree.
        for at in [40, 500] {
            let mut cut = without(WEBP, at);
            cut[4] -= 1;
            assert_eq!(image_type(&cut), None, "webp byte {at} removed");
        }
        assert_eq!(image_type(&[PNG, b"x"].concat()), None);
        assert_eq!(image_type(&[WEBP, b"\0"].concat()), None);
    }
    #[test]
    fn binary_names_get_labels_and_safe_fallbacks() {
        assert!(is_text_name("A.MD") && !is_text_name("a.md.pdf"));
        assert_eq!(
            content_type_for("Deck.PPTX"),
            "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        );
        assert_eq!(content_type_for("noext"), "application/octet-stream");
        assert_eq!(
            ascii_fallback("պայմանագիր \"v2\".pdf"),
            "__________ _v2_.pdf"
        );
        assert_eq!(ascii_fallback("ֆայլ"), "aidrive.bin");
        assert!(any_filename("scan 1.png").is_ok());
        assert!(any_filename("a\\b.zip").is_err());
    }
    #[test]
    fn text_limits_count_bytes_and_reject_nul() {
        assert!(text(&"ա".repeat(MAX_BYTES / 2)).is_ok());
        assert!(text(&"ա".repeat(MAX_BYTES / 2 + 1)).is_err());
        assert!(text("bad\0text").is_err());
        assert!(text("").is_ok());
    }
    #[test]
    fn names_are_labels_for_supported_text_files() {
        assert_eq!(filename("  նշում.MD ").unwrap(), "նշում.MD");
        for name in [
            "../secret.txt",
            "C:\\secret.txt",
            "payload.html",
            "bad\n.txt",
            "",
        ] {
            assert!(filename(name).is_err());
        }
    }
}
