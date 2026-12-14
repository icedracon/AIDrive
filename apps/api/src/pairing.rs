use crate::{
    AppState,
    agents::{SCOPES, bearer_token},
    auth::{ApiError, CurrentUser, pool, token_hash, unavailable},
    workspaces::{is_uuid, scoped},
};
use axum::{
    Json, Router,
    extract::{ConnectInfo, FromRequestParts, Path, State},
    http::{HeaderMap, StatusCode, request::Parts},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv6Addr, SocketAddr},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

// Starting a pairing needs no credential, so each network address gets a
// small budget of starts per window (a code lives ten minutes). IPv6 counts
// per /64, which one host can fill with addresses. Behind a reverse proxy or
// tunnel every request shares the proxy's address and so one budget; the
// database separately caps open requests at 200 (migration 0010).
pub(crate) const STARTS_PER_WINDOW: u32 = 10;
const START_WINDOW: Duration = Duration::from_secs(600);
const TRACKED_PEERS: usize = 10_000;
static STARTS: LazyLock<Mutex<HashMap<IpAddr, (Instant, u32)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn budget_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from(u128::from(v6) & (u128::MAX << 64))),
        v4 => v4,
    }
}

fn allow_start(table: &mut HashMap<IpAddr, (Instant, u32)>, ip: IpAddr, now: Instant) -> bool {
    if table.len() >= TRACKED_PEERS {
        table.retain(|_, (since, _)| now.duration_since(*since) < START_WINDOW);
    }
    let entry = table.entry(budget_key(ip)).or_insert((now, 0));
    if now.duration_since(entry.0) >= START_WINDOW {
        *entry = (now, 0);
    }
    if entry.1 >= STARTS_PER_WINDOW {
        return false;
    }
    entry.1 += 1;
    true
}

/// The connecting address. The server always records it; only in-process
/// tests call the router without one.
pub(crate) struct Peer(Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for Peer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(Peer(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|c| c.0.ip()),
        ))
    }
}

fn map_error(error: sqlx::Error) -> ApiError {
    match error.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("AD429") => ApiError(StatusCode::TOO_MANY_REQUESTS, "too_many_attempts"),
        Some("AD409") => ApiError(StatusCode::CONFLICT, "already_used"),
        Some("42501") => ApiError(StatusCode::FORBIDDEN, "member_required"),
        Some("AD403") => ApiError(StatusCode::FORBIDDEN, "scope_above_role"),
        Some("23514") => ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request"),
        _ => unavailable(error),
    }
}

fn hex32(value: &str) -> Option<Vec<u8>> {
    (value.len() == 64)
        .then(|| {
            (0..32)
                .map(|i| u8::from_str_radix(&value[2 * i..2 * i + 2], 16).ok())
                .collect()
        })
        .flatten()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    pairing_id: String,
    client_name: String,
    token_sha256: String,
}

#[derive(Serialize)]
struct Started {
    user_code: String,
    verification_url: String,
    expires_in: u32,
}

// Unauthenticated: the client has no credential yet and sends only the
// SHA-256 of the secret it generated.
async fn start(
    State(state): State<AppState>,
    Peer(peer): Peer,
    Json(body): Json<Start>,
) -> Result<(StatusCode, Json<Started>), ApiError> {
    if let Some(ip) = peer {
        let mut table = STARTS.lock().unwrap_or_else(|e| e.into_inner());
        if !allow_start(&mut table, ip, Instant::now()) {
            return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "too_many_attempts"));
        }
    }
    let name = body.client_name.trim();
    let hash = hex32(&body.token_sha256);
    if !is_uuid(&body.pairing_id)
        || name.is_empty()
        || name.chars().count() > 80
        || name.chars().any(char::is_control)
        || hash.is_none()
    {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request",
        ));
    }
    let code: String = sqlx::query_scalar("SELECT app.start_pairing($1::uuid, $2, $3)")
        .bind(&body.pairing_id)
        .bind(name)
        .bind(hash)
        .fetch_one(pool(&state)?)
        .await
        .map_err(map_error)?;
    Ok((
        StatusCode::CREATED,
        Json(Started {
            verification_url: format!("{}/pair?code={code}", state.web_origin),
            user_code: code,
            expires_in: 600,
        }),
    ))
}

#[derive(Serialize)]
struct Status {
    status: String,
    workspace_id: Option<String>,
    workspace_name: Option<String>,
    scope: Option<String>,
    approver_email: Option<String>,
}

type StatusRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    bool,
);

// Polled by the client with the secret it generated; without it the
// pairing is indistinguishable from one that does not exist.
async fn status(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Status>, ApiError> {
    let not_found = ApiError(StatusCode::NOT_FOUND, "not_found");
    if !is_uuid(&id) {
        return Err(not_found);
    }
    let token = bearer_token(&headers)?;
    let row: Option<StatusRow> = sqlx::query_as(
        "SELECT status, workspace_id::text, workspace_name, scope, approver_email, expires_at <= now() \
         FROM app.pairing_status($1::uuid, $2)",
    )
    .bind(&id)
    .bind(token_hash(&token))
    .fetch_optional(pool(&state)?)
    .await
    .map_err(map_error)?;
    let (status, workspace_id, workspace_name, scope, approver_email, expired) =
        row.ok_or(not_found)?;
    Ok(Json(Status {
        status: if status == "pending" && expired {
            "expired".into()
        } else {
            status
        },
        workspace_id,
        workspace_name,
        scope,
        approver_email,
    }))
}

#[derive(Serialize)]
struct Pending {
    client_name: String,
    status: String,
    expires_at: String,
}

async fn lookup(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(code): Path<String>,
) -> Result<Json<Pending>, ApiError> {
    if code.len() > 32 {
        return Err(ApiError(StatusCode::NOT_FOUND, "not_found"));
    }
    let mut tx = scoped(pool(&state)?, &user.id, None).await?;
    let row: Option<(String, String, String)> = sqlx::query_as(
        "SELECT client_name, status, to_char(expires_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') \
         FROM app.lookup_pairing($1)",
    )
    .bind(&code)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_error)?;
    // Commit even when nothing matched, so the failed attempt is counted.
    tx.commit().await.map_err(map_error)?;
    let (client_name, status, expires_at) =
        row.ok_or(ApiError(StatusCode::NOT_FOUND, "not_found"))?;
    Ok(Json(Pending {
        client_name,
        status,
        expires_at,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    decision: String,
    workspace_id: Option<String>,
    scope: Option<String>,
}

#[derive(Serialize)]
struct Decided {
    status: &'static str,
    agent_id: Option<String>,
}

async fn decide(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(code): Path<String>,
    Json(body): Json<Decision>,
) -> Result<Json<Decided>, ApiError> {
    let approving = match body.decision.as_str() {
        "approved" => true,
        "denied" => false,
        _ => {
            return Err(ApiError(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_request",
            ));
        }
    };
    let scope = body.scope.as_deref().unwrap_or("files:write");
    let workspace = body.workspace_id.as_deref().filter(|w| is_uuid(w));
    if code.len() > 32 || !SCOPES.contains(&scope) || (approving && workspace.is_none()) {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_request",
        ));
    }
    let mut tx = scoped(pool(&state)?, &user.id, workspace).await?;
    let result: String = sqlx::query_scalar("SELECT app.decide_pairing($1, $2::uuid, $3, $4)")
        .bind(&code)
        .bind(workspace)
        .bind(scope)
        .bind(&body.decision)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_error)?;
    tx.commit().await.map_err(map_error)?;
    match result.as_str() {
        "not_found" => Err(ApiError(StatusCode::NOT_FOUND, "not_found")),
        "denied" => Ok(Json(Decided {
            status: "denied",
            agent_id: None,
        })),
        grant => Ok(Json(Decided {
            status: "approved",
            agent_id: Some(grant.to_owned()),
        })),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/agent/pairing", post(start))
        .route("/agent/pairing/{id}/status", post(status))
        .route("/pairing/{code}", get(lookup))
        .route("/pairing/{code}/decision", post(decide))
}

#[cfg(test)]
mod tests {
    use super::{START_WINDOW, STARTS_PER_WINDOW, allow_start, hex32};
    use std::{
        collections::HashMap,
        net::IpAddr,
        time::{Duration, Instant},
    };

    #[test]
    fn each_address_gets_a_budget_of_starts_per_window() {
        let mut table = HashMap::new();
        let t0 = Instant::now();
        let a: IpAddr = "192.0.2.1".parse().unwrap();
        let b: IpAddr = "192.0.2.2".parse().unwrap();
        for _ in 0..STARTS_PER_WINDOW {
            assert!(allow_start(&mut table, a, t0));
        }
        assert!(!allow_start(&mut table, a, t0), "over budget");
        assert!(
            !allow_start(&mut table, a, t0 + START_WINDOW - Duration::from_secs(1)),
            "still inside the window"
        );
        assert!(
            allow_start(&mut table, b, t0),
            "another address has its own budget"
        );
        assert!(
            allow_start(&mut table, a, t0 + START_WINDOW),
            "a new window starts afresh"
        );
    }

    #[test]
    fn ipv6_counts_per_64_and_mapped_ipv4_as_ipv4() {
        let mut table = HashMap::new();
        let t0 = Instant::now();
        for i in 0..STARTS_PER_WINDOW {
            let ip: IpAddr = format!("2001:db8:1:2::{:x}", i + 1).parse().unwrap();
            assert!(allow_start(&mut table, ip, t0));
        }
        let same_64: IpAddr = "2001:db8:1:2:ffff::1".parse().unwrap();
        assert!(
            !allow_start(&mut table, same_64, t0),
            "one /64 shares a budget"
        );
        let other_64: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert!(allow_start(&mut table, other_64, t0));
        for _ in 0..STARTS_PER_WINDOW {
            assert!(allow_start(&mut table, "198.51.100.9".parse().unwrap(), t0));
        }
        let mapped: IpAddr = "::ffff:198.51.100.9".parse().unwrap();
        assert!(
            !allow_start(&mut table, mapped, t0),
            "IPv4-mapped IPv6 is the same address"
        );
    }

    #[test]
    fn token_hashes_must_be_exactly_32_hex_bytes() {
        assert_eq!(hex32(&"ab".repeat(32)).map(|v| v.len()), Some(32));
        assert!(hex32(&"ab".repeat(31)).is_none());
        assert!(hex32(&"zz".repeat(32)).is_none());
    }
}
