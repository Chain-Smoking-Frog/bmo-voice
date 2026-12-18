//! The seed names a table was given, kept by spelling (`docs/store.md`, `voice_name_seeds`).

use sea_orm_migration::prelude::*;

pub const NAME: &str = "m20261218_000001_name_seeds";

pub struct Migration;

impl MigrationName for Migration {
  fn name(&self) -> &str {
    NAME
  }
}

#[async_trait::async_trait]
impl MigrationTrait for Migration {
  async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
    manager.get_connection().execute_unprepared(include_str!("name_seeds.sql")).await?;
    Ok(())
  }

  async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
    Err(DbErr::Migration("the record of the seed names is not undone; its rows are kept".into()))
  }
}
