//! Statements built from pieces at run time.

use std::{
    fmt::{Display, Write as _},
    marker::PhantomData,
};

use super::{
    codec::{Encode, Type},
    query::{
        AssertSqlSafe, PgArguments, Query, QueryAs, QueryScalar, SqlSafeStr as _, SqlStr, query_as,
        query_scalar,
    },
};

/// A statement assembled from SQL text and bound values, each bound value
/// written as the next `$n`.
#[derive(Debug)]
pub struct QueryBuilder<DB> {
    sql: String,
    arguments: Option<PgArguments>,
    _marker: PhantomData<DB>,
}

impl<DB> QueryBuilder<DB> {
    /// A builder whose SQL starts with `init`.
    pub fn new(init: impl Into<String>) -> Self {
        Self {
            sql: init.into(),
            arguments: Some(PgArguments::default()),
            _marker: PhantomData,
        }
    }

    fn arguments(&mut self) -> &mut PgArguments {
        self.arguments
            .as_mut()
            .expect("a QueryBuilder cannot be used again after `build()`")
    }

    /// Appends SQL text.
    pub fn push(&mut self, sql: impl Display) -> &mut Self {
        write!(self.sql, "{sql}").expect("writing to a String cannot fail");
        self
    }

    /// Appends a bound value as the next `$n`.
    pub fn push_bind<T: Encode + Type>(&mut self, value: T) -> &mut Self {
        let arguments = self.arguments();
        arguments.add(value);
        let n = arguments.len();
        write!(self.sql, "${n}").expect("writing to a String cannot fail");
        self
    }

    /// The SQL assembled so far.
    #[must_use]
    pub fn sql(&self) -> &str {
        &self.sql
    }

    fn take(&mut self) -> (SqlStr, PgArguments) {
        let arguments = self
            .arguments
            .take()
            .expect("a QueryBuilder cannot be built twice");
        (AssertSqlSafe(self.sql.clone()).into_sql_str(), arguments)
    }

    /// The statement assembled.
    ///
    /// # Panics
    /// If the builder was already built.
    pub fn build(&mut self) -> Query<'_, DB, PgArguments> {
        let (sql, arguments) = self.take();
        Query::with_arguments(sql, arguments)
    }

    /// The statement assembled, reading its rows into `O`.
    ///
    /// # Panics
    /// If the builder was already built.
    pub fn build_query_as<O>(&mut self) -> QueryAs<'_, DB, O, PgArguments> {
        let (sql, arguments) = self.take();
        query_as::<DB, O>(sql).with_arguments(arguments)
    }

    /// The statement assembled, reading one value from each row.
    ///
    /// # Panics
    /// If the builder was already built.
    pub fn build_query_scalar<O>(&mut self) -> QueryScalar<'_, DB, O, PgArguments> {
        let (sql, arguments) = self.take();
        query_scalar::<DB, O>(sql).with_arguments(arguments)
    }
}
