#![allow(
    clippy::expect_used,
    clippy::missing_assert_message,
    clippy::unwrap_used,
    reason = "wasm_bindgen_test functions are tests, but Clippy does not classify the generated wrappers as tests"
)]

#[cfg(all(test, feature = "cloudflare", target_arch = "wasm32"))]
#[path = "../src/test_runtime.rs"]
#[expect(
    dead_code,
    reason = "the contract tests do not use the rejecting context the crate's own tests share"
)]
mod test_runtime;

// Compile-time check: CloudflareSecretStore implements SecretStore.
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
mod secret_store_compile_check {
    use edgezero_adapter_cloudflare::secret_store::CloudflareSecretStore;
    use edgezero_core::secret_store::SecretStore;

    fn assert_provider_impl<T>()
    where
        T: SecretStore,
    {
    }

    // Anonymous const whose initializer is a never-called fn pointer; the
    // type bound is checked at type-check time.
    const _: fn() = assert_provider_impl::<CloudflareSecretStore>;
}

#[cfg(all(test, feature = "cloudflare", target_arch = "wasm32"))]
#[cfg_attr(
    feature = "test-utils",
    expect(
        clippy::arbitrary_source_item_ordering,
        reason = "ingress contracts are grouped after the provider fixture tests"
    )
)]
mod tests {
    use crate::test_runtime::{
        NumericTimeoutGuard, recording_context as recording_workers_context,
    };

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use bytes::Bytes;
    use edgezero_adapter_cloudflare::context::CloudflareRequestContext;
    use edgezero_adapter_cloudflare::outbound::CloudflareOutboundClient;
    #[cfg(feature = "test-utils")]
    use edgezero_adapter_cloudflare::outbound::{
        deferred_clock_paths_hold_for_test, response_abort_lifecycle_holds_for_test,
    };
    #[cfg(feature = "test-utils")]
    use edgezero_adapter_cloudflare::request::deadline_body_releases_source_for_test;
    use edgezero_adapter_cloudflare::request::{CloudflareService, into_core_request};
    use edgezero_core::app::{App, Hooks};
    use edgezero_core::body::Body;
    use edgezero_core::client_info::{
        Capture, ClientIpSource, UnavailableReason, ViewerTlsSource, ViewerTlsValue,
    };
    use edgezero_core::config_store::{
        BoundedStoreRead, ConfigStore, ConfigStoreError, ConfigStoreHandle,
        finish_bounded_config_read,
    };
    use edgezero_core::context::RequestContext;
    use edgezero_core::error::EdgeError;
    use edgezero_core::geo::{
        GeoError, GeoOutcome, GeoProviderId, GeoSource, GeoStatus, GeoTrustBasis,
        GeoUnavailableReason, SubdivisionCode,
    };
    use edgezero_core::http::{Method, Response, StatusCode, response_builder};
    use edgezero_core::ja4::CapturedJa4;
    use edgezero_core::manifest::{BakedManifest, Manifest};
    use edgezero_core::outbound::{
        HttpClient, OutboundCollectedSlot, OutboundRequest, OutboundSlotResult, OutboundTime,
    };
    use edgezero_core::router::RouterService;
    use edgezero_core::time::{Deadline, MonotonicClock, MonotonicInstant};
    use futures::channel::mpsc::unbounded;
    use futures::future::{Either, pending, select};
    use futures::{StreamExt as _, pin_mut, stream};
    use std::io::Error as IoError;
    use wasm_bindgen_test::wasm_bindgen_test;
    use worker::js_sys::{Array, Function, Object, Promise, Reflect};
    use worker::wasm_bindgen::{JsCast as _, JsValue};
    use worker::wasm_bindgen_futures::JsFuture;
    use worker::worker_sys::Context as WorkerSysContext;
    use worker::{Context, Env, Method as CfMethod, Request as CfRequest, RequestInit};

    struct FixedConfigStore(&'static str);

    type ClientInfoCase = (
        Option<&'static str>,
        Option<Vec<(&'static str, JsValue)>>,
        &'static str,
    );

    struct ClientInfoApp<const DIRECT: bool>;

    #[expect(
        clippy::missing_trait_methods,
        reason = "store-free fixture deliberately uses default application configuration"
    )]
    impl<const DIRECT: bool> Hooks for ClientInfoApp<DIRECT> {
        fn manifest() -> BakedManifest {
            Manifest::from_baked_json(if DIRECT {
                r#"{"adapters":{"cloudflare":{"client_info":{"direct_ingress":true}}}}"#
            } else {
                r#"{"adapters":{"cloudflare":{}}}"#
            })
        }

        fn owns_logging() -> bool {
            true
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder()
                .get("/client", client_info_json)
                .get("/cf-facts", cf_facts_json)
                .build())
        }
    }

    #[cfg(feature = "test-utils")]
    struct FailingConfiguration;

    #[cfg(feature = "test-utils")]
    #[expect(
        clippy::missing_trait_methods,
        reason = "test hook exercises only adapter startup failure"
    )]
    impl Hooks for FailingConfiguration {
        fn configure(_app: &mut App) -> Result<(), EdgeError> {
            Err(EdgeError::service_unavailable(
                "private configuration detail",
            ))
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[cfg(feature = "test-utils")]
    #[wasm_bindgen_test]
    fn failing_configuration() {
        let result =
            App::build::<FailingConfiguration>(edgezero_adapter_cloudflare::CLOUDFLARE_PLATFORM);
        let error = result.err().expect("configuration must not produce an app");
        assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error.message(), "private configuration detail");
    }

    #[async_trait::async_trait(?Send)]
    impl ConfigStore for FixedConfigStore {
        async fn get(
            &self,
            _key: &str,
        ) -> Result<Option<edgezero_core::ConfigValue>, ConfigStoreError> {
            Ok(Some(self.0.into()))
        }

        async fn get_bounded(
            &self,
            key: &str,
            clock: &MonotonicClock,
            deadline: Deadline,
            max_backend_bytes: u64,
            max_value_bytes: u64,
        ) -> Result<BoundedStoreRead<edgezero_core::ConfigValue>, ConfigStoreError> {
            if deadline.is_expired_at(clock.now()) {
                return Err(ConfigStoreError::DeadlineExceeded);
            }
            finish_bounded_config_read(
                self.get(key).await,
                clock,
                deadline,
                max_backend_bytes,
                max_value_bytes,
            )
        }
    }

    fn forged_geo() -> GeoOutcome {
        GeoOutcome::Selected {
            provider: GeoProviderId::new("forged-portable").expect("fixture provider ID"),
            status: GeoStatus::Error(GeoError::ProviderFailure),
        }
    }

    fn resolved_slot(slot: &OutboundCollectedSlot) -> &OutboundSlotResult {
        match slot {
            OutboundCollectedSlot::Resolved(result) => Some(result),
            OutboundCollectedSlot::AlreadyDelivered | OutboundCollectedSlot::Unresolved => None,
        }
        .expect("expected a resolved slot")
    }

    #[wasm_bindgen_test]
    async fn head_conversion_error_uses_detached_completion_or_abort() {
        use edgezero_core::response_egress::{
            DetachedResponseEgressDecision, ResponseEgressCompletion,
        };

        for abort in [false, true] {
            let factories = Arc::new(AtomicUsize::new(0));
            let completions = Arc::new(AtomicUsize::new(0));
            let observed_factory = Arc::clone(&factories);
            let observed_completion = Arc::clone(&completions);
            let (terminal_sender, mut terminal_receiver) = unbounded();
            let mut app = App::new(RouterService::builder().build());
            app.set_detached_response_egress_decision_factory(move |head| {
                assert_eq!(head.status(), StatusCode::BAD_REQUEST);
                observed_factory.fetch_add(1, Ordering::SeqCst);
                if abort {
                    DetachedResponseEgressDecision::Abort
                } else {
                    let terminal = Arc::clone(&observed_completion);
                    let notification_sender = terminal_sender.clone();
                    DetachedResponseEgressDecision::Send {
                        completion: ResponseEgressCompletion::new(move |_report| {
                            terminal.fetch_add(1, Ordering::SeqCst);
                            notification_sender
                                .unbounded_send(())
                                .expect("terminal receiver");
                        }),
                        deadline: head.write_deadline_after(Duration::from_secs(1)),
                    }
                }
            });
            let (env, context, _timers) = test_env_ctx();
            let mut request =
                CfRequest::new_with_init("https://example.com/reserved", &RequestInit::default())
                    .expect("request");
            request
                .headers_mut()
                .expect("mutable headers")
                .set("x-invalid", "a\u{1}b")
                .expect("runtime header");
            let result = CloudflareService::new(&app)
                .dispatch(request, env, context)
                .await;
            if abort {
                assert!(result.is_err());
            } else {
                let mut response = result.expect("detached response");
                assert_eq!(response.status_code(), 400);
                assert_ne!(response.bytes().await.expect("error body"), b"");
                let notification = terminal_receiver.next();
                let timeout = worker::Delay::from(Duration::from_secs(1));
                pin_mut!(notification, timeout);
                assert!(matches!(
                    select(notification, timeout).await,
                    Either::Left((Some(()), _timeout))
                ));
            }
            assert_eq!(factories.load(Ordering::SeqCst), 1);
            assert_eq!(completions.load(Ordering::SeqCst), usize::from(!abort));
        }
    }

    /// `CloudflareService` has no manifest and so no `direct_ingress` declaration: Cloudflare
    /// geo is selected, but its `cf` source is not admitted.
    fn untrusted_geo() -> GeoOutcome {
        match GeoOutcome::platform(GeoSource::Cloudflare, None, None) {
            GeoOutcome::Selected { provider, .. } => GeoOutcome::Selected {
                provider,
                status: GeoStatus::Unavailable(GeoUnavailableReason::UntrustedIngress),
            },
            no_selection @ GeoOutcome::NoSelection => no_selection,
        }
    }

    fn build_test_app() -> App {
        async fn capture_uri(ctx: RequestContext) -> Result<Response, EdgeError> {
            assert_eq!(ctx.geo(), &untrusted_geo());
            assert_eq!(ctx.extensions().get::<GeoOutcome>(), Some(&forged_geo()));
            let body = Body::text(ctx.uri().to_string());
            let response = response_builder()
                .status(StatusCode::OK)
                .body(body)
                .expect("response");
            Ok(response)
        }

        async fn mirror_body(ctx: RequestContext) -> Result<Response, EdgeError> {
            let bytes = ctx.body_bytes(1024 * 1024).await?.to_vec();
            let response = response_builder()
                .status(StatusCode::OK)
                .body(Body::from(bytes))
                .expect("response");
            Ok(response)
        }

        async fn config_presence(ctx: RequestContext) -> Result<Response, EdgeError> {
            // Hard-cutoff: legacy `ctx.config_handle()` is
            // gone. The dispatch boundary now synthesises a one-id
            // `ConfigRegistry` from the wired `ConfigStoreHandle`, so
            // the registry-aware accessor resolves the same store.
            let present = if ctx.config_store_default().is_some() {
                "yes"
            } else {
                "no"
            };
            let response = response_builder()
                .status(StatusCode::OK)
                .body(Body::text(present))
                .expect("response");
            Ok(response)
        }

        async fn stream_response(_ctx: RequestContext) -> Result<Response, EdgeError> {
            let chunks = stream::iter(vec![
                Bytes::from_static(b"chunk-1"),
                Bytes::from_static(b"chunk-2"),
            ]);

            let response = response_builder()
                .status(StatusCode::OK)
                .body(Body::stream(chunks))
                .expect("response");
            Ok(response)
        }

        async fn config_value(ctx: RequestContext) -> Result<Response, EdgeError> {
            // Hard-cutoff: legacy `ctx.config_handle()` is
            // gone. See `config_presence` for the migration rationale.
            let value = match ctx.config_store_default() {
                Some(store) => store
                    .get("greeting")
                    .await
                    .ok()
                    .flatten()
                    .map_or_else(|| "missing".to_owned(), |value| value.to_string()),
                None => "missing".to_owned(),
            };
            let response = response_builder()
                .status(StatusCode::OK)
                .body(Body::text(value))
                .expect("response");
            Ok(response)
        }

        let router = RouterService::builder()
            .get("/uri", capture_uri)
            .post("/mirror", mirror_body)
            .get("/stream", stream_response)
            .get("/has-config", config_presence)
            .get("/config-value", config_value)
            .build();

        let mut app = App::new(router);
        app.insert_state(forged_geo());
        app
    }

    fn cf_request(method: CfMethod, path: &str, body: Option<&[u8]>) -> CfRequest {
        use worker::js_sys::Uint8Array;

        let mut init = RequestInit::new();
        init.with_method(method);

        let headers = worker::Headers::new();
        headers.set("host", "example.com").expect("host header");
        headers
            .set("cloudfront-viewer-country", "US")
            .expect("country header");
        headers
            .set("cloudfront-viewer-country-region", "CA")
            .expect("subdivision header");
        headers.set("x-edgezero-test", "1").expect("custom header");
        init.with_headers(headers);

        if let Some(bytes) = body {
            let array = Uint8Array::from(bytes);
            init.with_body(Some(JsValue::from(array))); // Uint8Array -> JsValue
        }

        let url = format!("https://example.com{path}");
        let request = CfRequest::new_with_init(&url, &init).expect("cf request");
        assert_eq!(
            request.inner().body().is_some(),
            body.is_some(),
            "request fixture must preserve native body presence before conversion"
        );
        request
    }

    fn preflight_time(clock: MonotonicClock) -> OutboundTime {
        OutboundTime::new(clock, |_, _| {
            Box::pin(async {
                Err(EdgeError::internal(IoError::other(
                    "preflight must not register an outbound timer",
                )))
            })
        })
    }

    fn test_env() -> (Env, NumericTimeoutGuard) {
        let timers = NumericTimeoutGuard::install();
        Function::new_no_args(include_str!("worker_runtime.js"))
            .call0(&JsValue::UNDEFINED)
            .expect("install guest-only Workers stream fixture");
        let env = Object::new().unchecked_into::<Env>();
        (env, timers)
    }

    fn test_env_ctx() -> (Env, Context, NumericTimeoutGuard) {
        let (env, timers) = test_env();
        (env, noop_context(), timers)
    }

    fn noop_context() -> Context {
        let context_object = Object::new();
        let wait_until = Function::new_with_args("_promise", "return undefined;");
        Reflect::set(
            &context_object,
            &JsValue::from_str("waitUntil"),
            wait_until.as_ref(),
        )
        .expect("install test waitUntil");
        let js_context = context_object.unchecked_into::<WorkerSysContext>();
        Context::new(js_context)
    }

    #[cfg(feature = "test-utils")]
    #[wasm_bindgen_test]
    fn deadline_body_releases_source_when_timeout_is_emitted() {
        assert!(deadline_body_releases_source_for_test());
    }

    fn recording_context() -> (Env, Context, Array, NumericTimeoutGuard) {
        let (env, timers) = test_env();
        let (context, promises) = recording_workers_context();
        (env, context, promises, timers)
    }

    #[wasm_bindgen_test]
    async fn approved_config_diagnostics_stay_private_after_conversion() {
        use edgezero_core::config_diagnostics::contract_fixture::{self, CANARY, EXPLANATION};
        #[edgezero_core::action]
        async fn refused() -> Result<Response, EdgeError> {
            Err(contract_fixture::extraction_error()
                .await
                .expect("extraction failure"))
        }
        struct TestApp;
        #[expect(
            clippy::missing_trait_methods,
            reason = "test uses default application metadata"
        )]
        impl Hooks for TestApp {
            fn routes() -> Result<RouterService, EdgeError> {
                Ok(RouterService::builder().get("/config", refused).build())
            }
        }
        let error = contract_fixture::extraction_error()
            .await
            .expect("extraction failure");
        assert_eq!(error.validation_diagnostics().len(), 1);
        assert!(error.operator_message().contains(EXPLANATION));
        let app = App::build::<TestApp>(edgezero_adapter_cloudflare::CLOUDFLARE_PLATFORM)
            .expect("application");
        let (env, ctx, _promises, _timers) = recording_context();
        let req = cf_request(CfMethod::Get, "/config", None);
        let mut response = CloudflareService::new(&app)
            .dispatch(req, env, ctx)
            .await
            .expect("worker response");
        assert_eq!(response.status_code(), 503);
        assert_eq!(
            response.headers().get("retry-after").expect("header"),
            Some("60".to_owned())
        );
        let body = response.text().await.expect("body");
        assert!(body.contains("config_out_of_date"));
        for hidden in [CANARY, EXPLANATION, "implementation_unavailable"] {
            assert!(!body.contains(hidden));
        }
    }

    #[wasm_bindgen_test]
    async fn after_response_runs_through_service_and_prebuilt_dispatch() {
        static COMPLETED: AtomicUsize = AtomicUsize::new(0);
        #[edgezero_core::action]
        async fn register(ctx: RequestContext) -> Result<Response, EdgeError> {
            ctx.after_response(Duration::from_secs(1), async {
                COMPLETED.fetch_add(1, Ordering::SeqCst);
            })?;
            Ok(Response::new(Body::text("delivered")))
        }
        struct TestApp;
        #[expect(
            clippy::missing_trait_methods,
            reason = "test uses default application metadata"
        )]
        impl Hooks for TestApp {
            fn routes() -> Result<RouterService, EdgeError> {
                Ok(RouterService::builder().get("/task", register).build())
            }
        }
        let app = App::build::<TestApp>(edgezero_adapter_cloudflare::CLOUDFLARE_PLATFORM)
            .expect("application");
        COMPLETED.store(0, Ordering::SeqCst);
        for prebuilt in [false, true] {
            let (env, ctx, promises, _timers) = recording_context();
            let req = cf_request(CfMethod::Get, "/task", None);
            let mut response = if prebuilt {
                edgezero_adapter_cloudflare::dispatch_app::<TestApp>(&app, req, env, ctx).await
            } else {
                CloudflareService::new(&app).dispatch(req, env, ctx).await
            }
            .expect("response");
            assert_eq!(
                response.status_code(),
                200,
                "registration must be supported"
            );
            assert_eq!(response.text().await.expect("body"), "delivered");
            JsFuture::from(Promise::all(&promises))
                .await
                .expect("all waitUntil work completed");
        }
        assert_eq!(COMPLETED.load(Ordering::SeqCst), 2);
    }

    #[wasm_bindgen_test]
    async fn after_response_waits_for_stream_and_budget_starts_at_release() {
        use edgezero_core::after_response::AfterResponseHandle;
        use std::cell::Cell;
        use std::rc::Rc;
        use std::sync::Mutex;

        #[derive(Default)]
        struct State {
            cancelled: AtomicUsize,
            completed: AtomicUsize,
            produced: AtomicUsize,
            recursive_polled: AtomicUsize,
            retained: Mutex<Option<AfterResponseHandle>>,
            started_early: AtomicUsize,
        }
        struct DropProbe(Arc<State>);
        impl Drop for DropProbe {
            fn drop(&mut self) {
                self.0.cancelled.fetch_add(1, Ordering::SeqCst);
            }
        }
        #[edgezero_core::action]
        async fn register(ctx: RequestContext) -> Result<Response, EdgeError> {
            let state = Arc::clone(ctx.extensions().get::<Arc<State>>().expect("state"));
            *state.retained.lock().unwrap() =
                ctx.extensions().get::<AfterResponseHandle>().cloned();
            let task_state = Arc::clone(&state);
            let local = Rc::new(Cell::new(false));
            ctx.after_response(Duration::from_millis(500), async move {
                if task_state.produced.load(Ordering::SeqCst) == 0 {
                    task_state.started_early.fetch_add(1, Ordering::SeqCst);
                }
                local.set(true);
                worker::Delay::from(Duration::from_millis(25)).await;
                assert!(local.get(), "non-Send task ran");
                let handle = task_state.retained.lock().unwrap().clone().unwrap();
                let late_state = Arc::clone(&task_state);
                let error = handle
                    .schedule(Duration::from_secs(1), async move {
                        late_state.recursive_polled.fetch_add(1, Ordering::SeqCst);
                    })
                    .expect_err("recursive registration is rejected");
                assert!(
                    error.message()
                        == "internal error: after-response tasks can only be registered by their own request while it is handled",
                    "recursive registration explains ownership and handling window"
                );
                task_state.completed.fetch_add(1, Ordering::SeqCst);
            })?;
            let probe = DropProbe(Arc::clone(&state));
            ctx.after_response(Duration::from_millis(10), async move {
                let _probe = probe;
                pending::<()>().await;
            })?;
            Ok(Response::new(Body::stream(stream::once(async move {
                worker::Delay::from(Duration::from_millis(600)).await;
                state.produced.store(1, Ordering::SeqCst);
                Bytes::from_static(b"stream finished")
            }))))
        }
        let state = Arc::new(State::default());
        let app = App::new(
            RouterService::builder()
                .with_state(Arc::clone(&state))
                .get("/task", register)
                .build(),
        );
        let (env, ctx, promises, _timers) = recording_context();
        let mut response = CloudflareService::new(&app)
            .dispatch(cf_request(CfMethod::Get, "/task", None), env, ctx)
            .await
            .expect("response");
        worker::Delay::from(Duration::from_millis(20)).await;
        assert_eq!(state.completed.load(Ordering::SeqCst), 0);
        assert_eq!(state.cancelled.load(Ordering::SeqCst), 0);
        assert_eq!(response.text().await.unwrap(), "stream finished");
        JsFuture::from(Promise::all(&promises))
            .await
            .expect("waitUntil tasks");
        assert_eq!(
            state.completed.load(Ordering::SeqCst),
            1,
            "response time must not consume task budget"
        );
        assert_eq!(
            state.started_early.load(Ordering::SeqCst),
            0,
            "task must not start before the stream finishes"
        );
        assert_eq!(
            state.cancelled.load(Ordering::SeqCst),
            1,
            "pending task dropped at budget"
        );
        assert_eq!(
            state.recursive_polled.load(Ordering::SeqCst),
            0,
            "a rejected recursive task must never be polled"
        );
    }

    #[wasm_bindgen_test]
    async fn after_response_owns_fresh_outbound_scope_and_aborts_timed_out_fetch() {
        struct FetchProbe(JsValue);
        impl Drop for FetchProbe {
            fn drop(&mut self) {
                let restore = Reflect::get(&self.0, &JsValue::from_str("restore"))
                    .unwrap()
                    .unchecked_into::<Function>();
                restore.call0(&JsValue::UNDEFINED).unwrap();
            }
        }
        static COMPLETED: AtomicUsize = AtomicUsize::new(0);
        #[edgezero_core::action]
        async fn register(ctx: RequestContext) -> Result<Response, EdgeError> {
            let client = ctx.http_client().unwrap().clone();
            let stale = client.send(OutboundRequest::get("https://upstream.example/stale")?);
            let fresh_client = client.clone();
            ctx.after_response(Duration::from_secs(1), async move {
                assert!(stale.await.is_err(), "earlier scope stays revoked");
                let response = fresh_client
                    .send(OutboundRequest::get("https://upstream.example/ready").unwrap())
                    .await
                    .expect("new callback reaches fetch");
                assert_eq!(
                    response
                        .into_body()
                        .into_bytes_bounded(64)
                        .await
                        .unwrap()
                        .as_ref(),
                    b"ready"
                );
                COMPLETED.fetch_add(1, Ordering::SeqCst);
            })?;
            ctx.after_response(Duration::from_millis(20), async move {
                let _response = client
                    .send(OutboundRequest::get("https://upstream.example/pending").unwrap())
                    .await;
                COMPLETED.fetch_add(100, Ordering::SeqCst);
            })?;
            Ok(Response::new(Body::text("delivered")))
        }
        let probe = FetchProbe(
            Function::new_no_args(
                "const original = globalThis.fetch; const probe = {calls:0, aborts:0};
             globalThis.fetch = (request, init) => {
               probe.calls++;
               if (request.url.endsWith('/pending')) {
                 init.signal.addEventListener('abort', () => {probe.aborts++;}, {once:true});
                 return new Promise(() => {});
               }
               return Promise.resolve(new Response('ready'));
             };
             probe.restore = () => {globalThis.fetch = original;}; return probe;",
            )
            .call0(&JsValue::UNDEFINED)
            .unwrap(),
        );
        COMPLETED.store(0, Ordering::SeqCst);
        let app = App::new(RouterService::builder().get("/task", register).build());
        let (env, ctx, promises, _timers) = recording_context();
        let mut response = CloudflareService::new(&app)
            .dispatch(cf_request(CfMethod::Get, "/task", None), env, ctx)
            .await
            .unwrap();
        response.bytes().await.unwrap();
        JsFuture::from(Promise::all(&promises))
            .await
            .expect("bounded work");
        assert_eq!(COMPLETED.load(Ordering::SeqCst), 1);
        assert_eq!(
            Reflect::get(&probe.0, &JsValue::from_str("calls"))
                .unwrap()
                .as_f64(),
            Some(2.0_f64)
        );
        assert_eq!(
            Reflect::get(&probe.0, &JsValue::from_str("aborts"))
                .unwrap()
                .as_f64(),
            Some(1.0_f64)
        );
    }

    #[wasm_bindgen_test]
    async fn after_response_accepts_own_handle_while_body_is_pumped() {
        use edgezero_core::after_response::AfterResponseHandle;
        static COMPLETED: AtomicUsize = AtomicUsize::new(0);
        #[edgezero_core::action]
        async fn response_body(ctx: RequestContext) -> Result<Response, EdgeError> {
            let handle = ctx
                .extensions()
                .get::<AfterResponseHandle>()
                .cloned()
                .unwrap();
            Ok(Response::new(Body::stream(stream::once(async move {
                handle
                    .schedule(Duration::from_secs(1), async {
                        COMPLETED.fetch_add(1, Ordering::SeqCst);
                    })
                    .expect("the response pump belongs to the original request");
                assert_eq!(
                    COMPLETED.load(Ordering::SeqCst),
                    0,
                    "body-producer registration must still await terminal egress"
                );
                Bytes::from_static(b"body registration")
            }))))
        }
        COMPLETED.store(0, Ordering::SeqCst);
        let app = App::new(RouterService::builder().get("/body", response_body).build());
        let (env, context, tasks, _timers) = recording_context();
        let mut response = CloudflareService::new(&app)
            .dispatch(cf_request(CfMethod::Get, "/body", None), env, context)
            .await
            .unwrap();
        assert_eq!(response.text().await.unwrap(), "body registration");
        JsFuture::from(Promise::all(&tasks)).await.unwrap();
        assert_eq!(COMPLETED.load(Ordering::SeqCst), 1);
    }

    #[wasm_bindgen_test]
    async fn after_response_rejects_foreign_handle_while_original_stream_is_open() {
        use edgezero_core::after_response::AfterResponseHandle;
        use std::sync::Mutex;
        #[derive(Default)]
        struct State {
            foreign_polled: AtomicUsize,
            handle: Mutex<Option<AfterResponseHandle>>,
            original_completed: AtomicUsize,
            own_completed: AtomicUsize,
        }
        #[edgezero_core::action]
        async fn original(ctx: RequestContext) -> Result<Response, EdgeError> {
            let state = Arc::clone(ctx.extensions().get::<Arc<State>>().unwrap());
            *state.handle.lock().unwrap() = ctx.extensions().get::<AfterResponseHandle>().cloned();
            ctx.after_response(Duration::from_secs(1), async move {
                state.original_completed.fetch_add(1, Ordering::SeqCst);
            })?;
            Ok(Response::new(Body::stream(stream::once(async {
                worker::Delay::from(Duration::from_millis(100)).await;
                Bytes::from_static(b"held stream")
            }))))
        }
        #[edgezero_core::action]
        async fn foreign(ctx: RequestContext) -> Result<Response, EdgeError> {
            let state = Arc::clone(ctx.extensions().get::<Arc<State>>().unwrap());
            let handle = state.handle.lock().unwrap().clone().unwrap();
            let observed = Arc::clone(&state);
            let rejected = handle
                .schedule(Duration::from_secs(1), async move {
                    observed.foreign_polled.fetch_add(1, Ordering::SeqCst);
                })
                .is_err();
            ctx.after_response(Duration::from_secs(1), async move {
                state.own_completed.fetch_add(1, Ordering::SeqCst);
            })?;
            Ok(Response::new(Body::text(if rejected {
                "rejected"
            } else {
                "accepted"
            })))
        }
        let state = Arc::new(State::default());
        let app = App::new(
            RouterService::builder()
                .with_state(Arc::clone(&state))
                .get("/original", original)
                .get("/foreign", foreign)
                .build(),
        );
        let (env, first_context, first_tasks, _timers) = recording_context();
        let mut first_response = CloudflareService::new(&app)
            .dispatch(
                cf_request(CfMethod::Get, "/original", None),
                env.clone(),
                first_context,
            )
            .await
            .unwrap();
        let (_, second_context, second_tasks, _second_timers) = recording_context();
        let mut second_response = CloudflareService::new(&app)
            .dispatch(
                cf_request(CfMethod::Get, "/foreign", None),
                env,
                second_context,
            )
            .await
            .unwrap();
        assert_eq!(second_response.text().await.unwrap(), "rejected");
        assert_eq!(
            state.original_completed.load(Ordering::SeqCst),
            0,
            "the original registration gate must still be open"
        );
        JsFuture::from(Promise::all(&second_tasks)).await.unwrap();
        assert_eq!(state.own_completed.load(Ordering::SeqCst), 1);
        assert_eq!(first_response.text().await.unwrap(), "held stream");
        JsFuture::from(Promise::all(&first_tasks)).await.unwrap();
        assert_eq!(state.original_completed.load(Ordering::SeqCst), 1);
        assert_eq!(state.foreign_polled.load(Ordering::SeqCst), 0);
    }

    #[wasm_bindgen_test]
    async fn after_response_releases_when_dispatch_is_abandoned() {
        static COMPLETED: AtomicUsize = AtomicUsize::new(0);
        #[edgezero_core::action]
        async fn register(ctx: RequestContext) -> Result<Response, EdgeError> {
            ctx.after_response(Duration::from_secs(1), async {
                COMPLETED.fetch_add(1, Ordering::SeqCst);
            })?;
            pending().await
        }
        use futures::FutureExt as _;
        let app = App::new(RouterService::builder().get("/task", register).build());
        let (env, ctx, promises, _timers) = recording_context();
        COMPLETED.store(0, Ordering::SeqCst);
        assert!(
            CloudflareService::new(&app)
                .dispatch(cf_request(CfMethod::Get, "/task", None), env, ctx)
                .now_or_never()
                .is_none()
        );
        JsFuture::from(Promise::all(&promises))
            .await
            .expect("abandoned dispatch task");
        assert_eq!(COMPLETED.load(Ordering::SeqCst), 1);
    }

    #[wasm_bindgen_test]
    async fn after_response_releases_on_bodyless_fallback_and_source_failure() {
        static COMPLETED: AtomicUsize = AtomicUsize::new(0);
        #[edgezero_core::action]
        async fn register(ctx: RequestContext) -> Result<Response, EdgeError> {
            ctx.after_response(Duration::from_secs(1), async {
                COMPLETED.fetch_add(1, Ordering::SeqCst);
            })?;
            let mut response = Response::new(Body::empty());
            match ctx.uri().path() {
                "/bodyless" => *response.status_mut() = StatusCode::NO_CONTENT,
                "/fallback" => *response.status_mut() = StatusCode::from_u16(199).unwrap(),
                _ => {
                    *response.body_mut() = Body::from_stream(stream::once(async {
                        Err::<Bytes, _>(EdgeError::internal(IoError::other("source failed")))
                    }));
                }
            }
            Ok(response)
        }
        let app = App::new(
            RouterService::builder()
                .get("/bodyless", register)
                .get("/fallback", register)
                .get("/source-error", register)
                .build(),
        );
        COMPLETED.store(0, Ordering::SeqCst);
        for (path, status) in [
            ("/bodyless", 204),
            ("/fallback", 500),
            ("/source-error", 200),
        ] {
            let (env, ctx, promises, _timers) = recording_context();
            let mut response = CloudflareService::new(&app)
                .dispatch(cf_request(CfMethod::Get, path, None), env, ctx)
                .await
                .expect("response");
            assert_eq!(response.status_code(), status);
            let body = response.bytes().await;
            if path == "/source-error" {
                body.expect_err("failed source must fail body");
            } else {
                body.expect("bodyless or fallback body");
            }
            JsFuture::from(Promise::all(&promises))
                .await
                .expect("all terminal work");
        }
        assert_eq!(COMPLETED.load(Ordering::SeqCst), 3);
    }

    #[wasm_bindgen_test]
    async fn dispatch_app_reuses_router_with_fresh_request_bodies() {
        struct TestApp;
        // This fixture deliberately exercises the default Hooks metadata.
        #[expect(
            clippy::missing_trait_methods,
            reason = "exercise default Hooks metadata and construction"
        )]
        impl Hooks for TestApp {
            fn routes() -> Result<RouterService, EdgeError> {
                Ok(build_test_app().router().clone())
            }
        }
        let app = App::build::<TestApp>(edgezero_adapter_cloudflare::CLOUDFLARE_PLATFORM)
            .expect("prebuilt application");
        for body in [b"first".as_slice(), b"second".as_slice()] {
            let (env, ctx, _timers) = test_env_ctx();
            let request = cf_request(CfMethod::Post, "/mirror", Some(body));
            let mut response =
                edgezero_adapter_cloudflare::dispatch_app::<TestApp>(&app, request, env, ctx)
                    .await
                    .expect("prebuilt dispatch response");
            assert_eq!(response.status_code(), 200);
            assert_eq!(response.bytes().await.expect("response bytes"), body);
        }
    }

    #[wasm_bindgen_test]
    async fn dispatch_passes_request_body_to_handlers() {
        let app = build_test_app();
        let req = cf_request(CfMethod::Post, "/mirror", Some(b"echo"));
        let (env, ctx, _timers) = test_env_ctx();

        let mut response = CloudflareService::new(&app)
            .dispatch(req, env, ctx)
            .await
            .expect("cf response");

        assert_eq!(response.status_code(), StatusCode::OK.as_u16());
        let bytes = response.bytes().await.expect("bytes");
        assert_eq!(bytes.as_slice(), b"echo");
    }

    #[wasm_bindgen_test]
    #[expect(
        clippy::too_many_lines,
        reason = "one matrix compares all three managed entrypoints across the same ordered requests"
    )]
    async fn managed_entrypoints_keep_platform_geo_per_request() {
        struct GeoApp;

        #[expect(
            clippy::missing_trait_methods,
            reason = "store-free fixture deliberately uses default application configuration"
        )]
        impl Hooks for GeoApp {
            fn manifest() -> BakedManifest {
                Manifest::from_baked_json(
                    r#"{"adapters":{"cloudflare":{"client_info":{"direct_ingress":true}}}}"#,
                )
            }

            fn owns_logging() -> bool {
                true
            }

            fn routes() -> Result<RouterService, EdgeError> {
                Ok(RouterService::builder().get("/geo", geo).build())
            }
        }

        #[edgezero_core::action]
        async fn geo(ctx: RequestContext) -> String {
            let GeoOutcome::Selected { provider, status } = ctx.geo() else {
                return serde_json::json!({"status": "no-selection"}).to_string();
            };
            assert_eq!(provider.as_str(), "cloudflare");
            match status {
                GeoStatus::Located {
                    location,
                    source,
                    trust_basis,
                } => {
                    assert_eq!(*source, GeoSource::Cloudflare);
                    assert_eq!(*trust_basis, GeoTrustBasis::PlatformMetadata);
                    serde_json::json!({
                        "status": "located",
                        "country": location.country().as_str(),
                        "subdivision": location.subdivision().map(SubdivisionCode::as_str),
                    })
                    .to_string()
                }
                GeoStatus::Unavailable(GeoUnavailableReason::MissingMetadata) => {
                    serde_json::json!({"status": "missing"}).to_string()
                }
                GeoStatus::Unavailable(GeoUnavailableReason::UntrustedIngress) => {
                    serde_json::json!({"status": "untrusted"}).to_string()
                }
                GeoStatus::Unavailable(reason) => {
                    serde_json::json!({"unexpected_reason": format!("{reason:?}")}).to_string()
                }
                GeoStatus::Error(error) => {
                    serde_json::json!({"unexpected_error": error.to_string()}).to_string()
                }
            }
        }

        let app = App::build::<GeoApp>(edgezero_adapter_cloudflare::CLOUDFLARE_PLATFORM)
            .expect("store-free application");
        let cases: &[(&[(&str, &str)], serde_json::Value)] = &[
            (
                &[
                    ("country", "US"),
                    ("region", "California"),
                    ("regionCode", "CA"),
                ],
                serde_json::json!({"status": "located", "country": "US", "subdivision": "CA"}),
            ),
            (&[], serde_json::json!({"status": "missing"})),
            (
                &[("country", "gb")],
                serde_json::json!({"status": "located", "country": "GB", "subdivision": null}),
            ),
            (
                &[("country", "us"), ("regionCode", "01")],
                serde_json::json!({"status": "located", "country": "US", "subdivision": "01"}),
            ),
            (
                &[("country", "US"), ("regionCode", "US-CA")],
                serde_json::json!({"status": "located", "country": "US", "subdivision": null}),
            ),
            (
                &[("country", "XX")],
                serde_json::json!({"status": "missing"}),
            ),
            (
                &[("country", "T1")],
                serde_json::json!({"status": "missing"}),
            ),
            (
                &[("regionCode", "CA")],
                serde_json::json!({"status": "missing"}),
            ),
        ];

        for entrypoint in ["service", "run_app", "dispatch_app"] {
            for (fields, expected) in cases {
                let inner = Clone::clone(cf_request(CfMethod::Get, "/geo", None).inner());
                if !fields.is_empty() {
                    let cf = Object::new();
                    for (key, value) in *fields {
                        Reflect::set(&cf, &JsValue::from_str(key), &JsValue::from_str(value))
                            .expect("platform metadata field");
                    }
                    Reflect::set(&inner, &JsValue::from_str("cf"), &cf).expect("cf metadata");
                }
                for (name, value) in [
                    ("cf-ipcountry", "DE"),
                    ("cloudfront-viewer-country", "DE"),
                    ("cloudfront-viewer-country-region", "BE"),
                ] {
                    inner.headers().set(name, value).expect("spoofed header");
                }
                let request = CfRequest::from(inner);
                let (env, ctx, _timers) = test_env_ctx();
                let mut response = match entrypoint {
                    "service" => {
                        CloudflareService::new(&app)
                            .dispatch(request, env, ctx)
                            .await
                    }
                    "run_app" => {
                        edgezero_adapter_cloudflare::run_app::<GeoApp>(request, env, ctx).await
                    }
                    _ => {
                        edgezero_adapter_cloudflare::dispatch_app::<GeoApp>(&app, request, env, ctx)
                            .await
                    }
                }
                .expect("managed geo response");
                assert_eq!(response.status_code(), StatusCode::OK.as_u16());
                let actual: serde_json::Value =
                    serde_json::from_str(&response.text().await.expect("geo response body"))
                        .expect("geo response JSON");
                // `CloudflareService` has no manifest, so it never admits `cf`.
                let wanted = if entrypoint == "service" {
                    &serde_json::json!({"status": "untrusted"})
                } else {
                    expected
                };
                assert_eq!(&actual, wanted, "{entrypoint}, metadata {fields:?}");
            }
        }
    }

    fn capture_label<T>(capture: &Capture<T>, value: impl Fn(&T) -> String) -> String {
        match capture {
            Capture::Captured(captured) => value(captured),
            Capture::Unavailable(reason) => format!("{reason:?}"),
            _ => "unexpected".to_owned(),
        }
    }

    // Test-only labels: the snapshot's `Debug` deliberately hides values.
    #[edgezero_core::action]
    async fn client_info_json(ctx: RequestContext) -> String {
        let Some(info) = ctx.client_info() else {
            return "no-snapshot".to_owned();
        };
        assert_eq!(
            info.direct_peer().unavailable_reason(),
            Some(UnavailableReason::NotExposed)
        );
        let tls = |value: &ViewerTlsValue| {
            assert_eq!(value.source(), ViewerTlsSource::Cloudflare);
            value.as_str().to_owned()
        };
        format!(
            "{}|{}|{}",
            capture_label(info.effective_client(), |address| {
                assert_eq!(address.source(), ClientIpSource::Cloudflare);
                address.ip().to_string()
            }),
            capture_label(info.tls_version(), tls),
            capture_label(info.tls_cipher(), tls),
        )
    }

    fn client_info_request(header: Option<&str>, cf: Option<&[(&str, JsValue)]>) -> CfRequest {
        let inner = Clone::clone(cf_request(CfMethod::Get, "/client", None).inner());
        if let Some(fields) = cf {
            let object = Object::new();
            for (key, value) in fields {
                Reflect::set(&object, &JsValue::from_str(key), value).expect("cf field");
            }
            Reflect::set(&inner, &JsValue::from_str("cf"), &object).expect("cf metadata");
        }
        if let Some(value) = header {
            inner
                .headers()
                .set("cf-connecting-ip", value)
                .expect("client IP header");
        }
        CfRequest::from(inner)
    }

    async fn client_info_body<A>(request: CfRequest) -> String
    where
        A: Hooks,
    {
        let app = App::build::<A>(edgezero_adapter_cloudflare::CLOUDFLARE_PLATFORM)
            .expect("store-free application");
        let (env, ctx, _timers) = test_env_ctx();
        let mut response = edgezero_adapter_cloudflare::dispatch_app::<A>(&app, request, env, ctx)
            .await
            .expect("managed response");
        assert_eq!(response.status_code(), StatusCode::OK.as_u16());
        response.text().await.expect("client info body")
    }

    fn full_tls() -> Vec<(&'static str, JsValue)> {
        vec![
            ("tlsVersion", JsValue::from_str("TLSv1.3")),
            ("tlsCipher", JsValue::from_str("AEAD-AES128-GCM-SHA256")),
        ]
    }

    #[wasm_bindgen_test]
    async fn direct_ingress_off_ignores_forged_client_ip_and_cf_tls() {
        // The shape a service-binding caller can send: its own `cf` object and header.
        let forged = || client_info_request(Some("203.0.113.5"), Some(&full_tls()));
        let not_exposed = "NotExposed|NotExposed|NotExposed";
        assert_eq!(
            client_info_body::<ClientInfoApp<false>>(forged()).await,
            not_exposed
        );
        let app =
            App::build::<ClientInfoApp<true>>(edgezero_adapter_cloudflare::CLOUDFLARE_PLATFORM)
                .expect("store-free application");
        let (env, ctx, _timers) = test_env_ctx();
        let mut response = CloudflareService::new(&app)
            .dispatch(forged(), env, ctx)
            .await
            .expect("service response");
        assert_eq!(response.text().await.expect("body"), not_exposed);
    }

    // Test-only labels for the two other `cf` readers, geo and JA4.
    #[edgezero_core::action]
    async fn cf_facts_json(ctx: RequestContext) -> String {
        let geo = match ctx.geo() {
            GeoOutcome::Selected {
                status: GeoStatus::Located { location, .. },
                ..
            } => location.country().as_str().to_owned(),
            GeoOutcome::Selected {
                status: GeoStatus::Unavailable(reason),
                ..
            } => format!("{reason:?}"),
            other @ (GeoOutcome::NoSelection
            | GeoOutcome::Selected {
                status: GeoStatus::Error(_),
                ..
            }) => format!("unexpected {other:?}"),
        };
        let ja4 = match ctx.ja4() {
            Some(CapturedJa4::Captured { .. }) => "Captured".to_owned(),
            Some(CapturedJa4::Unavailable(reason)) => format!("{reason:?}"),
            None => "None".to_owned(),
        };
        format!("{geo}|{ja4}")
    }

    /// A request whose `cf` claims a country and a JA4 fingerprint, as a service-binding
    /// caller can send.
    fn cf_facts_request() -> CfRequest {
        let inner = Clone::clone(cf_request(CfMethod::Get, "/cf-facts", None).inner());
        let bot = Object::new();
        Reflect::set(
            &bot,
            &JsValue::from_str("ja4"),
            &JsValue::from_str("t13d1516h2_8daaf6152771_e5627efa2ab1"),
        )
        .expect("ja4");
        let cf = Object::new();
        Reflect::set(&cf, &JsValue::from_str("country"), &JsValue::from_str("US"))
            .expect("country");
        Reflect::set(&cf, &JsValue::from_str("botManagement"), &bot).expect("botManagement");
        Reflect::set(&inner, &JsValue::from_str("cf"), &cf).expect("cf metadata");
        CfRequest::from(inner)
    }

    #[wasm_bindgen_test]
    async fn geo_and_ja4_read_cf_only_with_direct_ingress() {
        assert_eq!(
            client_info_body::<ClientInfoApp<true>>(cf_facts_request()).await,
            "US|Captured"
        );
        let untrusted = "UntrustedIngress|NotExposed";
        assert_eq!(
            client_info_body::<ClientInfoApp<false>>(cf_facts_request()).await,
            untrusted
        );
        let app =
            App::build::<ClientInfoApp<true>>(edgezero_adapter_cloudflare::CLOUDFLARE_PLATFORM)
                .expect("store-free application");
        let (env, ctx, _timers) = test_env_ctx();
        let mut response = CloudflareService::new(&app)
            .dispatch(cf_facts_request(), env, ctx)
            .await
            .expect("service response");
        assert_eq!(response.text().await.expect("body"), untrusted);
    }

    #[wasm_bindgen_test]
    async fn direct_ingress_on_maps_client_ip_and_tls_fields() {
        let cases: Vec<ClientInfoCase> = vec![
            (
                Some("203.0.113.5"),
                Some(full_tls()),
                "203.0.113.5|TLSv1.3|AEAD-AES128-GCM-SHA256",
            ),
            (Some("2001:db8::5"), None, "2001:db8::5|Missing|Missing"),
            (
                None,
                Some(vec![("tlsVersion", JsValue::from_str(""))]),
                "Missing|Missing|Missing",
            ),
            (
                Some("198.51.100.1, 198.51.100.2"),
                None,
                "Rejected|Missing|Missing",
            ),
            (Some("not-an-ip"), None, "Rejected|Missing|Missing"),
            (
                Some("203.0.113.5"),
                Some(vec![
                    ("tlsVersion", JsValue::from_f64(13.0)),
                    ("tlsCipher", JsValue::NULL),
                ]),
                "203.0.113.5|Rejected|Missing",
            ),
            (
                Some("203.0.113.5"),
                Some(vec![
                    ("tlsVersion", JsValue::from_str("TLSv1.2")),
                    ("tlsCipher", JsValue::UNDEFINED),
                ]),
                "203.0.113.5|TLSv1.2|Missing",
            ),
        ];
        for (header, cf, expected) in cases {
            let request = client_info_request(header, cf.as_deref());
            assert_eq!(
                client_info_body::<ClientInfoApp<true>>(request).await,
                expected,
                "{header:?}"
            );
        }
    }

    #[wasm_bindgen_test]
    async fn dispatch_runs_router_and_returns_response() {
        let app = build_test_app();
        let req = cf_request(CfMethod::Get, "/uri", None);
        let (env, ctx, _timers) = test_env_ctx();

        let mut response = CloudflareService::new(&app)
            .dispatch(req, env, ctx)
            .await
            .expect("cf response");

        assert_eq!(response.status_code(), StatusCode::OK.as_u16());
        let body = response.text().await.expect("text");
        assert_eq!(body, "https://example.com/uri");
    }

    #[wasm_bindgen_test]
    async fn dispatch_streaming_route_preserves_chunks() {
        let app = build_test_app();
        let req = cf_request(CfMethod::Get, "/stream", None);
        let (env, ctx, _timers) = test_env_ctx();

        let mut response = CloudflareService::new(&app)
            .dispatch(req, env, ctx)
            .await
            .expect("cf response");

        assert_eq!(response.status_code(), StatusCode::OK.as_u16());
        let bytes = response.bytes().await.expect("bytes");
        assert_eq!(bytes.as_slice(), b"chunk-1chunk-2");
    }

    #[wasm_bindgen_test]
    async fn into_core_request_preserves_method_uri_headers_body_and_context() {
        let req = cf_request(CfMethod::Post, "/mirror?foo=bar", Some(b"payload"));
        let (env, ctx, _timers) = test_env_ctx();

        let core_request = into_core_request(req, env, ctx)
            .await
            .expect("core request");

        assert_eq!(core_request.method(), &Method::POST);
        assert_eq!(core_request.uri().path(), "/mirror");
        assert_eq!(core_request.uri().query(), Some("foo=bar"));

        let header = core_request
            .headers()
            .get("x-edgezero-test")
            .and_then(|value| value.to_str().ok());
        assert_eq!(header, Some("1"));

        assert!(CloudflareRequestContext::get(&core_request).is_some());

        let body = core_request
            .into_body()
            .into_bytes_bounded(1024)
            .await
            .expect("request body");
        assert_eq!(body.as_ref(), b"payload");
    }

    #[wasm_bindgen_test]
    async fn service_with_config_handle_injects_handle() {
        let app = build_test_app();
        let req = cf_request(CfMethod::Get, "/config-value", None);
        let (env, ctx, _timers) = test_env_ctx();
        let handle = ConfigStoreHandle::new(Arc::new(FixedConfigStore("hello from cf test")));

        let mut response = CloudflareService::new(&app)
            .with_config_handle(handle)
            .dispatch(req, env, ctx)
            .await
            .expect("cf response");

        assert_eq!(response.status_code(), StatusCode::OK.as_u16());
        let body = response.text().await.expect("text");
        assert_eq!(body, "hello from cf test");
    }

    #[wasm_bindgen_test]
    async fn service_with_config_missing_binding_preserves_typed_failure() {
        #[edgezero_core::action]
        async fn read_declared_config(ctx: RequestContext) -> Result<Response, EdgeError> {
            let binding = ctx
                .config_store_default_binding()
                .expect("declared binding must remain registered");
            let error = binding
                .handle
                .get(&binding.default_key)
                .await
                .expect_err("failed opening must not become a missing value");
            assert!(matches!(&error, ConfigStoreError::Unavailable { .. }));

            let clock = ctx.monotonic_clock();
            let bounded_error = binding
                .handle
                .get_bounded(
                    &binding.default_key,
                    &clock,
                    Deadline::at_instant(
                        clock
                            .now()
                            .checked_add(Duration::from_secs(1))
                            .expect("read deadline"),
                    ),
                    1024,
                    1024,
                )
                .await
                .expect_err("bounded reads must preserve the opening failure");
            assert!(matches!(
                bounded_error,
                ConfigStoreError::Unavailable { .. }
            ));

            Err(EdgeError::from(error))
        }

        // The empty environment cannot open this declared binding. It must
        // stay registered with a typed error rather than look unconfigured.
        let app = App::new(
            RouterService::builder()
                .get("/config-value", read_declared_config)
                .build(),
        );
        let req = cf_request(CfMethod::Get, "/config-value", None);
        let (env, ctx, _timers) = test_env_ctx();

        let mut response = CloudflareService::new(&app)
            .with_config("nonexistent_binding")
            .dispatch(req, env, ctx)
            .await
            .expect("cf response");

        assert_eq!(
            response.status_code(),
            StatusCode::SERVICE_UNAVAILABLE.as_u16()
        );
        let bytes = response.bytes().await.expect("default config error body");
        let payload: serde_json::Value = serde_json::from_slice(&bytes).expect("JSON error");
        assert_eq!(
            payload,
            serde_json::json!({
                "error": {
                    "kind": "service_unavailable",
                    "message": "config store is unavailable",
                    "status": 503_u16
                }
            })
        );
    }

    #[wasm_bindgen_test]
    async fn service_without_config_keeps_registry_absent() {
        let app = build_test_app();
        let req = cf_request(CfMethod::Get, "/has-config", None);
        let (env, ctx, _timers) = test_env_ctx();

        let mut response = CloudflareService::new(&app)
            .dispatch(req, env, ctx)
            .await
            .expect("cf response");

        assert_eq!(response.status_code(), StatusCode::OK.as_u16());
        let body = response.text().await.expect("text");
        assert_eq!(body, "no");
    }

    #[wasm_bindgen_test]
    async fn outbound_clock_controls_preflight_elapsed_and_backwards_failure() {
        use std::collections::VecDeque;
        use std::sync::Mutex;

        fn scripted_clock(script: Vec<MonotonicInstant>) -> MonotonicClock {
            let observations = Arc::new(Mutex::new(VecDeque::from(script)));
            MonotonicClock::new(move || {
                let mut samples = observations.lock().expect("clock observations");
                let now = *samples.front().expect("clock observation");
                if samples.len() > 1 {
                    samples.pop_front();
                }
                now
            })
        }

        let start = MonotonicInstant::now();
        let completed = start
            .checked_add(Duration::from_millis(9))
            .expect("completed instant");
        let forward_client = HttpClient::with_client(CloudflareOutboundClient::with_time(
            preflight_time(scripted_clock(vec![start, completed])),
        ));
        let forward_request = OutboundRequest::get("https://example.com/")
            .expect("request")
            .stream_response();
        let observation_cutoff = Deadline::at_instant(
            start
                .checked_add(Duration::from_secs(1))
                .expect("cutoff instant"),
        );
        let forward_results = forward_client
            .start_batch_until(vec![forward_request], observation_cutoff)
            .collect()
            .await
            .expect("valid batch driver");
        assert_eq!(
            forward_results.termination(),
            edgezero_core::OutboundBatchTermination::Completed
        );
        assert_eq!(forward_results.slots().len(), 1);
        let forward_result = resolved_slot(
            forward_results
                .slots()
                .first()
                .expect("forward result slot"),
        );
        assert_eq!(forward_result.elapsed, Duration::from_millis(9));
        assert!(matches!(
            forward_result.outcome,
            Err(EdgeError::Internal { .. })
        ));

        let earlier = start
            .checked_sub(Duration::from_millis(1))
            .expect("earlier instant");
        let backwards_client = HttpClient::with_client(CloudflareOutboundClient::with_time(
            preflight_time(scripted_clock(vec![start, earlier])),
        ));
        let backwards_request = OutboundRequest::get("https://example.com/")
            .expect("request")
            .stream_response();
        let backwards_results = backwards_client
            .start_batch_until(vec![backwards_request], observation_cutoff)
            .collect()
            .await
            .expect("valid batch driver");
        assert_eq!(
            backwards_results.termination(),
            edgezero_core::OutboundBatchTermination::Completed
        );
        assert_eq!(backwards_results.slots().len(), 1);
        let backwards_result = resolved_slot(
            backwards_results
                .slots()
                .first()
                .expect("backwards result slot"),
        );
        assert_eq!(backwards_result.elapsed, Duration::ZERO);
        assert!(matches!(
            backwards_result.outcome,
            Err(EdgeError::Internal { .. })
        ));
    }

    #[wasm_bindgen_test]
    async fn expired_observation_cutoff_leaves_slot_unresolved() {
        let now = MonotonicInstant::now();
        let client = HttpClient::with_client(CloudflareOutboundClient::with_time(preflight_time(
            MonotonicClock::new(move || now),
        )));
        let request = OutboundRequest::get("https://example.com/").expect("request");

        let results = client
            .start_batch_until(vec![request], Deadline::at_instant(now))
            .collect()
            .await
            .expect("valid batch driver");

        assert_eq!(
            results.termination(),
            edgezero_core::OutboundBatchTermination::Cutoff
        );
        assert!(matches!(
            results.slots().first(),
            Some(OutboundCollectedSlot::Unresolved)
        ));
    }

    #[wasm_bindgen_test]
    async fn batch_preserves_three_preflight_slots_in_input_order() {
        let now = MonotonicInstant::now();
        let client = HttpClient::with_client(CloudflareOutboundClient::with_time(preflight_time(
            MonotonicClock::new(move || now),
        )));
        let streamed_upload = OutboundRequest::post("https://example.com/upload")
            .expect("upload request")
            .body(Body::stream(stream::iter([Bytes::from_static(b"body")])));
        let streamed_response = OutboundRequest::get("https://example.com/stream")
            .expect("stream request")
            .stream_response();
        let method_error = OutboundRequest::get("https://example.com/get")
            .expect("GET request")
            .body(Body::stream(stream::iter([Bytes::new()])));

        let results = client
            .start_batch_until(
                vec![streamed_upload, streamed_response, method_error],
                Deadline::at_instant(
                    now.checked_add(Duration::from_secs(1))
                        .expect("cutoff instant"),
                ),
            )
            .collect()
            .await
            .expect("valid batch driver");
        assert_eq!(
            results.termination(),
            edgezero_core::OutboundBatchTermination::Completed
        );
        let messages: Vec<_> = results
            .slots()
            .iter()
            .map(|slot| match &resolved_slot(slot).outcome {
                Err(EdgeError::Internal { source, .. }) => Some(source.to_string()),
                _ => None,
            })
            .collect();

        assert_eq!(
            messages,
            [
                Some(
                    "outbound batches require buffered request bodies; use send for a streamed upload"
                        .to_owned()
                ),
                Some(
                    "outbound batches require buffered responses; use send for a streamed response"
                        .to_owned()
                ),
                Some("outbound batches require buffered request bodies".to_owned()),
            ]
        );
        assert!(results.slots().iter().all(|slot| {
            matches!(slot, OutboundCollectedSlot::Resolved(result) if result.elapsed == Duration::ZERO)
        }));
    }

    #[wasm_bindgen_test]
    async fn standard_service_installs_the_application_outbound_clock() {
        async fn elapsed(ctx: RequestContext) -> Result<Response, EdgeError> {
            let client = ctx
                .http_client()
                .ok_or_else(|| EdgeError::internal(anyhow::anyhow!("missing HTTP client")))?;
            let request =
                OutboundRequest::get("https://example.com/")?.body(Body::from("invalid GET body"));
            let results = client
                .send_all_until(vec![request], Deadline::after(Duration::from_secs(1)))
                .await
                .map_err(|failure| failure.into_parts().0)?;
            let observed_slot = results
                .slots()
                .first()
                .ok_or_else(|| EdgeError::internal(anyhow::anyhow!("missing outbound result")))?;
            let OutboundCollectedSlot::Resolved(result) = observed_slot else {
                return Err(EdgeError::internal(anyhow::anyhow!(
                    "unresolved outbound result"
                )));
            };
            if !matches!(&result.outcome, Err(EdgeError::Internal { .. })) {
                return Err(EdgeError::internal(anyhow::anyhow!(
                    "clock probe did not fail during batch preflight"
                )));
            }
            response_builder()
                .status(StatusCode::NO_CONTENT)
                .header(
                    "x-edgezero-elapsed-ms",
                    result.elapsed.as_millis().to_string(),
                )
                .body(Body::empty())
                .map_err(EdgeError::internal)
        }

        let start = MonotonicInstant::now();
        let completed = start
            .checked_add(Duration::from_millis(7))
            .expect("completed instant");
        let observations = Arc::new(AtomicUsize::new(0));
        let clock_observations = Arc::clone(&observations);
        let mut app = App::new(RouterService::builder().get("/clock", elapsed).build());
        app.set_monotonic_clock(MonotonicClock::new(move || {
            if clock_observations.fetch_add(1, Ordering::SeqCst) < 2 {
                start
            } else {
                completed
            }
        }));
        let req = cf_request(CfMethod::Get, "/clock", None);
        let (env, ctx, _timers) = test_env_ctx();

        let response = CloudflareService::new(&app)
            .dispatch(req, env, ctx)
            .await
            .expect("Cloudflare response");

        assert_eq!(response.status_code(), StatusCode::NO_CONTENT.as_u16());
        assert_eq!(
            response
                .headers()
                .get("x-edgezero-elapsed-ms")
                .expect("elapsed header"),
            Some("7".to_owned())
        );
        assert!(observations.load(Ordering::SeqCst) >= 3);
    }

    #[cfg(feature = "test-utils")]
    #[wasm_bindgen_test]
    async fn deferred_upload_and_response_paths_retain_the_injected_clock() {
        assert!(deferred_clock_paths_hold_for_test().await);
    }

    #[cfg(feature = "test-utils")]
    #[wasm_bindgen_test]
    async fn response_abort_lifecycle_is_enforced() {
        assert!(response_abort_lifecycle_holds_for_test().await);
    }

    #[cfg(feature = "test-utils")]
    mod ingress_contract {
        use edgezero_core::response_egress_framing::ResponseEgressFramingMode;
        use std::future::Future as _;
        use std::io;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::Poll;
        use std::time::Duration;

        use edgezero_adapter_cloudflare::request::{
            dispatch_ingress_source_error_for_test, dispatch_ingress_stream_for_test,
            dispatch_ingress_with_for_test,
        };
        use edgezero_core::http::{HeaderMap, HeaderValue};
        use edgezero_core::ingress::{
            AdmissionDecision, BufferedIngressResponse, IngressGrant, IngressHeadLimits,
        };
        use edgezero_core::middleware::{Middleware, Next};
        use edgezero_core::response_egress::{
            DEFAULT_RESPONSE_WRITE_BUDGET, DetachedResponseEgressDecision,
            ResponseEgressCompletion, ResponseEgressEnvelope, ResponseEgressObserver,
            ResponseEgressOutcome, ResponseEgressReport,
        };
        use edgezero_core::router::{RouteMetadata, RouteResolution};
        use futures::future::poll_fn as poll_future;
        use futures::stream::poll_fn;
        use worker::{Delay, Response as CfResponse};

        use super::*;

        #[wasm_bindgen_test]
        async fn admission_abort() {
            let source_calls = Arc::new(AtomicUsize::new(0));
            let observed_source_calls = Arc::clone(&source_calls);
            let delivery_calls = Arc::new(AtomicUsize::new(0));
            let observed_delivery_calls = Arc::clone(&delivery_calls);
            let mut app = App::new(RouterService::builder().build());
            app.set_ingress_admission_policy(|_| AdmissionDecision::Abort);

            let error = dispatch_ingress_with_for_test(
                &app,
                Method::POST,
                "/missing".parse().expect("URI"),
                move || {
                    observed_source_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(stream::empty::<Result<Bytes, io::Error>>())
                },
                move |_response| {
                    observed_delivery_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            )
            .await
            .expect_err("abort must return a platform error");

            assert!(error.to_string().contains("ingress admission aborted"));
            assert_eq!(source_calls.load(Ordering::SeqCst), 0);
            assert_eq!(delivery_calls.load(Ordering::SeqCst), 0);
        }

        struct DropSignal(Arc<AtomicUsize>);

        impl Drop for DropSignal {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        struct CountingMiddleware(Arc<AtomicUsize>);

        #[derive(Clone)]
        struct RecordingEgressObserver(Arc<Mutex<Vec<ResponseEgressReport>>>);

        impl ResponseEgressObserver for RecordingEgressObserver {
            fn complete(&self, report: &ResponseEgressReport) {
                self.0.lock().expect("reports lock").push(report.clone());
            }
        }

        #[async_trait::async_trait(?Send)]
        impl Middleware for CountingMiddleware {
            async fn handle(
                &self,
                ctx: RequestContext,
                next: Next<'_>,
            ) -> Result<Response, EdgeError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                next.run(ctx).await
            }
        }

        fn guarded_fallback_app() -> (App, Arc<AtomicUsize>, Arc<AtomicUsize>) {
            let handler_calls = Arc::new(AtomicUsize::new(0));
            let handler_counter = Arc::clone(&handler_calls);
            let middleware_calls = Arc::new(AtomicUsize::new(0));
            let router = RouterService::builder()
                .get("/known", move |_ctx: RequestContext| {
                    let request_handler_calls = Arc::clone(&handler_counter);
                    async move {
                        request_handler_calls.fetch_add(1, Ordering::SeqCst);
                        Ok::<_, EdgeError>("handler must not run")
                    }
                })
                .middleware(CountingMiddleware(Arc::clone(&middleware_calls)))
                .build();
            (App::new(router), handler_calls, middleware_calls)
        }

        fn fallback_app(
            max_body_bytes: usize,
            read_budget: Duration,
            grant_drops: &Arc<AtomicUsize>,
        ) -> (App, Arc<AtomicUsize>, Arc<AtomicUsize>, NumericTimeoutGuard) {
            let timers = NumericTimeoutGuard::install();
            let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
            let observed_grant_drops = Arc::clone(grant_drops);
            app.set_ingress_admission_policy(move |head| {
                assert!(matches!(
                    head.route_resolution(),
                    RouteResolution::MethodNotAllowed { .. } | RouteResolution::NotFound
                ));
                AdmissionDecision::ReadBodyBeforeFallback {
                    completion: ResponseEgressCompletion::empty(),
                    grant: IngressGrant::new(DropSignal(Arc::clone(&observed_grant_drops))),
                    max_body_bytes,
                    read_deadline: head.read_deadline_after(read_budget),
                    on_exceeded: terminal_response(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "overflow",
                        b"cloudflare overflow\0response",
                    ),
                    on_timeout: terminal_response(
                        StatusCode::GATEWAY_TIMEOUT,
                        "timeout",
                        b"cloudflare timeout response\n",
                    ),
                }
            });
            (app, handler_calls, middleware_calls, timers)
        }

        fn terminal_headers(marker: &'static str) -> HeaderMap {
            let mut headers = HeaderMap::new();
            headers.insert(
                "content-type",
                HeaderValue::from_static("application/octet-stream"),
            );
            headers.insert("x-ingress-terminal", HeaderValue::from_static(marker));
            headers
        }

        fn terminal_response(
            status: StatusCode,
            marker: &'static str,
            body: &'static [u8],
        ) -> BufferedIngressResponse {
            BufferedIngressResponse::new(status, terminal_headers(marker), Bytes::from_static(body))
        }

        fn internal_error_headers() -> HeaderMap {
            let mut headers = HeaderMap::new();
            headers.insert("content-length", HeaderValue::from_static("76"));
            headers.insert("content-type", HeaderValue::from_static("application/json"));
            headers
        }

        fn tracked_stream(
            chunks: Vec<Bytes>,
            grant_drops: &Arc<AtomicUsize>,
            source_drops: &Arc<AtomicUsize>,
            body_polls: &Arc<AtomicUsize>,
        ) -> impl futures::Stream<Item = Result<Bytes, io::Error>> + 'static {
            let observed_grant_drops = Arc::clone(grant_drops);
            let observed_body_polls = Arc::clone(body_polls);
            let source_drop = DropSignal(Arc::clone(source_drops));
            let mut pending_chunks = chunks.into_iter();
            poll_fn(move |_cx| {
                let _keep_source_alive = &source_drop;
                assert_eq!(observed_grant_drops.load(Ordering::SeqCst), 0);
                observed_body_polls.fetch_add(1, Ordering::SeqCst);
                Poll::Ready(pending_chunks.next().map(Ok))
            })
        }

        fn pending_stream(
            grant_drops: &Arc<AtomicUsize>,
            source_drops: &Arc<AtomicUsize>,
            body_polls: &Arc<AtomicUsize>,
        ) -> impl futures::Stream<Item = Result<Bytes, io::Error>> + 'static {
            let observed_grant_drops = Arc::clone(grant_drops);
            let observed_body_polls = Arc::clone(body_polls);
            let source_drop = DropSignal(Arc::clone(source_drops));
            poll_fn(move |_cx| {
                let _keep_source_alive = &source_drop;
                assert_eq!(observed_grant_drops.load(Ordering::SeqCst), 0);
                observed_body_polls.fetch_add(1, Ordering::SeqCst);
                Poll::Pending
            })
        }

        fn error_stream(
            grant_drops: &Arc<AtomicUsize>,
            source_drops: &Arc<AtomicUsize>,
            body_polls: &Arc<AtomicUsize>,
        ) -> impl futures::Stream<Item = Result<Bytes, io::Error>> + 'static {
            let observed_grant_drops = Arc::clone(grant_drops);
            let observed_body_polls = Arc::clone(body_polls);
            let source_drop = DropSignal(Arc::clone(source_drops));
            let mut emitted = false;
            poll_fn(move |_cx| {
                let _keep_source_alive = &source_drop;
                assert_eq!(observed_grant_drops.load(Ordering::SeqCst), 0);
                observed_body_polls.fetch_add(1, Ordering::SeqCst);
                if emitted {
                    Poll::Ready(None)
                } else {
                    emitted = true;
                    Poll::Ready(Some(Err(io::Error::other(
                        "cloudflare ingress source failure",
                    ))))
                }
            })
        }

        fn assert_no_route_dispatch(handler_calls: &AtomicUsize, middleware_calls: &AtomicUsize) {
            assert_eq!(handler_calls.load(Ordering::SeqCst), 0);
            assert_eq!(middleware_calls.load(Ordering::SeqCst), 0);
        }

        #[wasm_bindgen_test]
        async fn normalized_ingress_error_returns_typed_response_without_application_observation() {
            let reports = Arc::new(Mutex::new(Vec::new()));
            let factory_calls = Arc::new(AtomicUsize::new(0));
            let completion_calls = Arc::new(AtomicUsize::new(0));
            let mut app = App::new(RouterService::builder().build());
            app.set_ingress_head_limits(
                IngressHeadLimits::default()
                    .with_max_request_target_bytes(4)
                    .expect("target limit"),
            );
            app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
            let observed_factory_calls = Arc::clone(&factory_calls);
            let observed_completion_calls = Arc::clone(&completion_calls);
            app.set_detached_response_egress_decision_factory(move |head| {
                observed_factory_calls.fetch_add(1, Ordering::SeqCst);
                let terminal_calls = Arc::clone(&observed_completion_calls);
                DetachedResponseEgressDecision::Send {
                    completion: ResponseEgressCompletion::new(move |_report| {
                        terminal_calls.fetch_add(1, Ordering::SeqCst);
                    }),
                    deadline: head.write_deadline_after(DEFAULT_RESPONSE_WRITE_BUDGET),
                }
            });

            let egress = dispatch_ingress_stream_for_test(
                &app,
                Method::GET,
                "/too-long".parse().expect("URI"),
                stream::empty::<Result<Bytes, io::Error>>(),
            )
            .await
            .expect("typed response");
            let response = capture_response(egress);

            assert_eq!(response.status(), StatusCode::URI_TOO_LONG);
            assert!(reports.lock().expect("reports lock").is_empty());
            assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
            assert_eq!(completion_calls.load(Ordering::SeqCst), 1);
        }

        #[wasm_bindgen_test]
        async fn normalized_ingress_error_decision_abort_uses_provider_error() {
            let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
            app.set_ingress_head_limits(
                IngressHeadLimits::default()
                    .with_max_request_target_bytes(4)
                    .expect("target limit"),
            );
            let reports = Arc::new(Mutex::new(Vec::new()));
            app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
            let factory_calls = Arc::new(AtomicUsize::new(0));
            let observed_factory_calls = Arc::clone(&factory_calls);
            app.set_detached_response_egress_decision_factory(move |_head| {
                observed_factory_calls.fetch_add(1, Ordering::SeqCst);
                DetachedResponseEgressDecision::Abort
            });
            let source_calls = Arc::new(AtomicUsize::new(0));
            let observed_source_calls = Arc::clone(&source_calls);
            let delivery_calls = Arc::new(AtomicUsize::new(0));
            let observed_delivery_calls = Arc::clone(&delivery_calls);

            let error = dispatch_ingress_with_for_test(
                &app,
                Method::GET,
                "/too-long".parse().expect("URI"),
                move || {
                    observed_source_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(stream::empty::<Result<Bytes, io::Error>>())
                },
                move |_egress| {
                    observed_delivery_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            )
            .await
            .expect_err("detached abort must return a platform error");

            assert!(error.to_string().contains("ingress admission aborted"));
            assert_eq!(source_calls.load(Ordering::SeqCst), 0);
            assert_eq!(delivery_calls.load(Ordering::SeqCst), 0);
            assert_no_route_dispatch(&handler_calls, &middleware_calls);
            assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
            assert!(reports.lock().expect("reports lock").is_empty());
        }

        #[wasm_bindgen_test]
        async fn admission_policy_error_decision_send_uses_detached_completion() {
            let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
            let decision_completion_calls = Arc::new(AtomicUsize::new(0));
            let decision_resource_drops = Arc::new(AtomicUsize::new(0));
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let observed_decision_completion_calls = Arc::clone(&decision_completion_calls);
            let observed_decision_resource_drops = Arc::clone(&decision_resource_drops);
            let observed_grant_drops = Arc::clone(&grant_drops);
            app.set_ingress_admission_policy(move |head| {
                assert!(matches!(
                    head.route_resolution(),
                    RouteResolution::Matched(_)
                ));
                let decision_resource = DropSignal(Arc::clone(&observed_decision_resource_drops));
                let terminal_calls = Arc::clone(&observed_decision_completion_calls);
                AdmissionDecision::ReadBodyBeforeFallback {
                    completion: ResponseEgressCompletion::new(move |_report| {
                        let _resource = decision_resource;
                        terminal_calls.fetch_add(1, Ordering::SeqCst);
                    }),
                    grant: IngressGrant::new(DropSignal(Arc::clone(&observed_grant_drops))),
                    max_body_bytes: 1,
                    read_deadline: head.read_deadline_after(Duration::from_secs(1)),
                    on_exceeded: BufferedIngressResponse::text(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "too large",
                    ),
                    on_timeout: BufferedIngressResponse::text(
                        StatusCode::REQUEST_TIMEOUT,
                        "timeout",
                    ),
                }
            });
            let reports = Arc::new(Mutex::new(Vec::new()));
            app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
            let factory_calls = Arc::new(AtomicUsize::new(0));
            let completion_calls = Arc::new(AtomicUsize::new(0));
            let observed_factory_calls = Arc::clone(&factory_calls);
            let observed_completion_calls = Arc::clone(&completion_calls);
            app.set_detached_response_egress_decision_factory(move |head| {
                observed_factory_calls.fetch_add(1, Ordering::SeqCst);
                let terminal_calls = Arc::clone(&observed_completion_calls);
                DetachedResponseEgressDecision::Send {
                    completion: ResponseEgressCompletion::new(move |_report| {
                        terminal_calls.fetch_add(1, Ordering::SeqCst);
                    }),
                    deadline: head.write_deadline_after(DEFAULT_RESPONSE_WRITE_BUDGET),
                }
            });
            let source_calls = Arc::new(AtomicUsize::new(0));
            let observed_source_calls = Arc::clone(&source_calls);

            let response = dispatch_ingress_with_for_test(
                &app,
                Method::GET,
                "/known".parse().expect("URI"),
                move || {
                    observed_source_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(stream::empty::<Result<Bytes, io::Error>>())
                },
                |egress| Ok(capture_response(egress)),
            )
            .await
            .expect("typed policy error response");

            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(source_calls.load(Ordering::SeqCst), 0);
            assert_no_route_dispatch(&handler_calls, &middleware_calls);
            assert_eq!(decision_completion_calls.load(Ordering::SeqCst), 0);
            assert_eq!(decision_resource_drops.load(Ordering::SeqCst), 1);
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
            assert_eq!(completion_calls.load(Ordering::SeqCst), 1);
            assert!(reports.lock().expect("reports lock").is_empty());
        }

        #[wasm_bindgen_test]
        async fn admission_policy_error_decision_abort_uses_provider_error() {
            let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
            let decision_resource_drops = Arc::new(AtomicUsize::new(0));
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let observed_decision_resource_drops = Arc::clone(&decision_resource_drops);
            let observed_grant_drops = Arc::clone(&grant_drops);
            app.set_ingress_admission_policy(move |head| {
                AdmissionDecision::ReadBodyBeforeFallback {
                    completion: ResponseEgressCompletion::new({
                        let resource = DropSignal(Arc::clone(&observed_decision_resource_drops));
                        move |_report| drop(resource)
                    }),
                    grant: IngressGrant::new(DropSignal(Arc::clone(&observed_grant_drops))),
                    max_body_bytes: 1,
                    read_deadline: head.read_deadline_after(Duration::from_secs(1)),
                    on_exceeded: BufferedIngressResponse::text(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "too large",
                    ),
                    on_timeout: BufferedIngressResponse::text(
                        StatusCode::REQUEST_TIMEOUT,
                        "timeout",
                    ),
                }
            });
            let reports = Arc::new(Mutex::new(Vec::new()));
            app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));
            let factory_calls = Arc::new(AtomicUsize::new(0));
            let observed_factory_calls = Arc::clone(&factory_calls);
            app.set_detached_response_egress_decision_factory(move |_head| {
                observed_factory_calls.fetch_add(1, Ordering::SeqCst);
                DetachedResponseEgressDecision::Abort
            });
            let source_calls = Arc::new(AtomicUsize::new(0));
            let observed_source_calls = Arc::clone(&source_calls);
            let delivery_calls = Arc::new(AtomicUsize::new(0));
            let observed_delivery_calls = Arc::clone(&delivery_calls);

            let error = dispatch_ingress_with_for_test(
                &app,
                Method::GET,
                "/known".parse().expect("URI"),
                move || {
                    observed_source_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(stream::empty::<Result<Bytes, io::Error>>())
                },
                move |_egress| {
                    observed_delivery_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            )
            .await
            .expect_err("detached abort must return a platform error");

            assert!(error.to_string().contains("ingress admission aborted"));
            assert_eq!(source_calls.load(Ordering::SeqCst), 0);
            assert_eq!(delivery_calls.load(Ordering::SeqCst), 0);
            assert_no_route_dispatch(&handler_calls, &middleware_calls);
            assert_eq!(decision_resource_drops.load(Ordering::SeqCst), 1);
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
            assert!(reports.lock().expect("reports lock").is_empty());
        }

        #[wasm_bindgen_test]
        async fn post_admission_failure_uses_owned_error_egress() {
            let reports = Arc::new(Mutex::new(Vec::new()));
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let observed_grant_drops = Arc::clone(&grant_drops);
            let mut app = App::new(
                RouterService::builder()
                    .get("/owned", |_ctx: RequestContext| async move {
                        Ok::<_, EdgeError>("handler must not run")
                    })
                    .build(),
            );
            app.set_ingress_admission_policy(move |head| AdmissionDecision::Admit {
                completion: ResponseEgressCompletion::empty(),
                grant: IngressGrant::new(DropSignal(Arc::clone(&observed_grant_drops))),
                read_deadline: head.read_deadline_after(Duration::from_secs(1)),
            });
            app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&reports)));

            let egress = dispatch_ingress_source_error_for_test(
                &app,
                Method::GET,
                "/owned".parse().expect("URI"),
            )
            .await
            .expect("owned error egress");
            let response = capture_response(egress);

            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            let observed = reports.lock().expect("reports lock");
            assert_eq!(observed.len(), 1);
            let report = observed.first().expect("one report");
            assert_eq!(report.outcome, ResponseEgressOutcome::HostHandoff);
            assert_eq!(
                report.route.as_ref().map(RouteMetadata::pattern),
                Some("/owned")
            );
        }

        fn capture_response(envelope: ResponseEgressEnvelope) -> Response {
            let result = envelope.begin(ResponseEgressFramingMode::ExplicitBufferedLength);
            assert!(result.is_ok(), "test egress envelope must prepare");
            let Ok((prepared, _policy, mut attempt, clock)) = result else {
                return Response::new(Body::empty());
            };
            assert!(attempt.begin_writing());
            assert!(attempt.terminate(ResponseEgressOutcome::HostHandoff, clock.now()));
            prepared.into_response()
        }

        async fn assert_terminal_response(
            envelope: ResponseEgressEnvelope,
            status: StatusCode,
            expected_headers: HeaderMap,
            body: &[u8],
        ) {
            let response = capture_response(envelope);
            assert_eq!(response.status(), status);
            assert_eq!(response.headers(), &expected_headers);
            let bytes = response
                .into_body()
                .into_bytes_bounded(usize::MAX)
                .await
                .expect("captured body");
            assert_eq!(bytes.as_ref(), body);
        }

        async fn assert_worker_response(
            mut response: CfResponse,
            status: StatusCode,
            expected_headers: HeaderMap,
            body: &[u8],
        ) {
            assert_eq!(response.status_code(), status.as_u16());
            let mut actual_headers = response.headers().entries().collect::<Vec<_>>();
            actual_headers.sort_unstable();
            let mut expected_provider_headers = expected_headers
                .iter()
                .map(|(name, value)| {
                    (
                        name.as_str().to_owned(),
                        value.to_str().expect("UTF-8 test header").to_owned(),
                    )
                })
                .collect::<Vec<_>>();
            expected_provider_headers.sort_unstable();
            assert_eq!(actual_headers, expected_provider_headers);
            assert_eq!(response.bytes().await.expect("provider body"), body);
        }

        #[wasm_bindgen_test]
        async fn exact_cap_preserves_not_found_and_method_not_allowed() {
            for (path, expected_status) in [
                ("/missing", StatusCode::NOT_FOUND),
                ("/known", StatusCode::METHOD_NOT_ALLOWED),
            ] {
                let grant_drops = Arc::new(AtomicUsize::new(0));
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_polls = Arc::new(AtomicUsize::new(0));
                let (app, handler_calls, middleware_calls, _timers) =
                    fallback_app(4, Duration::from_secs(30), &grant_drops);
                let source = tracked_stream(
                    vec![Bytes::from_static(b"ab"), Bytes::from_static(b"cd")],
                    &grant_drops,
                    &source_drops,
                    &body_polls,
                );

                let envelope = dispatch_ingress_stream_for_test(
                    &app,
                    Method::POST,
                    path.parse().expect("URI"),
                    source,
                )
                .await
                .expect("response");
                let response = capture_response(envelope);

                assert_eq!(response.status(), expected_status);
                if expected_status == StatusCode::METHOD_NOT_ALLOWED {
                    assert_eq!(
                        response.headers().get("allow").expect("Allow header"),
                        "GET, HEAD"
                    );
                }
                assert_eq!(body_polls.load(Ordering::SeqCst), 3);
                assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[wasm_bindgen_test]
        async fn cap_plus_one_precedes_not_found_and_method_not_allowed() {
            for path in ["/missing", "/known"] {
                let grant_drops = Arc::new(AtomicUsize::new(0));
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_polls = Arc::new(AtomicUsize::new(0));
                let (app, handler_calls, middleware_calls, _timers) =
                    fallback_app(4, Duration::from_secs(30), &grant_drops);
                let source = tracked_stream(
                    vec![Bytes::from_static(b"abcd"), Bytes::from_static(b"e")],
                    &grant_drops,
                    &source_drops,
                    &body_polls,
                );

                let response = dispatch_ingress_stream_for_test(
                    &app,
                    Method::POST,
                    path.parse().expect("URI"),
                    source,
                )
                .await
                .expect("response");

                assert_terminal_response(
                    response,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    {
                        let mut headers = terminal_headers("overflow");
                        headers.insert("content-length", HeaderValue::from_static("28"));
                        headers
                    },
                    b"cloudflare overflow\0response",
                )
                .await;
                assert_eq!(body_polls.load(Ordering::SeqCst), 2);
                assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[wasm_bindgen_test]
        async fn standard_service_enforces_fallback_overflow() {
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let (app, handler_calls, middleware_calls, _fallback_timers) =
                fallback_app(4, Duration::from_secs(30), &grant_drops);
            let req = cf_request(CfMethod::Post, "/missing", Some(b"abcde"));
            let (env, ctx, _timers) = test_env_ctx();

            let response = CloudflareService::new(&app)
                .dispatch(req, env, ctx)
                .await
                .expect("Cloudflare response");

            assert_worker_response(
                response,
                StatusCode::UNPROCESSABLE_ENTITY,
                {
                    let mut headers = terminal_headers("overflow");
                    headers.insert("content-length", HeaderValue::from_static("28"));
                    headers
                },
                b"cloudflare overflow\0response",
            )
            .await;
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_no_route_dispatch(&handler_calls, &middleware_calls);
        }

        #[wasm_bindgen_test]
        async fn wasm_timer_timeout_preserves_application_response() {
            for path in ["/missing", "/known"] {
                let grant_drops = Arc::new(AtomicUsize::new(0));
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_polls = Arc::new(AtomicUsize::new(0));
                let (app, handler_calls, middleware_calls, _timers) =
                    fallback_app(4, Duration::from_millis(100), &grant_drops);
                let source = pending_stream(&grant_drops, &source_drops, &body_polls);

                let response = dispatch_ingress_stream_for_test(
                    &app,
                    Method::POST,
                    path.parse().expect("URI"),
                    source,
                )
                .await
                .expect("response");

                assert_terminal_response(
                    response,
                    StatusCode::GATEWAY_TIMEOUT,
                    {
                        let mut headers = terminal_headers("timeout");
                        headers.insert("content-length", HeaderValue::from_static("28"));
                        headers
                    },
                    b"cloudflare timeout response\n",
                )
                .await;
                assert!(body_polls.load(Ordering::SeqCst) > 0);
                assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[wasm_bindgen_test]
        async fn saturated_fallback_refuses_without_polling_body() {
            for path in ["/missing", "/known"] {
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_polls = Arc::new(AtomicUsize::new(0));
                let completion_calls = Arc::new(AtomicUsize::new(0));
                let observed_completion_calls = Arc::clone(&completion_calls);
                let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
                app.set_ingress_admission_policy(move |head| {
                    assert!(matches!(
                        head.route_resolution(),
                        RouteResolution::MethodNotAllowed { .. } | RouteResolution::NotFound
                    ));
                    AdmissionDecision::Refuse {
                        completion: {
                            let calls = Arc::clone(&observed_completion_calls);
                            ResponseEgressCompletion::new(move |_report| {
                                calls.fetch_add(1, Ordering::SeqCst);
                            })
                        },
                        response: response_builder()
                            .status(StatusCode::SERVICE_UNAVAILABLE)
                            .header("x-ingress-refusal", "saturated")
                            .body(Body::from("cloudflare unavailable\n"))
                            .expect("refusal response"),
                    }
                });
                let unobserved_grant = Arc::new(AtomicUsize::new(0));
                let source = pending_stream(&unobserved_grant, &source_drops, &body_polls);

                let response = dispatch_ingress_stream_for_test(
                    &app,
                    Method::POST,
                    path.parse().expect("URI"),
                    source,
                )
                .await
                .expect("response");

                assert_terminal_response(
                    response,
                    StatusCode::SERVICE_UNAVAILABLE,
                    {
                        let mut headers = HeaderMap::new();
                        headers.insert("x-ingress-refusal", HeaderValue::from_static("saturated"));
                        headers.insert("content-length", HeaderValue::from_static("23"));
                        headers
                    },
                    b"cloudflare unavailable\n",
                )
                .await;
                assert_eq!(body_polls.load(Ordering::SeqCst), 0);
                assert_eq!(unobserved_grant.load(Ordering::SeqCst), 0);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_eq!(completion_calls.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[wasm_bindgen_test]
        async fn source_error_uses_worker_response_boundary_and_releases_lifecycle() {
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let source_drops = Arc::new(AtomicUsize::new(0));
            let body_polls = Arc::new(AtomicUsize::new(0));
            let (app, handler_calls, middleware_calls, _timers) =
                fallback_app(4, Duration::from_secs(30), &grant_drops);
            let source = error_stream(&grant_drops, &source_drops, &body_polls);

            let response = dispatch_ingress_stream_for_test(
                &app,
                Method::POST,
                "/missing".parse().expect("URI"),
                source,
            )
            .await
            .expect("standard error response");

            assert_terminal_response(
                response,
                StatusCode::INTERNAL_SERVER_ERROR,
                internal_error_headers(),
                br#"{"error":{"kind":"internal","message":"internal server error","status":500}}"#,
            )
            .await;
            assert_eq!(body_polls.load(Ordering::SeqCst), 1);
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_eq!(source_drops.load(Ordering::SeqCst), 1);
            assert_no_route_dispatch(&handler_calls, &middleware_calls);
        }

        #[wasm_bindgen_test]
        async fn poll_then_drop_releases_pending_source_and_grant() {
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let source_drops = Arc::new(AtomicUsize::new(0));
            let body_polls = Arc::new(AtomicUsize::new(0));
            let (app, handler_calls, middleware_calls, _timers) =
                fallback_app(4, Duration::from_secs(30), &grant_drops);
            let source = pending_stream(&grant_drops, &source_drops, &body_polls);
            let mut dispatch = Box::pin(dispatch_ingress_stream_for_test(
                &app,
                Method::POST,
                "/missing".parse().expect("URI"),
                source,
            ));

            let first_poll = poll_future(|cx| Poll::Ready(dispatch.as_mut().poll(cx))).await;
            assert!(first_poll.is_pending());
            Delay::from(Duration::ZERO).await;
            let source_poll = poll_future(|cx| Poll::Ready(dispatch.as_mut().poll(cx))).await;
            assert!(source_poll.is_pending());
            assert!(body_polls.load(Ordering::SeqCst) > 0);
            assert_eq!(grant_drops.load(Ordering::SeqCst), 0);
            assert_eq!(source_drops.load(Ordering::SeqCst), 0);

            drop(dispatch);

            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_eq!(source_drops.load(Ordering::SeqCst), 1);
            assert_no_route_dispatch(&handler_calls, &middleware_calls);
        }
    }
}

#[cfg(test)]
mod native_tests {
    #[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
    mod enabled {
        use bytes::Bytes;
        use edgezero_adapter_cloudflare::outbound::{
            generic_fetch_failure_for_test, timeout_error_for_test, validate_batch_request_for_test,
        };
        use edgezero_core::body::Body;
        use edgezero_core::error::{BadGatewayReason, BudgetSource, EdgeError};
        use edgezero_core::http::HeaderValue;
        use edgezero_core::outbound::{OutboundCachePolicy, OutboundRequest};
        use futures_util::stream;
        use std::time::Duration;

        #[test]
        fn client_identity_rejects_incompatible_options_before_other_preflight() {
            let identity_request = || {
                OutboundRequest::get("https://example.com/mtls")
                    .unwrap()
                    .client_identity(edgezero_core::ClientIdentityName::new("mtls").unwrap())
                    .body(Body::from_stream(stream::pending()))
                    .timeout(Duration::ZERO)
            };
            for request in [
                identity_request()
                    .image_optimizer(edgezero_core::OutboundImageOptimizerOptions::new()),
                identity_request().cache_policy(
                    OutboundCachePolicy::PlatformDefaultWithSurrogateKey(HeaderValue::from_static(
                        "tag",
                    )),
                ),
            ] {
                let error =
                    validate_batch_request_for_test(&request).expect_err("unsupported combination");
                assert_eq!(
                    error.client_identity_error(),
                    Some(&edgezero_core::ClientIdentityError::Unsupported {
                        adapter: "cloudflare"
                    })
                );
            }
        }

        #[test]
        fn image_optimizer_rejection_precedes_other_preflight() {
            let request = OutboundRequest::get("https://example.com/image")
                .unwrap()
                .image_optimizer(edgezero_core::OutboundImageOptimizerOptions::new())
                .body(Body::from_stream(stream::pending()))
                .timeout(Duration::ZERO);
            let error = validate_batch_request_for_test(&request).expect_err("unsupported option");
            assert!(matches!(error, EdgeError::Internal { .. }));
            assert_eq!(error.status().as_u16(), 500);
            assert!(error.message().contains("image_optimizer"));
            assert!(error.message().contains("cloudflare"));
        }

        fn message(result: Result<(), EdgeError>) -> Option<String> {
            if let Err(EdgeError::Internal { source, .. }) = result {
                Some(source.to_string())
            } else {
                None
            }
        }

        #[test]
        fn buffered_upload_cap_has_typed_preflight_boundaries() {
            for len in [7_usize, 8, 9] {
                let request = OutboundRequest::post("https://example.com/upload")
                    .expect("request")
                    .body(vec![b'x'; len])
                    .max_request_body_bytes(8);
                let result = validate_batch_request_for_test(&request);
                if len > 8 {
                    let error = result.expect_err("overflow before dispatch");
                    assert_eq!(
                        error.request_body_overflow_origin(),
                        Some(edgezero_core::RequestBodyOverflowOrigin::OutboundUpload)
                    );
                } else {
                    result.expect("within cap");
                }
            }
        }

        #[test]
        fn batch_preflight_precedence_and_indices() {
            let streamed_upload = OutboundRequest::post("https://example.com/upload")
                .expect("request")
                .body(Body::stream(stream::iter([Bytes::from_static(b"body")])));
            let streamed_response = OutboundRequest::get("https://example.com/response")
                .expect("request")
                .stream_response();
            let get_stream = OutboundRequest::get("https://example.com/get")
                .expect("request")
                .body(Body::stream(stream::iter([Bytes::new()])));

            assert_eq!(
                [streamed_upload, streamed_response, get_stream]
                    .iter()
                    .map(|request| message(validate_batch_request_for_test(request)))
                    .collect::<Vec<_>>(),
                [
                    Some("outbound batches require buffered request bodies; use send for a streamed upload".to_owned()),
                    Some("outbound batches require buffered responses; use send for a streamed response".to_owned()),
                    Some("outbound batches require buffered request bodies".to_owned()),
                ]
            );
        }

        #[test]
        fn opaque_fetch_rejection_does_not_claim_connection_phase_evidence() {
            let error = generic_fetch_failure_for_test();
            assert!(matches!(
                error,
                EdgeError::BadGateway {
                    reason: BadGatewayReason::Unspecified,
                    ..
                }
            ));
        }

        #[test]
        fn worker_budget_timeouts_preserve_every_selected_source() {
            for selected in [
                BudgetSource::PerCallTimeout,
                BudgetSource::RequestDeadline,
                BudgetSource::Default,
            ] {
                assert!(matches!(
                    timeout_error_for_test(selected),
                    EdgeError::GatewayTimeout { cause, .. } if cause == selected
                ));
            }
        }
    }
}

#[cfg(test)]
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
mod timing_tests {
    #[wasm_bindgen_test::wasm_bindgen_test]
    fn request_timing_clock_handle_and_attachment_work_on_runtime() {
        super::request_timing_tests::clock_handle_and_attachment_work_on_runtime();
    }

    #[wasm_bindgen_test::wasm_bindgen_test]
    fn request_timing_clock_advances_in_browser_harness() {
        use worker::Date;

        let deadline = Date::now().as_millis().saturating_add(2_000_u64);
        super::request_timing_tests::clock_advances_on_local_runtime(|| {
            Date::now().as_millis() >= deadline
        });
    }
}

#[cfg(test)]
#[cfg(all(feature = "cloudflare", target_arch = "wasm32"))]
#[path = "../../edgezero-core/tests/support/request_timing.rs"]
mod request_timing_tests;
