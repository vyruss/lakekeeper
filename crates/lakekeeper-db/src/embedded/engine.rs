//! The interface between `pgdb` and the program that runs the statements.

use std::fmt;

/// A bound parameter: the OID of its type and its value in PostgreSQL's binary
/// format, or `None` for SQL `NULL`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub oid: u32,
    pub value: Option<Vec<u8>>,
}

/// A result column: its name and the OID of its type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub oid: u32,
}

/// What a statement returned: its columns, its rows with each value in
/// PostgreSQL's binary format (`None` for SQL `NULL`), and the row count of its
/// command tag.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Option<Vec<u8>>>>,
    pub rows_affected: u64,
}

/// A transaction or a savepoint that the engine opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TxId(pub u64);

/// The severity of an error report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PgSeverity {
    Panic,
    Fatal,
    Error,
    Warning,
    Notice,
    Debug,
    Info,
    Log,
}

/// An error the database raised, with the fields of its error report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbError {
    pub severity: PgSeverity,
    pub code: String,
    pub message: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
    pub schema: Option<String>,
    pub table: Option<String>,
    pub column: Option<String>,
    pub constraint: Option<String>,
}

impl DbError {
    /// An `ERROR` with `code` and `message` and no other field.
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            severity: PgSeverity::Error,
            code: code.into(),
            message: message.into(),
            detail: None,
            hint: None,
            schema: None,
            table: None,
            column: None,
            constraint: None,
        }
    }
}

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DbError {}

/// Runs the statements of the catalog backend.
///
/// A transaction is opened by [`Engine::begin`] and ended by [`Engine::commit`]
/// or [`Engine::rollback`]. A statement given no transaction runs on its own.
/// Transactions may overlap, and a savepoint is a transaction opened inside
/// another one.
pub trait Engine: Send + Sync + 'static {
    /// Opens a transaction, read-only when `read_only` is set.
    fn begin(&self, read_only: bool) -> Result<TxId, Box<DbError>>;

    /// Opens a savepoint inside `parent`.
    fn savepoint(&self, parent: TxId) -> Result<TxId, Box<DbError>>;

    /// Commits a transaction, or releases a savepoint.
    fn commit(&self, tx: TxId) -> Result<(), Box<DbError>>;

    /// Rolls back a transaction, or rolls back to a savepoint and releases it.
    fn rollback(&self, tx: TxId) -> Result<(), Box<DbError>>;

    /// Runs one statement with its bound parameters.
    fn execute(
        &self,
        tx: Option<TxId>,
        sql: &str,
        params: &[Param],
    ) -> Result<Output, Box<DbError>>;

    /// Runs a string of one or more statements that take no parameters, and
    /// returns the row count of the last one.
    fn execute_script(&self, tx: Option<TxId>, sql: &str) -> Result<u64, Box<DbError>>;

    /// Returns the OID of the type `name`, which may be qualified or end in `[]`.
    fn type_oid(&self, name: &str) -> Result<u32, Box<DbError>>;
}

static ENGINE: std::sync::OnceLock<&'static dyn Engine> = std::sync::OnceLock::new();

/// Installs the engine that runs every statement of this process.
///
/// # Errors
/// If an engine is already installed; the error holds the given one.
pub fn install(engine: &'static dyn Engine) -> Result<(), &'static dyn Engine> {
    ENGINE.set(engine)
}

/// The installed engine.
#[doc(hidden)]
pub fn installed() -> Result<&'static dyn Engine, crate::Error> {
    ENGINE
        .get()
        .copied()
        .ok_or_else(|| crate::Error::Configuration("no database engine is installed".into()))
}
