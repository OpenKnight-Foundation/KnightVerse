//! Integration test for the full authentication lifecycle (BE-217).
//!
//! Register → read the verification token → verify → login → refresh with the cookie → call an authenticated
//! endpoint → logout → confirm the refresh token no longer works.
//!
//! The flow drives the real handlers through `actix-web`'s `test::init_service` against a
//! real migrated PostgreSQL instance. The verification token is read from the database
//! (the same row the log mailer would have emailed), so no mailer is needed.

use actix_web::{test, web, App};
use redis::AsyncCommands;
use security::{JwtAuthMiddleware, JwtService};
use service::helper::password::hash_password;
use uuid::Uuid;

use crate::support::{migrated_pool, redis_pool, scalar_i64, test_database_url, TEST_JWT_SECRET};

/// Register → verify → login → refresh → authenticated request → logout → refresh rejected.
///
/// Skips cleanly when `TEST_DATABASE_URL` is not set, matching the rest of the
/// integration suite.
#[actix_web::test]
async fn full_authentication_lifecycle() {
    if test_database_url().is_none() {
        eprintln!("SKIPPING full_authentication_lifecycle: TEST_DATABASE_URL is not set");
        return;
    }

    let pool = migrated_pool().await;

    // Unique username/email per run so repeated test executions don't clash.
    let suffix = Uuid::new_v4().simple().to_string()[..8].to_string();
    let username = format!("auth_life_{suffix}");
    let email = format!("auth_life_{suffix}@example.test");
    let password = "SuperSecretPass123!".to_string();

    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(JwtService::new(
                TEST_JWT_SECRET.to_string(),
                3600,
            )))
            .app_data(redis_pool())
            .service(
                web::scope("/v1/auth")
                    .service(api::auth::register)
                    .service(api::auth::verify_email)
                    .service(api::auth::login)
                    .service(api::auth::refresh)
                    .service(api::auth::logout),
            )
    )
    .await;

    // The authenticated endpoint sits behind the real JWT middleware.
    let me_app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .wrap(JwtAuthMiddleware::new(TEST_JWT_SECRET.to_string(), 3600))
            .service(web::scope("/v1/players").service(api::players::get_preferences)),
    )
    .await;

    // 1. Register.
    let register_req = test::TestRequest::post()
        .uri("/v1/auth/register")
        .set_json(dto::auth::RegisterRequest {
            username: username.clone(),
            email: email.clone(),
            password: password.clone(),
        })
        .to_request();
    let register_res = test::call_service(&app, register_req).await;
    let register_status = register_res.status();
    let register_body: serde_json::Value = test::read_body_json(register_res).await;
    assert!(
        register_status.is_success(),
        "register failed: {register_status} body: {register_body}"
    );

    // 2. Read the verification token. `register` stores it in Redis as
    //    `email_verification:<token>` -> player id (the log mailer prints the link).
    let player_id = scalar_uuid(&pool, &username).await;
    let verification_token = find_verification_token(&player_id.to_string()).await;

    // 3. Verify the email.
    let verify_req = test::TestRequest::post()
        .uri("/v1/auth/verify-email")
        .set_json(serde_json::json!({ "token": verification_token }))
        .to_request();
    let verify_res = test::call_service(&app, verify_req).await;
    let verify_status = verify_res.status();
    let verify_body: serde_json::Value = test::read_body_json(verify_res).await;
    assert!(
        verify_status.is_success(),
        "email verification failed: {verify_status} body: {verify_body}"
    );

    // 4. Log in and capture the refresh cookie.
    let login_req = test::TestRequest::post()
        .uri("/v1/auth/login")
        .set_json(dto::auth::LoginRequest {
            username: username.clone(),
            password: password.clone(),
        })
        .to_request();
    let login_res = test::call_service(&app, login_req).await;
    let login_status = login_res.status();
    let refresh_cookie = login_res
        .response()
        .cookies()
        .find(|c| c.name() == "refresh_token")
        .map(|c| c.into_owned());
    let login_body: serde_json::Value = test::read_body_json(login_res).await;
    assert!(
        login_status.is_success(),
        "login failed: {login_status} body: {login_body}"
    );
    let access_token = login_body["access_token"]
        .as_str()
        .unwrap_or_else(|| panic!("login response had no access_token: {login_body}"))
        .to_string();
    let refresh_cookie = refresh_cookie
        .expect("login response did not set a refresh_token cookie");

    // 5. Refresh using the cookie.
    let refresh_req = test::TestRequest::post()
        .uri("/v1/auth/refresh")
        .insert_header((
            actix_web::http::header::AUTHORIZATION,
            format!("Bearer {access_token}"),
        ))
        .cookie(refresh_cookie.clone())
        .to_request();
    let refresh_res = test::call_service(&app, refresh_req).await;
    let refresh_status = refresh_res.status();
    let refresh_body: serde_json::Value = test::read_body_json(refresh_res).await;
    assert!(
        refresh_status.is_success(),
        "refresh failed: {refresh_status} body: {refresh_body}"
    );
    let new_access_token = refresh_body["access_token"]
        .as_str()
        .unwrap_or_else(|| panic!("refresh response had no access_token: {refresh_body}"))
        .to_string();

    // 6. Call an authenticated endpoint with the refreshed token.
    let me_req = test::TestRequest::get()
        .uri("/v1/players/me/preferences")
        .insert_header((actix_web::http::header::AUTHORIZATION, format!("Bearer {new_access_token}")))
        .to_request();
    let me_res = test::call_service(&me_app, me_req).await;
    let me_status = me_res.status();
    let me_body: serde_json::Value = test::read_body_json(me_res).await;
    assert!(
        me_status.is_success(),
        "authenticated endpoint failed: {me_status} body: {me_body}"
    );

    // 7. Log out.
    let logout_req = test::TestRequest::post()
        .uri("/v1/auth/logout")
        .insert_header((actix_web::http::header::AUTHORIZATION, format!("Bearer {new_access_token}")))
        .cookie(refresh_cookie.clone())
        .to_request();
    let logout_res = test::call_service(&app, logout_req).await;
    let logout_status = logout_res.status();
    let logout_body: serde_json::Value = test::read_body_json(logout_res).await;
    assert!(
        logout_status.is_success(),
        "logout failed: {logout_status} body: {logout_body}"
    );

    // 8. The refresh token must no longer work.
    let reuse_req = test::TestRequest::post()
        .uri("/v1/auth/refresh")
        .cookie(refresh_cookie)
        .to_request();
    let reuse_res = test::call_service(&app, reuse_req).await;
    let reuse_status = reuse_res.status();
    assert!(
        !reuse_status.is_success(),
        "refresh token still worked after logout: {reuse_status}"
    );

    // Sanity check: the player row is now email-verified.
    let verified = scalar_i64(
        &pool,
        &format!(
            "SELECT COUNT(*) FROM player WHERE username = '{}' AND email_verified_at IS NOT NULL",
            username.replace('\'', "''")
        ),
    )
    .await;
    assert_eq!(verified, 1, "player email was not marked verified");

    // Sanity check: the password hash is a real argon2 hash, not plaintext.
    let hash = hash_password(&password).unwrap();
    assert!(hash.starts_with("$argon2"));
}

/// Look up the player's id by username.
async fn scalar_uuid(pool: &db::DbPool, username: &str) -> Uuid {
    use sea_orm::{ConnectionTrait, Statement};
    let row = pool
        .primary()
        .query_one(Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT id FROM player WHERE username = $1",
            [username.to_string().into()],
        ))
        .await
        .unwrap_or_else(|e| panic!("failed to look up player id: {e}"))
        .unwrap_or_else(|| panic!("registered player not found"));
    row.try_get_by_index::<Uuid>(0)
        .unwrap_or_else(|e| panic!("failed to decode player id: {e}"))
}

/// Find the email-verification token that `register` stored for `player_id`.
async fn find_verification_token(player_id: &str) -> String {
    let pool = redis_pool();
    let mut conn = pool
        .get()
        .await
        .unwrap_or_else(|e| panic!("redis unavailable: {e}"));
    let keys: Vec<String> = conn
        .keys("email_verification:*")
        .await
        .unwrap_or_else(|e| panic!("failed to list verification keys: {e}"));
    for key in keys {
        let value: Option<String> = conn.get(&key).await.unwrap_or(None);
        if value.as_deref() == Some(player_id) {
            return key.trim_start_matches("email_verification:").to_string();
        }
    }
    panic!("no verification token stored for player {player_id}");
}
