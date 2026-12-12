//! Migrations, recorded in the same tracker tables and with the same checksums
//! as the sqlx build, so a database migrated by either build is current for both.

use std::{
    borrow::Cow,
    future::Future,
    time::{Duration, Instant},
};

use super::{
    engine::installed,
    error::{BoxDynError, Error},
    handles::PgConnection,
    query::{AssertSqlSafe, SqlStr, query, query_as},
};

/// The kind of a migration file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MigrationType {
    Simple,
    ReversibleUp,
    ReversibleDown,
}

impl MigrationType {
    /// Whether the migration is one half of a reversible pair.
    #[must_use]
    pub fn is_reversible(&self) -> bool {
        !matches!(self, MigrationType::Simple)
    }

    /// Whether the migration applies a change.
    #[must_use]
    pub fn is_up_migration(&self) -> bool {
        !matches!(self, MigrationType::ReversibleDown)
    }

    /// Whether the migration reverts a change.
    #[must_use]
    pub fn is_down_migration(&self) -> bool {
        matches!(self, MigrationType::ReversibleDown)
    }
}

/// One migration: its version, its description, its SQL and the SHA-384
/// checksum of that SQL.
#[derive(Debug, Clone)]
pub struct Migration {
    pub version: i64,
    pub description: Cow<'static, str>,
    pub migration_type: MigrationType,
    pub sql: SqlStr,
    pub checksum: Cow<'static, [u8]>,
    pub no_tx: bool,
}

/// A migration recorded in a tracker table.
#[derive(Debug, Clone)]
pub struct AppliedMigration {
    pub version: i64,
    pub checksum: Cow<'static, [u8]>,
}

/// The migrations of a source, as `migrate!` embeds them.
#[derive(Debug, Clone)]
pub struct Migrator {
    pub migrations: Cow<'static, [Migration]>,
    pub ignore_missing: bool,
    pub locking: bool,
    pub no_tx: bool,
    pub table_name: Cow<'static, str>,
    pub create_schemas: Cow<'static, [Cow<'static, str>]>,
}

impl Migrator {
    /// The migrations in version order.
    pub fn iter(&self) -> std::slice::Iter<'_, Migration> {
        self.migrations.iter()
    }
}

/// An error while migrating.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MigrateError {
    #[error("while executing migrations: {0}")]
    Execute(#[from] Error),
    #[error("while executing migration {1}: {0}")]
    ExecuteMigration(#[source] Error, i64),
    #[error("while resolving migrations: {0}")]
    Source(#[source] BoxDynError),
    #[error("migration {0} was previously applied but is missing in the resolved migrations")]
    VersionMissing(i64),
    #[error("migration {0} was previously applied but has been modified")]
    VersionMismatch(i64),
    #[error("migration {0} is not present in the migration source")]
    VersionNotPresent(i64),
    #[error("migration {0} is older than the latest applied migration {1}")]
    VersionTooOld(i64, i64),
    #[error("migration {0} is newer than the latest applied migration {1}")]
    VersionTooNew(i64, i64),
    #[error("migration {0} is partially applied; fix and remove row from `_sqlx_migrations` table")]
    Dirty(i64),
}

/// Recording and applying migrations on a connection.
pub trait Migrate {
    /// Creates the tracker table if it does not exist.
    fn ensure_migrations_table<'e>(
        &'e mut self,
        table_name: &'e str,
    ) -> impl Future<Output = Result<(), MigrateError>> + Send + 'e;

    /// The first version recorded as failed, if any.
    fn dirty_version<'e>(
        &'e mut self,
        table_name: &'e str,
    ) -> impl Future<Output = Result<Option<i64>, MigrateError>> + Send + 'e;

    /// The migrations recorded in the tracker table.
    fn list_applied_migrations<'e>(
        &'e mut self,
        table_name: &'e str,
    ) -> impl Future<Output = Result<Vec<AppliedMigration>, MigrateError>> + Send + 'e;

    /// Runs a migration and records it.
    fn apply<'e>(
        &'e mut self,
        table_name: &'e str,
        migration: &'e Migration,
    ) -> impl Future<Output = Result<Duration, MigrateError>> + Send + 'e;
}

impl Migrate for PgConnection {
    async fn ensure_migrations_table<'e>(
        &'e mut self,
        table_name: &'e str,
    ) -> Result<(), MigrateError> {
        installed()?.execute_script(
            self.tx,
            &format!(
                r#"
CREATE TABLE IF NOT EXISTS {table_name} (
    version BIGINT PRIMARY KEY,
    description TEXT NOT NULL,
    installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
    success BOOLEAN NOT NULL,
    checksum BYTEA NOT NULL,
    execution_time BIGINT NOT NULL
);
                "#
            ),
        )?;
        Ok(())
    }

    async fn dirty_version<'e>(
        &'e mut self,
        table_name: &'e str,
    ) -> Result<Option<i64>, MigrateError> {
        let row: Option<(i64,)> = query_as(AssertSqlSafe(format!(
            "SELECT version FROM {table_name} WHERE success = false ORDER BY version LIMIT 1"
        )))
        .fetch_optional(&mut *self)
        .await?;
        Ok(row.map(|r| r.0))
    }

    async fn list_applied_migrations<'e>(
        &'e mut self,
        table_name: &'e str,
    ) -> Result<Vec<AppliedMigration>, MigrateError> {
        let rows: Vec<(i64, Vec<u8>)> = query_as(AssertSqlSafe(format!(
            "SELECT version, checksum FROM {table_name} ORDER BY version"
        )))
        .fetch_all(&mut *self)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(version, checksum)| AppliedMigration {
                version,
                checksum: checksum.into(),
            })
            .collect())
    }

    async fn apply<'e>(
        &'e mut self,
        table_name: &'e str,
        migration: &'e Migration,
    ) -> Result<Duration, MigrateError> {
        let start = Instant::now();
        let engine = installed()?;
        let tx = if migration.no_tx {
            None
        } else {
            Some(engine.begin(false)?)
        };
        let run = engine
            .execute_script(tx.or(self.tx), migration.sql.as_str())
            .map_err(|e| MigrateError::ExecuteMigration(e.into(), migration.version));
        let recorded = match run {
            Ok(_) => query(AssertSqlSafe(format!(
                r#"
    INSERT INTO {table_name} ( version, description, success, checksum, execution_time )
    VALUES ( $1, $2, TRUE, $3, -1 )
                "#
            )))
            .bind(migration.version)
            .bind(&*migration.description)
            .bind(&*migration.checksum)
            .execute(&mut PgConnection { tx: tx.or(self.tx) })
            .await
            .map(|_| ())
            .map_err(MigrateError::from),
            Err(e) => Err(e),
        };
        if let Some(tx) = tx {
            match &recorded {
                Ok(()) => engine.commit(tx)?,
                Err(_) => engine.rollback(tx)?,
            }
        }
        recorded?;
        let elapsed = start.elapsed();
        query(AssertSqlSafe(format!(
            r#"
    UPDATE {table_name}
    SET execution_time = $1
    WHERE version = $2
                "#
        )))
        .bind(i64::try_from(elapsed.as_nanos()).unwrap_or(i64::MAX))
        .bind(migration.version)
        .execute(&mut *self)
        .await?;
        Ok(elapsed)
    }
}

impl From<Box<super::engine::DbError>> for MigrateError {
    fn from(e: Box<super::engine::DbError>) -> Self {
        MigrateError::Execute(e.into())
    }
}
