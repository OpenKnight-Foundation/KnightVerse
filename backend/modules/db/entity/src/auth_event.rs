//! SeaORM entity for authentication audit events (BE-214).
use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "auth_events", schema_name = "smdb")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: Uuid,
    /// Null for failed attempts where no account could be resolved.
    pub player_id: Option<Uuid>,
    pub event_type: String,
    /// SHA-256 digest of the remote peer IP; raw addresses are never stored.
    pub ip_hash: Option<String>,
    /// Bounded, sanitized user-agent summary.
    pub user_agent: Option<String>,
    pub created_at: DateTimeWithTimeZone,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
