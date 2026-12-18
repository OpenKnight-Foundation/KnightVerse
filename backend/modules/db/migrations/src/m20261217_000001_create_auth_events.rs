//! BE-214: durable, privacy-preserving authentication event history.
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table((Smdb, AuthEvents::Table))
                    .if_not_exists()
                    .col(
                        ColumnDef::new(AuthEvents::Id)
                            .uuid()
                            .not_null()
                            .primary_key(),
                    )
                    .col(ColumnDef::new(AuthEvents::PlayerId).uuid().null())
                    .col(
                        ColumnDef::new(AuthEvents::EventType)
                            .string()
                            .not_null(),
                    )
                    .col(ColumnDef::new(AuthEvents::IpHash).string().null())
                    .col(ColumnDef::new(AuthEvents::UserAgent).string().null())
                    .col(
                        ColumnDef::new(AuthEvents::CreatedAt)
                            .timestamp_with_time_zone()
                            .not_null()
                            .default(Expr::current_timestamp()),
                    )
                    .to_owned(),
            )
            .await?;

        manager
            .create_index(
                Index::create()
                    .name("idx_auth_events_player_created_at")
                    .table((Smdb, AuthEvents::Table))
                    .col(AuthEvents::PlayerId)
                    .col(AuthEvents::CreatedAt)
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_index(
                Index::drop()
                    .name("idx_auth_events_player_created_at")
                    .table((Smdb, AuthEvents::Table))
                    .to_owned(),
            )
            .await?;

        manager
            .drop_table(Table::drop().table((Smdb, AuthEvents::Table)).to_owned())
            .await
    }
}

#[derive(DeriveIden)]
enum AuthEvents {
    Table,
    Id,
    PlayerId,
    EventType,
    IpHash,
    UserAgent,
    CreatedAt,
}

#[derive(DeriveIden)]
struct Smdb;
