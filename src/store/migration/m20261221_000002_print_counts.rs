//! How many utterances each voice print is the sum of (`docs/store.md`, `voice_prints`).

use sea_orm_migration::prelude::*;

pub const NAME: &str = "m20261221_000002_print_counts";

pub struct Migration;

impl MigrationName for Migration {
  fn name(&self) -> &str {
    NAME
  }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
  async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
    manager.get_connection().execute_unprepared(include_str!("print_counts.sql")).await?;
    Ok(())
  }

  async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
    Err(DbErr::Migration(
      "the voice prints are not undone; a person deletes theirs through the route".into(),
    ))
  }
}
