//! Per-player authentication audit history (BE-214).
//!
//! IP addresses are SHA-256 hashed before persistence. User-agent strings are
//! reduced to a bounded, control-character-free summary. Event writes run in a
//! detached task so audit storage does not add latency to the HTTP response.
use actix_web::{web, HttpMessage, HttpRequest, HttpResponse};
use chrono::Utc;
use db::DbPool;
use db_entity::auth_event;
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use security::jwt::Claims;
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

fn hash_ip(ip: &str) -> String {
    format!("{:x}", Sha256::digest(ip.as_bytes()))
}

fn user_agent_summary(req: &HttpRequest) -> Option<String> {
    req.headers()
        .get(actix_web::http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.chars().filter(|ch| !ch.is_control()).take(255).collect())
}

pub(crate) fn record_auth_event(
    pool: &DbPool,
    player_id: Option<Uuid>,
    event_type: &str,
    req: &HttpRequest,
) {
    // DbPool is an Arc-backed handle, so the spawned task can own a clone.
    let pool = pool.clone();
    let ip_hash = req.peer_addr().map(|addr| hash_ip(&addr.ip().to_string()));
    let user_agent = user_agent_summary(req);
    let event_type = event_type.to_owned();

    tokio::spawn(async move {
        let event = auth_event::ActiveModel {
            id: sea_orm::ActiveValue::Set(Uuid::new_v4()),
            player_id: sea_orm::ActiveValue::Set(player_id),
            event_type: sea_orm::ActiveValue::Set(event_type.clone()),
            ip_hash: sea_orm::ActiveValue::Set(ip_hash),
            user_agent: sea_orm::ActiveValue::Set(user_agent),
            created_at: sea_orm::ActiveValue::Set(Utc::now().into()),
        };

        if let Err(error) = event.insert(pool.primary()).await {
            tracing::error!(event_type = %event_type, error = %error, "Failed to persist authentication audit event");
        }
    });
}

fn recent_events_query(player_id: Uuid) -> sea_orm::Select<auth_event::Entity> {
    auth_event::Entity::find()
        .filter(auth_event::Column::PlayerId.eq(player_id))
        .order_by_desc(auth_event::Column::CreatedAt)
        .limit(50)
}

#[derive(Serialize)]
struct AuthEventsResponse {
    events: Vec<auth_event::Model>,
}

#[utoipa::path(
    get,
    path = "/v1/auth/events",
    responses(
        (status = 200, description = "Recent authentication events for the signed-in player"),
        (status = 401, description = "Missing or invalid access token")
    ),
    tag = "Authentication"
)]
pub async fn list_auth_events(req: HttpRequest, pool: web::Data<DbPool>) -> HttpResponse {
    let player_id = req
        .extensions()
        .get::<Claims>()
        .map(|claims| claims.player_id);

    let Some(player_id) = player_id else {
        return HttpResponse::Unauthorized().finish();
    };

    match recent_events_query(player_id).all(pool.primary()).await {
        Ok(events) => HttpResponse::Ok()
            .insert_header(("Cache-Control", "no-store"))
            .json(AuthEventsResponse { events }),
        Err(error) => {
            tracing::error!(error = %error, "Failed to load authentication audit history");
            HttpResponse::InternalServerError().finish()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::{DbBackend, QueryTrait};

    #[test]
    fn ip_addresses_are_hashed_deterministically() {
        let first = hash_ip("203.0.113.8");
        let second = hash_ip("203.0.113.8");
        assert_eq!(first, second);
        assert_eq!(first.len(), 64);
        assert_ne!(first, "203.0.113.8");
    }

    #[test]
    fn recent_events_query_is_scoped_to_the_requested_player() {
        let player_id = Uuid::parse_str("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa").unwrap();
        let sql = recent_events_query(player_id).build(DbBackend::Postgres).to_string();
        assert!(sql.contains("WHERE"));
        assert!(sql.contains("player_id"));
        assert!(sql.contains("LIMIT 50"));
    }
}
