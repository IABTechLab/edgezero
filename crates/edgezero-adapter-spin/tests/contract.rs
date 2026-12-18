#[cfg(all(feature = "spin", feature = "test-utils", target_arch = "wasm32"))]
#[path = "support/request.rs"]
mod request_support;

// Compile-time check: SpinKvStore and SpinSecretStore implement their
// respective core store traits.
#[cfg(all(feature = "spin", target_arch = "wasm32"))]
mod store_trait_compile_checks {
    use edgezero_adapter_spin::key_value_store::SpinKvStore;
    use edgezero_adapter_spin::secret_store::SpinSecretStore;
    use edgezero_core::key_value_store::KvStore;
    use edgezero_core::secret_store::SecretStore;

    fn assert_kv_impl<T>()
    where
        T: KvStore,
    {
    }
    fn assert_secret_impl<T>()
    where
        T: SecretStore,
    {
    }

    // Anonymous consts whose initializers are never called; the type bounds
    // are checked at type-check time.
    const _: fn() = assert_kv_impl::<SpinKvStore>;
    const _: fn() = assert_secret_impl::<SpinSecretStore>;
}

#[cfg(test)]
#[cfg(all(feature = "spin", target_arch = "wasm32"))]
#[cfg_attr(
    feature = "test-utils",
    expect(
        clippy::arbitrary_source_item_ordering,
        reason = "ingress contracts are grouped after the provider fixture tests"
    )
)]
mod tests {
    #[cfg(feature = "test-utils")]
    use crate::request_support::deadline_body_releases_source;
    use bytes::Bytes;
    use edgezero_adapter_spin::context::SpinRequestContext;
    use edgezero_core::app::App;
    #[cfg(feature = "test-utils")]
    use edgezero_core::app::Hooks;
    use edgezero_core::body::Body;
    use edgezero_core::config_store::{
        BoundedStoreRead, ConfigStore, ConfigStoreError, ConfigStoreHandle,
        finish_bounded_config_read,
    };
    use edgezero_core::context::RequestContext;
    use edgezero_core::error::EdgeError;
    use edgezero_core::geo::{GeoError, GeoOutcome, GeoProviderId, GeoStatus};
    use edgezero_core::http::{Response, StatusCode, request_builder, response_builder};
    use edgezero_core::key_value_store::{KvError, KvHandle, KvPage, KvStore};
    use edgezero_core::record_store::{
        Record, RecordBinding, RecordPage, RecordPartition, RecordWrite, RecordWriteOutcome,
    };
    use edgezero_core::router::RouterService;
    use edgezero_core::secret_store::{
        SecretError, SecretHandle, SecretStore, finish_bounded_secret_read,
    };
    use edgezero_core::store_registry::{
        BoundSecretStore, ConfigRegistry, ConfigStoreBinding, KvRegistry, SecretRegistry,
    };
    use edgezero_core::time::{Deadline, MonotonicClock};
    use futures::executor::block_on;
    use futures::stream;
    use std::sync::Arc;
    use std::time::Duration;

    /// Config store that returns a value only for the expected key.
    #[cfg(feature = "test-utils")]
    struct FailingConfiguration;

    #[cfg(feature = "test-utils")]
    #[expect(
        clippy::missing_trait_methods,
        reason = "test hook exercises only adapter startup failure"
    )]
    impl Hooks for FailingConfiguration {
        fn configure(_app: &mut App) -> Result<(), EdgeError> {
            Err(EdgeError::service_unavailable("configuration unavailable"))
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder().build())
        }
    }

    #[cfg(feature = "test-utils")]
    #[test]
    fn failing_configuration() {
        let Err(error) = App::build::<FailingConfiguration>(edgezero_adapter_spin::SPIN_PLATFORM)
        else {
            panic!("configuration must not produce an app");
        };
        assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error.message(), "configuration unavailable");
    }

    /// Config store that returns a value only for the expected key.
    struct FixedConfigStore {
        key: &'static str,
        value: &'static str,
    }

    #[async_trait::async_trait(?Send)]
    impl ConfigStore for FixedConfigStore {
        async fn get(
            &self,
            key: &str,
        ) -> Result<Option<edgezero_core::ConfigValue>, ConfigStoreError> {
            if key == self.key {
                Ok(Some(self.value.into()))
            } else {
                Ok(None)
            }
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

    /// KV store that returns a fixed value for one key; everything else is absent.
    struct FixedKvStore {
        key: &'static str,
        value: &'static [u8],
    }

    #[async_trait::async_trait(?Send)]
    impl KvStore for FixedKvStore {
        async fn delete(&self, _key: &str) -> Result<(), KvError> {
            Ok(())
        }
        async fn exists(&self, key: &str) -> Result<bool, KvError> {
            Ok(key == self.key)
        }
        async fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, KvError> {
            if key == self.key {
                Ok(Some(Bytes::from_static(self.value)))
            } else {
                Ok(None)
            }
        }
        async fn list_keys_page(
            &self,
            _prefix: &str,
            _cursor: Option<&str>,
            _limit: usize,
        ) -> Result<KvPage, KvError> {
            Ok(KvPage {
                keys: vec![self.key.to_owned()],
                cursor: None,
            })
        }
        async fn put_bytes(&self, _key: &str, _value: Bytes) -> Result<(), KvError> {
            Ok(())
        }
        async fn put_bytes_with_ttl(
            &self,
            _key: &str,
            _value: Bytes,
            _ttl: Duration,
        ) -> Result<(), KvError> {
            Ok(())
        }

        fn record_binding(&self) -> Option<RecordBinding> {
            None
        }

        async fn record_delete(
            &self,
            _key: &str,
            _partition: &RecordPartition,
        ) -> Result<(), KvError> {
            Err(KvError::Unsupported {
                operation: "record_delete".to_owned(),
            })
        }

        async fn record_exists_strong(
            &self,
            _key: &str,
            _partition: &RecordPartition,
        ) -> Result<bool, KvError> {
            Err(KvError::Unsupported {
                operation: "record_exists_strong".to_owned(),
            })
        }

        async fn record_insert(
            &self,
            _key: &str,
            _partition: &RecordPartition,
            _write: RecordWrite<'_>,
        ) -> Result<RecordWriteOutcome, KvError> {
            Err(KvError::Unsupported {
                operation: "record_insert".to_owned(),
            })
        }

        async fn record_list_partition(
            &self,
            _partition: &RecordPartition,
            _cursor: Option<&str>,
            _limit: usize,
        ) -> Result<RecordPage, KvError> {
            Err(KvError::Unsupported {
                operation: "record_list_partition".to_owned(),
            })
        }

        async fn record_lookup(
            &self,
            _key: &str,
            _partition: &RecordPartition,
        ) -> Result<Option<Record>, KvError> {
            Err(KvError::Unsupported {
                operation: "record_lookup".to_owned(),
            })
        }
    }

    /// Secret store that returns a fixed value for one (store, key) pair.
    struct FixedSecretStore {
        key: &'static str,
        value: &'static [u8],
    }

    #[async_trait::async_trait(?Send)]
    impl SecretStore for FixedSecretStore {
        async fn get_bytes(
            &self,
            _store_name: &str,
            key: &str,
        ) -> Result<Option<Bytes>, SecretError> {
            if key == self.key {
                Ok(Some(Bytes::from_static(self.value)))
            } else {
                Ok(None)
            }
        }

        async fn get_bytes_bounded(
            &self,
            store_name: &str,
            key: &str,
            clock: &MonotonicClock,
            deadline: Deadline,
            max_backend_bytes: u64,
            max_value_bytes: u64,
        ) -> Result<BoundedStoreRead<Bytes>, SecretError> {
            if deadline.is_expired_at(clock.now()) {
                return Err(SecretError::DeadlineExceeded);
            }
            finish_bounded_secret_read(
                self.get_bytes(store_name, key).await,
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

    fn build_test_app() -> App {
        async fn capture_uri(ctx: RequestContext) -> Result<Response, EdgeError> {
            assert_eq!(ctx.geo(), &GeoOutcome::NoSelection);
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
            // gone. The dispatch boundary synthesises a one-id
            // `ConfigRegistry` from the wired handle.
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

        async fn kv_value(ctx: RequestContext) -> Result<Response, EdgeError> {
            // Hard-cutoff: `ctx.kv_handle()` removed —
            // `kv_store_default()` returns a `BoundKvStore` (alias
            // for `KvHandle`) with the same `get_bytes` method.
            let value = if let Some(handle) = ctx.kv_store_default() {
                match handle.get_bytes("test-key").await {
                    Ok(Some(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                    Ok(None) => "missing".to_owned(),
                    Err(_) => "error".to_owned(),
                }
            } else {
                "no-handle".to_owned()
            };
            let response = response_builder()
                .status(StatusCode::OK)
                .body(Body::text(value))
                .expect("response");
            Ok(response)
        }

        async fn secret_value(ctx: RequestContext) -> Result<Response, EdgeError> {
            // Hard-cutoff: `ctx.secret_handle()` removed.
            // `secret_store_default()` returns a `BoundSecretStore`,
            // which bundles the platform store name with the handle —
            // so the lookup is `bound.get_bytes(key)` (single arg),
            // not `handle.get_bytes(store_name, key)` (two args).
            let value = if let Some(bound) = ctx.secret_store_default() {
                match bound.get_bytes("test-secret").await {
                    Ok(Some(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                    Ok(None) => "missing".to_owned(),
                    Err(_) => "error".to_owned(),
                }
            } else {
                "no-handle".to_owned()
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
            .get("/config", config_value)
            .get("/kv-value", kv_value)
            .get("/secret-value", secret_value)
            .build();

        let mut app = App::new(router);
        app.insert_state(forged_geo());
        app
    }

    #[test]
    fn context_default_is_empty() {
        let ctx = SpinRequestContext {
            client_addr: None,
            full_url: None,
        };
        assert!(ctx.client_addr.is_none(), "client_addr defaults to None");
        assert!(ctx.full_url.is_none(), "full_url defaults to None");
    }

    #[test]
    fn build_test_app_creates_valid_router() {
        // Smoke test: ensure the router builds without panicking and that
        // the test helpers are usable for future integration tests.
        let _app = build_test_app();
    }

    #[cfg(feature = "test-utils")]
    #[test]
    fn deadline_body_releases_source_when_timeout_is_emitted() {
        assert!(deadline_body_releases_source());
    }

    #[cfg(feature = "test-utils")]
    #[test]
    fn unbound_record_requirement_answers_a_server_error() {
        use edgezero_adapter_spin::outbound::test_support::dispatch_ingress_with;
        use edgezero_core::RecordKeyLayout;
        use edgezero_core::http::{Method, Uri};
        use std::io::Error as IoError;

        struct Layout;
        impl RecordKeyLayout for Layout {
            fn id(&self) -> &'static str {
                "spin.record-contract"
            }

            fn partition_prefix<'key>(&self, _key: &'key str) -> Result<&'key str, KvError> {
                Ok("group/")
            }

            fn validate(&self) -> Result<(), KvError> {
                Ok(())
            }

            fn validate_partition(&self, _prefix: &str) -> Result<(), KvError> {
                Ok(())
            }

            fn version(&self) -> u32 {
                1
            }
        }

        let mut app = build_test_app();
        app.require_record_store("identity", Layout).unwrap();
        // No record registry is wired, so every route answers 500 before routing.
        let mut envelope = block_on(dispatch_ingress_with(
            &app,
            Method::GET,
            Uri::from_static("/uri"),
            || Ok(stream::empty::<Result<Bytes, IoError>>()),
            Ok,
        ))
        .expect("response");
        assert_eq!(
            envelope.response_mut().status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[cfg(feature = "test-utils")]
    #[test]
    fn approved_config_diagnostics_stay_private_after_conversion() {
        use edgezero_adapter_spin::outbound::test_support::dispatch_ingress_with;
        use edgezero_core::config_diagnostics::contract_fixture::{self, CANARY, EXPLANATION};
        use edgezero_core::http::{Method, Uri};
        use std::io::Error as IoError;

        #[edgezero_core::action]
        async fn refused() -> Result<Response, EdgeError> {
            Err(contract_fixture::extraction_error()
                .await
                .expect("extraction failure"))
        }

        let error = block_on(contract_fixture::extraction_error()).expect("extraction failure");
        assert_eq!(error.validation_diagnostics().len(), 1);
        assert!(error.operator_message().contains(EXPLANATION));
        let app = App::new(RouterService::builder().get("/config", refused).build());
        let mut envelope = block_on(dispatch_ingress_with(
            &app,
            Method::GET,
            Uri::from_static("/config"),
            || Ok(stream::empty::<Result<Bytes, IoError>>()),
            Ok,
        ))
        .expect("response");
        let response = envelope.response_mut();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()["retry-after"], "60");
        let body = String::from_utf8_lossy(response.body().as_bytes().expect("buffered body"))
            .into_owned();
        assert!(body.contains("config_out_of_date"));
        for hidden in [CANARY, EXPLANATION, "implementation_unavailable"] {
            assert!(!body.contains(hidden));
        }
    }

    #[test]
    fn router_dispatches_get_and_returns_response() {
        let app = build_test_app();
        let request = request_builder()
            .method("GET")
            .uri("http://example.com/uri")
            .body(Body::empty())
            .expect("request");

        let response = block_on(app.router().oneshot(request)).expect("response");

        assert_eq!(response.status(), StatusCode::OK, "status OK");
        assert_eq!(
            response.body().as_bytes().expect("buffered body"),
            b"http://example.com/uri",
            "uri echoed"
        );
    }

    #[test]
    fn router_dispatches_post_with_body() {
        let app = build_test_app();
        let request = request_builder()
            .method("POST")
            .uri("http://example.com/mirror")
            .body(Body::from(b"echo-payload".to_vec()))
            .expect("request");

        let response = block_on(app.router().oneshot(request)).expect("response");

        assert_eq!(response.status(), StatusCode::OK, "status OK");
        assert_eq!(
            response.body().as_bytes().expect("buffered body"),
            b"echo-payload",
            "body echoed"
        );
    }

    #[test]
    fn router_dispatches_streaming_route() {
        let app = build_test_app();
        let request = request_builder()
            .method("GET")
            .uri("http://example.com/stream")
            .body(Body::empty())
            .expect("request");

        let response = block_on(app.router().oneshot(request)).expect("response");

        assert_eq!(response.status(), StatusCode::OK, "status OK");

        let (_, body) = response.into_parts();
        let mut stream = body.into_stream().expect("should be a stream");
        let collected = block_on(async {
            use futures::StreamExt as _;
            let mut out = Vec::new();
            while let Some(chunk) = stream.next().await {
                out.extend_from_slice(&chunk.expect("chunk"));
            }
            out
        });
        assert_eq!(collected, b"chunk-1chunk-2", "chunks concatenated");
    }

    #[test]
    fn config_store_reads_value_from_handler() {
        let app = build_test_app();
        let mut request = request_builder()
            .method("GET")
            .uri("http://example.com/config")
            .body(Body::empty())
            .expect("request");
        // Mirror the dispatch boundary: the runtime synthesises a one-id
        // `ConfigRegistry` keyed under `"default"` from the wired handle.
        // `RequestContext::config_store_default()` reads `ConfigRegistry`
        // only (hard-cutoff), so inserting a bare handle here would yield
        // `None` and the handler would return "missing".
        let handle = ConfigStoreHandle::new(Arc::new(FixedConfigStore {
            key: "greeting",
            value: "hello-spin",
        }));
        request.extensions_mut().insert(ConfigRegistry::single_id(
            "default".to_owned(),
            ConfigStoreBinding {
                handle,
                default_key: "default".to_owned(),
            },
        ));

        let response = block_on(app.router().oneshot(request)).expect("response");

        assert_eq!(response.status(), StatusCode::OK, "status OK");
        assert_eq!(
            response.body().as_bytes().expect("buffered body"),
            b"hello-spin",
            "config value passed through"
        );
    }

    #[test]
    fn kv_store_reads_value_from_handler() {
        let app = build_test_app();
        let mut request = request_builder()
            .method("GET")
            .uri("http://example.com/kv-value")
            .body(Body::empty())
            .expect("request");
        let handle = KvHandle::new(Arc::new(FixedKvStore {
            key: "test-key",
            value: b"kv-payload",
        }));
        request
            .extensions_mut()
            .insert(KvRegistry::single_id("default".to_owned(), handle));

        let response = block_on(app.router().oneshot(request)).expect("response");

        assert_eq!(response.status(), StatusCode::OK, "status OK");
        assert_eq!(
            response.body().as_bytes().expect("buffered body"),
            b"kv-payload",
            "kv value passed through"
        );
    }

    #[test]
    fn secret_store_reads_value_from_handler() {
        let app = build_test_app();
        let mut request = request_builder()
            .method("GET")
            .uri("http://example.com/secret-value")
            .body(Body::empty())
            .expect("request");
        // Secrets registry wraps the handle in a `BoundSecretStore` carrying
        // the platform store name — mirrors the dispatch-boundary synthesis.
        let handle = SecretHandle::new(Arc::new(FixedSecretStore {
            key: "test-secret",
            value: b"s3cr3t",
        }));
        request.extensions_mut().insert(SecretRegistry::single_id(
            "default".to_owned(),
            BoundSecretStore::new(handle, "default".to_owned()),
        ));

        let response = block_on(app.router().oneshot(request)).expect("response");

        assert_eq!(response.status(), StatusCode::OK, "status OK");
        assert_eq!(
            response.body().as_bytes().expect("buffered body"),
            b"s3cr3t",
            "secret value passed through"
        );
    }

    #[test]
    fn missing_store_handles_return_absent_values_in_handler() {
        let app = build_test_app();

        let config_req = request_builder()
            .method("GET")
            .uri("http://example.com/config")
            .body(Body::empty())
            .expect("request");
        assert_eq!(
            block_on(app.router().oneshot(config_req))
                .expect("response")
                .body()
                .as_bytes()
                .expect("buffered body"),
            b"missing",
            "no config store falls through to handler default"
        );

        let kv_req = request_builder()
            .method("GET")
            .uri("http://example.com/kv-value")
            .body(Body::empty())
            .expect("request");
        assert_eq!(
            block_on(app.router().oneshot(kv_req))
                .expect("response")
                .body()
                .as_bytes()
                .expect("buffered body"),
            b"no-handle",
            "no kv handle yields the no-handle marker"
        );

        let secret_req = request_builder()
            .method("GET")
            .uri("http://example.com/secret-value")
            .body(Body::empty())
            .expect("request");
        assert_eq!(
            block_on(app.router().oneshot(secret_req))
                .expect("response")
                .body()
                .as_bytes()
                .expect("buffered body"),
            b"no-handle",
            "no secret handle yields the no-handle marker"
        );
    }

    #[cfg(feature = "test-utils")]
    mod ingress_contract {
        use edgezero_core::response_egress_framing::ResponseEgressFramingMode;
        use std::collections::VecDeque;
        use std::future::{Future, pending, poll_fn as poll_future, ready};
        use std::io;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        use std::task::Poll;

        use crate::request_support::dispatch_ingress_source_error;
        use edgezero_adapter_spin::outbound::SpinOutboundClient;
        use edgezero_adapter_spin::outbound::test_support::{
            dispatch_ingress_stream, dispatch_ingress_stream_with_timer, dispatch_ingress_with,
            dispatch_request, dispatch_request_with_geo_stores,
        };
        use edgezero_core::http::{HeaderMap, HeaderValue, Method};
        use edgezero_core::ingress::{
            AdmissionDecision, BufferedIngressResponse, IngressGrant, IngressHeadLimits,
        };
        use edgezero_core::middleware::{Middleware, Next};
        use edgezero_core::outbound::{
            HttpClient, OutboundCollectedSlot, OutboundRequest, OutboundTime,
        };
        use edgezero_core::response_egress::{
            DEFAULT_RESPONSE_WRITE_BUDGET, DetachedResponseEgressDecision,
            ResponseEgressCompletion, ResponseEgressEnvelope, ResponseEgressObserver,
            ResponseEgressOutcome, ResponseEgressReport,
        };
        use edgezero_core::router::{RouteMetadata, RouteResolution};
        use edgezero_core::time::{Deadline, MonotonicClock, MonotonicInstant};
        use futures::FutureExt as _;
        use futures::stream::{empty, poll_fn};
        use spin_sdk::http::{FromRequest as _, IntoRequest as _, Request as SpinRequest};
        use spin_sdk::wasip3::wit_bindgen::block_on as sdk_block_on;

        use super::*;

        #[test]
        fn geo_managed_dispatch_ignores_forged_extensions() {
            let app = build_test_app();
            let response = block_on(dispatch_ingress_stream_with_timer(
                &app,
                Method::GET,
                "http://example.com/uri".parse().expect("URI"),
                empty::<Result<Bytes, io::Error>>(),
                |_remaining| pending::<()>(),
            ))
            .expect("Spin admitted dispatch");
            assert_eq!(captured_body(response).as_ref(), b"http://example.com/uri");
        }

        #[test]
        fn admission_abort() {
            let source_calls = Arc::new(AtomicUsize::new(0));
            let observed_source_calls = Arc::clone(&source_calls);
            let delivery_calls = Arc::new(AtomicUsize::new(0));
            let observed_delivery_calls = Arc::clone(&delivery_calls);
            let mut app = App::new(RouterService::builder().build());
            app.set_ingress_admission_policy(|_| AdmissionDecision::Abort);

            let error = block_on(dispatch_ingress_with(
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
            ))
            .expect_err("abort must return a platform error");

            assert!(error.to_string().contains("ingress admission aborted"));
            assert_eq!(source_calls.load(Ordering::SeqCst), 0);
            assert_eq!(delivery_calls.load(Ordering::SeqCst), 0);
        }

        struct DropSignal(Arc<AtomicUsize>);

        #[derive(Clone)]
        struct RecordingEgressObserver(Arc<Mutex<Vec<ResponseEgressReport>>>);

        impl ResponseEgressObserver for RecordingEgressObserver {
            fn complete(&self, report: &ResponseEgressReport) {
                self.0.lock().expect("reports lock").push(report.clone());
            }
        }

        impl Drop for DropSignal {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        fn preflight_time(clock: MonotonicClock) -> OutboundTime {
            OutboundTime::new(clock, |_, _| {
                panic!("preflight must not register an outbound timer")
            })
        }

        fn scripted_clock(script: Vec<MonotonicInstant>) -> MonotonicClock {
            let last = *script.last().expect("clock observations");
            let observations = Arc::new(Mutex::new(VecDeque::from(script)));
            MonotonicClock::new(move || {
                observations
                    .lock()
                    .expect("clock observations")
                    .pop_front()
                    .unwrap_or(last)
            })
        }

        fn resolved(slot: &OutboundCollectedSlot) -> &edgezero_core::OutboundSlotResult {
            let OutboundCollectedSlot::Resolved(result) = slot else {
                panic!("resolved outbound slot");
            };
            result
        }

        #[test]
        fn outbound_clock_controls_preflight_elapsed_and_backwards_failure() {
            let start = MonotonicInstant::now();
            let completed = start
                .checked_add(Duration::from_millis(9))
                .expect("completed instant");
            let forward_client = HttpClient::with_client(SpinOutboundClient::with_time(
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
            let forward_results = block_on(
                forward_client
                    .start_batch_until(vec![forward_request], observation_cutoff)
                    .collect(),
            )
            .expect("valid batch driver");
            assert_eq!(
                forward_results.termination(),
                edgezero_core::OutboundBatchTermination::Completed
            );
            assert_eq!(forward_results.slots().len(), 1);
            let forward_result = resolved(&forward_results.slots()[0]);
            assert_eq!(forward_result.elapsed, Duration::from_millis(9));
            assert!(matches!(
                forward_result.outcome,
                Err(EdgeError::Internal { .. })
            ));

            let earlier = start
                .checked_sub(Duration::from_millis(1))
                .expect("earlier instant");
            let backwards_client = HttpClient::with_client(SpinOutboundClient::with_time(
                preflight_time(scripted_clock(vec![start, earlier])),
            ));
            let backwards_request = OutboundRequest::get("https://example.com/")
                .expect("request")
                .stream_response();
            let backwards_results = block_on(
                backwards_client
                    .start_batch_until(vec![backwards_request], observation_cutoff)
                    .collect(),
            )
            .expect("valid batch driver");
            assert_eq!(
                backwards_results.termination(),
                edgezero_core::OutboundBatchTermination::Completed
            );
            assert_eq!(backwards_results.slots().len(), 1);
            let backwards_result = resolved(&backwards_results.slots()[0]);
            assert_eq!(backwards_result.elapsed, Duration::ZERO);
            assert!(matches!(
                backwards_result.outcome,
                Err(EdgeError::Internal { .. })
            ));
        }

        #[test]
        fn expired_observation_cutoff_leaves_slot_unresolved() {
            let now = MonotonicInstant::now();
            let client = HttpClient::with_client(SpinOutboundClient::with_time(preflight_time(
                MonotonicClock::new(move || now),
            )));
            let request = OutboundRequest::get("https://example.com/").expect("request");

            let results = block_on(
                client
                    .start_batch_until(vec![request], Deadline::at_instant(now))
                    .collect(),
            )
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

        #[test]
        fn batch_preserves_three_preflight_slots_in_input_order() {
            let now = MonotonicInstant::now();
            let client = HttpClient::with_client(SpinOutboundClient::with_time(preflight_time(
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

            let results = block_on(
                client
                    .start_batch_until(
                        vec![streamed_upload, streamed_response, method_error],
                        Deadline::at_instant(
                            now.checked_add(Duration::from_secs(1))
                                .expect("cutoff instant"),
                        ),
                    )
                    .collect(),
            )
            .expect("valid batch driver");
            assert_eq!(
                results.termination(),
                edgezero_core::OutboundBatchTermination::Completed
            );
            let messages: Vec<_> = results
                .slots()
                .iter()
                .map(|slot| match &resolved(slot).outcome {
                    Err(EdgeError::Internal { source, .. }) => source.to_string(),
                    other => panic!("expected preflight rejection, got {other:?}"),
                })
                .collect();

            assert_eq!(
                messages,
                [
                    "outbound batches require buffered request bodies; use send for a streamed upload",
                    "outbound batches require buffered responses; use send for a streamed response",
                    "outbound batches require buffered request bodies",
                ]
            );
            assert!(
                results
                    .slots()
                    .iter()
                    .all(|slot| resolved(slot).elapsed == Duration::ZERO)
            );
        }

        #[test]
        fn router_state_client_overrides_adapter_default() {
            for state in [true, false] {
                let start = MonotonicInstant::now();
                let calls = Arc::new(AtomicUsize::new(0));
                let observed = Arc::clone(&calls);
                let supplied = HttpClient::with_client(SpinOutboundClient::with_time(
                    preflight_time(MonotonicClock::new(move || {
                        observed.fetch_add(1, Ordering::SeqCst);
                        start
                    })),
                ))
                .with_proxy_marker(false);
                assert_eq!(calls.load(Ordering::SeqCst), 0);
                let router = RouterService::builder().get(
                    "/client",
                    move |ctx: RequestContext| async move {
                        let client = ctx.http_client().expect("selected HTTP client");
                        assert_eq!(client.proxy_marker_enabled(), !state);
                        let error = client
                            .send(
                                OutboundRequest::get("https://example.com/")?
                                    .body(Body::from("invalid GET body")),
                            )
                            .await
                            .expect_err("preflight rejection");
                        assert!(matches!(error, EdgeError::Internal { .. }));
                        assert_eq!(
                            error.message(),
                            "internal error: GET/HEAD request must not carry a body"
                        );
                        Ok::<_, EdgeError>("selected")
                    },
                );
                let configured = if state {
                    router.with_state(supplied)
                } else {
                    router
                };
                let app = App::new(configured.build());
                let response = block_on(dispatch_ingress_stream(
                    &app,
                    Method::GET,
                    "/client".parse().expect("URI"),
                    empty::<Result<Bytes, io::Error>>(),
                ))
                .expect("native dispatch");
                let captured = capture_response(response);
                assert_eq!(captured.status(), StatusCode::OK);
                assert_eq!(captured_response_body(captured).as_ref(), b"selected");
                assert_eq!(calls.load(Ordering::SeqCst) > 0, state);
            }
        }

        #[test]
        fn zero_connect_timeout_rejects_before_transport() {
            use edgezero_core::outbound::test_support::check_zero_connect_timeout_preflight;

            block_on(check_zero_connect_timeout_preflight(
                SpinOutboundClient::with_time,
            ))
            .expect("zero connect timeout conformance");
        }

        #[test]
        fn unsupported_optimizer_precedes_expiry_without_transport() {
            use edgezero_core::outbound::OutboundSendMode;
            use edgezero_core::outbound::test_support::check_unsupported_image_optimizer_preflight;

            block_on(check_unsupported_image_optimizer_preflight(
                SpinOutboundClient::with_time,
                "spin",
                &[
                    OutboundSendMode::Send,
                    OutboundSendMode::Follow,
                    OutboundSendMode::Begin,
                    OutboundSendMode::Batch,
                ],
            ))
            .expect("unsupported-mode conformance");
        }

        #[test]
        fn standard_dispatch_installs_the_application_outbound_clock() {
            async fn elapsed(ctx: RequestContext) -> Result<String, EdgeError> {
                let client = ctx
                    .http_client()
                    .ok_or_else(|| EdgeError::internal(anyhow::anyhow!("missing HTTP client")))?;
                let request = OutboundRequest::get("https://example.com/")?.stream_response();
                let results = client
                    .send_all_until(vec![request], Deadline::after(Duration::from_secs(1)))
                    .await
                    .map_err(|failure| failure.into_parts().0)?;
                let result = results.slots().first().map(resolved).ok_or_else(|| {
                    EdgeError::internal(anyhow::anyhow!("missing outbound result"))
                })?;
                Ok(result.elapsed.as_millis().to_string())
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
            let source = empty::<Result<Bytes, io::Error>>();

            let response = block_on(dispatch_ingress_stream(
                &app,
                Method::GET,
                "/clock".parse().expect("URI"),
                source,
            ))
            .expect("Spin response");

            let bytes = captured_body(response);
            assert_eq!(bytes.as_ref(), b"7");
            assert!(observations.load(Ordering::SeqCst) >= 3);
        }

        #[test]
        #[expect(
            clippy::too_many_lines,
            reason = "one real-index fixture traces admission, ClientInfo and Geo through managed dispatch"
        )]
        fn managed_kv_geo_strips_ip_and_token_before_callbacks() {
            use edgezero_adapter_spin::outbound::test_support::dispatch_request_with_geo_stores;
            use edgezero_core::app::StoreMetadata;
            use edgezero_core::client_info::{
                Capture, ClientAddress, ClientInfo, ClientIpSource, UnavailableReason,
            };
            use edgezero_core::env_config::EnvConfig;
            use edgezero_core::geo::kv::{Location, Range, Source, build, hex};
            use edgezero_core::store_registry::KvRegistry;
            use std::collections::BTreeMap;
            use std::net::Ipv4Addr;
            const VISITOR: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
            #[derive(Default)]
            struct Index(Mutex<BTreeMap<String, Bytes>>);
            #[async_trait::async_trait(?Send)]
            #[expect(
                clippy::missing_trait_methods,
                reason = "ordinary-only index fixture retains default record methods"
            )]
            impl KvStore for Index {
                async fn get_bytes(&self, key: &str) -> Result<Option<Bytes>, KvError> {
                    Ok(self.0.lock().unwrap().get(key).cloned())
                }
                async fn put_bytes(&self, key: &str, value: Bytes) -> Result<(), KvError> {
                    self.0.lock().unwrap().insert(key.to_owned(), value);
                    Ok(())
                }
                async fn delete(&self, _: &str) -> Result<(), KvError> {
                    panic!("no deletion")
                }
                async fn list_keys_page(
                    &self,
                    _: &str,
                    _: Option<&str>,
                    _: usize,
                ) -> Result<KvPage, KvError> {
                    panic!("no listing")
                }
                async fn put_bytes_with_ttl(
                    &self,
                    _: &str,
                    _: Bytes,
                    _: Duration,
                ) -> Result<(), KvError> {
                    panic!("no TTL")
                }
            }
            use edgezero_core::manifest::BakedManifest;
            #[edgezero_core::action]
            async fn observe(ctx: RequestContext) -> String {
                assert!(!ctx.headers().contains_key("x-edgezero-geo-token"));
                assert!(!ctx.headers().contains_key("x-edgezero-geo-ip"));
                // One admission feeds both facts, whether or not the lookup succeeds.
                let admitted = ClientInfo::new(
                    Capture::Unavailable(UnavailableReason::NotExposed),
                    Capture::Captured(ClientAddress::new(
                        VISITOR.into(),
                        ClientIpSource::AuthenticatedHeader,
                    )),
                    Capture::Unavailable(UnavailableReason::NotExposed),
                    Capture::Unavailable(UnavailableReason::NotExposed),
                );
                assert_eq!(ctx.client_info(), Some(&admitted));
                if matches!(ctx.geo(), GeoOutcome::Selected { status: GeoStatus::Located { location, .. }, .. } if location.country().as_str() == "US" && location.subdivision().unwrap().as_str() == "CA")
                {
                    "located".to_owned()
                } else if matches!(
                    ctx.geo(),
                    GeoOutcome::Selected {
                        status: GeoStatus::Error(GeoError::ProviderFailure),
                        ..
                    }
                ) {
                    "failed".to_owned()
                } else {
                    format!("unexpected {:?}", ctx.geo())
                }
            }
            sdk_block_on(async {
                let kv = KvHandle::new(Arc::new(Index::default()));
                let (receipt, _, _) = build(
                    &kv,
                    Source {
                        edition: "synthetic".into(),
                        files: vec![],
                    },
                    // Only the admitted visitor's address is located.
                    &[Range {
                        start: u128::from(u32::from(VISITOR)),
                        end: u128::from(u32::from(VISITOR)),
                        location: Location::new("US", "CA").unwrap(),
                    }],
                    &[],
                    1024,
                )
                .await
                .unwrap();
                let pin = format!(
                    "{}@{}",
                    receipt.manifest_key.split('/').nth(2).unwrap(),
                    hex(&receipt.manifest_hash)
                );
                let env = EnvConfig::from_vars([
                    ("EDGEZERO__ADAPTER__GEO__PROVIDER", "kv"),
                    ("EDGEZERO__ADAPTER__GEO__STORE_ID", "geo"),
                    ("EDGEZERO__ADAPTER__GEO__PIN", pin.as_str()),
                    ("EDGEZERO__ADAPTER__GEO__READER_IP", "authenticated-header"),
                    ("EDGEZERO__ADAPTER__GEO__CREDENTIAL_VARIABLE", "geo_token"),
                ]);
                let mut app = App::new(RouterService::builder().get("/geo", observe).build());
                app.set_ingress_admission_policy(|head| {
                    assert!(!head.headers().contains_key("x-edgezero-geo-token"));
                    assert!(!head.headers().contains_key("x-edgezero-geo-ip"));
                    AdmissionDecision::Admit {
                        completion: ResponseEgressCompletion::empty(),
                        grant: edgezero_core::IngressGrant::new(()),
                        read_deadline: head
                            .read_deadline_after(edgezero_core::DEFAULT_INBOUND_READ_BUDGET),
                    }
                });
                // Without a KV handle the lookup fails, but the admitted address stays captured.
                for (registry, expected) in [
                    (
                        Some(KvRegistry::single_id("geo".to_owned(), kv.clone())),
                        "located",
                    ),
                    (None, "failed"),
                ] {
                    let request = SpinRequest::builder()
                        .method("GET")
                        .uri("http://example.test/geo")
                        .header("content-length", "0")
                        .header("x-edgezero-geo-ip", VISITOR.to_string())
                        .header("x-edgezero-geo-token", "0123456789abcdef0123456789abcdef")
                        .body(http_body_util::Full::new(Bytes::new()))
                        .unwrap();
                    let incoming =
                        SpinRequest::from_request(request.into_request().unwrap()).unwrap();
                    let response = dispatch_request_with_geo_stores(
                        &app,
                        incoming,
                        Some(Bytes::from_static(b"0123456789abcdef0123456789abcdef")),
                        None,
                        registry,
                        Some((
                            BakedManifest::Absent,
                            &env,
                            StoreMetadata {
                                default: "geo",
                                ids: &["geo"],
                            },
                        )),
                        |_| pending::<()>(),
                    )
                    .await
                    .unwrap();
                    assert_eq!(captured_body(response).as_ref(), expected.as_bytes());
                }
            });
        }

        #[test]
        fn managed_client_info_reads_spin_client_addr_only_for_direct_ingress() {
            use edgezero_adapter_spin::outbound::test_support::dispatch_request_with_geo_stores;
            use edgezero_core::app::StoreMetadata;
            use edgezero_core::client_info::{
                Capture, ClientAddress, ClientInfo, ClientIpSource, PeerAddress, UnavailableReason,
            };
            use edgezero_core::env_config::EnvConfig;
            use edgezero_core::manifest::{BakedManifest, Manifest};
            let not_exposed = Capture::Unavailable(UnavailableReason::NotExposed);
            // Spin appends its own field last; the first is a client forgery.
            let socket = "198.51.100.4:5555".parse().unwrap();
            let direct = ClientInfo::new(
                Capture::Captured(PeerAddress::new(socket)),
                Capture::Captured(ClientAddress::new(socket.ip(), ClientIpSource::DirectPeer)),
                not_exposed.clone(),
                not_exposed.clone(),
            );
            sdk_block_on(async {
                let env = EnvConfig::default();
                // The helper resolves the client source from the manifest as managed dispatch does.
                let direct_ingress = Manifest::from_baked_json(
                    r#"{"adapters":{"spin":{"client_info":{"direct_ingress":true}}}}"#,
                );
                for (label, manifest, expected) in [
                    ("no source", None, ClientInfo::not_exposed()),
                    (
                        "absent manifest",
                        Some(BakedManifest::Absent),
                        ClientInfo::not_exposed(),
                    ),
                    ("direct ingress", Some(direct_ingress), direct.clone()),
                ] {
                    let seen = Arc::new(Mutex::new(None));
                    let recorder = Arc::clone(&seen);
                    let app = App::new(
                        RouterService::builder()
                            .get("/client", move |ctx: RequestContext| {
                                let slot = Arc::clone(&recorder);
                                async move {
                                    assert!(!ctx.headers().contains_key("x-edgezero-geo-ip"));
                                    assert_eq!(ctx.geo(), &GeoOutcome::NoSelection);
                                    *slot.lock().unwrap() = ctx.client_info().cloned();
                                    Ok::<_, EdgeError>("seen")
                                }
                            })
                            .build(),
                    );
                    let request = SpinRequest::builder()
                        .method("GET")
                        .uri("http://example.test/client")
                        .header("content-length", "0")
                        .header("spin-client-addr", "203.0.113.66:1")
                        .header("spin-client-addr", "198.51.100.4:5555")
                        .header("x-edgezero-geo-ip", "192.0.2.1")
                        .header("x-edgezero-geo-token", "0123456789abcdef0123456789abcdef")
                        .body(http_body_util::Full::new(Bytes::new()))
                        .unwrap();
                    let incoming =
                        SpinRequest::from_request(request.into_request().unwrap()).unwrap();
                    let response = dispatch_request_with_geo_stores(
                        &app,
                        incoming,
                        Some(Bytes::from_static(b"0123456789abcdef0123456789abcdef")),
                        None,
                        None,
                        manifest.map(|baked| {
                            (
                                baked,
                                &env,
                                StoreMetadata {
                                    default: "geo",
                                    ids: &["geo"],
                                },
                            )
                        }),
                        |_| pending::<()>(),
                    )
                    .await
                    .unwrap();
                    assert_eq!(captured_body(response).as_ref(), b"seen", "{label}");
                    assert_eq!(seen.lock().unwrap().as_ref(), Some(&expected), "{label}");
                }
            });
        }

        #[test]
        fn configured_geo_does_not_read_secrets_before_admission() {
            use edgezero_core::app::StoreMetadata;
            use edgezero_core::env_config::EnvConfig;
            use edgezero_core::manifest::BakedManifest;
            sdk_block_on(async {
                for abort in [false, true] {
                    let mut app = App::new(RouterService::builder().build());
                    let pin = format!("{}@{}", "a".repeat(64), "b".repeat(64));
                    let env = EnvConfig::from_vars([
                        ("EDGEZERO__ADAPTER__GEO__PROVIDER", "kv"),
                        ("EDGEZERO__ADAPTER__GEO__STORE_ID", "geo"),
                        ("EDGEZERO__ADAPTER__GEO__PIN", pin.as_str()),
                        ("EDGEZERO__ADAPTER__GEO__READER_IP", "authenticated-header"),
                        ("EDGEZERO__ADAPTER__GEO__CREDENTIAL_VARIABLE", "geo_token"),
                    ]);
                    app.set_ingress_admission_policy(move |head| {
                        assert!(!head.headers().contains_key("x-edgezero-geo-token"));
                        if abort {
                            AdmissionDecision::Abort
                        } else {
                            AdmissionDecision::Refuse {
                                completion: ResponseEgressCompletion::empty(),
                                response: response_builder()
                                    .status(StatusCode::SERVICE_UNAVAILABLE)
                                    .body(Body::empty())
                                    .expect("refusal"),
                            }
                        }
                    });
                    let secret = Bytes::from_static(b"0123456789abcdef0123456789abcdef");
                    let request = SpinRequest::builder()
                        .method("GET")
                        .uri("http://example.test/geo")
                        .header("content-length", "0")
                        .header("x-edgezero-geo-token", "0123456789abcdef0123456789abcdef")
                        .body(http_body_util::Full::new(Bytes::new()))
                        .expect("request");
                    let incoming =
                        SpinRequest::from_request(request.into_request().expect("WASI request"))
                            .expect("incoming request");
                    let reads = Arc::new(AtomicUsize::new(0));
                    let result = dispatch_request_with_geo_stores(
                        &app,
                        incoming,
                        Some(secret),
                        Some(Arc::clone(&reads)),
                        None,
                        Some((
                            BakedManifest::Absent,
                            &env,
                            StoreMetadata {
                                default: "geo",
                                ids: &["geo"],
                            },
                        )),
                        |_| pending::<()>(),
                    )
                    .await;
                    match (abort, result) {
                        (true, Err(_)) => {}
                        (false, Ok(response)) => assert_eq!(
                            capture_response(response).status(),
                            StatusCode::SERVICE_UNAVAILABLE
                        ),
                        _ => panic!("admission decision must precede geo lookup"),
                    }
                    assert_eq!(
                        reads.load(Ordering::SeqCst),
                        0,
                        "rejected admission must not fetch the credential"
                    );
                }
            });
        }

        #[test]
        fn private_geo_headers_count_toward_original_head_limits() {
            sdk_block_on(async {
                for header in ["x-edgezero-geo-token", "x-edgezero-geo-ip"] {
                    let mut app = App::new(RouterService::builder().build());
                    app.set_ingress_head_limits(
                        IngressHeadLimits::default()
                            .with_max_request_header_bytes(1024)
                            .unwrap(),
                    );
                    app.set_ingress_admission_policy(|_| {
                        panic!("oversized original head must be rejected before callbacks")
                    });
                    let request = SpinRequest::builder()
                        .method("GET")
                        .uri("http://example.test/geo")
                        .header("content-length", "0")
                        .header(header, "a".repeat(1500))
                        .body(http_body_util::Full::new(Bytes::new()))
                        .unwrap();
                    let incoming =
                        SpinRequest::from_request(request.into_request().unwrap()).unwrap();
                    let response = dispatch_request(&app, incoming).await.unwrap();
                    assert_eq!(
                        capture_response(response).status(),
                        StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE
                    );
                }
            });
        }

        #[test]
        fn standard_native_request_refuses_before_body_read() {
            sdk_block_on(async {
                let (mut app, handler_calls, middleware_calls) = guarded_fallback_app();
                app.set_ingress_admission_policy(|head| {
                    assert!(matches!(head.route_resolution(), RouteResolution::NotFound));
                    AdmissionDecision::Refuse {
                        completion: ResponseEgressCompletion::empty(),
                        response: response_builder()
                            .status(StatusCode::SERVICE_UNAVAILABLE)
                            .header("x-ingress-refusal", "saturated")
                            .body(Body::from("spin unavailable\n"))
                            .expect("refusal response"),
                    }
                });
                let outgoing_request = SpinRequest::builder()
                    .method("POST")
                    .uri("http://example.test/missing")
                    .body(http_body_util::Full::new(Bytes::from_static(b"abcde")))
                    .expect("outgoing-compatible request");
                let wasi_request = outgoing_request.into_request().expect("WASI request");
                let incoming_request =
                    SpinRequest::from_request(wasi_request).expect("incoming Spin request");

                let response = dispatch_request(&app, incoming_request)
                    .await
                    .expect("Spin response");

                let mut expected_headers = HeaderMap::new();
                expected_headers.insert("x-ingress-refusal", HeaderValue::from_static("saturated"));
                assert_terminal_response(
                    response,
                    StatusCode::SERVICE_UNAVAILABLE,
                    &expected_headers,
                    b"spin unavailable\n",
                );
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            });
        }

        #[test]
        fn native_request_after_response_registration_reports_spin_capability_error() {
            sdk_block_on(async {
                let polls = Arc::new(AtomicUsize::new(0));
                let drops = Arc::new(AtomicUsize::new(0));
                let handler_polls = Arc::clone(&polls);
                let handler_drops = Arc::clone(&drops);
                let router = RouterService::builder()
                    .get("/task", move |ctx: RequestContext| {
                        let task_polls = Arc::clone(&handler_polls);
                        let probe = DropSignal(Arc::clone(&handler_drops));
                        async move {
                            let error = ctx
                                .after_response(Duration::from_secs(1), async move {
                                    let _probe = probe;
                                    task_polls.fetch_add(1, Ordering::SeqCst);
                                })
                                .expect_err("Spin must reject after-response tasks");
                            Ok::<_, EdgeError>(format!(
                                "{} {}",
                                error.status().as_u16(),
                                error.message()
                            ))
                        }
                    })
                    .get("/control", |_ctx: RequestContext| async {
                        Ok::<_, EdgeError>("control")
                    })
                    .build();
                let app = App::new(router);

                for (path, expected) in [
                    (
                        "/task",
                        format!("501 {}", edgezero_adapter_spin::AFTER_RESPONSE_UNSUPPORTED),
                    ),
                    ("/control", "control".to_owned()),
                ] {
                    let outgoing_request = SpinRequest::builder()
                        .method("GET")
                        .uri(format!("http://example.test{path}"))
                        .body(http_body_util::Empty::<Bytes>::new())
                        .expect("outgoing-compatible request");
                    let wasi_request = outgoing_request.into_request().expect("WASI request");
                    let incoming_request =
                        SpinRequest::from_request(wasi_request).expect("incoming Spin request");

                    let mut response = dispatch_request(&app, incoming_request)
                        .await
                        .expect("Spin response");

                    assert_eq!(response.response_mut().status(), StatusCode::OK);
                    assert_eq!(captured_body(response).as_ref(), expected.as_bytes());
                }
                assert_eq!(polls.load(Ordering::SeqCst), 0, "task must never be polled");
                assert_eq!(drops.load(Ordering::SeqCst), 1, "task must be dropped");
            });
        }

        struct CountingMiddleware(Arc<AtomicUsize>);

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
        ) -> (App, Arc<AtomicUsize>, Arc<AtomicUsize>) {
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
                        b"spin overflow\0response",
                    ),
                    on_timeout: terminal_response(
                        StatusCode::GATEWAY_TIMEOUT,
                        "timeout",
                        b"spin timeout response\n",
                    ),
                }
            });
            (app, handler_calls, middleware_calls)
        }

        fn matched_body_app(
            read_budget: Duration,
            grant_drops: &Arc<AtomicUsize>,
        ) -> (App, Arc<AtomicUsize>, Arc<AtomicUsize>) {
            let handler_calls = Arc::new(AtomicUsize::new(0));
            let handler_counter = Arc::clone(&handler_calls);
            let middleware_calls = Arc::new(AtomicUsize::new(0));
            let router = RouterService::builder()
                .post("/body", move |ctx: RequestContext| {
                    let request_handler_calls = Arc::clone(&handler_counter);
                    async move {
                        request_handler_calls.fetch_add(1, Ordering::SeqCst);
                        let _bytes = ctx.body_bytes(4).await?;
                        Ok::<_, EdgeError>("body read completed unexpectedly")
                    }
                })
                .middleware(CountingMiddleware(Arc::clone(&middleware_calls)))
                .build();
            let mut app = App::new(router);
            let observed_grant_drops = Arc::clone(grant_drops);
            app.set_ingress_admission_policy(move |head| {
                assert!(matches!(
                    head.route_resolution(),
                    RouteResolution::Matched(metadata) if metadata.pattern() == "/body"
                ));
                AdmissionDecision::Admit {
                    completion: ResponseEgressCompletion::empty(),
                    grant: IngressGrant::new(DropSignal(Arc::clone(&observed_grant_drops))),
                    read_deadline: head.read_deadline_after(read_budget),
                }
            });
            (app, handler_calls, middleware_calls)
        }

        fn deadline_timer() -> impl Future<Output = ()> {
            let mut first_poll = true;
            poll_future(move |cx| {
                if first_poll {
                    first_poll = false;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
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
            expire_on_poll: Option<(Arc<Mutex<MonotonicInstant>>, MonotonicInstant)>,
        ) -> impl futures::Stream<Item = Result<Bytes, io::Error>> + 'static {
            let observed_grant_drops = Arc::clone(grant_drops);
            let observed_body_polls = Arc::clone(body_polls);
            let source_drop = DropSignal(Arc::clone(source_drops));
            let mut pending_chunks = chunks.into_iter();
            poll_fn(move |_cx| {
                let _keep_source_alive = &source_drop;
                assert_eq!(observed_grant_drops.load(Ordering::SeqCst), 0);
                observed_body_polls.fetch_add(1, Ordering::SeqCst);
                if let Some((now, deadline)) = &expire_on_poll {
                    *now.lock().expect("clock lock") = *deadline;
                }
                Poll::Ready(pending_chunks.next().map(Ok))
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
                    Poll::Ready(Some(Err(io::Error::other("spin ingress source failure"))))
                }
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

        fn assert_no_route_dispatch(handler_calls: &AtomicUsize, middleware_calls: &AtomicUsize) {
            assert_eq!(handler_calls.load(Ordering::SeqCst), 0);
            assert_eq!(middleware_calls.load(Ordering::SeqCst), 0);
        }

        fn capture_response(envelope: ResponseEgressEnvelope) -> Response {
            let Ok((prepared, _policy, mut attempt, clock)) =
                envelope.begin(ResponseEgressFramingMode::ExplicitBufferedLength)
            else {
                panic!("test egress envelope must prepare");
            };
            assert!(attempt.begin_writing());
            assert!(attempt.terminate(ResponseEgressOutcome::HostHandoff, clock.now()));
            prepared.into_response()
        }

        fn assert_terminal_response(
            envelope: ResponseEgressEnvelope,
            status: StatusCode,
            expected_headers: &HeaderMap,
            body: &[u8],
        ) {
            let response = capture_response(envelope);
            let mut framed_headers = expected_headers.clone();
            framed_headers.insert(
                "content-length",
                HeaderValue::from_str(&body.len().to_string()).expect("buffered body length"),
            );
            assert_eq!(response.status(), status);
            assert_eq!(response.headers(), &framed_headers);
            let bytes = captured_response_body(response);
            assert_eq!(bytes.as_ref(), body);
        }

        fn captured_body(envelope: ResponseEgressEnvelope) -> Bytes {
            captured_response_body(capture_response(envelope))
        }

        #[test]
        fn normalized_ingress_error_returns_typed_response_without_application_observation() {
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

            let egress = block_on(dispatch_ingress_stream(
                &app,
                Method::GET,
                "/too-long".parse().expect("URI"),
                empty::<Result<Bytes, io::Error>>(),
            ))
            .expect("typed response");
            let response = capture_response(egress);

            assert_eq!(response.status(), StatusCode::URI_TOO_LONG);
            assert!(reports.lock().expect("reports lock").is_empty());
            assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
            assert_eq!(completion_calls.load(Ordering::SeqCst), 1);
        }

        #[test]
        fn normalized_ingress_error_decision_abort_uses_provider_error() {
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

            let error = block_on(dispatch_ingress_with(
                &app,
                Method::GET,
                "/too-long".parse().expect("URI"),
                move || {
                    observed_source_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(empty::<Result<Bytes, io::Error>>())
                },
                move |_egress| {
                    observed_delivery_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            ))
            .expect_err("detached abort must return a platform error");

            assert!(error.to_string().contains("ingress admission aborted"));
            assert_eq!(source_calls.load(Ordering::SeqCst), 0);
            assert_eq!(delivery_calls.load(Ordering::SeqCst), 0);
            assert_no_route_dispatch(&handler_calls, &middleware_calls);
            assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
            assert!(reports.lock().expect("reports lock").is_empty());
        }

        #[test]
        fn admission_policy_error_decision_send_uses_detached_completion() {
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

            let response = block_on(dispatch_ingress_with(
                &app,
                Method::GET,
                "/known".parse().expect("URI"),
                move || {
                    observed_source_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(empty::<Result<Bytes, io::Error>>())
                },
                |egress| Ok(capture_response(egress)),
            ))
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

        #[test]
        fn admission_policy_error_decision_abort_uses_provider_error() {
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

            let error = block_on(dispatch_ingress_with(
                &app,
                Method::GET,
                "/known".parse().expect("URI"),
                move || {
                    observed_source_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(empty::<Result<Bytes, io::Error>>())
                },
                move |_egress| {
                    observed_delivery_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            ))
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

        #[test]
        fn post_admission_failure_uses_owned_error_egress() {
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

            let egress = block_on(dispatch_ingress_source_error(
                &app,
                Method::GET,
                "/owned".parse().expect("URI"),
            ))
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

        fn captured_response_body(response: Response) -> Bytes {
            block_on(response.into_body().into_bytes_bounded(usize::MAX))
                .expect("captured response body")
        }

        #[test]
        fn exact_cap_preserves_not_found_and_method_not_allowed() {
            for (path, expected_status) in [
                ("/missing", StatusCode::NOT_FOUND),
                ("/known", StatusCode::METHOD_NOT_ALLOWED),
            ] {
                let grant_drops = Arc::new(AtomicUsize::new(0));
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_polls = Arc::new(AtomicUsize::new(0));
                let (app, handler_calls, middleware_calls) =
                    fallback_app(4, Duration::from_secs(30), &grant_drops);
                let source = tracked_stream(
                    vec![Bytes::from_static(b"ab"), Bytes::from_static(b"cd")],
                    &grant_drops,
                    &source_drops,
                    &body_polls,
                    None,
                );

                let envelope = block_on(dispatch_ingress_stream(
                    &app,
                    Method::POST,
                    path.parse().expect("URI"),
                    source,
                ))
                .expect("response");
                let response = capture_response(envelope);

                assert_eq!(response.status(), expected_status);
                if expected_status == StatusCode::METHOD_NOT_ALLOWED {
                    assert_eq!(
                        response.headers().get("allow").expect("Allow header"),
                        "GET"
                    );
                }
                assert_eq!(body_polls.load(Ordering::SeqCst), 3);
                assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[test]
        fn cap_plus_one_precedes_not_found_and_method_not_allowed() {
            for path in ["/missing", "/known"] {
                let grant_drops = Arc::new(AtomicUsize::new(0));
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_polls = Arc::new(AtomicUsize::new(0));
                let (app, handler_calls, middleware_calls) =
                    fallback_app(4, Duration::from_secs(30), &grant_drops);
                let source = tracked_stream(
                    vec![Bytes::from_static(b"abcd"), Bytes::from_static(b"e")],
                    &grant_drops,
                    &source_drops,
                    &body_polls,
                    None,
                );

                let response = block_on(dispatch_ingress_stream(
                    &app,
                    Method::POST,
                    path.parse().expect("URI"),
                    source,
                ))
                .expect("response");

                assert_terminal_response(
                    response,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &terminal_headers("overflow"),
                    b"spin overflow\0response",
                );
                assert_eq!(body_polls.load(Ordering::SeqCst), 2);
                assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[test]
        fn best_effort_pre_read_expiry_preserves_application_response() {
            for path in ["/missing", "/known"] {
                let grant_drops = Arc::new(AtomicUsize::new(0));
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_polls = Arc::new(AtomicUsize::new(0));
                let start = MonotonicInstant::now();
                let (mut app, handler_calls, middleware_calls) =
                    fallback_app(4, Duration::ZERO, &grant_drops);
                app.set_monotonic_clock(MonotonicClock::new(move || start));
                let source = tracked_stream(
                    vec![Bytes::from_static(b"body")],
                    &grant_drops,
                    &source_drops,
                    &body_polls,
                    None,
                );

                let response = block_on(dispatch_ingress_stream(
                    &app,
                    Method::POST,
                    path.parse().expect("URI"),
                    source,
                ))
                .expect("response");

                assert_terminal_response(
                    response,
                    StatusCode::GATEWAY_TIMEOUT,
                    &terminal_headers("timeout"),
                    b"spin timeout response\n",
                );
                assert_eq!(body_polls.load(Ordering::SeqCst), 0);
                assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[test]
        fn best_effort_post_ready_expiry_preserves_application_response() {
            for path in ["/missing", "/known"] {
                let grant_drops = Arc::new(AtomicUsize::new(0));
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_polls = Arc::new(AtomicUsize::new(0));
                let start = MonotonicInstant::now();
                let deadline = start.checked_add(Duration::from_secs(1)).expect("deadline");
                let now = Arc::new(Mutex::new(start));
                let observed_now = Arc::clone(&now);
                let (mut app, handler_calls, middleware_calls) =
                    fallback_app(4, Duration::from_secs(1), &grant_drops);
                app.set_monotonic_clock(MonotonicClock::new(move || {
                    *observed_now.lock().expect("clock lock")
                }));
                let source = tracked_stream(
                    vec![Bytes::from_static(b"body")],
                    &grant_drops,
                    &source_drops,
                    &body_polls,
                    Some((now, deadline)),
                );

                let response = block_on(dispatch_ingress_stream(
                    &app,
                    Method::POST,
                    path.parse().expect("URI"),
                    source,
                ))
                .expect("response");

                assert_terminal_response(
                    response,
                    StatusCode::GATEWAY_TIMEOUT,
                    &terminal_headers("timeout"),
                    b"spin timeout response\n",
                );
                assert_eq!(body_polls.load(Ordering::SeqCst), 1);
                assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[test]
        fn pending_matched_body_read_returns_408_and_releases_lifecycle() {
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let source_drops = Arc::new(AtomicUsize::new(0));
            let body_polls = Arc::new(AtomicUsize::new(0));
            let (app, handler_calls, middleware_calls) =
                matched_body_app(Duration::from_millis(100), &grant_drops);
            let source = pending_stream(&grant_drops, &source_drops, &body_polls);

            let envelope = block_on(dispatch_ingress_stream_with_timer(
                &app,
                Method::POST,
                "/body".parse().expect("URI"),
                source,
                |_remaining| deadline_timer(),
            ))
            .expect("Spin response");
            let response = capture_response(envelope);

            assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
            assert_eq!(
                response.headers().get("content-type"),
                Some(&HeaderValue::from_static("application/json"))
            );
            let bytes = captured_response_body(response);
            assert_eq!(
                bytes.as_ref(),
                br#"{"error":{"kind":"request_timeout","message":"inbound body read deadline exceeded","status":408}}"#
            );
            assert!(body_polls.load(Ordering::SeqCst) > 0);
            assert_eq!(handler_calls.load(Ordering::SeqCst), 1);
            assert_eq!(middleware_calls.load(Ordering::SeqCst), 1);
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_eq!(source_drops.load(Ordering::SeqCst), 1);
        }

        #[test]
        fn simultaneously_ready_timer_precedes_matched_body() {
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let source_drops = Arc::new(AtomicUsize::new(0));
            let body_polls = Arc::new(AtomicUsize::new(0));
            let (app, handler_calls, middleware_calls) =
                matched_body_app(Duration::from_millis(100), &grant_drops);
            let source = tracked_stream(
                vec![Bytes::from_static(b"body")],
                &grant_drops,
                &source_drops,
                &body_polls,
                None,
            );

            let envelope = block_on(dispatch_ingress_stream_with_timer(
                &app,
                Method::POST,
                "/body".parse().expect("URI"),
                source,
                |_remaining| ready(()),
            ))
            .expect("Spin response");
            let response = capture_response(envelope);

            assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
            assert_eq!(body_polls.load(Ordering::SeqCst), 0);
            assert_eq!(handler_calls.load(Ordering::SeqCst), 1);
            assert_eq!(middleware_calls.load(Ordering::SeqCst), 1);
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_eq!(source_drops.load(Ordering::SeqCst), 1);
        }

        #[test]
        fn pending_fallback_body_read_preserves_timeout_response_and_releases_lifecycle() {
            for path in ["/missing", "/known"] {
                let grant_drops = Arc::new(AtomicUsize::new(0));
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_polls = Arc::new(AtomicUsize::new(0));
                let (app, handler_calls, middleware_calls) =
                    fallback_app(4, Duration::from_millis(100), &grant_drops);
                let source = pending_stream(&grant_drops, &source_drops, &body_polls);

                let response = block_on(dispatch_ingress_stream_with_timer(
                    &app,
                    Method::POST,
                    path.parse().expect("URI"),
                    source,
                    |_remaining| deadline_timer(),
                ))
                .expect("Spin response");

                assert_terminal_response(
                    response,
                    StatusCode::GATEWAY_TIMEOUT,
                    &terminal_headers("timeout"),
                    b"spin timeout response\n",
                );
                assert!(body_polls.load(Ordering::SeqCst) > 0);
                assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[test]
        fn saturated_fallback_refuses_without_polling_body() {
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
                            .body(Body::from("spin unavailable\n"))
                            .expect("refusal response"),
                    }
                });
                let unobserved_grant = Arc::new(AtomicUsize::new(0));
                let source = tracked_stream(
                    vec![Bytes::from_static(b"body")],
                    &unobserved_grant,
                    &source_drops,
                    &body_polls,
                    None,
                );

                let envelope = block_on(dispatch_ingress_stream(
                    &app,
                    Method::POST,
                    path.parse().expect("URI"),
                    source,
                ))
                .expect("response");
                let mut expected_headers = HeaderMap::new();
                expected_headers.insert("x-ingress-refusal", HeaderValue::from_static("saturated"));
                assert_terminal_response(
                    envelope,
                    StatusCode::SERVICE_UNAVAILABLE,
                    &expected_headers,
                    b"spin unavailable\n",
                );
                assert_eq!(body_polls.load(Ordering::SeqCst), 0);
                assert_eq!(unobserved_grant.load(Ordering::SeqCst), 0);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_eq!(completion_calls.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[test]
        fn source_error_uses_spin_response_boundary_and_releases_lifecycle() {
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let source_drops = Arc::new(AtomicUsize::new(0));
            let body_polls = Arc::new(AtomicUsize::new(0));
            let (app, handler_calls, middleware_calls) =
                fallback_app(4, Duration::from_secs(30), &grant_drops);
            let source = error_stream(&grant_drops, &source_drops, &body_polls);

            let response = block_on(dispatch_ingress_stream(
                &app,
                Method::POST,
                "/missing".parse().expect("URI"),
                source,
            ))
            .expect("standard error response");

            assert_terminal_response(
                response,
                StatusCode::INTERNAL_SERVER_ERROR,
                &internal_error_headers(),
                br#"{"error":{"kind":"internal","message":"internal server error","status":500}}"#,
            );
            assert_eq!(body_polls.load(Ordering::SeqCst), 1);
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_eq!(source_drops.load(Ordering::SeqCst), 1);
            assert_no_route_dispatch(&handler_calls, &middleware_calls);
        }

        #[test]
        fn poll_then_drop_releases_pending_source_and_grant() {
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let source_drops = Arc::new(AtomicUsize::new(0));
            let body_polls = Arc::new(AtomicUsize::new(0));
            let (app, handler_calls, middleware_calls) =
                fallback_app(4, Duration::from_secs(30), &grant_drops);
            let source = pending_stream(&grant_drops, &source_drops, &body_polls);

            let outcome = dispatch_ingress_stream(
                &app,
                Method::POST,
                "/missing".parse().expect("URI"),
                source,
            )
            .now_or_never();

            assert!(outcome.is_none());
            assert_eq!(body_polls.load(Ordering::SeqCst), 1);
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_eq!(source_drops.load(Ordering::SeqCst), 1);
            assert_no_route_dispatch(&handler_calls, &middleware_calls);
        }
    }
}

#[cfg(test)]
#[cfg(all(feature = "test-utils", not(target_arch = "wasm32")))]
mod outbound_contract_tests {
    use bytes::Bytes;
    use edgezero_adapter_spin::outbound::test_support::{validate_batch_request, validate_request};
    use edgezero_core::body::Body;
    use edgezero_core::http::{Method, Uri};
    use edgezero_core::outbound::OutboundRequest;
    use futures_util::stream;
    use std::time::Duration;

    #[test]
    fn image_optimizer_rejection_precedes_other_preflight() {
        let request = OutboundRequest::get("https://example.com/image")
            .unwrap()
            .image_optimizer(edgezero_core::OutboundImageOptimizerOptions::new())
            .host_authority_override("virtual.example")
            .expect("authority")
            .body(Body::from_stream(stream::pending()))
            .timeout(Duration::ZERO);
        for validate in [validate_request, validate_batch_request] {
            let error = validate(&request).expect_err("unsupported option");
            assert!(matches!(error, edgezero_core::EdgeError::Internal { .. }));
            assert_eq!(error.status().as_u16(), 500);
            assert!(error.message().contains("image_optimizer"));
            assert!(error.message().contains("spin"));
        }
    }

    #[test]
    fn unsupported_authority_precedes_generic_validation_without_polling() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::task::Poll;

        for method in [Method::GET, Method::HEAD, Method::CONNECT, Method::POST] {
            let polls = Arc::new(AtomicUsize::new(0));
            let source_polls = Arc::clone(&polls);
            let source = stream::poll_fn(move |_cx| {
                source_polls.fetch_add(1, Ordering::SeqCst);
                Poll::<Option<Result<Bytes, edgezero_core::EdgeError>>>::Pending
            });
            let request = OutboundRequest::new(method, Uri::from_static("https://example.com/"))
                .expect("request")
                .host_authority_override("virtual.example")
                .expect("authority")
                .body(Body::from_stream(source))
                .max_brotli_window_bits(9)
                .timeout(Duration::ZERO);
            for validate in [validate_request, validate_batch_request] {
                let error = validate(&request).expect_err("unsupported authority wins");
                assert_eq!(
                    error.message(),
                    "internal error: Spin cannot separate the outbound Host authority from the connection target"
                );
            }
            assert_eq!(polls.load(Ordering::SeqCst), 0);
        }
    }

    fn request() -> OutboundRequest {
        OutboundRequest::new(
            Method::POST,
            "https://example.com/bid".parse::<Uri>().expect("URI"),
        )
        .expect("request")
    }

    #[test]
    fn buffered_upload_cap_has_typed_preflight_boundaries() {
        for len in [7_usize, 8, 9] {
            let request = OutboundRequest::post("https://example.com/upload")
                .expect("request")
                .body(vec![b'x'; len])
                .max_request_body_bytes(8);
            let result = validate_batch_request(&request);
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
    fn declared_upload_length_over_cap_fails_before_spin_dispatch() {
        use edgezero_core::http::request_builder;

        for declared in ["8", "9"] {
            let inbound = request_builder()
                .method(Method::POST)
                .header("content-length", declared)
                .body(Body::stream(stream::pending::<Bytes>()))
                .expect("inbound request");
            let request = OutboundRequest::from_request(
                inbound,
                "https://example.com/upload".parse::<Uri>().expect("URI"),
            )
            .expect("forwarded request")
            .max_request_body_bytes(8);
            let result = validate_request(&request);
            if declared == "9" {
                let error = result.expect_err("declared overflow before Spin sends its length");
                assert_eq!(
                    error.request_body_overflow_origin(),
                    Some(edgezero_core::RequestBodyOverflowOrigin::OutboundUpload)
                );
            } else {
                result.expect("declared length within cap");
            }
        }
    }

    #[test]
    fn batch_preflight_precedence_and_indices() {
        let requests = [
            request().body(Bytes::from_static(b"buffered")),
            request().body(Body::stream(stream::once(async {
                Bytes::from_static(b"streamed")
            }))),
            request().stream_response(),
            request().body(Bytes::from_static(b"last")),
        ];

        let outcomes: Vec<_> = requests.iter().map(validate_batch_request).collect();

        outcomes[0].as_ref().expect("buffered slot 0");
        assert!(outcomes[1].is_err(), "streamed upload keeps slot index 1");
        assert!(outcomes[2].is_err(), "streamed response keeps slot index 2");
        outcomes[3].as_ref().expect("buffered slot 3");
    }

    #[test]
    fn authority_override_fails_before_spin_dispatch() {
        let request = request()
            .host_authority_override("virtual.example")
            .expect("valid portable authority");

        let error = validate_request(&request).expect_err("unsupported on Spin");
        assert!(matches!(error, edgezero_core::EdgeError::Internal { .. }));
    }

    #[cfg(feature = "spin")]
    #[test]
    fn host_denial_is_internal_while_request_size_limits_stay_client_errors() {
        use edgezero_adapter_spin::outbound::test_support::map_spin_host_error;
        use edgezero_core::EdgeError;
        use edgezero_core::error::BudgetSource;
        use edgezero_core::error_detail::ProviderFailurePhase;
        use edgezero_core::time::{Deadline, MonotonicInstant};
        use spin_sdk::wasip3::http::types::ErrorCode;

        let now = MonotonicInstant::now();
        let live = Deadline::at_instant(now.checked_add(Duration::from_secs(30)).expect("live"));
        let map = |code: &ErrorCode| {
            map_spin_host_error(
                code,
                live,
                BudgetSource::Default,
                now,
                ProviderFailurePhase::Send,
            )
        };
        let denied = map(&ErrorCode::HttpRequestDenied);
        assert!(matches!(denied, EdgeError::Internal { .. }));
        assert_eq!(denied.status().as_u16(), 500);
        assert!(denied.provider_failure_detail().is_some());
        let oversized = map(&ErrorCode::HttpRequestUriTooLong);
        assert!(matches!(oversized, EdgeError::BadRequest { .. }));
        assert!(oversized.provider_failure_detail().is_some());
    }
}

#[cfg(test)]
#[cfg(all(feature = "spin", target_arch = "wasm32"))]
mod timing_tests {
    #[test]
    fn request_timing_clock_handle_and_attachment_work_on_runtime() {
        super::request_timing_tests::clock_handle_and_attachment_work_on_runtime();
    }

    #[test]
    fn request_timing_clock_advances_in_wasmtime_harness() {
        use std::time::{Duration, SystemTime};

        let deadline = SystemTime::now() + Duration::from_secs(2);
        super::request_timing_tests::clock_advances_on_local_runtime(|| {
            SystemTime::now() >= deadline
        });
    }
}

#[cfg(test)]
#[cfg(all(feature = "spin", target_arch = "wasm32"))]
#[path = "../../edgezero-core/tests/support/request_timing.rs"]
mod request_timing_tests;
