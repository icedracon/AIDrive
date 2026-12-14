// Role requests (migration 0038): an assistant asks for medium or grand for
// the chat it runs in; the owner approves or denies, on the web or from the
// desktop app with its device token; the asking chat claims a time-boxed
// child token with a secret only it holds. The key's own role never changes.
use crate::{
    AppState,
    auth::{ApiError, CurrentUser, new_token, pool, token_hash, unavailable},
    files::{Principal, access, ids},
    local,
    workspaces::scoped,
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

fn error(e: sqlx::Error) -> ApiError {
    match e.as_database_error().and_then(|d| d.code()).as_deref() {
        Some("42501") => ApiError(StatusCode::NOT_FOUND, "not_found"),
        Some("P0002") => ApiError(StatusCode::NOT_FOUND, "not_found"),
        Some("23514") => ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request"),
        Some("AD403") => ApiError(StatusCode::FORBIDDEN, "insufficient_scope"),
        Some("AD411") => ApiError(StatusCode::CONFLICT, "already_has_role"),
        Some("AD412") => ApiError(StatusCode::CONFLICT, "not_pending"),
        Some("AD413") => ApiError(StatusCode::FORBIDDEN, "not_grantable"),
        Some("AD414") => ApiError(StatusCode::CONFLICT, "request_pending"),
        Some("AD423") => ApiError(StatusCode::FORBIDDEN, "elevated_session"),
        Some("AD429") => ApiError(StatusCode::TOO_MANY_REQUESTS, "too_many_requests"),
        _ => {
            tracing::warn!(kind = crate::error_kind(&e), "role request query failed");
            ApiError(StatusCode::SERVICE_UNAVAILABLE, "unavailable")
        }
    }
}

fn scope_of(role: &str) -> Result<&'static str, ApiError> {
    match role {
        "medium" => Ok("review:accept"),
        "grand" => Ok("grand"),
        _ => Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_role")),
    }
}

fn role_of(scope: &str) -> &'static str {
    if scope == "grand" { "grand" } else { "medium" }
}

fn minutes(value: Option<i32>) -> Result<Option<i32>, ApiError> {
    match value {
        None | Some(60) | Some(480) | Some(1440) => Ok(value),
        Some(_) => Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_duration",
        )),
    }
}

fn hex32(text: &str) -> Result<Vec<u8>, ApiError> {
    let bad = || ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request");
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    (0..32)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).map_err(|_| bad()))
        .collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewRequest {
    chat_id: String,
    role: String,
    reason: String,
    minutes: Option<i32>,
    label: Option<String>,
    /// SHA-256 (hex) of a secret the asking process keeps in memory.
    claim_sha256: String,
}

async fn request(
    State(state): State<AppState>,
    principal: Principal,
    Path(workspace): Path<String>,
    Json(body): Json<NewRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    ids(&[&workspace, &body.chat_id])?;
    let scope = scope_of(&body.role)?;
    let requested = minutes(body.minutes)?;
    let claim = hex32(&body.claim_sha256)?;
    let mut tx = access(&state, &principal, &workspace, false).await?;
    let (id, expires): (String, String) = sqlx::query_as(
        "SELECT request_id::text, request_expires::text FROM app.request_role($1::uuid, $2::uuid, $3, $4, $5, $6, $7)",
    )
    .bind(&workspace)
    .bind(&body.chat_id)
    .bind(scope)
    .bind(&body.reason)
    .bind(requested)
    .bind(&body.label)
    .bind(claim)
    .fetch_one(&mut *tx)
    .await
    .map_err(error)?;
    tx.commit().await.map_err(unavailable)?;
    Ok((
        StatusCode::CREATED,
        Json(
            serde_json::json!({ "request_id": id, "expires_at": expires, "role": role_of(scope) }),
        ),
    ))
}

async fn status(
    State(state): State<AppState>,
    principal: Principal,
    Path((workspace, request)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ids(&[&workspace, &request])?;
    let mut tx = access(&state, &principal, &workspace, false).await?;
    let row: Option<(String, String, Option<i32>, bool)> = sqlx::query_as(
        "SELECT status, scope, granted_minutes, until_revoked FROM app.role_request_status($1::uuid, $2::uuid)",
    )
    .bind(&workspace)
    .bind(&request)
    .fetch_optional(&mut *tx)
    .await
    .map_err(error)?;
    tx.commit().await.map_err(unavailable)?;
    let (status, scope, granted, forever) =
        row.ok_or(ApiError(StatusCode::NOT_FOUND, "not_found"))?;
    Ok(Json(serde_json::json!({
        "status": status, "role": role_of(&scope), "minutes": granted, "until_revoked": forever,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimBody {
    claim_secret: String,
}

// The child token is shown once, to the process that proved the secret.
async fn claim(
    State(state): State<AppState>,
    principal: Principal,
    Path((workspace, request)): Path<(String, String)>,
    Json(body): Json<ClaimBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ids(&[&workspace, &request])?;
    if body.claim_secret.len() != 64 || !body.claim_secret.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request",
        ));
    }
    let (secret, secret_hash) = new_token();
    let token = format!("{}{secret}", crate::agents::PREFIX);
    let mut tx = access(&state, &principal, &workspace, false).await?;
    let (id, scope, expires): (String, String, Option<String>) = sqlx::query_as(
        "SELECT elevation_id::text, elevation_scope, elevation_expires::text FROM app.claim_role_elevation($1::uuid, $2::uuid, $3, $4)",
    )
    .bind(&workspace)
    .bind(&request)
    .bind(token_hash(&body.claim_secret))
    .bind(token_hash(&token))
    .fetch_one(&mut *tx)
    .await
    .map_err(error)?;
    tx.commit().await.map_err(unavailable)?;
    drop(secret_hash);
    Ok(Json(serde_json::json!({
        "elevation_id": id, "token": token, "role": role_of(&scope), "expires_at": expires,
    })))
}

#[derive(Serialize)]
struct Pending {
    id: String,
    workspace_id: String,
    workspace_name: String,
    agent_name: String,
    client: String,
    chat_id: String,
    chat_label: Option<String>,
    chat_cwd: Option<String>,
    role: &'static str,
    reason: String,
    minutes: Option<i32>,
    created_at: String,
    expires_at: String,
}

type PendingRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    String,
    String,
    Option<i32>,
    String,
    String,
);

async fn pending_for(
    state: &AppState,
    user: &str,
    workspace: Option<&str>,
) -> Result<Vec<Pending>, ApiError> {
    let mut tx = scoped(pool(state)?, user, workspace).await?;
    let rows: Vec<PendingRow> = sqlx::query_as(
        "SELECT id::text, workspace_id::text, workspace_name, agent_name, client, chat_id::text, chat_label, chat_cwd, scope, reason, requested_minutes, created_at::text, expires_at::text FROM app.owner_role_requests($1::uuid)",
    )
    .bind(workspace)
    .fetch_all(&mut *tx)
    .await
    .map_err(error)?;
    tx.commit().await.map_err(unavailable)?;
    Ok(rows
        .into_iter()
        .map(|r| Pending {
            id: r.0,
            workspace_id: r.1,
            workspace_name: r.2,
            agent_name: r.3,
            client: r.4,
            chat_id: r.5,
            chat_label: r.6,
            chat_cwd: r.7,
            role: role_of(&r.8),
            reason: r.9,
            minutes: r.10,
            created_at: r.11,
            expires_at: r.12,
        })
        .collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    approve: bool,
    /// 60, 480 or 1440; absent or null with approve means until revoked.
    minutes: Option<i32>,
}

async fn decide_as(
    state: &AppState,
    user: &str,
    workspace: &str,
    request: &str,
    body: &Decision,
) -> Result<Json<serde_json::Value>, ApiError> {
    ids(&[workspace, request])?;
    let granted = minutes(body.minutes)?;
    let mut tx = scoped(pool(state)?, user, Some(workspace)).await?;
    let outcome: String =
        sqlx::query_scalar("SELECT app.decide_role_request($1::uuid, $2::uuid, $3, $4)")
            .bind(workspace)
            .bind(request)
            .bind(body.approve)
            .bind(granted)
            .fetch_one(&mut *tx)
            .await
            .map_err(error)?;
    tx.commit().await.map_err(unavailable)?;
    match outcome.as_str() {
        "approved" | "denied" => Ok(Json(serde_json::json!({ "status": outcome }))),
        "not_found" => Err(ApiError(StatusCode::NOT_FOUND, "not_found")),
        _ => Err(ApiError(StatusCode::CONFLICT, "not_pending")),
    }
}

// The web app, as the signed-in owner.
async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(workspace): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ids(&[&workspace])?;
    let pending = pending_for(&state, &user.id, Some(&workspace)).await?;
    Ok(Json(serde_json::json!({ "requests": pending })))
}

async fn decide(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((workspace, request)): Path<(String, String)>,
    Json(body): Json<Decision>,
) -> Result<Json<serde_json::Value>, ApiError> {
    decide_as(&state, &user.id, &workspace, &request, &body).await
}

type ElevationRow = (
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    Option<String>,
);

async fn elevations(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(workspace): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ids(&[&workspace])?;
    let mut tx = scoped(pool(&state)?, &user.id, Some(&workspace)).await?;
    let rows: Vec<ElevationRow> = sqlx::query_as(
        "SELECT id::text, agent_name, chat_id::text, chat_label, scope, created_at::text, expires_at::text FROM app.workspace_elevations($1::uuid)",
    )
    .bind(&workspace)
    .fetch_all(&mut *tx)
    .await
    .map_err(error)?;
    tx.commit().await.map_err(unavailable)?;
    let list: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|(id, agent, chat, label, scope, created, expires)| {
            serde_json::json!({"id": id, "agent_name": agent, "chat_id": chat, "chat_label": label,
                "role": role_of(&scope), "created_at": created, "expires_at": expires})
        })
        .collect();
    Ok(Json(serde_json::json!({ "elevations": list })))
}

async fn revoke(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((workspace, elevation)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    ids(&[&workspace, &elevation])?;
    let mut tx = scoped(pool(&state)?, &user.id, Some(&workspace)).await?;
    let done: bool = sqlx::query_scalar("SELECT app.revoke_elevation($1::uuid, $2::uuid)")
        .bind(&workspace)
        .bind(&elevation)
        .fetch_one(&mut *tx)
        .await
        .map_err(error)?;
    tx.commit().await.map_err(unavailable)?;
    if done {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError(StatusCode::NOT_FOUND, "not_found"))
    }
}

// The desktop app, as the owner of this computer (its device token).
async fn device_list(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user = local::local_owner(&state, &headers).await?;
    let pending = pending_for(&state, &user, None).await?;
    Ok(Json(serde_json::json!({ "requests": pending })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceDecision {
    workspace_id: String,
    approve: bool,
    minutes: Option<i32>,
}

async fn device_decide(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(request): Path<String>,
    Json(body): Json<DeviceDecision>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let user = local::local_owner(&state, &headers).await?;
    let decision = Decision {
        approve: body.approve,
        minutes: body.minutes,
    };
    decide_as(&state, &user, &body.workspace_id, &request, &decision).await
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/agent/workspaces/{id}/role-requests", post(request))
        .route(
            "/agent/workspaces/{id}/role-requests/{request}",
            get(status),
        )
        .route(
            "/agent/workspaces/{id}/role-requests/{request}/claim",
            post(claim),
        )
        .route("/workspaces/{id}/role-requests", get(list))
        .route(
            "/workspaces/{id}/role-requests/{request}/decision",
            post(decide),
        )
        .route("/workspaces/{id}/elevations", get(elevations))
        .route(
            "/workspaces/{id}/elevations/{elevation}/revoke",
            post(revoke),
        )
        .route("/agent/local/role-requests", get(device_list))
        .route(
            "/agent/local/role-requests/{request}/decision",
            post(device_decide),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_durations_and_secrets_are_checked_before_the_database() {
        assert_eq!(scope_of("grand").ok(), Some("grand"));
        assert_eq!(scope_of("medium").ok(), Some("review:accept"));
        assert!(scope_of("owner").is_err() && scope_of("files:write").is_err());
        assert!(minutes(Some(60)).is_ok() && minutes(None).is_ok());
        assert!(minutes(Some(30)).is_err() && minutes(Some(0)).is_err());
        assert_eq!(hex32(&"ab".repeat(32)).unwrap().len(), 32);
        assert!(hex32("abc").is_err() && hex32(&"zz".repeat(32)).is_err());
        assert_eq!(role_of("review:accept"), "medium");
    }
}
