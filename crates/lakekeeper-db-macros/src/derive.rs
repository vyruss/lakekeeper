//! `derive(Type)` and `derive(FromRow)`, with the `#[sqlx(...)]` attributes the
//! backend uses: `type_name`, `rename_all` and `transparent` on the type, and
//! `rename` on a variant or a field.

use heck::{ToKebabCase, ToLowerCamelCase, ToShoutySnakeCase, ToSnakeCase, ToUpperCamelCase};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Attribute, Data, DeriveInput, Fields, LitStr};

#[derive(Default)]
struct Attrs {
    type_name: Option<String>,
    rename_all: Option<String>,
    rename: Option<String>,
    transparent: bool,
}

fn attrs(list: &[Attribute]) -> syn::Result<Attrs> {
    let mut out = Attrs::default();
    for attr in list.iter().filter(|a| a.path().is_ident("sqlx")) {
        attr.parse_nested_meta(|meta| {
            let value = || -> syn::Result<String> { Ok(meta.value()?.parse::<LitStr>()?.value()) };
            if meta.path.is_ident("type_name") {
                out.type_name = Some(value()?);
            } else if meta.path.is_ident("rename_all") {
                out.rename_all = Some(value()?);
            } else if meta.path.is_ident("rename") {
                out.rename = Some(value()?);
            } else if meta.path.is_ident("transparent") {
                out.transparent = true;
            } else {
                return Err(meta.error("unsupported `sqlx` attribute"));
            }
            Ok(())
        })?;
    }
    Ok(out)
}

fn rename(name: &str, rule: Option<&str>) -> syn::Result<String> {
    Ok(match rule {
        None => name.to_owned(),
        Some("lowercase") => name.to_lowercase(),
        Some("UPPERCASE") => name.to_uppercase(),
        Some("snake_case") => name.to_snake_case(),
        Some("kebab-case") => name.to_kebab_case(),
        Some("camelCase") => name.to_lower_camel_case(),
        Some("PascalCase") => name.to_upper_camel_case(),
        Some("SCREAMING_SNAKE_CASE") => name.to_shouty_snake_case(),
        Some(other) => {
            return Err(syn::Error::new(
                proc_macro2::Span::call_site(),
                format!("unsupported rename_all {other:?}"),
            ));
        }
    })
}

pub(crate) fn expand_type(input: DeriveInput) -> syn::Result<TokenStream> {
    let ident = &input.ident;
    let type_attrs = attrs(&input.attrs)?;
    match &input.data {
        Data::Struct(s) if type_attrs.transparent => {
            let [field] = s.fields.iter().collect::<Vec<_>>()[..] else {
                return Err(syn::Error::new_spanned(
                    ident,
                    "`transparent` needs exactly one field",
                ));
            };
            let inner = &field.ty;
            let access = field
                .ident
                .as_ref()
                .map_or_else(|| quote!(0), |i| quote!(#i));
            let build = field.ident.as_ref().map_or_else(
                || quote!(Self(<#inner as ::pgdb::Decode>::decode(value, oid)?)),
                |i| quote!(Self { #i: <#inner as ::pgdb::Decode>::decode(value, oid)? }),
            );
            Ok(quote! {
                impl ::pgdb::Type for #ident {
                    fn type_oid() -> ::pgdb::Result<u32> {
                        <#inner as ::pgdb::Type>::type_oid()
                    }
                }
                impl ::pgdb::postgres::PgHasArrayType for #ident {
                    fn array_type_oid() -> ::pgdb::Result<u32> {
                        <#inner as ::pgdb::postgres::PgHasArrayType>::array_type_oid()
                    }
                }
                impl ::pgdb::Encode for #ident {
                    fn encode_by_ref(
                        &self,
                        buf: &mut ::std::vec::Vec<u8>,
                    ) -> ::std::result::Result<::pgdb::IsNull, ::pgdb::error::BoxDynError> {
                        ::pgdb::Encode::encode_by_ref(&self.#access, buf)
                    }
                }
                impl ::pgdb::Decode for #ident {
                    fn decode(
                        value: ::std::option::Option<&[u8]>,
                        oid: u32,
                    ) -> ::std::result::Result<Self, ::pgdb::error::BoxDynError> {
                        ::std::result::Result::Ok(#build)
                    }
                }
            })
        }
        Data::Enum(e) => {
            let type_name = type_attrs.type_name.ok_or_else(|| {
                syn::Error::new_spanned(ident, "an enum needs `#[sqlx(type_name = \"...\")]`")
            })?;
            let array_name = format!("{type_name}[]");
            let mut variants = Vec::new();
            let mut labels = Vec::new();
            for v in &e.variants {
                if !matches!(v.fields, Fields::Unit) {
                    return Err(syn::Error::new_spanned(
                        v,
                        "only unit variants can map to a PostgreSQL enum",
                    ));
                }
                let label = match attrs(&v.attrs)?.rename {
                    Some(label) => label,
                    None => rename(&v.ident.to_string(), type_attrs.rename_all.as_deref())?,
                };
                variants.push(&v.ident);
                labels.push(syn::LitByteStr::new(label.as_bytes(), v.ident.span()));
            }
            let name = ident.to_string();
            Ok(quote! {
                impl ::pgdb::Type for #ident {
                    fn type_oid() -> ::pgdb::Result<u32> {
                        ::std::result::Result::Ok(::pgdb::__private::installed()?.type_oid(#type_name)?)
                    }
                }
                impl ::pgdb::postgres::PgHasArrayType for #ident {
                    fn array_type_oid() -> ::pgdb::Result<u32> {
                        ::std::result::Result::Ok(::pgdb::__private::installed()?.type_oid(#array_name)?)
                    }
                }
                impl ::pgdb::Encode for #ident {
                    fn encode_by_ref(
                        &self,
                        buf: &mut ::std::vec::Vec<u8>,
                    ) -> ::std::result::Result<::pgdb::IsNull, ::pgdb::error::BoxDynError> {
                        buf.extend_from_slice(match self { #(Self::#variants => #labels,)* });
                        ::std::result::Result::Ok(::pgdb::IsNull::No)
                    }
                }
                impl ::pgdb::Decode for #ident {
                    fn decode(
                        value: ::std::option::Option<&[u8]>,
                        _oid: u32,
                    ) -> ::std::result::Result<Self, ::pgdb::error::BoxDynError> {
                        match value {
                            #(::std::option::Option::Some(#labels) => ::std::result::Result::Ok(Self::#variants),)*
                            ::std::option::Option::Some(other) => ::std::result::Result::Err(
                                ::std::format!("invalid value {:?} for enum {}", ::std::string::String::from_utf8_lossy(other), #name).into(),
                            ),
                            ::std::option::Option::None => ::std::result::Result::Err(
                                ::std::boxed::Box::new(::pgdb::__private::UnexpectedNullError),
                            ),
                        }
                    }
                }
            })
        }
        _ => Err(syn::Error::new_spanned(
            ident,
            "`derive(Type)` supports enums and `transparent` newtypes",
        )),
    }
}

pub(crate) fn expand_from_row(input: DeriveInput) -> syn::Result<TokenStream> {
    let ident = &input.ident;
    let type_attrs = attrs(&input.attrs)?;
    let Data::Struct(s) = &input.data else {
        return Err(syn::Error::new_spanned(
            ident,
            "`derive(FromRow)` supports structs with named fields",
        ));
    };
    let mut fields = Vec::new();
    for field in &s.fields {
        let name = field
            .ident
            .as_ref()
            .ok_or_else(|| syn::Error::new_spanned(field, "fields must be named"))?;
        let column = match attrs(&field.attrs)?.rename {
            Some(column) => column,
            None => rename(
                name.to_string().trim_start_matches("r#"),
                type_attrs.rename_all.as_deref(),
            )?,
        };
        fields.push(quote!(#name: row.try_get(#column)?));
    }
    Ok(quote! {
        impl<'r> ::pgdb::FromRow<'r, ::pgdb::postgres::PgRow> for #ident {
            fn from_row(row: &'r ::pgdb::postgres::PgRow) -> ::pgdb::Result<Self> {
                use ::pgdb::Row as _;
                ::std::result::Result::Ok(Self { #(#fields,)* })
            }
        }
    })
}
