//! The sealed voice prints of the people who consented (`docs/store.md`, `voice_prints`).

use sea_orm_migration::prelude::*;

pub const NAME: &str = "m20261221_000001_voice_prints";

pub struct Migration;

impl MigrationName for Migration {
  fn name(&self) -> &str {
    NAME
  }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
  async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
    manager.get_connection().execute_unprepared(include_str!("voice_prints.sql")).await?;
    Ok(())
  }

  async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
    Err(DbErr::Migration(
      "the voice prints are not undone; a person deletes theirs through the route".into(),
    ))
  }
}
