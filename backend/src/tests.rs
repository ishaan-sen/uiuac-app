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
