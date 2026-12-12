//! Errors, with the variants, messages and accessors of the sqlx build.

use std::{borrow::Cow, error::Error as StdError, fmt};

use super::engine::{DbError, PgSeverity};

/// A boxed error from encoding or decoding a value.
pub type BoxDynError = Box<dyn StdError + Send + Sync + 'static>;

/// A `Result` whose error is [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error from running a statement or from handling its values.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("error with configuration: {0}")]
    Configuration(#[source] BoxDynError),
    #[error("error returned from database: {0}")]
    Database(Box<dyn DatabaseError>),
    #[error("error communicating with database: {0}")]
    Io(#[from] std::io::Error),
    #[error("encountered unexpected or invalid data: {0}")]
    Protocol(String),
    #[error("no rows returned by a query that expected to return at least one row")]
    RowNotFound,
    #[error("type named {type_name} not found")]
    TypeNotFound { type_name: String },
    #[error("column index out of bounds: the len is {len}, but the index is {index}")]
    ColumnIndexOutOfBounds { index: usize, len: usize },
    #[error("no column found for name: {0}")]
    ColumnNotFound(String),
    #[error("error occurred while decoding column {index}: {source}")]
    ColumnDecode {
        index: String,
        #[source]
        source: BoxDynError,
    },
    #[error("error occurred while encoding a value: {0}")]
    Encode(#[source] BoxDynError),
    #[error("error occurred while decoding: {0}")]
    Decode(#[source] BoxDynError),
    #[error("{0}")]
    Migrate(#[source] Box<super::migrate::MigrateError>),
}

impl Error {
    /// The database error, if this is one.
    #[must_use]
    pub fn as_database_error(&self) -> Option<&(dyn DatabaseError + 'static)> {
        match self {
            Error::Database(e) => Some(&**e),
            _ => None,
        }
    }

    /// The database error, if this is one.
    #[must_use]
    pub fn into_database_error(self) -> Option<Box<dyn DatabaseError + 'static>> {
        match self {
            Error::Database(e) => Some(e),
            _ => None,
        }
    }
}

impl From<DbError> for Error {
    fn from(e: DbError) -> Self {
        Error::Database(Box::new(PgDatabaseError(e)))
    }
}

impl From<Box<DbError>> for Error {
    fn from(e: Box<DbError>) -> Self {
        Error::from(*e)
    }
}

impl From<super::migrate::MigrateError> for Error {
    fn from(e: super::migrate::MigrateError) -> Self {
        Error::Migrate(Box::new(e))
    }
}

/// The class of a database error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    UniqueViolation,
    ForeignKeyViolation,
    NotNullViolation,
    CheckViolation,
    ExclusionViolation,
    Other,
}

/// An error the database returned.
pub trait DatabaseError: 'static + Send + Sync + StdError {
    /// The primary message.
    fn message(&self) -> &str;

    /// The SQLSTATE code.
    fn code(&self) -> Option<Cow<'_, str>> {
        None
    }

    #[doc(hidden)]
    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync + 'static);

    /// The constraint the error concerns.
    fn constraint(&self) -> Option<&str> {
        None
    }

    /// The table the error concerns.
    fn table(&self) -> Option<&str> {
        None
    }

    /// The class of the error.
    fn kind(&self) -> ErrorKind;

    fn is_unique_violation(&self) -> bool {
        matches!(self.kind(), ErrorKind::UniqueViolation)
    }

    fn is_foreign_key_violation(&self) -> bool {
        matches!(self.kind(), ErrorKind::ForeignKeyViolation)
    }

    fn is_check_violation(&self) -> bool {
        matches!(self.kind(), ErrorKind::CheckViolation)
    }
}

impl dyn DatabaseError {
    /// The concrete error, if it is an `E`.
    pub fn try_downcast_ref<E: DatabaseError>(&self) -> Option<&E> {
        self.as_any().downcast_ref()
    }

    /// The concrete error.
    ///
    /// # Panics
    /// If it is not an `E`.
    pub fn downcast_ref<E: DatabaseError>(&self) -> &E {
        self.try_downcast_ref()
            .expect("the database error is not of the requested type")
    }
}

/// An error report from PostgreSQL.
#[derive(Debug)]
pub struct PgDatabaseError(pub(crate) DbError);

impl PgDatabaseError {
    #[must_use]
    pub fn severity(&self) -> PgSeverity {
        self.0.severity
    }

    #[must_use]
    pub fn code(&self) -> &str {
        &self.0.code
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.0.message
    }

    #[must_use]
    pub fn detail(&self) -> Option<&str> {
        self.0.detail.as_deref()
    }

    #[must_use]
    pub fn hint(&self) -> Option<&str> {
        self.0.hint.as_deref()
    }

    #[must_use]
    pub fn schema(&self) -> Option<&str> {
        self.0.schema.as_deref()
    }

    #[must_use]
    pub fn table(&self) -> Option<&str> {
        self.0.table.as_deref()
    }

    #[must_use]
    pub fn column(&self) -> Option<&str> {
        self.0.column.as_deref()
    }

    #[must_use]
    pub fn constraint(&self) -> Option<&str> {
        self.0.constraint.as_deref()
    }
}

impl fmt::Display for PgDatabaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.message)
    }
}

impl StdError for PgDatabaseError {}

impl DatabaseError for PgDatabaseError {
    fn message(&self) -> &str {
        &self.0.message
    }

    fn code(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(&self.0.code))
    }

    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync + 'static) {
        self
    }

    fn constraint(&self) -> Option<&str> {
        self.0.constraint.as_deref()
    }

    fn table(&self) -> Option<&str> {
        self.0.table.as_deref()
    }

    fn kind(&self) -> ErrorKind {
        match self.0.code.as_str() {
            "23505" => ErrorKind::UniqueViolation,
            "23503" => ErrorKind::ForeignKeyViolation,
            "23502" => ErrorKind::NotNullViolation,
            "23514" => ErrorKind::CheckViolation,
            "23P01" => ErrorKind::ExclusionViolation,
            _ => ErrorKind::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn database_error_reports_kind_code_and_constraint() {
        let mut report = DbError::new("23505", "duplicate key value violates unique constraint");
        report.constraint = Some("warehouse_pkey".to_string());
        let e = Error::from(report);
        assert_eq!(
            e.to_string(),
            "error returned from database: duplicate key value violates unique constraint"
        );
        let db = e.as_database_error().unwrap();
        assert!(db.is_unique_violation());
        assert_eq!(db.code().as_deref(), Some("23505"));
        assert_eq!(db.constraint(), Some("warehouse_pkey"));
        let pg = db.try_downcast_ref::<PgDatabaseError>().unwrap();
        assert_eq!(pg.severity(), PgSeverity::Error);
    }

    #[test]
    fn foreign_key_violation_is_classified() {
        let e = Error::from(DbError::new("23503", "violates foreign key constraint"));
        assert!(e.as_database_error().unwrap().is_foreign_key_violation());
    }
}
