//! The hearing and speech services registered for a talk (`docs/store.md`, `voice_speech_services`).

use sea_orm_migration::prelude::*;

pub const NAME: &str = "m20261222_000002_speech_services";

pub struct Migration;

impl MigrationName for Migration {
  fn name(&self) -> &str {
    NAME
  }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
  async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
    manager.get_connection().execute_unprepared(include_str!("speech_services.sql")).await?;
    Ok(())
  }

  async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
    Err(DbErr::Migration(
      "the speech services are not undone; one is deleted through the route".into(),
    ))
  }
}
