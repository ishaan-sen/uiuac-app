use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get, post, put},
};
use axum_extra::extract::{CookieJar, cookie::Cookie};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqlitePool};
use std::borrow::Cow;
use std::process::Stdio;
use tokio::{io::AsyncWriteExt, process::Command};

#[cfg(test)]
mod tests;

#[derive(thiserror::Error, Debug)]
enum BackendError {
    #[error("Database error: {0}")]
    DbError(#[from] sqlx::Error),
    #[error("Hash error: {0}")]
    HashError(#[from] argon2::password_hash::Error),
}

/// Possible formats that can be emitted by compile/run orders
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Emit {
    Interpreter,
    Uir,
    Tir,
    Uasm,
}

impl Emit {
    fn as_str(&self) -> &'static str {
        match self {
            Emit::Interpreter => "interpreted",
            Emit::Uir => "uir",
            Emit::Tir => "tir",
            Emit::Uasm => "uasm",
        }
    }
}

#[derive(Clone)]
struct AppState {
    db: SqlitePool,
}

#[tokio::main]
async fn main() {
    // Create database connection
    let db = SqlitePool::connect("sqlite:database.db?mode=rwc")
        .await
        .unwrap();

    // Initialize the database schema from an SQL file
    // Will not mangle the database if it has already been initialized previously
    sqlx::query(include_str!("init_db.sql"))
        .execute(&db)
        .await
        .unwrap();

    // If there aren't any admin accounts (for instance, because the only admin)
    // deleted their own account or revoked their own admin privileges, create a
    // new admin account with default username "admin" and password "admin"
    affirm_admin_exists(&db).await.unwrap();

    let app = create_app(db);

    // Listen for requests
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .unwrap();

    axum::serve(listener, app).await.unwrap();
}

fn create_app(db: SqlitePool) -> Router {
    let state = AppState { db };

    // Bind handler functions to all API endpoints.
    Router::new()
        .route("/api/compile", post(compile_handler))
        .route("/api/interpret", post(run_interpreter))
        .route("/api/format", post(format_code))
        .route("/api/register", post(register))
        .route("/api/authenticate", axum::routing::head(authenticate))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/logout/{target_session_id}", post(logout))
        .route("/api/logout_all", post(logout_all))
        .route("/api/logout_all/{target_user}", post(logout_all))
        .route("/api/session", get(list_sessions))
        .route("/api/user", get(list_users))
        .route("/api/user/{target_user}", get(fetch_user))
        .route("/api/user/{target_user}", delete(delete_user))
        .route("/api/user/{target_user}/is_admin", put(update_admin_status))
        .route("/api/user/{target_user}/is_admin", get(fetch_is_user_admin))
        .route("/api/snippet", post(save_snippet))
        .route("/api/snippet/{uuid}", put(save_snippet))
        .route("/api/snippet", get(list_snippets))
        .route("/api/snippet/{uuid}", get(fetch_snippet))
        .route("/api/snippet/{uuid}", delete(delete_snippet))
        .with_state(state)
}

/// Ensure database administrability by making sure there exists at least one admin account
///
/// If no admin accounts exist, this will create one with default credentials of "admin" and "admin"
async fn affirm_admin_exists(db: &SqlitePool) -> Result<(), BackendError> {
    let admin_count: u32 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE is_admin = 1;")
        .fetch_one(db)
        .await?;
    if admin_count == 0 {
        // No admins exist, create a default admin user
        let default_admin_password = b"admin";
        let argon = Argon2::default();
        let password_hash = argon.hash_password(default_admin_password)?.to_string();
        sqlx::query(
            "
            INSERT OR REPLACE INTO users (username, password_hash, is_admin)
            VALUES ('admin', ?, 1);
        ",
        )
        .bind(password_hash)
        .execute(db)
        .await?;
    }
    Ok(())
}

#[derive(Deserialize)]
struct RegisterPayload {
    username: String,
    password: String,
}
/// Register a new user
async fn register(
    State(state): State<AppState>,
    Json(payload): Json<RegisterPayload>,
) -> Result<StatusCode, StatusCode> {
    // Create a cryptographically secure salted hash of the user's password to
    // store in the database.
    let argon = Argon2::default();
    let password_hash = argon
        .hash_password(payload.password.as_bytes())
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .to_string();

    // Attempt to add the user to the database. If the username already
    // exists, this operation will fail and cause the endpoint to return
    // HTTP 409 (Conflict).
    sqlx::query("INSERT INTO users (username, password_hash) VALUES (?, ?);")
        .bind(payload.username)
        .bind(password_hash)
        .execute(&state.db)
        .await
        .map_err(|_| StatusCode::CONFLICT)?;

    Ok(StatusCode::CREATED)
}

#[derive(Deserialize)]
struct LoginPayload {
    username: String,
    password: String,
}
/// Log in an existing user and return a session cookie
async fn login(
    State(state): State<AppState>,
    cookies: CookieJar,
    Json(payload): Json<LoginPayload>,
) -> Result<(StatusCode, CookieJar), StatusCode> {
    // Look up the given username in the database and, if it exists, securely
    // check the submitted password against the salted hash. If this check
    // fails or the username doesn't exist, we return HTTP 401 (Unauthorized)
    // regardless, meaning an unauthorized user cannot use this endpoint to
    // find out what account names exist.
    let argon = Argon2::default();
    if let Some(expected_hash) =
        sqlx::query_scalar::<_, String>("SELECT password_hash FROM users WHERE username = ?;")
            .bind(&payload.username)
            .fetch_optional(&state.db)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        && let parsed_hash =
            PasswordHash::new(&expected_hash).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        && match argon.verify_password(payload.password.as_bytes(), &parsed_hash) {
            Ok(_) => true,
            Err(argon2::password_hash::Error::PasswordInvalid) => false,
            _ => return Err(StatusCode::INTERNAL_SERVER_ERROR),
        }
    {
        // Create a random 128 bit string and put it in hex format to make
        // the user's session cookie.
        let int: u128 = rand::random();
        let cookie = format!("{int:032x}");

        sqlx::query("INSERT INTO sessions (cookie, user) VALUES (?, ?);")
            .bind(&cookie)
            .bind(payload.username)
            .execute(&state.db)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

        // Send the session cookie under the name "session" via the standard
        // `Set-Cookie` response header. The specifics here are handled by
        // the Rust library using its `CookieJar` type.
        let updated_cookies = cookies.add(Cookie::new("session", cookie));

        Ok((StatusCode::NO_CONTENT, updated_cookies))
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// Get the signed-in user corresponding to the current session cookie, if any
async fn get_cookie_user(state: &AppState, cookies: &CookieJar) -> Option<String> {
    match cookies.get("session") {
        Some(cookie) => get_cookie_user_impl(state, cookie.value()).await,
        None => None,
    }
}

/// Get the signed-in user corresponding to some session cookie, if any
async fn get_cookie_user_impl(state: &AppState, cookie: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>("SELECT user FROM active_sessions WHERE cookie = ?;")
        .bind(cookie)
        .fetch_one(&state.db)
        .await
        .ok()
}

/// Check if a user has admin status, falling back to false for nonexistent users
async fn is_user_admin(state: &AppState, user: &str) -> bool {
    sqlx::query_scalar("SELECT is_admin FROM users WHERE username = ?;")
        .bind(user)
        .fetch_one(&state.db)
        .await
        .unwrap_or(false)
}

/// Check if the currently signed-in user is an admin
async fn is_cookie_admin(state: &AppState, cookies: &CookieJar) -> bool {
    if let Some(user) = get_cookie_user(state, cookies).await {
        is_user_admin(state, &user).await
    } else {
        false
    }
}

/// Check if the currently signed-in user is authorized to manage the given
/// user. This is only the case if the target user is the signed-in user or
/// the signed-in user is an admin.
async fn is_authorized_for_user(state: &AppState, cookies: &CookieJar, user: &str) -> bool {
    let Some(this_user) = get_cookie_user(state, cookies).await else {
        return false;
    };
    this_user == user || is_user_admin(state, &this_user).await
}

/// Check if the currently signed-in user is authorized to manage the user
/// whose signin corresponds to the given cookie.
async fn is_authorized_for_cookie(state: &AppState, cookies: &CookieJar, cookie: &str) -> bool {
    let Some(that_user) = get_cookie_user_impl(state, cookie).await else {
        return false;
    };
    is_authorized_for_user(state, cookies, &that_user).await
}

/// Update the `accessed_at` timestamp of the currently signed-in user's
/// session cookie. This function is invoked anywhere the session cookie
/// is used, and delays the session from timing out due to inactivity.
async fn refresh_session(state: &AppState, cookies: &CookieJar) {
    if let Some(cookie) = cookies.get("session") {
        let _ = sqlx::query(
            "
                UPDATE sessions SET accessed_at = CURRENT_TIMESTAMP
                WHERE cookie in (SELECT cookie FROM active_sessions)
                    AND cookie = ?;
            ",
        )
        .bind(cookie.value())
        .execute(&state.db)
        .await;
    }
}

/// Convenience endpoint for checking if the current cookie is valid
///
/// Returns HTTP 204 (No Content) on successful authentication or
/// HTTP 401 (Unauthorized) on unsuccessful.
async fn authenticate(State(state): State<AppState>, cookies: CookieJar) -> StatusCode {
    refresh_session(&state, &cookies).await;
    match get_cookie_user(&state, &cookies).await {
        Some(_) => StatusCode::NO_CONTENT,
        None => StatusCode::UNAUTHORIZED,
    }
}

/// Endpoint to log out a specific session
///
/// By default, this logs out the currenty signed-in session, but it can
/// optionally be provided a specific session ID to log out. In the latter
/// case, the signed-in user must have permission to sign out the target
/// session, meaning it is either one of that user's own sessions or the
/// signed-in user is an admin and thus allowed to log out anyone. Also
/// note that for security, a session ID is not the same as a session's
/// cookie. The former is what is sent to an admin when they list active
/// sessions, and what is provided to this endpoint.
async fn logout(
    State(state): State<AppState>,
    target_session_id: Option<Path<String>>,
    cookies: CookieJar,
) -> StatusCode {
    refresh_session(&state, &cookies).await;
    if let Some(cookie) = cookies.get("session")
        && let Some(target_cookie) = match target_session_id {
            None => Some(Cow::from(cookie.value())),
            Some(Path(target_session_id)) => {
                sqlx::query_scalar::<_, String>("SELECT cookie FROM active_sessions WHERE id = ?;")
                    .bind(target_session_id)
                    .fetch_one(&state.db)
                    .await
                    .ok()
                    .map(Cow::from)
            }
        }
        && is_authorized_for_cookie(&state, &cookies, &target_cookie).await
        && sqlx::query("DELETE FROM sessions WHERE cookie = ?;")
            .bind(&target_cookie)
            .execute(&state.db)
            .await
            .is_ok()
    {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::UNAUTHORIZED
    }
}

/// Endpoint to log out all sessions belonging to a user
///
/// Similarly to the session logout endpoint, this defaults to the current
/// user, but can be provided a target username, in which case the current
/// user must either be the target user or be an admin.
async fn logout_all(
    State(state): State<AppState>,
    target_user: Option<Path<String>>,
    cookies: CookieJar,
) -> StatusCode {
    refresh_session(&state, &cookies).await;
    if let Some(target_user) = match target_user {
        None => get_cookie_user(&state, &cookies).await,
        Some(Path(target_user)) => is_authorized_for_user(&state, &cookies, &target_user)
            .await
            .then_some(target_user),
    } {
        match sqlx::query("DELETE FROM sessions WHERE user = ?;")
            .bind(target_user)
            .execute(&state.db)
            .await
        {
            Ok(_) => StatusCode::NO_CONTENT,
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    } else {
        StatusCode::UNAUTHORIZED
    }
}

#[derive(Serialize, FromRow)]
struct SessionMetadata {
    id: String,
    user: String,
    created_at: i64,
    accessed_at: i64,
}
/// Endpoint to list active sessions
///
/// This endpoint is only allowed for admin users, and lists all active
/// sessions across all users, including each session's corresponding
/// username, session ID, and timestamp metadata.
async fn list_sessions(
    State(state): State<AppState>,
    cookies: CookieJar,
) -> Result<Json<Vec<SessionMetadata>>, StatusCode> {
    refresh_session(&state, &cookies).await;
    if !is_cookie_admin(&state, &cookies).await {
        return Err(StatusCode::UNAUTHORIZED);
    }
    sqlx::query_as(
        "
            SELECT
                id, user,
                unixepoch(created_at) as created_at,
                unixepoch(accessed_at) as accessed_at
            FROM sessions;
        ",
    )
    .fetch_all(&state.db)
    .await
    .map(Json)
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// Endpoint to delete a user account
///
/// By default, acts on the current user, but can also be provided a target
/// username, in which case the current user must be either the target or an
/// admin. Deleting a user will also delete all of their active sessions and
/// all of their saved snippets.
async fn delete_user(
    State(state): State<AppState>,
    target_user: Option<Path<String>>,
    cookies: CookieJar,
) -> StatusCode {
    refresh_session(&state, &cookies).await;
    if let Some(target_user) = match target_user {
        None => get_cookie_user(&state, &cookies).await,
        Some(Path(target_user)) => is_authorized_for_user(&state, &cookies, &target_user)
            .await
            .then_some(target_user),
    } {
        match sqlx::query("DELETE FROM users WHERE username = ?;")
            .bind(target_user)
            .execute(&state.db)
            .await
        {
            Ok(_) => StatusCode::NO_CONTENT,
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    } else {
        StatusCode::UNAUTHORIZED
    }
}

/// Endpoint to change whether a user is an admin
///
/// This is only allowed for use by admins.
async fn update_admin_status(
    State(state): State<AppState>,
    Path(target_user): Path<String>,
    cookies: CookieJar,
    Json(body): Json<bool>,
) -> StatusCode {
    refresh_session(&state, &cookies).await;
    if !is_cookie_admin(&state, &cookies).await {
        return StatusCode::UNAUTHORIZED;
    }
    match sqlx::query("UPDATE users SET is_admin = ? WHERE username = ?;")
        .bind(body)
        .bind(&target_user)
        .execute(&state.db)
        .await
    {
        Ok(result) => {
            if result.rows_affected() == 0 {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::NO_CONTENT
            }
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

#[derive(Serialize, FromRow, Debug)]
struct UserMetadata {
    username: String,
    is_admin: bool,
    created_at: i64,
}
/// Endpoint to list all user accounts
///
/// Only allowed for admins.
async fn list_users(
    State(state): State<AppState>,
    cookies: CookieJar,
) -> Result<Json<Vec<UserMetadata>>, StatusCode> {
    refresh_session(&state, &cookies).await;
    if !is_cookie_admin(&state, &cookies).await {
        return Err(StatusCode::UNAUTHORIZED);
    }
    sqlx::query_as("SELECT username, is_admin, unixepoch(created_at) as created_at FROM users;")
        .fetch_all(&state.db)
        .await
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// Endpoint to fetch metadata about a specific user
///
/// Current user must be the target user or be an admin.
async fn fetch_user(
    State(state): State<AppState>,
    Path(target_user): Path<String>,
    cookies: CookieJar,
) -> Result<Json<UserMetadata>, StatusCode> {
    refresh_session(&state, &cookies).await;

    if !is_authorized_for_user(&state, &cookies, &target_user).await {
        return Err(StatusCode::UNAUTHORIZED);
    }

    let user = sqlx::query_as(
        "
            SELECT username, is_admin, unixepoch(created_at) as created_at
            FROM users
            WHERE username = ?;
        ",
    )
    .bind(target_user)
    .fetch_one(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(user))
}

/// Endpoint to check if the target user is an admin
///
/// Current user must be the target user or be an admin.
async fn fetch_is_user_admin(
    State(state): State<AppState>,
    Path(target_user): Path<String>,
    cookies: CookieJar,
) -> Result<Json<bool>, StatusCode> {
    refresh_session(&state, &cookies).await;

    if !is_authorized_for_user(&state, &cookies, &target_user).await {
        return Err(StatusCode::UNAUTHORIZED);
    }

    let user = sqlx::query_scalar("SELECT is_admin as created_at FROM users WHERE username = ?;")
        .bind(target_user)
        .fetch_one(&state.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(user))
}

#[derive(Deserialize)]
struct SaveSnippetPayload {
    is_public: bool,
    title: String,
    content: String,
}
#[derive(Serialize)]
struct SaveSnippetResponse {
    uuid: String,
}
/// Endpoint to save a code snippet to the database
///
/// Requires the user to be signed in. If no UUID is provided, a new UUID is
/// created for the snippet and returned in the response. If a UUID is
/// provided, it must exist and must be owned by the current user unless the
/// current user is an admin. If so, the existing entry is overwritten with
/// the new one.
/// Success can return either HTTP 201 (Created) or HTTP 200 (OK) depending
/// on whether a new snippet was created or an existing one was overwritten.
async fn save_snippet(
    State(state): State<AppState>,
    uuid: Option<Path<String>>,
    cookies: CookieJar,
    snippet: Json<SaveSnippetPayload>,
) -> Result<(StatusCode, Json<SaveSnippetResponse>), StatusCode> {
    refresh_session(&state, &cookies).await;
    let uuid = uuid.map(|Path(uuid)| uuid);
    // If the user is signed out, fail immediately
    let Some(user) = get_cookie_user(&state, &cookies).await else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    let (uuid, is_new) = match uuid {
        // Attempting to overwrite an existing UUID.
        Some(uuid) => (
            if is_user_admin(&state, &user).await {
                // An admin just requires the UUID exist at all.
                let uuid_exists: bool =
                    sqlx::query_scalar("SELECT COUNT(*) FROM snippets WHERE uuid = ?;")
                        .bind(&uuid)
                        .fetch_one(&state.db)
                        .await
                        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
                if !uuid_exists {
                    return Err(StatusCode::NOT_FOUND);
                }
                uuid
            } else {
                // A regular user must own the existing snippet.
                let uuid_accessible: bool = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM snippets WHERE uuid = ? AND owner = ?;",
                )
                .bind(&uuid)
                .bind(&user)
                .fetch_one(&state.db)
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
                if !uuid_accessible {
                    return Err(StatusCode::UNAUTHORIZED);
                }
                uuid
            },
            false,
        ),
        // If no existing UUID is provided, generate a new one.
        None => (uuid::Uuid::new_v4().to_string(), true),
    };

    // Save the snippet and its metadata.
    sqlx::query(
        "
            INSERT INTO snippets (uuid, owner, is_public, title, content)
            VALUES (?, ?, ?, ?, ?)
            ON CONFLICT(uuid) DO UPDATE SET
                owner = excluded.owner,
                is_public = excluded.is_public,
                title = excluded.title,
                content = excluded.content,
                accessed_at = CURRENT_TIMESTAMP;
        ",
    )
    .bind(&uuid)
    .bind(user)
    .bind(snippet.is_public)
    .bind(&snippet.title)
    .bind(&snippet.content)
    .execute(&state.db)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok((
        if is_new {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(SaveSnippetResponse { uuid }),
    ))
}

#[derive(Serialize, FromRow)]
struct SnippetData {
    uuid: String,
    owner: String,
    is_public: bool,
    created_at: i64,
    accessed_at: i64,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[sqlx(default)]
    content: Option<String>,
}
/// Endpoint to fetch saved snippet data for a specific snippet
///
/// The current user must have access to the snippet, meaning that at
/// least one of the following is true:
/// 1. The snippet is public.
/// 2. The user is an admin.
/// 3. The user owns th snippet.
async fn fetch_snippet(
    State(state): State<AppState>,
    Path(uuid): Path<String>,
    cookies: CookieJar,
) -> Result<Json<SnippetData>, StatusCode> {
    refresh_session(&state, &cookies).await;
    match match get_cookie_user(&state, &cookies).await {
        // Admin user, query for any matching snippet.
        Some(user) if is_user_admin(&state, &user).await => sqlx::query_as(
            "
                SELECT
                    uuid, owner, is_public,
                    unixepoch(created_at) as created_at,
                    unixepoch(accessed_at) as accessed_at,
                    title, content
                FROM snippets
                WHERE uuid = ?;
            ",
        ),
        // Regular user, require a match also have this user as the owner.
        Some(user) => sqlx::query_as(
            "
                SELECT
                    uuid, owner, is_public,
                    unixepoch(created_at) as created_at,
                    unixepoch(accessed_at) as accessed_at,
                    title, content
                FROM snippets
                WHERE
                    (is_public = 1 OR owner = ?)
                    AND uuid = ?;
            ",
        )
        .bind(user),
        // Signed-out user, require the snippet to be public.
        None => sqlx::query_as(
            "
                SELECT
                    uuid, owner, is_public,
                    unixepoch(created_at) as created_at,
                    unixepoch(accessed_at) as accessed_at,
                    title, content
                FROM snippets
                WHERE is_public = 1 AND uuid = ?;
            ",
        ),
    }
    .bind(&uuid)
    .fetch_one(&state.db)
    .await
    {
        Ok(snippet_data) => Ok(Json(snippet_data)),
        Err(sqlx::Error::RowNotFound) => Err(StatusCode::UNAUTHORIZED),
        _ => Err(StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// Endpoint to list metadata about visible snippets
///
/// Returns a list of metadata (UUID, title, author, timestamps, no content)
/// pertaining to the snippets that are visible to the current user.
/// 1. Signed-out: includes public snippets
/// 2. Normal user: includes public snippets and own snippets
/// 3. Admin user: includes all snippets
async fn list_snippets(
    State(state): State<AppState>,
    cookies: CookieJar,
) -> Result<Json<Vec<SnippetData>>, StatusCode> {
    refresh_session(&state, &cookies).await;
    match get_cookie_user(&state, &cookies).await {
        Some(user) if is_user_admin(&state, &user).await => sqlx::query_as(
            "
                SELECT
                    uuid, owner, is_public,
                    unixepoch(created_at) as created_at,
                    unixepoch(accessed_at) as accessed_at,
                    title
                FROM snippets;
            ",
        ),
        Some(user) => sqlx::query_as(
            "
                SELECT
                    uuid, owner, is_public,
                    unixepoch(created_at) as created_at,
                    unixepoch(accessed_at) as accessed_at,
                    title
                FROM snippets
                WHERE is_public = 1 OR owner = ?;
            ",
        )
        .bind(user),
        None => sqlx::query_as(
            "
                SELECT
                    uuid, owner, is_public,
                    unixepoch(created_at) as created_at,
                    unixepoch(accessed_at) as accessed_at,
                    title
                FROM snippets
                WHERE is_public = 1;
            ",
        ),
    }
    .fetch_all(&state.db)
    .await
    .map(Json)
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

/// Endpoint to delete a stored snippet
///
/// Current user must own the snippet or be an admin.
async fn delete_snippet(
    State(state): State<AppState>,
    Path(uuid): Path<String>,
    cookies: CookieJar,
) -> Result<StatusCode, StatusCode> {
    refresh_session(&state, &cookies).await;
    match get_cookie_user(&state, &cookies).await {
        Some(user) if is_user_admin(&state, &user).await => {
            let result = sqlx::query("DELETE FROM snippets WHERE uuid = ?;")
                .bind(uuid)
                .execute(&state.db)
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            if result.rows_affected() == 0 {
                return Err(StatusCode::NOT_FOUND);
            }
        }
        Some(user) => {
            let result = sqlx::query(
                "
                    DELETE FROM snippets
                    WHERE owner = ? AND uuid = ?;
                ",
            )
            .bind(user)
            .bind(uuid)
            .execute(&state.db)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
            if result.rows_affected() == 0 {
                return Err(StatusCode::UNAUTHORIZED);
            }
        }
        None => return Err(StatusCode::UNAUTHORIZED),
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct CompilePayload {
    code: String,
    emit: Emit,
}

/// Handle a request to run the compiler
///
/// This is allowed for all users, and does not require authentication.
async fn compile_handler(
    Json(payload): Json<CompilePayload>,
) -> Result<String, (StatusCode, String)> {
    if let Emit::Interpreter = payload.emit {
        return run_interpreter(payload.code).await;
    }

    let mut child = Command::new("uiuac")
        .args(["--emit", payload.emit.as_str(), "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to start uiuac: {e}"),
            )
        })?;

    let mut stdin = child.stdin.take().unwrap();
    let code = payload.code;
    let writer = tokio::spawn(async move {
        let _ = stdin.write_all(code.as_bytes()).await;
        let _ = stdin.write_all(b"\n").await;
    });

    let output = child.wait_with_output().await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to run uiuac: {e}"),
        )
    })?;

    let _ = writer.await;

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ))
    }
}

/// Handle a request to run the interpreter
///
/// This is allowed for all users, and does not require authentication.
async fn run_interpreter(payload: String) -> Result<String, (StatusCode, String)> {
    use std::fmt::Write;
    let mut uiua = uiua::Uiua::with_safe_sys();
    match uiua.run_str(&payload) {
        Ok(_) => {
            let mut s = String::new();
            for value in uiua.take_stack() {
                writeln!(s, "{value}").unwrap();
            }
            Ok(s)
        }
        Err(err) => Err((StatusCode::UNPROCESSABLE_ENTITY, err.to_string())),
    }
}

/// Handle a request to run the code formatter
///
/// This is allowed for all users, and does not require authentication.
async fn format_code(payload: String) -> Result<String, (StatusCode, String)> {
    uiua::format::format_str(&payload, &uiua::format::FormatConfig::default())
        .map(|output| output.output)
        .map_err(|err| (StatusCode::UNPROCESSABLE_ENTITY, err.to_string()))
}
