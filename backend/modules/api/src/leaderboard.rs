// BE-158: cached global leaderboard endpoint.
use actix_web::{get, web, HttpRequest, HttpResponse};
use deadpool_redis::Pool;
use redis::AsyncCommands;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use db::DbPool;

#[derive(Debug, Deserialize)]
pub struct LeaderboardQuery {
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default = "default_limit")]
    pub limit: u64,
    pub cursor: Option<String>,
}

fn default_category() -> String {
    "blitz".to_string()
}

fn default_limit() -> u64 {
    50
}

const CACHE_TTL_SECONDS: usize = 30;

fn cache_key(category: &str, limit: u64, cursor: Option<&str>) -> String {
    format!(
        "leaderboard:{}:{}:{}",
        category,
        limit,
        cursor.unwrap_or("head")
    )
}

/// BE-216: drop every cached leaderboard page so the next request recomputes
/// from the database. Called when a rated game completes, since that's the
/// only thing that changes the ranking.
///
/// `get_leaderboard` (the service function) ranks all enabled players
/// regardless of the `category` query param, so there is exactly one
/// underlying result set to invalidate, not one per category/page — a plain
/// `KEYS` scan over the small `leaderboard:*` keyspace is simpler than
/// tracking every key ever written, and cheap at this cardinality (page size
/// x cursor, not one key per player).
pub async fn invalidate_leaderboard_cache(redis_pool: &Pool) {
    let mut conn = match redis_pool.get().await {
        Ok(conn) => conn,
        Err(_) => return, // Nothing cached is reachable either; next read recomputes.
    };

    let keys: Vec<String> = match redis::cmd("KEYS")
        .arg("leaderboard:*")
        .query_async(&mut conn)
        .await
    {
        Ok(keys) => keys,
        Err(_) => return,
    };

    if keys.is_empty() {
        return;
    }

    let _: redis::RedisResult<()> = redis::cmd("DEL").arg(keys).query_async(&mut conn).await;
}

fn etag_for(body: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(body.as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("W/\"{}\"", &digest[..16])
}

#[utoipa::path(
    get,
    path = "/v1/leaderboard",
    params(
        ("category" = Option<String>, Query, description = "Time control category"),
        ("limit" = Option<u64>, Query, description = "Page size (1-100)"),
        ("cursor" = Option<String>, Query, description = "Pagination cursor")
    ),
    responses(
        (status = 200, description = "Ranked leaderboard page"),
        (status = 400, description = "Invalid cursor")
    ),
    tag = "Leaderboard"
)]
#[get("")]
pub async fn get_leaderboard(
    req: HttpRequest,
    query: web::Query<LeaderboardQuery>,
    pool: web::Data<DbPool>,
    redis_pool: web::Data<Pool>,
) -> HttpResponse {
    let key = cache_key(&query.category, query.limit, query.cursor.as_deref());

    // BE-216: Redis is a cache, not a dependency — when it's unreachable,
    // fall back to the database rather than failing the request.
    let mut conn = match redis_pool.get().await {
        Ok(conn) => Some(conn),
        Err(_) => None,
    };

    let cached: Option<String> = match conn.as_mut() {
        Some(conn) => conn.get(&key).await.ok(),
        None => None,
    };
    if let Some(cached) = cached {
        if serde_json::from_str::<serde_json::Value>(&cached).is_ok() {
            let etag = etag_for(&cached);
            if req
                .headers()
                .get("If-None-Match")
                .and_then(|v| v.to_str().ok())
                .map(|v| v == etag)
                .unwrap_or(false)
            {
                return HttpResponse::NotModified()
                    .insert_header(("Cache-Control", format!("public, max-age={CACHE_TTL_SECONDS}")))
                    .insert_header(("ETag", etag))
                    .finish();
            }
            return HttpResponse::Ok()
                .insert_header(("Cache-Control", format!("public, max-age={CACHE_TTL_SECONDS}")))
                .insert_header(("ETag", etag))
                .content_type("application/json")
                .body(cached);
        }
    }

    let response = match service::leaderboard::get_leaderboard(
        pool.get_ref(),
        &query.category,
        query.limit,
        query.cursor.as_deref(),
    )
    .await
    {
        Ok(response) => response,
        Err(e) => return e.error_response(),
    };

    match serde_json::to_string(&response) {
        Ok(json) => {
            if let Some(conn) = conn.as_mut() {
                let _: redis::RedisResult<()> = redis::cmd("SET")
                    .arg(&key)
                    .arg(&json)
                    .arg("EX")
                    .arg(CACHE_TTL_SECONDS)
                    .query_async(conn)
                    .await;
            }
            let etag = etag_for(&json);
            if req
                .headers()
                .get("If-None-Match")
                .and_then(|v| v.to_str().ok())
                .map(|v| v == etag)
                .unwrap_or(false)
            {
                return HttpResponse::NotModified()
                    .insert_header(("Cache-Control", format!("public, max-age={CACHE_TTL_SECONDS}")))
                    .insert_header(("ETag", etag))
                    .finish();
            }
            HttpResponse::Ok()
                .insert_header(("Cache-Control", format!("public, max-age={CACHE_TTL_SECONDS}")))
                .insert_header(("ETag", etag))
                .content_type("application/json")
                .body(json)
        }
        Err(_) => HttpResponse::InternalServerError().finish(),
    }
}
