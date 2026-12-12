//! `#[pgdb::test]`: keeps the test function and registers it, with the migrations
//! it starts from, for the embedding program to run against a fresh database. Like
//! sqlx's, it emits the function only when compiling with `cfg(test)`.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{ItemFn, Lit, LitStr, Token, parse::Parser, punctuated::Punctuated};

pub(crate) fn expand(args: TokenStream, input: TokenStream) -> syn::Result<TokenStream> {
    let item: ItemFn = syn::parse2(input)?;
    let mut migrations = quote!(::pgdb::testing::Migrations::Default);
    for meta in Punctuated::<syn::MetaNameValue, Token![,]>::parse_terminated.parse2(args)? {
        if !meta.path.is_ident("migrations") {
            return Err(syn::Error::new_spanned(
                meta.path,
                "unsupported `pgdb::test` argument",
            ));
        }
        migrations = match meta.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: Lit::Bool(b), ..
            }) if !b.value => {
                quote!(::pgdb::testing::Migrations::None)
            }
            syn::Expr::Lit(syn::ExprLit {
                lit: Lit::Str(path),
                ..
            }) => {
                let path: LitStr = path;
                quote!(::pgdb::testing::Migrations::Path(#path))
            }
            other => return Err(syn::Error::new_spanned(other, "expected `false` or a path")),
        };
    }
    let name = &item.sig.ident;
    let ignored = item.attrs.iter().any(|a| a.path().is_ident("ignore"));
    let attrs = item.attrs.iter().filter(|a| !a.path().is_ident("ignore"));
    let (sig, block) = (&item.sig, &item.block);
    // As sqlx's attribute does, the test's own function sits inside one of the same
    // name, which is what the registry calls.
    Ok(quote! {
        #[cfg(test)]
        #(#attrs)*
        fn #name(
            pool: ::pgdb::PgPool,
        ) -> ::std::pin::Pin<::std::boxed::Box<dyn ::std::future::Future<Output = ()>>> {
            #sig #block

            ::std::boxed::Box::pin(async move {
                ::pgdb::__private::TestOutcome::check(#name(pool).await);
            })
        }

        #[cfg(test)]
        ::pgdb::__private::inventory::submit! {
            ::pgdb::testing::Test {
                path: ::std::concat!(::std::module_path!(), "::", ::std::stringify!(#name)),
                migrations: #migrations,
                ignored: #ignored,
                run: #name,
            }
        }
    })
}
