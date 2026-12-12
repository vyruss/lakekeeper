//! Handles on the installed engine: the pool, connections and transactions.

use std::{
    future::Future,
    marker::PhantomData,
    ops::{Deref, DerefMut},
};

use super::{
    engine::{TxId, installed},
    error::{Error, Result},
    query::{SqlSafeStr, SqlStr},
};

/// The database the handles reach.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Postgres;

/// A handle on the installed engine. A statement run on it directly is a
/// transaction of its own.
#[derive(Debug, Clone, Default)]
pub struct PgPool {
    _private: (),
}

impl PgPool {
    /// A handle on the installed engine.
    #[must_use]
    pub fn new() -> Self {
        Self { _private: () }
    }

    /// Opens a transaction.
    ///
    /// # Errors
    /// If the engine cannot open it.
    pub async fn begin(&self) -> Result<Transaction<'static, Postgres>> {
        self.begin_with("BEGIN").await
    }

    /// Opens a transaction with `statement`: `BEGIN` or `BEGIN READ ONLY`, which may
    /// be followed by `;` and statements that run inside the new transaction.
    ///
    /// # Errors
    /// If the statement is of another form, or the engine cannot open the transaction.
    pub async fn begin_with(
        &self,
        statement: impl SqlSafeStr,
    ) -> Result<Transaction<'static, Postgres>> {
        Transaction::open(&statement.into_sql_str())
    }

    /// A connection that belongs to no transaction.
    ///
    /// # Errors
    /// Never; the signature is the one of the pooled build.
    pub async fn acquire(&self) -> Result<pool::PoolConnection<Postgres>> {
        Ok(pool::PoolConnection::new(PgConnection { tx: None }))
    }

    /// The handle holds no connections, so closing it releases nothing.
    pub async fn close(&self) {}

    /// Always `false`: a handle on the engine cannot be closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        false
    }
}

/// A connection. A statement run on it belongs to its transaction, if it has one.
#[derive(Debug)]
pub struct PgConnection {
    pub(crate) tx: Option<TxId>,
}

/// Opening a transaction on a connection.
pub trait Connection: Send {
    /// Opens a transaction, or a savepoint when the connection is in one.
    fn begin(&mut self) -> impl Future<Output = Result<Transaction<'_, Postgres>>> + Send;

    /// Opens a transaction with `statement`; see [`super::Engine::begin`].
    fn begin_with(
        &mut self,
        statement: impl SqlSafeStr + Send,
    ) -> impl Future<Output = Result<Transaction<'_, Postgres>>> + Send;
}

impl Connection for PgConnection {
    async fn begin(&mut self) -> Result<Transaction<'_, Postgres>> {
        match self.tx {
            Some(parent) => Transaction::savepoint(parent),
            None => Transaction::open(&SqlStr::from_static("BEGIN")),
        }
    }

    async fn begin_with(
        &mut self,
        statement: impl SqlSafeStr + Send,
    ) -> Result<Transaction<'_, Postgres>> {
        Transaction::open(&statement.into_sql_str())
    }
}

/// A transaction or a savepoint. Dropping it without committing rolls it back.
#[derive(Debug)]
pub struct Transaction<'c, DB> {
    conn: PgConnection,
    open: bool,
    _marker: PhantomData<(&'c mut (), DB)>,
}

impl Transaction<'_, Postgres> {
    fn open(statement: &SqlStr) -> Result<Self> {
        let (head, rest) = statement
            .as_str()
            .split_once(';')
            .unwrap_or((statement.as_str(), ""));
        let read_only = match head
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_uppercase()
            .as_str()
        {
            "BEGIN" => false,
            "BEGIN READ ONLY" => true,
            other => {
                return Err(Error::Protocol(format!(
                    "unsupported transaction statement: {other}"
                )));
            }
        };
        let engine = installed()?;
        let transaction = Self::opened(engine.begin(read_only)?);
        if !rest.trim().is_empty() {
            engine.execute_script(transaction.conn.tx, rest)?;
        }
        Ok(transaction)
    }

    fn savepoint(parent: TxId) -> Result<Self> {
        Ok(Self::opened(installed()?.savepoint(parent)?))
    }

    fn opened(tx: TxId) -> Self {
        Self {
            conn: PgConnection { tx: Some(tx) },
            open: true,
            _marker: PhantomData,
        }
    }

    fn id(&self) -> TxId {
        self.conn.tx.expect("a transaction always has an id")
    }

    /// Commits the transaction, or releases the savepoint.
    ///
    /// # Errors
    /// If the engine cannot commit it.
    pub async fn commit(mut self) -> Result<()> {
        self.open = false;
        Ok(installed()?.commit(self.id())?)
    }

    /// Rolls back the transaction, or rolls back to the savepoint.
    ///
    /// # Errors
    /// If the engine cannot roll it back.
    pub async fn rollback(mut self) -> Result<()> {
        self.open = false;
        Ok(installed()?.rollback(self.id())?)
    }
}

impl<DB> Deref for Transaction<'_, DB> {
    type Target = PgConnection;

    fn deref(&self) -> &PgConnection {
        &self.conn
    }
}

impl<DB> DerefMut for Transaction<'_, DB> {
    fn deref_mut(&mut self) -> &mut PgConnection {
        &mut self.conn
    }
}

impl<DB> Drop for Transaction<'_, DB> {
    fn drop(&mut self) {
        if self.open
            && let Some(tx) = self.conn.tx
            && let Err(e) = installed()
                .map_err(|e| e.to_string())
                .and_then(|engine| engine.rollback(tx).map_err(|e| e.to_string()))
        {
            tracing::warn!("rolling back a dropped transaction failed: {e}");
        }
    }
}

/// Connections taken from the pool.
pub mod pool {
    use std::{
        marker::PhantomData,
        ops::{Deref, DerefMut},
    };

    use super::PgConnection;

    /// A connection that belongs to no transaction.
    #[derive(Debug)]
    pub struct PoolConnection<DB> {
        conn: PgConnection,
        _marker: PhantomData<DB>,
    }

    impl<DB> PoolConnection<DB> {
        pub(crate) fn new(conn: PgConnection) -> Self {
            Self {
                conn,
                _marker: PhantomData,
            }
        }

        /// Nothing is held for the connection, so there is nothing to close.
        pub fn close_on_drop(&mut self) {}
    }

    impl<DB> Deref for PoolConnection<DB> {
        type Target = PgConnection;

        fn deref(&self) -> &PgConnection {
            &self.conn
        }
    }

    impl<DB> DerefMut for PoolConnection<DB> {
        fn deref_mut(&mut self) -> &mut PgConnection {
            &mut self.conn
        }
    }
}

/// What a statement can run on.
pub trait Executor<'c>: Send + Sized {
    type Database;

    /// The transaction the statement belongs to; `None` runs it on its own.
    #[doc(hidden)]
    fn transaction(&self) -> Option<TxId>;
}

impl<'c> Executor<'c> for &'c PgPool {
    type Database = Postgres;

    fn transaction(&self) -> Option<TxId> {
        None
    }
}

impl<'c> Executor<'c> for &'c mut PgConnection {
    type Database = Postgres;

    fn transaction(&self) -> Option<TxId> {
        self.tx
    }
}

/// Taking a connection, or opening a transaction, from what holds a connection:
/// the pool, a connection, or a transaction, where `begin` opens a savepoint.
pub trait Acquire<'c> {
    type Database;
    type Connection: DerefMut<Target = PgConnection> + Send;

    /// Takes a connection.
    fn acquire(self) -> impl Future<Output = Result<Self::Connection>> + Send;

    /// Opens a transaction, or a savepoint inside the transaction held.
    fn begin(self) -> impl Future<Output = Result<Transaction<'c, Postgres>>> + Send;
}

impl<'c> Acquire<'c> for &'c PgPool {
    type Database = Postgres;
    type Connection = pool::PoolConnection<Postgres>;

    async fn acquire(self) -> Result<Self::Connection> {
        PgPool::acquire(self).await
    }

    async fn begin(self) -> Result<Transaction<'c, Postgres>> {
        Transaction::open(&SqlStr::from_static("BEGIN"))
    }
}

impl<'c> Acquire<'c> for &'c mut PgConnection {
    type Database = Postgres;
    type Connection = &'c mut PgConnection;

    async fn acquire(self) -> Result<Self::Connection> {
        Ok(self)
    }

    async fn begin(self) -> Result<Transaction<'c, Postgres>> {
        Connection::begin(self).await
    }
}

impl<'c, 't> Acquire<'c> for &'c mut Transaction<'t, Postgres> {
    type Database = Postgres;
    type Connection = &'c mut PgConnection;

    async fn acquire(self) -> Result<Self::Connection> {
        Ok(&mut **self)
    }

    async fn begin(self) -> Result<Transaction<'c, Postgres>> {
        Transaction::savepoint(self.id())
    }
}
