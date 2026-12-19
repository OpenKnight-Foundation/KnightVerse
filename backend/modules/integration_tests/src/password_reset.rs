//! End-to-end integration test for the password-reset flow (BE-218).
//!
//! Drives the real `forgot_password` / `reset_password` / `login` / `refresh`
//! handlers against a migrated PostgreSQL instance, and asserts the
//! consequences a reset is supposed to have:
//!  1. The new password logs in.
//!  2. The old password no longer logs in.
//!  3. The reset token cannot be replayed.
//!  4. Refresh tokens issued before the reset are revoked.
//!
//! `forgot_password` emails the token rather than returning it, so there is no
//! HTTP-visible way to "capture" it; this test mints one the same way the
//! handler does (same random format, same `TokenService::hash_token`) so it
//! can drive `reset_password` directly. `forgot_password` itself is still
//! exercised over HTTP for its own (always-200) contract.

use actix_web::{http::StatusCode, test, web, App};
use chrono::{Duration as ChronoDuration, Utc};
use db_entity::password_reset_token;
use dto::auth::LoginRequest;
use sea_orm::{ActiveModelTrait, Set};
use security::{token_service::TokenService, JwtService};
use serde_json::json;
use uuid::Uuid;

use crate::support::*;

const TOKEN_TTL: usize = 3600;

/// Mint a password-reset token the same way `forgot_password` does, without
/// going through its mailer (there is nothing to read the plaintext back out
/// of in a test).
async fn mint_reset_token(pool: &db::DbPool, player_id: Uuid) -> String {
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let now = Utc::now();
    let active = password_reset_token::ActiveModel {
        id: Set(Uuid::new_v4()),
        player_id: Set(player_id),
        token_hash: Set(TokenService::hash_token(&token)),
        expires_at: Set(now + ChronoDuration::minutes(30)),
        used_at: Set(None),
        created_at: Set(now),
    };
    active
        .insert(pool.primary())
        .await
        .unwrap_or_else(|e| panic!("failed to insert reset token: {e}"));
    token
}

#[actix_web::test]
async fn password_reset_flow_rotates_credentials_and_revokes_sessions() {
    if test_database_url().is_none() {
        eprintln!("skipping password reset flow: TEST_DATABASE_URL not set");
        return;
    }

    let pool = migrated_pool().await;
    let player = create_player(&pool, "itest_dave", "correct horse battery").await;
    let email = format!("{}@example.test", player.username);

    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(JwtService::new(
                TEST_JWT_SECRET.to_string(),
                TOKEN_TTL,
            )))
            .app_data(redis_pool())
            .service(
                web::scope("/v1/auth")
                    .service(api::auth::login)
                    .service(api::auth::refresh)
                    .service(api::password_reset::forgot_password)
                    .service(api::password_reset::reset_password),
            ),
    )
    .await;

    // Log in once before the reset so there is a refresh token to revoke.
    let login_req = test::TestRequest::post()
        .uri("/v1/auth/login")
        .set_json(LoginRequest {
            username: player.username.clone(),
            password: player.password.clone(),
        })
        .to_request();
    let login_res = test::call_service(&app, login_req).await;
    assert_eq!(login_res.status(), StatusCode::OK, "pre-reset login must succeed");
    let login_body: serde_json::Value = test::read_body_json(login_res).await;
    let old_refresh_token = login_body["refresh_token"]
        .as_str()
        .expect("login response must include a refresh_token")
        .to_string();

    // `forgot_password` always answers 200 (it never reveals whether the
    // account exists), so this only checks its own contract.
    let forgot_req = test::TestRequest::post()
        .uri("/v1/auth/password/forgot")
        .set_json(json!({ "email": email }))
        .to_request();
    let forgot_res = test::call_service(&app, forgot_req).await;
    assert_eq!(forgot_res.status(), StatusCode::OK);

    let reset_token = mint_reset_token(&pool, player.id).await;
    let new_password = "a totally different passphrase";

    let reset_req = test::TestRequest::post()
        .uri("/v1/auth/password/reset")
        .set_json(json!({ "token": reset_token, "new_password": new_password }))
        .to_request();
    let reset_res = test::call_service(&app, reset_req).await;
    assert_eq!(
        reset_res.status(),
        StatusCode::OK,
        "reset with a valid, unused token must succeed"
    );

    // 1. The old password no longer works.
    let old_password_status = login_status(&pool, &player.username, &player.password).await;
    assert_eq!(
        old_password_status,
        StatusCode::UNAUTHORIZED,
        "the old password must be rejected after a reset"
    );

    // 2. The new password works.
    let new_password_status = login_status(&pool, &player.username, new_password).await;
    assert_eq!(
        new_password_status,
        StatusCode::OK,
        "the new password must log in after a reset"
    );

    // 3. The reset token is single-use: replaying it must fail.
    let replay_req = test::TestRequest::post()
        .uri("/v1/auth/password/reset")
        .set_json(json!({ "token": reset_token, "new_password": "yet another passphrase" }))
        .to_request();
    let replay_res = test::call_service(&app, replay_req).await;
    assert_eq!(
        replay_res.status(),
        StatusCode::BAD_REQUEST,
        "a reset token must not be usable twice"
    );

    // 4. Refresh tokens issued before the reset are revoked.
    let refresh_req = test::TestRequest::post()
        .uri("/v1/auth/refresh")
        .insert_header((
            actix_web::http::header::AUTHORIZATION,
            format!("Bearer {}", login_body["access_token"].as_str().unwrap()),
        ))
        .set_json(json!({ "refresh_token": old_refresh_token }))
        .to_request();
    let refresh_res = test::call_service(&app, refresh_req).await;
    assert_eq!(
        refresh_res.status(),
        StatusCode::UNAUTHORIZED,
        "a refresh token issued before the reset must be rejected afterward"
    );
}
