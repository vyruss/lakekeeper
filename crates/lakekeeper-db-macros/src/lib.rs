//! The macros of `lakekeeper-db` when it is built with `--cfg lakekeeper_spi`.
//!
//! They accept the same input as their sqlx counterparts and read the same
//! `.sqlx` query descriptors, so the code they expand into has the same types.

mod derive;
mod migrate;
mod query;
mod test_attr;

use proc_macro::TokenStream;

/// The expansion of `query!`, `query_as!` and `query_scalar!`, which call it as
/// sqlx's do: `[record = Type, | scalar = _,] source = "...", [args = [...]]`.
#[proc_macro]
pub fn expand_query(input: TokenStream) -> TokenStream {
    query::expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// The migrations in a directory of the calling crate, `./migrations` by default.
#[proc_macro]
pub fn migrate(input: TokenStream) -> TokenStream {
    migrate::expand(input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// A test that runs against a database, registered for the embedding program.
#[proc_macro_attribute]
pub fn test(args: TokenStream, input: TokenStream) -> TokenStream {
    test_attr::expand(args.into(), input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// A Rust enum stored as a PostgreSQL enum, or a newtype stored as its field.
#[proc_macro_derive(Type, attributes(sqlx))]
pub fn derive_type(input: TokenStream) -> TokenStream {
    derive::expand_type(syn::parse_macro_input!(input))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// A struct built from a row by column name.
#[proc_macro_derive(FromRow, attributes(sqlx))]
pub fn derive_from_row(input: TokenStream) -> TokenStream {
    derive::expand_from_row(syn::parse_macro_input!(input))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
