use crate::manifest_definitions::{
    LogLevel, Manifest, ResolvedLoggingConfig, StoreDeclaration, reject_misplaced_capabilities,
};
use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use syn::parse::{Parse, ParseStream};
use syn::{Ident, LitStr, Token, parse_macro_input};
use validator::Validate as _;

#[derive(Debug)]
struct AppArgs {
    app_ident: Option<Ident>,
    configure: Option<syn::Expr>,
    owns_logging: Option<bool>,
    path: LitStr,
    state: Option<syn::Expr>,
}

impl Parse for AppArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let path: LitStr = input.parse()?;
        let mut app_ident: Option<Ident> = None;
        let mut configure: Option<syn::Expr> = None;
        let mut owns_logging: Option<bool> = None;
        let mut state: Option<syn::Expr> = None;
        let mut seen_keyword = false;

        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;

            // Keyword argument: `Ident = Value`.
            if input.peek(Ident) && input.peek2(Token![=]) {
                let key: Ident = input.parse()?;
                input.parse::<Token![=]>()?;
                seen_keyword = true;
                match key.to_string().as_str() {
                    "configure" => {
                        if configure.is_some() {
                            return Err(syn::Error::new(
                                key.span(),
                                "duplicate `configure` argument",
                            ));
                        }
                        configure = Some(input.parse::<syn::Expr>()?);
                    }
                    "owns_logging" => {
                        if owns_logging.is_some() {
                            return Err(syn::Error::new(
                                key.span(),
                                "duplicate `owns_logging` argument",
                            ));
                        }
                        let value: syn::LitBool = input.parse()?;
                        owns_logging = Some(value.value);
                    }
                    "state" => {
                        if state.is_some() {
                            return Err(syn::Error::new(key.span(), "duplicate `state` argument"));
                        }
                        state = Some(input.parse::<syn::Expr>()?);
                    }
                    other => {
                        return Err(syn::Error::new(
                            key.span(),
                            format!(
                                "unknown `app!` argument `{other}`; expected `configure`, `state`, or `owns_logging`"
                            ),
                        ));
                    }
                }
                continue;
            }

            // Bare identifier: the optional custom App type name, only before keywords.
            if input.peek(Ident) {
                if seen_keyword || app_ident.is_some() {
                    return Err(input.error(
                        "the custom App identifier must come immediately after the manifest path, before keyword arguments",
                    ));
                }
                app_ident = Some(input.parse::<Ident>()?);
                continue;
            }

            return Err(input.error("expected a custom App identifier or `key = value` argument"));
        }

        if !input.is_empty() {
            return Err(input.error("unexpected tokens after app! macro arguments"));
        }
        Ok(Self {
            app_ident,
            configure,
            owns_logging,
            path,
            state,
        })
    }
}

/// Render a `StoreMetadata { default, ids }` literal for one `[stores.<kind>]`
/// declaration, or `None` when the declaration is absent.
fn store_metadata_tokens(maybe_declaration: Option<&StoreDeclaration>) -> TokenStream2 {
    let Some(declaration) = maybe_declaration else {
        return quote! { None };
    };
    let default_lit = LitStr::new(declaration.default_id(), Span::call_site());
    let id_lits = declaration
        .ids
        .iter()
        .map(|id| LitStr::new(id, Span::call_site()));
    quote! {
        Some(edgezero_core::app::StoreMetadata {
            default: #default_lit,
            ids: &[#(#id_lits),*],
        })
    }
}

/// Codegen the `Hooks::stores()` impl from the portable `[stores.*]` schema.
fn build_stores_tokens(manifest: &Manifest) -> TokenStream2 {
    let config = store_metadata_tokens(manifest.stores.config.as_ref());
    let kv = store_metadata_tokens(manifest.stores.kv.as_ref());
    let secrets = store_metadata_tokens(manifest.stores.secrets.as_ref());
    quote! {
        fn stores() -> edgezero_core::app::StoresMetadata {
            edgezero_core::app::StoresMetadata {
                config: #config,
                kv: #kv,
                secrets: #secrets,
            }
        }
    }
}

fn build_configure_tokens(callback: Option<&syn::Expr>) -> TokenStream2 {
    callback.map_or_else(
        || {
            quote! {
                fn configure(
                    _app: &mut edgezero_core::app::App,
                ) -> ::core::result::Result<(), edgezero_core::error::EdgeError> {
                    ::core::result::Result::Ok(())
                }
            }
        },
        |configure| {
            quote! {
                fn configure(
                    app: &mut edgezero_core::app::App,
                ) -> ::core::result::Result<(), edgezero_core::error::EdgeError> {
                    (#configure)(app)
                }
            }
        },
    )
}

fn logging_config_tokens(config: &ResolvedLoggingConfig) -> TokenStream2 {
    let level = match config.level {
        LogLevel::Trace => quote! { ::edgezero_core::manifest::LogLevel::Trace },
        LogLevel::Debug => quote! { ::edgezero_core::manifest::LogLevel::Debug },
        LogLevel::Info => quote! { ::edgezero_core::manifest::LogLevel::Info },
        LogLevel::Warn => quote! { ::edgezero_core::manifest::LogLevel::Warn },
        LogLevel::Error => quote! { ::edgezero_core::manifest::LogLevel::Error },
        LogLevel::Off => quote! { ::edgezero_core::manifest::LogLevel::Off },
    };
    let endpoint = config.endpoint.as_ref().map_or_else(
        || quote! { ::core::option::Option::None },
        |endpoint| {
            let endpoint_literal = LitStr::new(endpoint, Span::call_site());
            quote! {
                ::core::option::Option::Some(
                    <::std::string::String as ::core::convert::From<&::core::primitive::str>>::from(#endpoint_literal)
                )
            }
        },
    );
    let echo_stdout = config.echo_stdout.map_or_else(
        || quote! { ::core::option::Option::None },
        |echo_stdout| quote! { ::core::option::Option::Some(#echo_stdout) },
    );
    quote! {
        ::edgezero_core::manifest::ResolvedLoggingConfig {
            echo_stdout: #echo_stdout,
            endpoint: #endpoint,
            level: #level,
        }
    }
}

pub(crate) fn build_logging_lookup(manifest: &Manifest, adapter: &Ident) -> TokenStream2 {
    let adapter_names = manifest
        .adapters
        .keys()
        .chain(manifest.logging.adapters.keys())
        .map(|name| name.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    let mut lookup = quote! {
        <::edgezero_core::manifest::ResolvedLoggingConfig as ::core::default::Default>::default()
    };
    for name in adapter_names.into_iter().rev() {
        let adapter_lit = LitStr::new(&name, Span::call_site());
        let config = logging_config_tokens(&manifest.logging_or_default(&name));
        lookup = quote! {
            if #adapter.eq_ignore_ascii_case(#adapter_lit) { #config } else { #lookup }
        };
    }
    lookup
}

fn build_logging_tokens(manifest: &Manifest) -> TokenStream2 {
    let adapter = Ident::new("adapter", Span::mixed_site());
    let lookup = build_logging_lookup(manifest, &adapter);
    quote! {
        fn logging_for(#adapter: &::core::primitive::str) -> ::edgezero_core::manifest::ResolvedLoggingConfig {
            #lookup
        }
    }
}

fn build_middleware_tokens(manifest: &Manifest) -> Result<Vec<TokenStream2>, String> {
    manifest
        .app
        .middleware
        .iter()
        .map(|middleware| {
            let path = parse_handler_path(middleware)?;
            Ok(quote! {
                builder = builder.middleware(#path);
            })
        })
        .collect()
}

fn build_route_tokens(manifest: &Manifest) -> Result<Vec<TokenStream2>, String> {
    let mut tokens = Vec::new();
    for trigger in &manifest.triggers.http {
        let Some(handler) = trigger.handler.as_deref() else {
            continue;
        };
        let handler_path = parse_handler_path(handler)?;
        let path_lit = LitStr::new(&trigger.path, Span::call_site());
        let class_lit = trigger
            .class
            .as_deref()
            .map(|class| LitStr::new(class, Span::call_site()));

        for method in trigger.methods() {
            tokens.push(route_for_method(
                method,
                &path_lit,
                class_lit.as_ref(),
                &handler_path,
            ));
        }
    }
    Ok(tokens)
}

fn build_hooks_tokens(
    app_ident: &Ident,
    configure_tokens: &TokenStream2,
    logging_tokens: &TokenStream2,
    manifest_json_lit: &LitStr,
    owns_logging: bool,
    app_name_lit: &LitStr,
    stores_tokens: &TokenStream2,
) -> TokenStream2 {
    quote! {
        pub struct #app_ident;

        impl edgezero_core::app::Hooks for #app_ident {
            fn routes() -> ::core::result::Result<edgezero_core::router::RouterService, edgezero_core::error::EdgeError> {
                build_router()
            }

            #configure_tokens

            #logging_tokens

            fn manifest() -> ::edgezero_core::manifest::BakedManifest {
                static CACHE: ::std::sync::OnceLock<
                    ::edgezero_core::manifest::BakedManifest,
                > = ::std::sync::OnceLock::new();
                *CACHE.get_or_init(|| {
                    match <Self as ::edgezero_core::app::Hooks>::manifest_json() {
                        None => ::edgezero_core::manifest::BakedManifest::Absent,
                        Some(json) => {
                            ::edgezero_core::manifest::Manifest::from_baked_json(json)
                        }
                    }
                })
            }

            fn manifest_json() -> Option<&'static str> {
                Some(#manifest_json_lit)
            }

            fn owns_logging() -> bool {
                #owns_logging
            }

            fn name() -> &'static str {
                #app_name_lit
            }

            #stores_tokens
        }
    }
}

pub fn expand_app(input: TokenStream) -> TokenStream {
    let args = parse_macro_input!(input as AppArgs);

    let (manifest_path, manifest) = match load_manifest(&args.path) {
        Ok(loaded) => loaded,
        Err(msg) => return quote!(compile_error!(#msg);).into(),
    };

    let manifest_json = match serde_json::to_string(&manifest) {
        Ok(json) => json,
        Err(err) => {
            let msg = format!("failed to serialize manifest to JSON: {err}");
            return quote!(compile_error!(#msg);).into();
        }
    };
    let manifest_json_lit = LitStr::new(&manifest_json, Span::call_site());

    let app_ident = args
        .app_ident
        .unwrap_or_else(|| Ident::new("App", Span::call_site()));
    let app_name = manifest
        .app
        .name
        .clone()
        .unwrap_or_else(|| "EdgeZero App".to_owned());
    let app_name_lit = LitStr::new(&app_name, Span::call_site());

    let middleware_tokens = match build_middleware_tokens(&manifest) {
        Ok(tokens) => tokens,
        Err(msg) => return quote!(compile_error!(#msg);).into(),
    };
    let route_tokens = match build_route_tokens(&manifest) {
        Ok(tokens) => tokens,
        Err(msg) => return quote!(compile_error!(#msg);).into(),
    };
    let stores_tokens = build_stores_tokens(&manifest);
    let logging_tokens = build_logging_tokens(&manifest);

    let manifest_path_lit = LitStr::new(&manifest_path.to_string_lossy(), Span::call_site());
    let owns_logging_lit = args.owns_logging.unwrap_or(false);
    let configure_tokens = build_configure_tokens(args.configure.as_ref());
    let state_call = args.state.as_ref().map(|state_expr| {
        quote! { builder = builder.with_state(#state_expr); }
    });
    let hooks_tokens = build_hooks_tokens(
        &app_ident,
        &configure_tokens,
        &logging_tokens,
        &manifest_json_lit,
        owns_logging_lit,
        &app_name_lit,
        &stores_tokens,
    );

    let output = quote! {
        // Force a rebuild when the manifest file changes (include_bytes tracks it as a build input).
        const _: &[::core::primitive::u8] = ::core::include_bytes!(#manifest_path_lit);

        #hooks_tokens

        pub fn build_router() -> ::core::result::Result<edgezero_core::router::RouterService, edgezero_core::error::EdgeError> {
            let mut builder = edgezero_core::router::RouterService::builder();
            builder = builder.with_manifest_json(#manifest_json_lit);
            #state_call
            #(#middleware_tokens)*
            #(#route_tokens)*
            ::core::result::Result::Ok(builder.build())
        }
    };

    output.into()
}

pub(crate) fn load_manifest(input_path: &LitStr) -> Result<(PathBuf, Manifest), String> {
    let diagnostic_path = PathBuf::from(input_path.value());
    let path = resolve_manifest_path(input_path.value());
    let source = fs::read_to_string(&path)
        .map_err(|error| format!("failed to read {}: {error}", diagnostic_path.display()))?;
    let manifest = parse_manifest(&source, &diagnostic_path)?;
    Ok((path, manifest))
}

fn parse_manifest(source: &str, path: &Path) -> Result<Manifest, String> {
    let value: toml::Value = toml::from_str(source)
        .map_err(|error| format!("failed to parse {}: {error}", path.display()))?;
    reject_misplaced_capabilities(&value)
        .map_err(|error| format!("failed to validate {}: {error}", path.display()))?;
    // Deserialize from the source, not `value`, so type errors keep their line and column.
    let mut manifest: Manifest = toml::from_str(source)
        .map_err(|error| format!("failed to parse {}: {error}", path.display()))?;
    manifest
        .validate()
        .map_err(|error| format!("failed to validate {}: {error}", path.display()))?;
    manifest.finalize();
    Ok(manifest)
}

/// Parses a handler reference like `crate::handlers::root` from `edgezero.toml`
/// into the `syn::ExprPath` that the generated router code references.
///
/// Returns `Err(message)` when the manifest contains a syntactically-invalid
/// handler path. Callers propagate the message into a `compile_error!()` so
/// rustc surfaces it as a normal build failure with the file/line of the
/// `app!(...)` call site, instead of as a "proc-macro panicked".
fn parse_handler_path(handler: &str) -> Result<syn::ExprPath, String> {
    let mut handler_str = handler.trim().to_owned();
    if handler_str.starts_with("crate::")
        || handler_str.starts_with("self::")
        || handler_str.starts_with("super::")
    {
        // leave as is
    } else {
        let crate_name = env::var("CARGO_PKG_NAME")
            .map(|name| name.replace('-', "_"))
            .unwrap_or_default();
        if !crate_name.is_empty() && handler_str.starts_with(&format!("{crate_name}::")) {
            handler_str = format!(
                "crate::{}",
                handler_str
                    .get(crate_name.len().saturating_add(2)..)
                    .unwrap_or_default(),
            );
        }
    }

    syn::parse_str::<syn::ExprPath>(&handler_str)
        .map_err(|err| format!("invalid handler path `{handler}`: {err}"))
}

/// Resolves the manifest path passed to `app!(...)` against the
/// invoking crate's `CARGO_MANIFEST_DIR`.
///
/// `CARGO_MANIFEST_DIR` is unconditionally set by Cargo whenever a
/// proc-macro runs against a normal crate, so the lookup cannot fail in
/// practice. Treating it as fallible would require every caller of
/// `app!(...)` to handle an outcome that has never been observed and
/// cannot be triggered without bypassing Cargo entirely.
#[expect(
    clippy::expect_used,
    reason = "CARGO_MANIFEST_DIR is a Cargo invariant during macro expansion; \
              there is no realistic failure mode to propagate"
)]
fn resolve_manifest_path(relative: String) -> PathBuf {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR env var");
    PathBuf::from(manifest_dir).join(relative)
}

fn route_for_method(
    method: &str,
    path: &LitStr,
    class: Option<&LitStr>,
    handler: &syn::ExprPath,
) -> TokenStream2 {
    if let Some(route_class) = class {
        let method_tokens = match method {
            "GET" => quote! { edgezero_core::http::Method::GET },
            "POST" => quote! { edgezero_core::http::Method::POST },
            "PUT" => quote! { edgezero_core::http::Method::PUT },
            "DELETE" => quote! { edgezero_core::http::Method::DELETE },
            custom_method => {
                let method_bytes =
                    syn::LitByteStr::new(custom_method.as_bytes(), Span::call_site());
                quote! {
                    edgezero_core::http::Method::from_bytes(#method_bytes)
                        .expect("invalid HTTP method in manifest")
                }
            }
        };
        return quote! {
            builder = builder.route_with_class(#path, #method_tokens, #route_class, #handler);
        };
    }

    match method {
        "GET" => quote! { builder = builder.get(#path, #handler); },
        "POST" => quote! { builder = builder.post(#path, #handler); },
        "PUT" => quote! { builder = builder.put(#path, #handler); },
        "DELETE" => quote! { builder = builder.delete(#path, #handler); },
        _ => {
            let method_bytes = syn::LitByteStr::new(method.as_bytes(), Span::call_site());
            quote! {
                builder = builder.route(
                    #path,
                    edgezero_core::http::Method::from_bytes(#method_bytes)
                        .expect("invalid HTTP method in manifest"),
                    #handler,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AppArgs, Manifest, build_route_tokens};
    use std::path::Path;
    use syn::parse_str;

    #[test]
    fn fastly_logging_endpoint_reports_compile_time_manifest_field() {
        for section in ["adapters.Fastly.logging", "logging.FASTLY"] {
            let source = format!("[{section}]\nendpoint = \"ts:log\"\n");
            let error = super::parse_manifest(&source, Path::new("edgezero.toml"))
                .expect_err("app! must reject the manifest before emitting application code");
            assert!(
                error.contains("failed to validate edgezero.toml"),
                "{error}"
            );
            assert!(error.contains(&format!("[{section}].endpoint")), "{error}");
        }
    }

    #[test]
    fn manifest_type_errors_report_source_location() {
        let error = super::parse_manifest(
            "[[triggers.http]]\npath = \"/a\"\n\n[[triggers.http]]\npath = \"/b\"\nmethods = [\"FETCH\"]\n",
            Path::new("edgezero.toml"),
        )
        .expect_err("unknown method must fail");
        assert!(error.contains("failed to parse edgezero.toml"), "{error}");
        assert!(error.contains("line 6"), "{error}");
    }

    #[test]
    fn app_args_parse_defaults_positions_and_keyword_combinations() {
        use syn::Expr;

        for (case, suffix, name, logging, state, configure) in [
            ("path only", "", None, None, false, false),
            ("name only", ", MyApp", Some("MyApp"), None, false, false),
            (
                "positional then keyword",
                ", MyApp, owns_logging = false",
                Some("MyApp"),
                Some(false),
                false,
                false,
            ),
            (
                "logging only",
                ", owns_logging = true",
                None,
                Some(true),
                false,
                false,
            ),
            (
                "state only",
                ", state = crate::app_state()",
                None,
                None,
                true,
                false,
            ),
            (
                "configure only",
                ", configure = crate::configure_app",
                None,
                None,
                false,
                true,
            ),
            (
                "all keywords",
                ", MyApp, state = crate::app_state(), configure = crate::configure_app, owns_logging = true",
                Some("MyApp"),
                Some(true),
                true,
                true,
            ),
            (
                "state and logging",
                ", MyApp, state = crate::app_state(), owns_logging = true",
                Some("MyApp"),
                Some(true),
                true,
                false,
            ),
        ] {
            let args: AppArgs = parse_str(&format!(r#""edgezero.toml"{suffix}"#)).expect(case);
            assert_eq!(args.path.value(), "edgezero.toml", "{case}: manifest path");
            assert_eq!(
                args.app_ident.map(|ident| ident.to_string()).as_deref(),
                name,
                "{case}: app name"
            );
            assert_eq!(args.owns_logging, logging, "{case}: logging");
            assert_eq!(args.state.is_some(), state, "{case}: state present");
            assert_eq!(
                args.configure.is_some(),
                configure,
                "{case}: configure present"
            );
            if let Some(value) = args.state {
                let Expr::Call(call) = value else {
                    panic!("{case}: state is a call")
                };
                let Expr::Path(func) = *call.func else {
                    panic!("{case}: state calls a path")
                };
                let path: Vec<_> = func
                    .path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect();
                assert_eq!(path, ["crate", "app_state"], "{case}: state path");
                assert!(call.args.is_empty(), "{case}: state arguments");
            }
            if let Some(value) = args.configure {
                let Expr::Path(func) = value else {
                    panic!("{case}: configure is a path")
                };
                let path: Vec<_> = func
                    .path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect();
                assert_eq!(path, ["crate", "configure_app"], "{case}: configure path");
            }
        }
    }

    #[test]
    fn app_args_reject_duplicate_misordered_and_unknown_arguments() {
        for (case, suffix, expected) in [
            (
                "duplicate state",
                ", state = a(), state = b()",
                &["duplicate `state`"][..],
            ),
            (
                "duplicate configure",
                ", configure = crate::first, configure = crate::second",
                &["duplicate `configure`"][..],
            ),
            (
                "duplicate logging",
                ", owns_logging = true, owns_logging = false",
                &["duplicate `owns_logging`"][..],
            ),
            (
                "misplaced name",
                ", owns_logging = true, MyApp",
                &["must come immediately after the manifest path"][..],
            ),
            (
                "unknown keyword",
                ", bogus = true",
                &["unknown `app!` argument `bogus`", "`configure`"][..],
            ),
        ] {
            let error =
                parse_str::<AppArgs>(&format!(r#""edgezero.toml"{suffix}"#)).expect_err(case);
            let message = error.to_string();
            for fragment in expected {
                assert!(message.contains(fragment), "{case}: {message}");
            }
        }
    }

    #[test]
    fn build_route_tokens_propagates_invalid_handler_path() {
        for handler in ["1bad::handler", "not a valid path!"] {
            let manifest: Manifest = toml::from_str(&format!(
                "[[triggers.http]]\npath = \"/\"\nmethods = [\"GET\"]\nhandler = {handler:?}",
            ))
            .expect(handler);
            let error = build_route_tokens(&manifest).expect_err(handler);
            assert!(error.contains("invalid handler path"), "{handler}: {error}");
            assert!(error.contains(handler), "{handler}: {error}");
        }
    }

    #[test]
    fn build_route_tokens_preserves_methods_classes_and_handler_selection() {
        use syn::{Expr, Lit, Stmt, parse2};

        for (case, triggers, expected, class) in [
            (
                "explicit methods",
                "methods = [\"GET\", \"POST\", \"PUT\"]",
                &["get", "post", "put"][..],
                None,
            ),
            (
                "class",
                "class = \"auction\"\nmethods = [\"GET\", \"POST\"]",
                &["route_with_class", "route_with_class"][..],
                Some("auction"),
            ),
            ("default method", "", &["get"][..], None),
        ] {
            let manifest: Manifest = toml::from_str(&format!(
                "[[triggers.http]]\npath = \"/\"\nhandler = \"crate::handlers::root\"\n{triggers}\n[[triggers.http]]\npath = \"/no-handler\"\nmethods = [\"GET\"]\n"
            )).expect(case);
            let tokens = build_route_tokens(&manifest).expect(case);
            assert_eq!(tokens.len(), expected.len(), "{case}: number of routes");
            for (token, method) in tokens.into_iter().zip(expected) {
                let Stmt::Expr(Expr::Assign(assign), _) = parse2(token).expect(case) else {
                    panic!("{case}: builder assignment");
                };
                let Expr::MethodCall(call) = *assign.right else {
                    panic!("{case}: builder method");
                };
                assert_eq!(call.method, *method, "{case}: method");
                if let Some(expected_class) = class {
                    let Expr::Lit(arg) = &call.args[2] else {
                        panic!("{case}: class argument")
                    };
                    let Lit::Str(name) = &arg.lit else {
                        panic!("{case}: class literal")
                    };
                    assert_eq!(name.value(), expected_class, "{case}: class");
                }
            }
        }
    }
}
