//! Procedural macro `#[rd_plugin(...)]` generating WebAssembly ABI exports and static manifests
//! for RustyDiscord `.wasm` plugins.

use proc_macro::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{parse_macro_input, Expr, ExprArray, ExprLit, Ident, ItemStruct, Lit, Token};

struct PluginAttrArgs {
    name: String,
    author: String,
    version: String,
    description: String,
    permissions: Vec<String>,
}

impl Parse for PluginAttrArgs {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut name = None;
        let mut author = Some("Unknown".to_string());
        let mut version = Some("0.1.0".to_string());
        let mut description = Some(String::new());
        let mut permissions = Vec::new();

        while !input.is_empty() {
            let key: Ident = input.parse()?;
            input.parse::<Token![=]>()?;

            if key == "permissions" {
                let arr: ExprArray = input.parse()?;
                for elem in arr.elems {
                    if let Expr::Lit(ExprLit {
                        lit: Lit::Str(s), ..
                    }) = elem
                    {
                        permissions.push(s.value());
                    } else {
                        return Err(syn::Error::new_spanned(
                            elem,
                            "expected string literal in `permissions = [...]`",
                        ));
                    }
                }
            } else {
                let lit: syn::LitStr = input.parse()?;
                match key.to_string().as_str() {
                    "name" => name = Some(lit.value()),
                    "author" => author = Some(lit.value()),
                    "version" => version = Some(lit.value()),
                    "description" => description = Some(lit.value()),
                    other => {
                        return Err(syn::Error::new_spanned(
                            key,
                            format!("unknown #[rd_plugin] attribute key `{other}`"),
                        ))
                    }
                }
            }

            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }

        let name = name.ok_or_else(|| {
            syn::Error::new(input.span(), "`#[rd_plugin]` requires `name = \"...\"`")
        })?;

        Ok(Self {
            name,
            author: author.unwrap_or_default(),
            version: version.unwrap_or_default(),
            description: description.unwrap_or_default(),
            permissions,
        })
    }
}

#[proc_macro_attribute]
pub fn rd_plugin(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as PluginAttrArgs);
    let item_struct = parse_macro_input!(item as ItemStruct);
    let struct_ident = &item_struct.ident;

    let name = &args.name;
    let author = &args.author;
    let version = &args.version;
    let description = &args.description;
    let perms = &args.permissions;

    let expanded = quote! {
        #item_struct

        impl #struct_ident {
            pub fn plugin_manifest() -> ::rd_plugin_sdk::PluginManifest {
                ::rd_plugin_sdk::PluginManifest {
                    name: #name.to_string(),
                    author: #author.to_string(),
                    version: #version.to_string(),
                    description: #description.to_string(),
                    permissions: vec![#( #perms.to_string() ),*],
                    settings: <#struct_ident as ::std::default::Default>::default().settings_schema(),
                }
            }
        }

        #[cfg(target_arch = "wasm32")]
        mod __rd_wasm_guest_exports {
            use super::*;
            use ::std::cell::RefCell;

            thread_local! {
                static INSTANCE: RefCell<Option<#struct_ident>> = const { RefCell::new(None) };
            }

            #[no_mangle]
            pub extern "C" fn rd_alloc(size: u32) -> u32 {
                ::rd_plugin_sdk::abi::guest_alloc(size as usize) as u32
            }

            #[no_mangle]
            pub extern "C" fn rd_dealloc(ptr: u32, size: u32) {
                unsafe { ::rd_plugin_sdk::abi::guest_dealloc(ptr as *mut u8, size as usize) };
            }

            #[no_mangle]
            pub extern "C" fn rd_manifest_json() -> u64 {
                let manifest = <#struct_ident>::plugin_manifest();
                let json = ::serde_json::to_string(&manifest).unwrap_or_else(|_| "{}".to_string());
                ::rd_plugin_sdk::abi::leak_string_packed(json)
            }

            #[no_mangle]
            pub extern "C" fn rd_on_start() -> i32 {
                let ctx = ::rd_plugin_sdk::PluginContext::new(#name);
                INSTANCE.with(|slot| {
                    let mut borrow = slot.borrow_mut();
                    let plugin = borrow.get_or_insert_with(<#struct_ident as ::std::default::Default>::default);
                    match ::rd_plugin_sdk::RustyPlugin::on_start(plugin, &ctx) {
                        Ok(()) => 0,
                        Err(e) => {
                            ctx.log_error(&format!("on_start failed: {e}"));
                            1
                        }
                    }
                })
            }

            #[no_mangle]
            pub extern "C" fn rd_on_stop() -> i32 {
                let ctx = ::rd_plugin_sdk::PluginContext::new(#name);
                INSTANCE.with(|slot| {
                    let mut borrow = slot.borrow_mut();
                    if let Some(mut plugin) = borrow.take() {
                        match ::rd_plugin_sdk::RustyPlugin::on_stop(&mut plugin, &ctx) {
                            Ok(()) => 0,
                            Err(e) => {
                                ctx.log_error(&format!("on_stop failed: {e}"));
                                1
                            }
                        }
                    } else {
                        0
                    }
                })
            }

            #[no_mangle]
            pub extern "C" fn rd_on_event(ptr: u32, len: u32) -> u64 {
                let raw_json = unsafe {
                    let slice = ::std::slice::from_raw_parts(ptr as *const u8, len as usize);
                    ::std::str::from_utf8_unchecked(slice)
                };
                let Ok(event) = ::serde_json::from_str::<::rd_plugin_sdk::DiscordEvent>(raw_json) else {
                    return 0;
                };
                let ctx = ::rd_plugin_sdk::PluginContext::new(#name);
                INSTANCE.with(|slot| {
                    let mut borrow = slot.borrow_mut();
                    let Some(plugin) = borrow.as_mut() else {
                        return 0;
                    };
                    match ::rd_plugin_sdk::RustyPlugin::on_event(plugin, &ctx, event) {
                        Ok(Some(resp)) => ::rd_plugin_sdk::abi::leak_string_packed(resp),
                        _ => 0,
                    }
                })
            }
        }
    };

    TokenStream::from(expanded)
}
