//! When a synthesis's first sound stood and what its stages took (`docs/store.md`, `voice_syntheses`).

use sea_orm_migration::prelude::*;

pub const NAME: &str = "m20261219_000001_sounding";

pub struct Migration;

impl MigrationName for Migration {
  fn name(&self) -> &str {
    NAME
  }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
  async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
    manager.get_connection().execute_unprepared(include_str!("sounding.sql")).await?;
    Ok(())
  }

  async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
    Err(DbErr::Migration(
      "the record of a first sound is not undone; its columns are kept".into(),
    ))
  }
}
