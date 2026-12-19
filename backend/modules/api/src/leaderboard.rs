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

const CACHE_TTL_SECONDS: usize = 60;

fn cache_key(category: &str, limit: u64, cursor: Option<&str>) -> String {
    format!(
        "leaderboard:{}:{}:{}",
        category,
        limit,
        cursor.unwrap_or("head")
    )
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

    let mut conn = match redis_pool.get().await {
        Ok(conn) => conn,
        Err(_) => return HttpResponse::ServiceUnavailable().finish(),
    };

    let cached: Option<String> = conn.get(&key).await.ok();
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
                    .insert_header(("Cache-Control", "public, max-age=60"))
                    .insert_header(("ETag", etag))
                    .finish();
            }
            return HttpResponse::Ok()
                .insert_header(("Cache-Control", "public, max-age=60"))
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
            let _: redis::RedisResult<()> = redis::cmd("SET")
                .arg(&key)
                .arg(&json)
                .arg("EX")
                .arg(CACHE_TTL_SECONDS)
                .query_async(&mut conn)
                .await;
            let etag = etag_for(&json);
            if req
                .headers()
                .get("If-None-Match")
                .and_then(|v| v.to_str().ok())
                .map(|v| v == etag)
                .unwrap_or(false)
            {
                return HttpResponse::NotModified()
                    .insert_header(("Cache-Control", "public, max-age=60"))
                    .insert_header(("ETag", etag))
                    .finish();
            }
            HttpResponse::Ok()
                .insert_header(("Cache-Control", "public, max-age=60"))
                .insert_header(("ETag", etag))
                .content_type("application/json")
                .body(json)
        }
        Err(_) => HttpResponse::InternalServerError().finish(),
    }
}
