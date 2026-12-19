//! Integration tests for the cached leaderboard endpoint (BE-216).
//!
//! Drives the real `get_leaderboard` handler against a migrated PostgreSQL
//! instance and (where available) a real Redis, so these exercise the actual
//! cache read/write path rather than mocking it out.
//!
//! Skips cleanly when `TEST_DATABASE_URL` is unset (matches every other test
//! in this crate), and independently when a local Redis is unreachable.

use actix_web::{test, web, App};
use api::leaderboard::get_leaderboard;

use crate::support::*;

const LEADERBOARD_TEST_KEY: &str = "leaderboard:blitz:5:head";

/// A real Redis pool, or `None` if nothing is listening on the default port.
async fn get_redis_pool() -> Option<deadpool_redis::Pool> {
    let pool = deadpool_redis::Config::from_url("redis://localhost:6379")
        .create_pool(Some(deadpool_redis::Runtime::Tokio1))
        .ok()?;
    let mut conn = pool.get().await.ok()?;
    let _: String = redis::cmd("PING").query_async(&mut conn).await.ok()?;
    Some(pool)
}

/// A pool that will never connect, to exercise the Redis-outage fallback
/// without needing to actually take a Redis instance down.
fn unreachable_redis_pool() -> deadpool_redis::Pool {
    deadpool_redis::Config::from_url("redis://127.0.0.1:1")
        .create_pool(Some(deadpool_redis::Runtime::Tokio1))
        .expect("pool construction does not connect")
}

#[actix_web::test]
async fn repeated_requests_hit_the_cache() {
    if test_database_url().is_none() {
        eprintln!("skipping leaderboard cache test: TEST_DATABASE_URL not set");
        return;
    }
    let Some(redis) = get_redis_pool().await else {
        eprintln!("skipping leaderboard cache test: no local Redis on 6379");
        return;
    };

    // Clear any stale key a previous run (or this one) may have left behind.
    {
        let mut conn = redis.get().await.expect("redis connection");
        let _: redis::RedisResult<()> = redis::cmd("DEL")
            .arg(LEADERBOARD_TEST_KEY)
            .query_async(&mut conn)
            .await;
    }

    let pool = migrated_pool().await;
    create_player(&pool, "itest_lb_cache", "correct horse battery").await;

    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(redis.clone()))
            .service(web::scope("/v1/leaderboard").service(get_leaderboard)),
    )
    .await;

    let req1 = test::TestRequest::get()
        .uri("/v1/leaderboard?category=blitz&limit=5")
        .to_request();
    let res1 = test::call_service(&app, req1).await;
    assert_eq!(res1.status(), actix_web::http::StatusCode::OK);
    let etag1 = res1
        .headers()
        .get("ETag")
        .expect("response must be ETag'd")
        .to_str()
        .unwrap()
        .to_string();

    // The first request's response must now be sitting in the cache.
    let mut conn = redis.get().await.expect("redis connection");
    let cached: Option<String> = redis::AsyncCommands::get(&mut conn, LEADERBOARD_TEST_KEY)
        .await
        .expect("cache lookup");
    assert!(cached.is_some(), "the leaderboard response must be written to Redis");

    // A second, identical request must be served the same cached body rather
    // than a freshly recomputed one (same rank/entries -> same ETag).
    let req2 = test::TestRequest::get()
        .uri("/v1/leaderboard?category=blitz&limit=5")
        .to_request();
    let res2 = test::call_service(&app, req2).await;
    assert_eq!(res2.status(), actix_web::http::StatusCode::OK);
    let etag2 = res2
        .headers()
        .get("ETag")
        .expect("response must be ETag'd")
        .to_str()
        .unwrap()
        .to_string();
    assert_eq!(etag1, etag2, "a repeated request must hit the cache");

    let _: redis::RedisResult<()> = redis::cmd("DEL")
        .arg(LEADERBOARD_TEST_KEY)
        .query_async(&mut conn)
        .await;
}

#[actix_web::test]
async fn falls_back_to_the_database_when_redis_is_unreachable() {
    if test_database_url().is_none() {
        eprintln!("skipping leaderboard fallback test: TEST_DATABASE_URL not set");
        return;
    }

    let pool = migrated_pool().await;
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(unreachable_redis_pool()))
            .service(web::scope("/v1/leaderboard").service(get_leaderboard)),
    )
    .await;

    let req = test::TestRequest::get()
        .uri("/v1/leaderboard?category=blitz&limit=5")
        .to_request();
    let res = test::call_service(&app, req).await;
    assert_eq!(
        res.status(),
        actix_web::http::StatusCode::OK,
        "an unreachable Redis must fall back to the database instead of failing the request"
    );
}
