// Membership writes by a space's owner and account creation by the
// installation's owner (migration 0036). Only a signed-in person reaches
// these routes; assistant keys are refused by the session check and again in
// the database.
use crate::{
    AppState,
    auth::{ApiError, CurrentUser, check_new_password, hash_password, pool, unavailable},
    workspaces::{is_uuid, scoped},
};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{patch, post},
};
use serde::{Deserialize, Serialize};

const ROLES: [&str; 3] = ["owner", "editor", "viewer"];
const NOT_FOUND: ApiError = ApiError(StatusCode::NOT_FOUND, "not_found");

fn map_error(error: sqlx::Error) -> ApiError {
    match error.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("P0002") => NOT_FOUND,
        Some("42501") => ApiError(StatusCode::FORBIDDEN, "owner_required"),
        Some("AD404") => ApiError(StatusCode::NOT_FOUND, "account_not_found"),
        Some("23505") => ApiError(StatusCode::CONFLICT, "already_member"),
        Some("23000") => ApiError(StatusCode::CONFLICT, "last_owner"),
        _ => unavailable(error),
    }
}

fn valid_role(role: &str) -> Result<(), ApiError> {
    if ROLES.contains(&role) {
        Ok(())
    } else {
        Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_role"))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewMember {
    email: String,
    role: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewRole {
    role: String,
}

#[derive(Serialize)]
struct Member {
    user_id: String,
    email: String,
    role: String,
}

#[derive(Serialize)]
struct MemberBody {
    member: Member,
}

fn member((user_id, email, role): (String, String, String)) -> Json<MemberBody> {
    Json(MemberBody {
        member: Member {
            user_id,
            email,
            role,
        },
    })
}

async fn add(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<NewMember>,
) -> Result<(StatusCode, Json<MemberBody>), ApiError> {
    if !is_uuid(&id) {
        return Err(NOT_FOUND);
    }
    valid_role(&body.role)?;
    let mut tx = scoped(pool(&state)?, &user.id, Some(&id)).await?;
    let row =
        sqlx::query_as("SELECT user_id::text, email, role FROM app.add_member($1::uuid, $2, $3)")
            .bind(&id)
            .bind(&body.email)
            .bind(&body.role)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_error)?;
    tx.commit().await.map_err(map_error)?;
    Ok((StatusCode::CREATED, member(row)))
}

async fn change(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, target)): Path<(String, String)>,
    Json(body): Json<NewRole>,
) -> Result<Json<MemberBody>, ApiError> {
    if !is_uuid(&id) || !is_uuid(&target) {
        return Err(NOT_FOUND);
    }
    valid_role(&body.role)?;
    let mut tx = scoped(pool(&state)?, &user.id, Some(&id)).await?;
    let row = sqlx::query_as(
        "SELECT user_id::text, email, role FROM app.set_member_role($1::uuid, $2::uuid, $3)",
    )
    .bind(&id)
    .bind(&target)
    .bind(&body.role)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_error)?;
    tx.commit().await.map_err(map_error)?;
    Ok(member(row))
}

async fn remove(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, target)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    if !is_uuid(&id) || !is_uuid(&target) {
        return Err(NOT_FOUND);
    }
    let mut tx = scoped(pool(&state)?, &user.id, Some(&id)).await?;
    sqlx::query("SELECT app.remove_member($1::uuid, $2::uuid)")
        .bind(&id)
        .bind(&target)
        .execute(&mut *tx)
        .await
        .map_err(map_error)?;
    tx.commit().await.map_err(map_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewAccount {
    email: String,
    password: String,
}

#[derive(Serialize)]
struct Account {
    id: String,
    email: String,
}

#[derive(Serialize)]
struct AccountBody {
    user: Account,
}

// Starts no session: the caller stays signed in as themselves.
async fn create_account(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(body): Json<NewAccount>,
) -> Result<(StatusCode, Json<AccountBody>), ApiError> {
    check_new_password(&body.email, &body.password)?;
    let hash = hash_password(body.password).await?;
    let email = body.email.trim().to_lowercase();
    let mut tx = scoped(pool(&state)?, &user.id, None).await?;
    let id: String = sqlx::query_scalar("SELECT app.create_account($1, $2)::text")
        .bind(&email)
        .bind(hash)
        .fetch_one(&mut *tx)
        .await
        .map_err(
            |error| match error.as_database_error().and_then(|e| e.code()).as_deref() {
                Some("42501") => ApiError(StatusCode::FORBIDDEN, "owner_required"),
                Some("23505") => ApiError(StatusCode::CONFLICT, "email_taken"),
                Some("23514") => ApiError(StatusCode::UNPROCESSABLE_ENTITY, "invalid_email"),
                _ => unavailable(error),
            },
        )?;
    tx.commit().await.map_err(map_error)?;
    Ok((
        StatusCode::CREATED,
        Json(AccountBody {
            user: Account { id, email },
        }),
    ))
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/workspaces/{id}/members", post(add))
        .route(
            "/workspaces/{id}/members/{user}",
            patch(change).delete(remove),
        )
        .route("/accounts", post(create_account))
}
