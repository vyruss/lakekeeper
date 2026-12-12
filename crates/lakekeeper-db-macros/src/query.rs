//! `query!`, `query_as!` and `query_scalar!`, expanded by the rules of sqlx's
//! macros: the same descriptors, the same inferred types and nullability, the
//! same column-name overrides, the same argument binding and type checks.

use std::path::{Path, PathBuf};

use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use serde_json::Value;
use sha2::{Digest, Sha256};
use syn::{
    Expr, Ident, LitStr, Token, Type,
    parse::{ParseStream, Parser},
    punctuated::Punctuated,
    spanned::Spanned,
};

enum Output {
    Record,
    Given(Box<Type>),
    Scalar,
}

struct Input {
    output: Output,
    sql: LitStr,
    args: Vec<Expr>,
}

/// `[record = Type, | scalar = _,] source = "...", [args = [...]]`, as the
/// `macro_rules!` wrappers pass it.
fn parse_input(input: ParseStream<'_>) -> syn::Result<Input> {
    let mut output = Output::Record;
    let mut sql = None;
    let mut args = Vec::new();
    while !input.is_empty() {
        let key: Ident = input.parse()?;
        input.parse::<Token![=]>()?;
        match key.to_string().as_str() {
            "record" => output = Output::Given(Box::new(input.parse()?)),
            "scalar" => {
                input.parse::<Token![_]>()?;
                output = Output::Scalar;
            }
            "source" => sql = Some(input.parse::<LitStr>()?),
            "args" => {
                let content;
                syn::bracketed!(content in input);
                args = Punctuated::<Expr, Token![,]>::parse_terminated(&content)?
                    .into_iter()
                    .collect();
            }
            _ => return Err(syn::Error::new(key.span(), "unexpected argument")),
        }
        if !input.is_empty() {
            input.parse::<Token![,]>()?;
        }
    }
    let sql = sql.ok_or_else(|| input.error("missing `source`"))?;
    Ok(Input { output, sql, args })
}

/// The directory holding the query descriptors: `SQLX_OFFLINE_DIR`, else the
/// nearest `.sqlx` directory at or above the calling crate. A `sqlx.toml` beside
/// the manifest could override inferred types, which these macros do not apply,
/// so its presence is an error.
fn descriptor_dir() -> Result<PathBuf, String> {
    let manifest =
        std::env::var("CARGO_MANIFEST_DIR").map_err(|e| format!("CARGO_MANIFEST_DIR: {e}"))?;
    if Path::new(&manifest).join("sqlx.toml").exists() {
        return Err(format!(
            "{manifest}/sqlx.toml is not supported by the `lakekeeper_spi` build"
        ));
    }
    if let Some(dir) = std::env::var_os("SQLX_OFFLINE_DIR") {
        return Ok(PathBuf::from(dir));
    }
    Path::new(&manifest)
        .ancestors()
        .map(|dir| dir.join(".sqlx"))
        .find(|dir| dir.is_dir())
        .ok_or_else(|| format!("no `.sqlx` directory at or above {manifest}"))
}

fn load_descriptor(sql: &str) -> Result<(PathBuf, Value), String> {
    let hash = Sha256::digest(sql.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let path = descriptor_dir()?.join(format!("query-{hash}.json"));
    let text = std::fs::read_to_string(&path).map_err(|e| {
        format!(
            "no query descriptor at {}: {e}; regenerate `.sqlx` with `cargo sqlx prepare`",
            path.display()
        )
    })?;
    let json = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((path, json))
}

/// The Rust type of a result column type, from sqlx's PostgreSQL type table.
fn output_type(type_info: &Value) -> Option<TokenStream> {
    let name = type_info.as_str()?;
    if let Some(element) = name.strip_suffix("Array") {
        let element = output_type(&Value::String(element.to_owned()))?;
        return Some(quote!(::std::vec::Vec<#element>));
    }
    Some(match name {
        "Bool" => quote!(bool),
        "Int2" => quote!(i16),
        "Int4" => quote!(i32),
        "Int8" => quote!(i64),
        "Float4" => quote!(f32),
        "Float8" => quote!(f64),
        "Text" | "Varchar" | "Bpchar" | "Name" | "Unknown" => quote!(::std::string::String),
        "Bytea" => quote!(::std::vec::Vec<u8>),
        "Uuid" => quote!(::pgdb::types::Uuid),
        "Json" | "Jsonb" => quote!(::pgdb::types::JsonValue),
        "Timestamptz" => quote!(::pgdb::types::chrono::DateTime<::pgdb::types::chrono::Utc>),
        "Interval" => quote!(::pgdb::postgres::types::PgInterval),
        "Void" => quote!(()),
        _ => return None,
    })
}

/// The Rust type an argument is checked against, from the same table: the
/// borrowed form where sqlx's table gives one.
fn param_type(type_info: &Value) -> Option<TokenStream> {
    let name = type_info.as_str()?;
    if let Some(element) = name.strip_suffix("Array") {
        let element = match element {
            "Timestamptz" => quote!(::pgdb::types::chrono::DateTime<_>),
            other => output_type(&Value::String(other.to_owned()))?,
        };
        return Some(quote!(&[#element]));
    }
    Some(match name {
        "Text" | "Varchar" | "Bpchar" | "Name" | "Unknown" => quote!(&str),
        "Bytea" => quote!(&[u8]),
        "Timestamptz" => quote!(::pgdb::types::chrono::DateTime<_>),
        other => output_type(&Value::String(other.to_owned()))?,
    })
}

fn type_name(type_info: &Value) -> String {
    match type_info {
        Value::String(s) => s.clone(),
        other => other
            .pointer("/Custom/name")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned(),
    }
}

enum ColumnType {
    Exact(TokenStream),
    Wildcard,
    OptWildcard,
}

impl ColumnType {
    fn tokens(&self) -> TokenStream {
        match self {
            ColumnType::Exact(ty) => ty.clone(),
            ColumnType::Wildcard => quote!(_),
            ColumnType::OptWildcard => quote!(::std::option::Option<_>),
        }
    }
}

struct Column {
    ident: Ident,
    var: Ident,
    ty: ColumnType,
}

/// The identifier and the overrides in a column name: `name`, then optionally
/// `!` or `?`, then optionally `: Type` (`: _` for a wildcard).
/// A column name parsed into its identifier and overrides.
struct ColumnDecl {
    ident: Ident,
    /// `Some(false)` for `!`, `Some(true)` for `?`.
    nullable: Option<bool>,
    ty: TypeOverride,
}

enum TypeOverride {
    None,
    Wildcard,
    Exact(Box<Type>),
}

fn parse_column_name(name: &str) -> Result<ColumnDecl, String> {
    let split = name.find([':', '!', '?']).unwrap_or(name.len());
    let (ident, rest) = name.split_at(split);
    let valid = !ident.is_empty()
        && ident.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && ident.chars().all(|c| c.is_alphanumeric() || c == '_');
    let ident: Ident = valid
        .then(|| syn::parse_str(&format!("r#{ident}")).ok())
        .flatten()
        .ok_or_else(|| format!("{ident:?} is not a valid Rust identifier"))?;
    let mut rest = rest;
    let nullable = if let Some(r) = rest.strip_prefix('!') {
        rest = r;
        Some(false)
    } else if let Some(r) = rest.strip_prefix('?') {
        rest = r;
        Some(true)
    } else {
        None
    };
    let ty = match rest.trim_start().strip_prefix(':') {
        Some(t) => match syn::parse_str::<Type>(t).map_err(|e| e.to_string())? {
            Type::Infer(_) => TypeOverride::Wildcard,
            ty => TypeOverride::Exact(Box::new(ty)),
        },
        None if rest.trim().is_empty() => TypeOverride::None,
        None => return Err(format!("unexpected {rest:?} after the column name")),
    };
    Ok(ColumnDecl {
        ident,
        nullable,
        ty,
    })
}

fn inferred_type(describe: &Value, i: usize, name: &str) -> Result<TokenStream, String> {
    output_type(&describe["columns"][i]["type_info"]).ok_or_else(|| {
        format!(
            "no built-in mapping found for type {} of column #{} ({name:?}); a type override may be required",
            type_name(&describe["columns"][i]["type_info"]),
            i + 1
        )
    })
}

fn nullable(describe: &Value, i: usize) -> bool {
    describe["nullable"][i].as_bool().unwrap_or(true)
}

fn column(describe: &Value, i: usize) -> Result<Column, String> {
    let name = describe["columns"][i]["name"].as_str().unwrap_or_default();
    let decl =
        parse_column_name(name).map_err(|e| format!("column name {name:?} is invalid: {e}"))?;
    let ident = decl.ident;
    let nullable = decl.nullable.unwrap_or_else(|| nullable(describe, i));
    let ty = match (decl.ty, nullable) {
        (TypeOverride::Exact(ty), false) => ColumnType::Exact(quote!(#ty)),
        (TypeOverride::Exact(ty), true) => ColumnType::Exact(quote!(::std::option::Option<#ty>)),
        (TypeOverride::Wildcard, false) => ColumnType::Wildcard,
        (TypeOverride::Wildcard, true) => ColumnType::OptWildcard,
        (TypeOverride::None, _) => {
            let ty = inferred_type(describe, i, name)?;
            ColumnType::Exact(if nullable {
                quote!(::std::option::Option<#ty>)
            } else {
                ty
            })
        }
    };
    Ok(Column {
        var: format_ident!("sqlx_query_as_{}", ident),
        ident,
        ty,
    })
}

/// Binds each argument by reference, with a trailing `as _` removed, and emits
/// code that never runs and makes the compiler unify each argument's type with
/// its parameter's. An argument with an `as` cast, or of a type with no built-in
/// mapping, is not checked.
fn arguments(args: &[Expr], params: &[Value]) -> TokenStream {
    let names: Vec<Ident> = (0..args.len()).map(|i| format_ident!("arg{i}")).collect();
    let mut tokens = TokenStream::new();
    for (name, expr) in names.iter().zip(args) {
        let bound = match expr {
            Expr::Cast(cast) if matches!(*cast.ty, Type::Infer(_)) => (*cast.expr).clone(),
            other => other.clone(),
        };
        tokens.extend(quote!(let #name = &(#bound);));
    }
    tokens.extend(quote! {
        let mut query_args = <::pgdb::postgres::PgArguments>::default();
        #(query_args.add(#names);)*
    });
    for ((name, expr), param) in names.iter().zip(args).zip(params) {
        if matches!(expr, Expr::Cast(_)) {
            continue;
        }
        let Some(param_ty) = param_type(param) else {
            continue;
        };
        tokens.extend(quote_spanned! { expr.span() =>
            #[allow(clippy::missing_panics_doc, clippy::unreachable)]
            if false {
                use ::pgdb::__private::ty_match::{MatchBorrowExt as _, WrapSameExt as _};
                let expr = ::pgdb::__private::ty_match::dupe_value(#name);
                let ty_check = ::pgdb::__private::ty_match::WrapSame::<#param_ty, _>::new(&expr).wrap_same();
                let (mut _ty_check, match_borrow) = ::pgdb::__private::ty_match::MatchBorrow::new(ty_check, &expr);
                _ty_check = match_borrow.match_borrow();
                ::std::unreachable!();
            }
        });
    }
    tokens
}

pub(crate) fn expand(input: TokenStream) -> syn::Result<TokenStream> {
    let input = parse_input.parse2(input)?;
    let output = &input.output;
    let err = |msg: String| syn::Error::new(input.sql.span(), msg);
    let (path, descriptor) = load_descriptor(&input.sql.value()).map_err(err)?;
    let describe = &descriptor["describe"];
    let params = describe["parameters"]["Left"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if params.len() != input.args.len() {
        return Err(err(format!(
            "expected {} parameters, got {}",
            params.len(),
            input.args.len()
        )));
    }
    let path = path.to_string_lossy().into_owned();
    let arguments = arguments(&input.args, &params);
    let sql = &input.sql;
    let n_columns = describe["columns"].as_array().map_or(0, Vec::len);
    let all_void = (0..n_columns).all(|i| describe["columns"][i]["type_info"] == "Void");

    let body = if all_void {
        quote!(::pgdb::__private::query_with(#sql, query_args))
    } else {
        match output {
            Output::Scalar => {
                if n_columns != 1 {
                    return Err(err(format!("expected exactly 1 column, got {n_columns}")));
                }
                let ty = match column(describe, 0) {
                    Ok(c) => c.ty.tokens(),
                    Err(_) => {
                        let name = describe["columns"][0]["name"].as_str().unwrap_or_default();
                        let ty = inferred_type(describe, 0, name).map_err(err)?;
                        if nullable(describe, 0) {
                            quote!(::std::option::Option<#ty>)
                        } else {
                            ty
                        }
                    }
                };
                quote!(::pgdb::__private::query_scalar_with::<::pgdb::Postgres, #ty>(#sql, query_args))
            }
            Output::Record | Output::Given(_) => {
                let columns = (0..n_columns)
                    .map(|i| column(describe, i))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(err)?;
                let record = if let Output::Record = output {
                    if columns
                        .iter()
                        .any(|c| !matches!(c.ty, ColumnType::Exact(_)))
                    {
                        return Err(err(
                            "wildcard overrides are only allowed with an explicit record type, e.g. `query_as!()`"
                                .into(),
                        ));
                    }
                    let fields = columns.iter().map(|c| {
                        let (ident, ty) = (&c.ident, c.ty.tokens());
                        quote!(#ident: #ty,)
                    });
                    quote! {
                        #[derive(Debug)]
                        #[allow(non_snake_case)]
                        struct Record { #(#fields)* }
                    }
                } else {
                    TokenStream::new()
                };
                let out_ty = match output {
                    Output::Given(t) => quote!(#t),
                    _ => quote!(Record),
                };
                let reads = columns.iter().enumerate().map(|(i, c)| {
                    let var = &c.var;
                    match &c.ty {
                        ColumnType::Exact(ty) => quote! {
                            #[allow(non_snake_case)]
                            let #var = row.try_get_unchecked::<#ty, _>(#i)?.into();
                        },
                        ColumnType::Wildcard => quote! {
                            #[allow(non_snake_case)]
                            let #var = row.try_get(#i)?;
                        },
                        ColumnType::OptWildcard => quote! {
                            #[allow(non_snake_case)]
                            let #var = row.try_get::<::std::option::Option<_>, _>(#i)?;
                        },
                    }
                });
                let idents = columns.iter().map(|c| &c.ident);
                let vars = columns.iter().map(|c| &c.var);
                quote! {
                    #record
                    ::pgdb::__private::query_with(#sql, query_args).try_map(|row: ::pgdb::postgres::PgRow| {
                        use ::pgdb::Row as _;
                        #(#reads)*
                        ::std::result::Result::Ok(#out_ty { #(#idents: #vars),* })
                    })
                }
            }
        }
    };
    Ok(quote! {{
        #[allow(clippy::all)]
        {
            const _: &[u8] = ::std::include_bytes!(#path);
            #arguments
            #body
        }
    }})
}
