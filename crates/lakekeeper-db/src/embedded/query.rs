//! Statements, their bound values and their results.

use std::{borrow::Cow, marker::PhantomData, sync::Arc};

use super::{
    codec::{Decode, Encode, IsNull, Type},
    engine::{Output, Param, installed},
    error::{Error, Result},
    handles::{Executor, Postgres},
    row::{FromRow, PgRow},
};

/// SQL text that is safe to run as written.
#[derive(Debug, Clone)]
pub struct SqlStr(Cow<'static, str>);

impl SqlStr {
    /// SQL text from a literal.
    #[must_use]
    pub const fn from_static(sql: &'static str) -> Self {
        Self(Cow::Borrowed(sql))
    }

    /// The text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Text accepted as SQL. A literal is; text built at run time is when wrapped in
/// [`AssertSqlSafe`].
pub trait SqlSafeStr {
    fn into_sql_str(self) -> SqlStr;
}

impl SqlSafeStr for &'static str {
    fn into_sql_str(self) -> SqlStr {
        SqlStr::from_static(self)
    }
}

impl SqlSafeStr for SqlStr {
    fn into_sql_str(self) -> SqlStr {
        self
    }
}

/// Text built at run time that the caller asserts is safe to run as SQL.
#[derive(Debug, Clone)]
pub struct AssertSqlSafe<T>(pub T);

impl SqlSafeStr for AssertSqlSafe<String> {
    fn into_sql_str(self) -> SqlStr {
        SqlStr(Cow::Owned(self.0))
    }
}

impl SqlSafeStr for AssertSqlSafe<&str> {
    fn into_sql_str(self) -> SqlStr {
        SqlStr(Cow::Owned(self.0.to_owned()))
    }
}

impl SqlSafeStr for AssertSqlSafe<Box<str>> {
    fn into_sql_str(self) -> SqlStr {
        SqlStr(Cow::Owned(self.0.into()))
    }
}

impl SqlSafeStr for AssertSqlSafe<Arc<str>> {
    fn into_sql_str(self) -> SqlStr {
        SqlStr(Cow::Owned(self.0.as_ref().to_owned()))
    }
}

/// The values bound to a statement, already encoded. An error while encoding is
/// kept and returned when the statement runs.
#[derive(Debug, Default)]
pub struct PgArguments {
    params: Vec<Param>,
    error: Option<Error>,
}

impl PgArguments {
    /// Encodes `value` and appends it.
    pub fn add<T: Encode + Type>(&mut self, value: T) {
        if self.error.is_some() {
            return;
        }
        match encode_param(&value) {
            Ok(param) => self.params.push(param),
            Err(e) => self.error = Some(e),
        }
    }

    /// The number of values bound.
    #[must_use]
    pub fn len(&self) -> usize {
        self.params.len()
    }

    /// Whether no value is bound.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.params.is_empty()
    }
}

fn encode_param<T: Encode + Type>(value: &T) -> Result<Param> {
    let oid = T::type_oid()?;
    let mut buf = Vec::new();
    let value = match value.encode_by_ref(&mut buf).map_err(Error::Encode)? {
        IsNull::Yes => None,
        IsNull::No => Some(buf),
    };
    Ok(Param { oid, value })
}

/// The result of a statement that returns no rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PgQueryResult {
    rows_affected: u64,
}

impl PgQueryResult {
    /// The row count of the statement's command tag.
    #[must_use]
    pub fn rows_affected(&self) -> u64 {
        self.rows_affected
    }
}

fn run<'e, E: Executor<'e>>(executor: &E, sql: &SqlStr, arguments: PgArguments) -> Result<Output> {
    if let Some(e) = arguments.error {
        return Err(e);
    }
    Ok(installed()?.execute(executor.transaction(), sql.as_str(), &arguments.params)?)
}

fn into_rows(output: Output) -> impl Iterator<Item = PgRow> {
    let columns: Arc<[_]> = output.columns.into();
    output
        .rows
        .into_iter()
        .map(move |values| PgRow::new(Arc::clone(&columns), values))
}

/// A statement with its bound values.
#[must_use = "a query does nothing until it is executed or fetched"]
#[derive(Debug)]
pub struct Query<'q, DB, A> {
    sql: SqlStr,
    arguments: A,
    _marker: PhantomData<(&'q (), DB)>,
}

/// A statement whose rows are turned into values by a function.
#[must_use = "a query does nothing until it is executed or fetched"]
pub struct Map<'q, DB, F, A> {
    query: Query<'q, DB, A>,
    mapper: F,
}

/// A statement whose rows are read into a type that implements [`FromRow`].
#[must_use = "a query does nothing until it is executed or fetched"]
pub struct QueryAs<'q, DB, O, A> {
    query: Query<'q, DB, A>,
    _marker: PhantomData<O>,
}

/// A statement whose rows each hold one value, read from the first column.
#[must_use = "a query does nothing until it is executed or fetched"]
pub struct QueryScalar<'q, DB, O, A> {
    query: Query<'q, DB, A>,
    _marker: PhantomData<O>,
}

/// A statement over `sql`.
pub fn query<'q>(sql: impl SqlSafeStr) -> Query<'q, Postgres, PgArguments> {
    Query {
        sql: sql.into_sql_str(),
        arguments: PgArguments::default(),
        _marker: PhantomData,
    }
}

/// A statement over `sql` whose rows are read into `O`.
pub fn query_as<'q, DB, O>(sql: impl SqlSafeStr) -> QueryAs<'q, DB, O, PgArguments> {
    QueryAs {
        query: Query {
            sql: sql.into_sql_str(),
            arguments: PgArguments::default(),
            _marker: PhantomData,
        },
        _marker: PhantomData,
    }
}

/// A statement over `sql` whose rows each hold one value of type `O`.
pub fn query_scalar<'q, DB, O>(sql: impl SqlSafeStr) -> QueryScalar<'q, DB, O, PgArguments> {
    QueryScalar {
        query: Query {
            sql: sql.into_sql_str(),
            arguments: PgArguments::default(),
            _marker: PhantomData,
        },
        _marker: PhantomData,
    }
}

impl<'q, DB> Query<'q, DB, PgArguments> {
    pub(crate) fn with_arguments(sql: SqlStr, arguments: PgArguments) -> Self {
        Self {
            sql,
            arguments,
            _marker: PhantomData,
        }
    }

    /// Binds the next parameter.
    pub fn bind<T: Encode + Type>(mut self, value: T) -> Self {
        self.arguments.add(value);
        self
    }

    /// Turns each row into a value with `mapper`.
    pub fn try_map<F, O>(self, mapper: F) -> Map<'q, DB, F, PgArguments>
    where
        F: FnMut(PgRow) -> Result<O>,
    {
        Map {
            query: self,
            mapper,
        }
    }

    /// Runs the statement and returns its row count.
    ///
    /// # Errors
    /// If the statement fails.
    pub async fn execute<'e, E: Executor<'e, Database = DB>>(
        self,
        executor: E,
    ) -> Result<PgQueryResult> {
        let output = run(&executor, &self.sql, self.arguments)?;
        Ok(PgQueryResult {
            rows_affected: output.rows_affected,
        })
    }

    /// Runs the statement and returns its first row.
    ///
    /// # Errors
    /// If the statement fails, or [`Error::RowNotFound`] if it returns no row.
    pub async fn fetch_one<'e, E: Executor<'e, Database = DB>>(self, executor: E) -> Result<PgRow> {
        self.fetch_optional(executor)
            .await?
            .ok_or(Error::RowNotFound)
    }

    /// Runs the statement and returns its first row, if any.
    ///
    /// # Errors
    /// If the statement fails.
    pub async fn fetch_optional<'e, E: Executor<'e, Database = DB>>(
        self,
        executor: E,
    ) -> Result<Option<PgRow>> {
        Ok(into_rows(run(&executor, &self.sql, self.arguments)?).next())
    }

    /// Runs the statement and returns its rows.
    ///
    /// # Errors
    /// If the statement fails.
    pub async fn fetch_all<'e, E: Executor<'e, Database = DB>>(
        self,
        executor: E,
    ) -> Result<Vec<PgRow>> {
        Ok(into_rows(run(&executor, &self.sql, self.arguments)?).collect())
    }
}

impl<'q, DB, F, O> Map<'q, DB, F, PgArguments>
where
    F: FnMut(PgRow) -> Result<O>,
{
    /// Runs the statement and returns its row count.
    ///
    /// # Errors
    /// If the statement fails.
    pub async fn execute<'e, E: Executor<'e, Database = DB>>(
        self,
        executor: E,
    ) -> Result<PgQueryResult> {
        self.query.execute(executor).await
    }

    /// Runs the statement and returns its first row as a value.
    ///
    /// # Errors
    /// If the statement or the mapping fails, or [`Error::RowNotFound`] if it returns no row.
    pub async fn fetch_one<'e, E: Executor<'e, Database = DB>>(self, executor: E) -> Result<O> {
        self.fetch_optional(executor)
            .await?
            .ok_or(Error::RowNotFound)
    }

    /// Runs the statement and returns its first row as a value, if any.
    ///
    /// # Errors
    /// If the statement or the mapping fails.
    pub async fn fetch_optional<'e, E: Executor<'e, Database = DB>>(
        mut self,
        executor: E,
    ) -> Result<Option<O>> {
        into_rows(run(&executor, &self.query.sql, self.query.arguments)?)
            .next()
            .map(&mut self.mapper)
            .transpose()
    }

    /// Runs the statement and returns its rows as values.
    ///
    /// # Errors
    /// If the statement or the mapping fails.
    pub async fn fetch_all<'e, E: Executor<'e, Database = DB>>(
        mut self,
        executor: E,
    ) -> Result<Vec<O>> {
        into_rows(run(&executor, &self.query.sql, self.query.arguments)?)
            .map(&mut self.mapper)
            .collect()
    }
}

impl<'q, DB, O> QueryAs<'q, DB, O, PgArguments>
where
    O: for<'r> FromRow<'r, PgRow>,
{
    /// Binds the next parameter.
    pub fn bind<T: Encode + Type>(mut self, value: T) -> Self {
        self.query.arguments.add(value);
        self
    }

    /// Runs the statement and returns its first row.
    ///
    /// # Errors
    /// If the statement or reading the row fails, or [`Error::RowNotFound`] if it returns no row.
    pub async fn fetch_one<'e, E: Executor<'e, Database = DB>>(self, executor: E) -> Result<O> {
        self.fetch_optional(executor)
            .await?
            .ok_or(Error::RowNotFound)
    }

    /// Runs the statement and returns its first row, if any.
    ///
    /// # Errors
    /// If the statement or reading the row fails.
    pub async fn fetch_optional<'e, E: Executor<'e, Database = DB>>(
        self,
        executor: E,
    ) -> Result<Option<O>> {
        into_rows(run(&executor, &self.query.sql, self.query.arguments)?)
            .next()
            .map(|row| O::from_row(&row))
            .transpose()
    }

    /// Runs the statement and returns its rows.
    ///
    /// # Errors
    /// If the statement or reading a row fails.
    pub async fn fetch_all<'e, E: Executor<'e, Database = DB>>(
        self,
        executor: E,
    ) -> Result<Vec<O>> {
        into_rows(run(&executor, &self.query.sql, self.query.arguments)?)
            .map(|row| O::from_row(&row))
            .collect()
    }
}

impl<'q, DB, O: Decode> QueryScalar<'q, DB, O, PgArguments> {
    /// Binds the next parameter.
    pub fn bind<T: Encode + Type>(mut self, value: T) -> Self {
        self.query.arguments.add(value);
        self
    }

    /// Runs the statement and returns the value of its first row.
    ///
    /// # Errors
    /// If the statement or decoding fails, or [`Error::RowNotFound`] if it returns no row.
    pub async fn fetch_one<'e, E: Executor<'e, Database = DB>>(self, executor: E) -> Result<O> {
        self.fetch_optional(executor)
            .await?
            .ok_or(Error::RowNotFound)
    }

    /// Runs the statement and returns the value of its first row, if any.
    ///
    /// # Errors
    /// If the statement or decoding fails.
    pub async fn fetch_optional<'e, E: Executor<'e, Database = DB>>(
        self,
        executor: E,
    ) -> Result<Option<O>> {
        into_rows(run(&executor, &self.query.sql, self.query.arguments)?)
            .next()
            .map(|row| row.decode_first())
            .transpose()
    }

    /// Runs the statement and returns the value of each row.
    ///
    /// # Errors
    /// If the statement or decoding fails.
    pub async fn fetch_all<'e, E: Executor<'e, Database = DB>>(
        self,
        executor: E,
    ) -> Result<Vec<O>> {
        into_rows(run(&executor, &self.query.sql, self.query.arguments)?)
            .map(|row| row.decode_first())
            .collect()
    }
}

/// A string of one or more statements that take no parameters.
#[must_use = "a query does nothing until it is executed"]
#[derive(Debug)]
pub struct RawSql(SqlStr);

/// Statements in `sql`, run as one string.
pub fn raw_sql(sql: impl SqlSafeStr) -> RawSql {
    RawSql(sql.into_sql_str())
}

impl RawSql {
    /// Runs the statements and returns the row count of the last one.
    ///
    /// # Errors
    /// If a statement fails.
    pub async fn execute<'e, E: Executor<'e>>(self, executor: E) -> Result<PgQueryResult> {
        let rows_affected = installed()?.execute_script(executor.transaction(), self.0.as_str())?;
        Ok(PgQueryResult { rows_affected })
    }
}

impl<DB, O> QueryAs<'_, DB, O, PgArguments> {
    pub(crate) fn with_arguments(mut self, arguments: PgArguments) -> Self {
        self.query.arguments = arguments;
        self
    }
}

impl<DB, O> QueryScalar<'_, DB, O, PgArguments> {
    pub(crate) fn with_arguments(mut self, arguments: PgArguments) -> Self {
        self.query.arguments = arguments;
        self
    }
}

/// A statement over `sql` with `arguments` already bound, as the macros build it.
#[doc(hidden)]
pub fn query_with<'q>(
    sql: &'static str,
    arguments: PgArguments,
) -> Query<'q, Postgres, PgArguments> {
    Query::with_arguments(SqlStr::from_static(sql), arguments)
}

/// A statement over `sql` with `arguments` already bound, each row holding one `O`.
#[doc(hidden)]
pub fn query_scalar_with<'q, DB, O>(
    sql: &'static str,
    arguments: PgArguments,
) -> QueryScalar<'q, DB, O, PgArguments> {
    query_scalar::<DB, O>(sql).with_arguments(arguments)
}
