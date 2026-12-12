//! The database interface of the PostgreSQL catalog backend. The backend and the
//! types it stores reach the database only through this crate, imported as `pgdb`.
//!
//! By default it is sqlx. Built with `--cfg lakekeeper_spi`, it is the same
//! interface over an engine that the embedding program installs with `install`,
//! and sqlx is not compiled. That build is for running the backend inside the
//! database server, where the engine runs each statement in the calling session.
#[cfg(not(lakekeeper_spi))]
pub use sqlx::{
    Acquire, AssertSqlSafe, ConnectOptions, Connection, Error, Executor, FromRow, PgConnection,
    PgPool, Postgres, QueryBuilder, Result, Row, SqlSafeStr, Transaction, Type, migrate, pool,
    postgres, query, query_as, query_scalar, raw_sql, test, types,
};

#[cfg(lakekeeper_spi)]
mod embedded;
#[cfg(lakekeeper_spi)]
pub use embedded::*;
