//! `migrate!`: embeds the migrations of a directory as sqlx does, with the same
//! versions, descriptions and SHA-384 checksums.

use std::path::Path;

use proc_macro2::TokenStream;
use quote::quote;
use sha2::{Digest, Sha384};
use syn::LitStr;

pub(crate) fn expand(input: TokenStream) -> syn::Result<TokenStream> {
    let dir = if input.is_empty() {
        "./migrations".to_owned()
    } else {
        syn::parse2::<LitStr>(input)?.value()
    };
    let err = |msg: String| syn::Error::new(proc_macro2::Span::call_site(), msg);
    let manifest =
        std::env::var("CARGO_MANIFEST_DIR").map_err(|e| err(format!("CARGO_MANIFEST_DIR: {e}")))?;
    let path = Path::new(&manifest).join(&dir);
    let path = path
        .canonicalize()
        .map_err(|e| err(format!("error canonicalizing path {}: {e}", path.display())))?;
    let mut migrations = Vec::new();
    for entry in std::fs::read_dir(&path)
        .map_err(|e| err(format!("error reading {}: {e}", path.display())))?
    {
        let entry = entry.map_err(|e| err(e.to_string()))?;
        if !entry.file_type().map_err(|e| err(e.to_string()))?.is_file() {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let Some((version, rest)) = file_name.split_once('_') else {
            continue;
        };
        if !rest.ends_with(".sql") {
            continue;
        }
        let version: i64 = version.parse().map_err(|_| {
            err(format!(
                "error parsing migration filename {file_name:?}; expected integer version prefix"
            ))
        })?;
        let (kind, suffix, order) = if rest.ends_with(".up.sql") {
            (quote!(ReversibleUp), ".up.sql", 1)
        } else if rest.ends_with(".down.sql") {
            (quote!(ReversibleDown), ".down.sql", 2)
        } else {
            (quote!(Simple), ".sql", 0)
        };
        let description = rest.trim_end_matches(suffix).replace('_', " ");
        let sql = std::fs::read_to_string(entry.path()).map_err(|e| err(e.to_string()))?;
        let no_tx = sql.starts_with("-- no-transaction");
        let checksum = Sha384::digest(sql.as_bytes()).to_vec();
        let file = entry.path().to_string_lossy().into_owned();
        migrations.push((
            version,
            order,
            quote! {
                ::pgdb::migrate::Migration {
                    version: #version,
                    description: ::std::borrow::Cow::Borrowed(#description),
                    migration_type: ::pgdb::migrate::MigrationType::#kind,
                    sql: ::pgdb::SqlStr::from_static(::std::include_str!(#file)),
                    checksum: ::std::borrow::Cow::Borrowed(&[#(#checksum),*]),
                    no_tx: #no_tx,
                }
            },
        ));
    }
    migrations.sort_by_key(|(version, order, _)| (*version, *order));
    let count = migrations.len();
    let items = migrations.into_iter().map(|(_, _, tokens)| tokens);
    Ok(quote! {{
        static MIGRATIONS: [::pgdb::migrate::Migration; #count] = [#(#items),*];
        ::pgdb::migrate::Migrator {
            migrations: ::std::borrow::Cow::Borrowed(&MIGRATIONS),
            ignore_missing: false,
            locking: true,
            no_tx: false,
            table_name: ::std::borrow::Cow::Borrowed("_sqlx_migrations"),
            create_schemas: ::std::borrow::Cow::Borrowed(&[]),
        }
    }})
}
