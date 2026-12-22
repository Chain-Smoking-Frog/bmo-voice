//! The registered speech service a line was asked of (`docs/store.md`, `voice_syntheses`).

use sea_orm_migration::prelude::*;

pub const NAME: &str = "m20261223_000001_briefing_service";

pub struct Migration;

impl MigrationName for Migration {
  fn name(&self) -> &str {
    NAME
  }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
  async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
    manager
      .get_connection()
      .execute_unprepared(include_str!("briefing_service.sql"))
      .await?;
    Ok(())
  }

  async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
    Err(DbErr::Migration("a line's speech service is not undone".into()))
  }
}
