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

#[derive(thiserror::Error, Debug)]
enum BackendError {
    #[error("Database error: {0}")]
    DbError(#[from] sqlx::Error),
    #[error("Hash error: {0}")]
    HashError(#[from] argon2::password_hash::Error),
}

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

#[derive(Deserialize)]
struct CompilePayload {
    code: String,
    emit: Emit,
}

#[derive(Clone)]
struct AppState {
    db: SqlitePool,
}

#[tokio::main]
async fn main() {
    let db = SqlitePool::connect("sqlite:database.db?mode=rwc")
        .await
        .unwrap();

    sqlx::query(include_str!("init_db.sql"))
        .execute(&db)
        .await
        .unwrap();

    affirm_admin_exists(&db).await.unwrap();

    let state = AppState { db };

    let app = Router::new()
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
        .route("/api/snippet", post(save_snippet))
        .route("/api/snippet/{uuid}", put(save_snippet))
        .route("/api/snippet", get(list_snippets))
        .route("/api/snippet/{uuid}", get(fetch_snippet))
        .route("/api/snippet/{uuid}", delete(delete_snippet))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .unwrap();

    axum::serve(listener, app).await.unwrap();
}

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
async fn register(
    State(state): State<AppState>,
    Json(payload): Json<RegisterPayload>,
) -> Result<StatusCode, StatusCode> {
    let argon = Argon2::default();
    let password_hash = argon
        .hash_password(payload.password.as_bytes())
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .to_string();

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

async fn login(
    State(state): State<AppState>,
    cookies: CookieJar,
    Json(payload): Json<LoginPayload>,
) -> Result<(StatusCode, CookieJar), StatusCode> {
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
        let int: u128 = rand::random();
        let cookie = format!("{int:032x}");

        sqlx::query("INSERT INTO sessions (cookie, user) VALUES (?, ?);")
            .bind(&cookie)
            .bind(payload.username)
            .execute(&state.db)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

        let updated_cookies = cookies.add(Cookie::new("session", cookie));

        Ok((StatusCode::NO_CONTENT, updated_cookies))
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn get_cookie_user(state: &AppState, cookies: &CookieJar) -> Option<String> {
    match cookies.get("session") {
        Some(cookie) => get_cookie_user_impl(state, cookie.value()).await,
        None => None,
    }
}

async fn get_cookie_user_impl(state: &AppState, cookie: &str) -> Option<String> {
    sqlx::query_scalar::<_, String>("SELECT user FROM active_sessions WHERE cookie = ?;")
        .bind(cookie)
        .fetch_one(&state.db)
        .await
        .ok()
}

async fn is_user_admin(state: &AppState, user: &str) -> bool {
    sqlx::query_scalar("SELECT is_admin FROM users WHERE username = ?;")
        .bind(user)
        .fetch_one(&state.db)
        .await
        .unwrap_or(false)
}

async fn is_cookie_admin(state: &AppState, cookies: &CookieJar) -> bool {
    if let Some(user) = get_cookie_user(state, cookies).await {
        is_user_admin(state, &user).await
    } else {
        false
    }
}

async fn is_authorized_for_user(state: &AppState, cookies: &CookieJar, user: &str) -> bool {
    let Some(this_user) = get_cookie_user(state, cookies).await else {
        return false;
    };
    this_user == user || is_user_admin(state, &this_user).await
}

async fn is_authorized_for_cookie(state: &AppState, cookies: &CookieJar, cookie: &str) -> bool {
    let Some(that_user) = get_cookie_user_impl(state, cookie).await else {
        return false;
    };
    is_authorized_for_user(state, cookies, &that_user).await
}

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

async fn authenticate(State(state): State<AppState>, cookies: CookieJar) -> StatusCode {
    refresh_session(&state, &cookies).await;
    match get_cookie_user(&state, &cookies).await {
        Some(_) => StatusCode::NO_CONTENT,
        None => StatusCode::UNAUTHORIZED,
    }
}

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
async fn save_snippet(
    State(state): State<AppState>,
    uuid: Option<Path<String>>,
    cookies: CookieJar,
    snippet: Json<SaveSnippetPayload>,
) -> Result<(StatusCode, Json<SaveSnippetResponse>), StatusCode> {
    refresh_session(&state, &cookies).await;
    let uuid = uuid.map(|Path(uuid)| uuid);
    let Some(user) = get_cookie_user(&state, &cookies).await else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    let (uuid, is_new) = match uuid {
        Some(uuid) => (
            if is_user_admin(&state, &user).await {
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
        None => (uuid::Uuid::new_v4().to_string(), true),
    };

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
async fn fetch_snippet(
    State(state): State<AppState>,
    Path(uuid): Path<String>,
    cookies: CookieJar,
) -> Result<Json<SnippetData>, StatusCode> {
    refresh_session(&state, &cookies).await;
    match match get_cookie_user(&state, &cookies).await {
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

async fn format_code(payload: String) -> Result<String, (StatusCode, String)> {
    uiua::format::format_str(&payload, &uiua::format::FormatConfig::default())
        .map(|output| output.output)
        .map_err(|err| (StatusCode::UNPROCESSABLE_ENTITY, err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum_test::TestServer;
    use serde_json::json;

    async fn test_db() -> SqlitePool {
        let db = SqlitePool::connect("sqlite::memory:")
            .await
            .expect("failed to create db");
        sqlx::query(include_str!("init_db.sql"))
            .execute(&db)
            .await
            .expect("failed to run init script");
        db
    }

    async fn make_test_server() -> TestServer {
        let db = test_db().await;

        affirm_admin_exists(&db).await.unwrap();

        let state = AppState { db };

        let app = Router::new()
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
            .route("/api/snippet", post(save_snippet))
            .route("/api/snippet/{uuid}", put(save_snippet))
            .route("/api/snippet", get(list_snippets))
            .route("/api/snippet/{uuid}", get(fetch_snippet))
            .route("/api/snippet/{uuid}", delete(delete_snippet))
            .with_state(state);

        TestServer::new(app)
    }

    #[tokio::test]
    async fn test_interpreter() {
        let result = run_interpreter("+ 1 2".to_string()).await;
        assert_eq!(result.unwrap(), "3\n");
    }

    #[tokio::test]
    async fn test_interpreter_empty_program() {
        let result = run_interpreter(String::new()).await;
        assert_eq!(result.unwrap(), "");
    }

    #[tokio::test]
    async fn test_interpreter_syntax_error() {
        let result = run_interpreter("💀".to_string()).await;
        let (status, _msg) = result.unwrap_err();
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn test_formatter() {
        let result = format_code("wrench set mul,2 5 5".to_string()).await;
        assert_eq!(result.unwrap(), "-⊸¬ °⊸×₂5 5\n");
    }

    #[tokio::test]
    async fn test_register() {
        let server = make_test_server().await;

        let res = server
            .post("/api/register")
            .json(&json!({ "username": "asdfg", "password": "password1" }))
            .await;
        res.assert_status(StatusCode::CREATED);

        let res = server
            .post("/api/register")
            .json(&json!({ "username": "asdfg", "password": "password2" }))
            .await;
        res.assert_status(StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn test_session_lifecycle() {
        let server = make_test_server().await;

        server
            .method(axum::http::Method::HEAD, "/api/authenticate")
            .await
            .assert_status(StatusCode::UNAUTHORIZED);

        server
            .post("/api/register")
            .json(&json!({ "username": "dillomshaan", "password": "password1" }))
            .await
            .assert_status(StatusCode::CREATED);

        server
            .post("/api/login")
            .json(&json!({ "username": "dillomshaan", "password": "wrong" }))
            .await
            .assert_status(StatusCode::UNAUTHORIZED);

        server
            .post("/api/login")
            .json(&json!({ "username": "dillomshaatthew", "password": "password2" }))
            .await
            .assert_status(StatusCode::UNAUTHORIZED);

        let login_res = server
            .post("/api/login")
            .json(&json!({ "username": "dillomshaan", "password": "password1" }))
            .await;

        let session_cookie = login_res.cookie("session");

        server
            .method(axum::http::Method::HEAD, "/api/authenticate")
            .add_cookie(session_cookie.clone())
            .await;

        server
            .post("/api/logout")
            .add_cookie(session_cookie.clone())
            .await;

        server
            .method(axum::http::Method::HEAD, "/api/authenticate")
            .add_cookie(session_cookie)
            .await
            .assert_status(StatusCode::UNAUTHORIZED); // should be unable to log in after a logout
    }

    #[tokio::test]
    async fn test_logout_all() {
        let server = make_test_server().await;

        server
            .post("/api/register")
            .json(&json!({ "username": "dillomshaan", "password": "password1" }))
            .await
            .assert_status(StatusCode::CREATED);

        let a = server
            .post("/api/login")
            .json(&json!({ "username": "dillomshaan", "password": "password1" }))
            .await
            .cookie("session");
        let b = server
            .post("/api/login")
            .json(&json!({ "username": "dillomshaan", "password": "password1" }))
            .await
            .cookie("session");

        server.post("/api/logout_all").add_cookie(a.clone()).await;

        server
            .method(axum::http::Method::HEAD, "/api/authenticate")
            .add_cookie(a)
            .await
            .assert_status(StatusCode::UNAUTHORIZED);
        server
            .method(axum::http::Method::HEAD, "/api/authenticate")
            .add_cookie(b)
            .await
            .assert_status(StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn test_affirm_admin_exists() -> Result<(), BackendError> {
        let db = test_db().await;

        let admin_count: u32 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE is_admin = 1;")
            .fetch_one(&db)
            .await?;

        assert_eq!(admin_count, 0, "should be empty");

        affirm_admin_exists(&db).await?;

        let admin_count: u32 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE is_admin = 1;")
            .fetch_one(&db)
            .await?;

        assert_eq!(admin_count, 1, "one admin should exist after affirm");

        affirm_admin_exists(&db).await?; // shouldn't duplicate

        let admin_count: u32 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE is_admin = 1;")
            .fetch_one(&db)
            .await?;

        assert_eq!(admin_count, 1, "second call shouldn't duplicate the admin");

        Ok(())
    }
}
