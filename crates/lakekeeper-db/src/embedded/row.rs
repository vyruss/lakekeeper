//! Result rows.

use std::{fmt, sync::Arc};

use super::{
    codec::Decode,
    engine::Column,
    error::{Error, Result},
};

/// A row of a result, with its values in PostgreSQL's binary format.
pub struct PgRow {
    columns: Arc<[Column]>,
    values: Vec<Option<Vec<u8>>>,
}

impl fmt::Debug for PgRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgRow")
            .field("columns", &self.columns)
            .finish_non_exhaustive()
    }
}

impl PgRow {
    pub(crate) fn new(columns: Arc<[Column]>, values: Vec<Option<Vec<u8>>>) -> Self {
        Self { columns, values }
    }

    pub(crate) fn decode_first<T: Decode>(&self) -> Result<T> {
        self.try_get(0)
    }

    /// The columns of the row.
    #[must_use]
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }
}

/// A way to name a column: its position or its name.
pub trait ColumnIndex: fmt::Debug {
    /// The position of the column in `row`.
    ///
    /// # Errors
    /// If the row has no such column.
    fn index(&self, row: &PgRow) -> Result<usize>;
}

impl ColumnIndex for usize {
    fn index(&self, row: &PgRow) -> Result<usize> {
        if *self < row.columns.len() {
            Ok(*self)
        } else {
            Err(Error::ColumnIndexOutOfBounds {
                index: *self,
                len: row.columns.len(),
            })
        }
    }
}

impl ColumnIndex for &str {
    fn index(&self, row: &PgRow) -> Result<usize> {
        row.columns
            .iter()
            .position(|c| c.name == *self)
            .ok_or_else(|| Error::ColumnNotFound((*self).to_owned()))
    }
}

/// Reading values from a row.
pub trait Row {
    /// The number of columns.
    fn len(&self) -> usize;

    /// Whether the row has no columns.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The value of a column.
    ///
    /// # Errors
    /// If there is no such column or its value is not a `T`.
    fn try_get<T: Decode, I: ColumnIndex>(&self, index: I) -> Result<T>;

    /// The value of a column, without a type check beyond decoding.
    ///
    /// # Errors
    /// If there is no such column or its value cannot be decoded as a `T`.
    fn try_get_unchecked<T: Decode, I: ColumnIndex>(&self, index: I) -> Result<T> {
        self.try_get(index)
    }

    /// The value of a column.
    ///
    /// # Panics
    /// If there is no such column or its value is not a `T`.
    fn get<T: Decode, I: ColumnIndex>(&self, index: I) -> T {
        self.try_get(index).unwrap_or_else(|e| panic!("{e}"))
    }
}

impl Row for PgRow {
    fn len(&self) -> usize {
        self.columns.len()
    }

    fn try_get<T: Decode, I: ColumnIndex>(&self, index: I) -> Result<T> {
        let i = index.index(self)?;
        T::decode(self.values[i].as_deref(), self.columns[i].oid).map_err(|source| {
            Error::ColumnDecode {
                index: format!("{index:?}"),
                source,
            }
        })
    }
}

/// A value built from a whole row.
pub trait FromRow<'r, R>: Sized {
    /// Builds the value from `row`.
    ///
    /// # Errors
    /// If a column is missing or its value is not of the expected type.
    fn from_row(row: &'r R) -> Result<Self>;
}

macro_rules! tuple_from_row {
    ($($t:ident $i:tt),+) => {
        impl<'r, $($t: Decode),+> FromRow<'r, PgRow> for ($($t,)+) {
            fn from_row(row: &'r PgRow) -> Result<Self> {
                Ok(($(row.try_get::<$t, usize>($i)?,)+))
            }
        }
    };
}

tuple_from_row!(T0 0);
tuple_from_row!(T0 0, T1 1);
tuple_from_row!(T0 0, T1 1, T2 2);
tuple_from_row!(T0 0, T1 1, T2 2, T3 3);
tuple_from_row!(T0 0, T1 1, T2 2, T3 3, T4 4);
tuple_from_row!(T0 0, T1 1, T2 2, T3 3, T4 4, T5 5);
tuple_from_row!(T0 0, T1 1, T2 2, T3 3, T4 4, T5 5, T6 6);
tuple_from_row!(T0 0, T1 1, T2 2, T3 3, T4 4, T5 5, T6 6, T7 7);
