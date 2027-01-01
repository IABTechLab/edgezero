// Compile-time check: FastlySecretStore implements SecretStore.
#[cfg(all(feature = "fastly", target_arch = "wasm32"))]
mod secret_store_compile_check {
    use edgezero_adapter_fastly::secret_store::FastlySecretStore;
    use edgezero_core::secret_store::SecretStore;

    fn assert_provider_impl<T>()
    where
        T: SecretStore,
    {
    }

    // Anonymous const whose initializer is a never-called fn pointer; the
    // type bound is checked at type-check time.
    const _: fn() = assert_provider_impl::<FastlySecretStore>;
}

#[cfg(test)]
#[cfg(all(feature = "fastly", feature = "test-utils", target_arch = "wasm32"))]
#[expect(
    clippy::arbitrary_source_item_ordering,
    reason = "ingress contracts are grouped after the provider fixture tests"
)]
mod tests {
    use edgezero_core::response_egress_framing::ResponseEgressFramingMode;
    use std::io::{Cursor, Read as _, Write as _};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use bytes::Bytes;
    use edgezero_adapter_fastly::context::FastlyRequestContext;
    use edgezero_adapter_fastly::delivery::{
        FastlyRequestDelivery, FastlyResponseCommitState, testing::response_delivery,
    };
    use edgezero_adapter_fastly::key_value_store::FastlyKvStore;
    use edgezero_adapter_fastly::request::{
        FastlyService, into_core_request, run_request_with_registries_and_hooks_for_test,
    };
    use edgezero_core::after_response::{AfterResponseHandle, AfterResponseScheduler};
    use edgezero_core::app::StoresMetadata;
    use edgezero_core::app::{App, Hooks};
    use edgezero_core::body::Body;
    use edgezero_core::client_info::{Capture, ClientInfo, UnavailableReason};
    use edgezero_core::config_store::{
        BoundedStoreRead, ConfigStore, ConfigStoreError, ConfigStoreHandle,
        finish_bounded_config_read,
    };
    use edgezero_core::context::{BodyKind, RequestContext};
    use edgezero_core::error::EdgeError;
    use edgezero_core::error_detail::ProviderFailureAdapter;
    use edgezero_core::geo::{GeoError, GeoOutcome, GeoProviderId, GeoSource, GeoStatus};
    use edgezero_core::http::{HeaderMap, Method, Response, StatusCode, response_builder};
    use edgezero_core::ingress::{AdmissionDecision, IngressGrant};
    use edgezero_core::key_value_store::{KvError, KvHandle};
    use edgezero_core::outbound::{
        OutboundRequest, OutboundSendMode, OutboundTime, validate_for_dispatch,
    };
    use edgezero_core::record_store::{
        RecordHandle, RecordKeyLayout, RecordLayout, RecordWrite, RecordWriteMode,
        RecordWriteOutcome,
    };
    use edgezero_core::response_egress::ResponseEgressCompletion;
    use edgezero_core::response_egress::{ResponseEgressEnvelope, ResponseEgressReport};
    use edgezero_core::router::{RouteMetadata, RouterService};
    use edgezero_core::time::{Deadline, MonotonicClock, MonotonicInstant};
    use fastly::Request as FastlyRequest;
    use fastly::http::Method as FastlyMethod;
    // Exercise the Fastly callback path without a Tokio runtime.
    use futures::{executor::block_on, stream};
    use futures_util::future::LocalBoxFuture;

    fn complete_envelope(envelope: ResponseEgressEnvelope) -> Response {
        complete_envelope_with_report(envelope).0
    }

    fn complete_envelope_with_report(
        envelope: ResponseEgressEnvelope,
    ) -> (Response, ResponseEgressReport) {
        let Ok((prepared, _, mut attempt, clock)) =
            envelope.begin(ResponseEgressFramingMode::HostAutomatic)
        else {
            panic!("begin response egress");
        };
        assert!(attempt.begin_writing());
        assert!(attempt.complete(clock.now()));
        (prepared.into_response(), attempt.into_terminal_report())
    }

    struct FixedConfigStore(&'static str);

    struct FailingConfiguration;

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

    #[test]
    fn failing_configuration() {
        let Err(error) =
            App::build::<FailingConfiguration>(edgezero_adapter_fastly::FASTLY_PLATFORM)
        else {
            panic!("configuration must not produce an app");
        };
        let clock = MonotonicClock::default();
        let response = complete_envelope(App::assembly_error_egress(
            error,
            Method::GET,
            clock.now(),
            clock,
        ));
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let bytes = block_on(response.into_body().into_bytes_bounded(2048)).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["error"]["message"], "configuration unavailable");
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

    /// Test requests have no downstream client address, so Fastly geo is selected but unavailable.
    fn platform_geo() -> GeoOutcome {
        GeoOutcome::platform(GeoSource::Fastly, None, None)
    }

    /// Test requests are not client requests: no downstream address and no client TLS.
    fn platform_client_info() -> ClientInfo {
        ClientInfo::new(
            Capture::Unavailable(UnavailableReason::NotExposed),
            Capture::Unavailable(UnavailableReason::Missing),
            Capture::Unavailable(UnavailableReason::Missing),
            Capture::Unavailable(UnavailableReason::Missing),
        )
    }

    fn build_test_app() -> App {
        async fn capture_uri(ctx: RequestContext) -> Result<Response, EdgeError> {
            assert_eq!(ctx.geo(), &platform_geo());
            assert_eq!(ctx.extensions().get::<GeoOutcome>(), Some(&forged_geo()));
            assert_eq!(ctx.client_info(), Some(&platform_client_info()));
            assert_eq!(
                ctx.extensions().get::<ClientInfo>(),
                Some(&ClientInfo::not_exposed())
            );
            let legacy_ip = ctx
                .extensions()
                .get::<FastlyRequestContext>()
                .expect("fastly context")
                .client_ip;
            assert_eq!(
                ctx.client_info().and_then(ClientInfo::effective_client_ip),
                legacy_ip
            );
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
            // gone. The dispatch boundary now synthesises a one-id
            // `ConfigRegistry` from the wired `ConfigStoreHandle`.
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
            .get("/config", config_value)
            .build();

        let mut app = App::new(router);
        app.insert_state(forged_geo());
        app.insert_state(ClientInfo::not_exposed());
        app
    }

    fn fastly_request(method: FastlyMethod, path: &str, body: Option<&[u8]>) -> FastlyRequest {
        // Viceroy validates Fastly request URLs at construction time, so the
        // contract tests must use absolute URLs instead of path-only strings.
        let mut req = FastlyRequest::new(method, format!("http://example.com{path}"));
        req.set_header("host", "example.com");
        req.set_header("x-edgezero-test", "1");
        req.set_header("cloudfront-viewer-country", "US");
        req.set_header("cloudfront-viewer-country-region", "CA");
        if let Some(bytes) = body {
            req.set_body(bytes.to_vec());
        }
        req
    }

    #[cfg(feature = "test-utils")]
    #[test]
    fn approved_config_diagnostics_stay_private_after_conversion() {
        use edgezero_core::config_diagnostics::contract_fixture::{self, CANARY, EXPLANATION};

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
        let req = fastly_request(FastlyMethod::GET, "/config", None);
        let response = complete_envelope(
            FastlyService::new(&app)
                .capture_egress_for_test(req)
                .expect("egress envelope"),
        );
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()["retry-after"], "60");
        let bytes = block_on(response.into_body().into_bytes_bounded(4096)).expect("body");
        let body = String::from_utf8_lossy(&bytes);
        assert!(body.contains("config_out_of_date"));
        for hidden in [CANARY, EXPLANATION, "implementation_unavailable"] {
            assert!(!body.contains(hidden));
        }
    }

    #[test]
    fn into_core_request_preserves_method_uri_headers_body_and_context() {
        let req = fastly_request(FastlyMethod::POST, "/mirror?foo=bar", Some(b"payload"));
        let expected_ip = req.get_client_ip_addr();

        let core_request = into_core_request(req).expect("core request");

        assert_eq!(core_request.method(), &Method::POST);
        assert_eq!(core_request.uri().path(), "/mirror");
        assert_eq!(core_request.uri().query(), Some("foo=bar"));

        let headers = core_request.headers();
        assert_eq!(
            headers
                .get("x-edgezero-test")
                .and_then(|value| value.to_str().ok()),
            Some("1")
        );

        let context = FastlyRequestContext::get(&core_request).expect("context");
        assert_eq!(context.client_ip, expected_ip);

        let body =
            block_on(core_request.into_body().into_bytes_bounded(1024)).expect("request body");
        assert_eq!(body.as_ref(), b"payload");
    }

    #[test]
    fn delivery_compression_reaches_the_handler_after_request_preparation() {
        use edgezero_core::delivery_compression::{
            DeliveryCompressionIntent, DeliveryCompressionSupport,
        };

        #[edgezero_core::action]
        async fn deliver(ctx: RequestContext) -> Result<Response, EdgeError> {
            let support = DeliveryCompressionSupport::from_extensions(ctx.extensions());
            assert_eq!(support, DeliveryCompressionSupport::GzipBrotli);
            let mut response = Response::new(Body::from("identity"));
            support.mark_identity_response(&mut response)?;
            Ok(response)
        }

        let app = App::new(RouterService::builder().get("/delivery", deliver).build());
        let delivered = run_request_with_registries_and_hooks_for_test(
            &app,
            StoresMetadata::default(),
            fastly_request(FastlyMethod::GET, "/delivery", None),
            |_raw, extensions| {
                extensions.insert(DeliveryCompressionSupport::Unavailable);
            },
            |response| {
                assert!(
                    response
                        .extensions()
                        .get::<DeliveryCompressionIntent>()
                        .is_some()
                );
                assert!(!response.headers().contains_key("x-compress-hint"));
            },
            |envelope| {
                let (response, report) = complete_envelope_with_report(envelope);
                assert_eq!(response.body().as_bytes(), Some(b"identity".as_slice()));
                response_delivery(FastlyResponseCommitState::Committed, report, Ok(()))
            },
        );
        assert!(matches!(delivered, FastlyRequestDelivery::Routed { .. }));
    }

    #[test]
    fn delivery_compression_custom_sender_finalizes_before_parts_without_polling() {
        use edgezero_adapter_fastly::delivery_compression::finalize_response;
        use edgezero_core::delivery_compression::DeliveryCompressionSupport;

        let request =
            into_core_request(fastly_request(FastlyMethod::GET, "/delivery", None)).unwrap();
        let support = DeliveryCompressionSupport::from_request(&request);
        let mut response = Response::new(Body::stream(stream::poll_fn(|_| {
            panic!("custom sender must own the first poll")
        })));
        support.mark_identity_response(&mut response).unwrap();
        for (name, value) in [
            ("content-encoding", "gzip"),
            ("content-length", "9999"),
            ("cache-control", "private, no-store"),
            ("etag", "\"late\""),
        ] {
            response.headers_mut().insert(name, value.parse().unwrap());
        }
        finalize_response(&mut response);
        let (parts, body) = response.into_parts();
        assert!(body.is_stream());
        assert_eq!(parts.headers["x-compress-hint"], "on");
        assert_eq!(parts.headers["etag"], "W/\"late\"");
        assert_eq!(parts.headers["cache-control"], "private, no-store");
        assert_eq!(parts.headers["vary"], "Accept-Encoding");
        assert!(!parts.headers.contains_key("content-length"));
        assert!(!parts.headers.contains_key("content-encoding"));
    }

    #[test]
    fn sdk_body_absence_is_preserved_without_creating_a_stream() {
        for method in [FastlyMethod::GET, FastlyMethod::HEAD, FastlyMethod::POST] {
            let request = fastly_request(method, "/empty", None);
            assert!(!request.has_body());
            let core = into_core_request(request).expect("conversion");
            assert_eq!(core.body().as_bytes(), Some(b"".as_slice()));
        }
    }

    #[test]
    fn sdk_body_zero_host_length_preserves_unread_read_buffer() {
        let mut request = fastly_request(FastlyMethod::POST, "/buffered", Some(b"data"));
        let body = request.get_body_mut();
        let mut prefix = [0_u8; 1];
        body.read_exact(&mut prefix).expect("prefetch body");
        assert_eq!(&prefix, b"d");
        assert_eq!(
            body.known_length(),
            Some(0),
            "host no longer holds the read buffer"
        );

        let core = into_core_request(request).expect("conversion");
        assert!(
            core.body().is_stream(),
            "a host length is not a terminal signal"
        );
        let bytes = block_on(core.into_body().into_bytes_bounded(4)).expect("remaining bytes");
        assert_eq!(bytes.as_ref(), b"ata");
    }

    #[test]
    fn sdk_body_zero_host_length_preserves_pending_write_buffer() {
        let mut request = fastly_request(FastlyMethod::POST, "/buffered", None);
        let body = request.get_body_mut();
        body.write_all(b"data").expect("buffer body write");
        assert_eq!(
            body.known_length(),
            Some(0),
            "host does not hold buffered writes"
        );

        let core = into_core_request(request).expect("conversion");
        assert!(
            core.body().is_stream(),
            "a host length is not a terminal signal"
        );
        let bytes = block_on(core.into_body().into_bytes_bounded(4)).expect("buffered bytes");
        assert_eq!(bytes.as_ref(), b"data");
    }

    #[test]
    fn sdk_body_present_empty_handle_is_not_certified_as_absent() {
        let mut request = fastly_request(FastlyMethod::GET, "/empty", Some(b""));
        assert!(request.has_body());
        assert_eq!(request.get_body_mut().known_length(), Some(0));
        let core = into_core_request(request).expect("conversion");
        assert!(core.body().is_stream());
        let target = "http://example.com/forward".parse().expect("target");
        let outbound = OutboundRequest::from_request(core, target).expect("forward");
        validate_for_dispatch(&outbound, OutboundSendMode::Send)
            .expect("ordinary preflight precedes shared GET settlement");
        assert!(
            outbound.is_stream_body(),
            "preflight cannot certify absence"
        );
        let bytes = block_on(outbound.into_parts().body.into_bytes_bounded(0))
            .expect("the SDK stream still must reach EOF");
        assert!(bytes.is_empty());
    }

    #[test]
    fn sdk_body_shape_is_resolved_after_prepare_without_losing_buffered_bytes() {
        #[edgezero_core::action]
        async fn inspect_body(ctx: RequestContext) -> Result<Response, EdgeError> {
            let absent = *ctx.extensions().get::<bool>().expect("prepare marker");
            assert_eq!(ctx.body_kind(), BodyKind::Initial);
            let body = ctx.take_body()?;
            assert_eq!(!body.is_stream(), absent);
            let bytes = body.into_bytes_bounded(4).await?;
            response_builder()
                .body(Body::from(bytes))
                .map_err(EdgeError::internal)
        }

        for mode in ["absent", "taken", "prefetched", "pending-write"] {
            let absent = matches!(mode, "absent" | "taken");
            let mut app = App::new(
                RouterService::builder()
                    .post("/hook-body", inspect_body)
                    .build(),
            );
            let started_at = MonotonicInstant::now();
            app.set_monotonic_clock(MonotonicClock::new(move || started_at));
            app.set_ingress_admission_policy(move |head| AdmissionDecision::Admit {
                completion: ResponseEgressCompletion::empty(),
                grant: IngressGrant::empty(),
                read_deadline: head.read_deadline_after(if absent {
                    Duration::ZERO
                } else {
                    Duration::from_secs(1)
                }),
            });
            let request = fastly_request(
                FastlyMethod::POST,
                "/hook-body",
                matches!(mode, "taken" | "prefetched").then_some(b"data".as_slice()),
            );
            let request_delivery = FastlyService::new(&app).run_request_with_hooks_for_test(
                request,
                |raw, extensions| {
                    extensions.insert(absent);
                    match mode {
                        "taken" => drop(raw.try_take_body().expect("existing body")),
                        "prefetched" => {
                            let body = raw.get_body_mut();
                            let mut prefix = [0_u8; 1];
                            body.read_exact(&mut prefix).expect("prepare read");
                            assert_eq!(&prefix, b"d");
                            assert_eq!(body.known_length(), Some(0));
                        }
                        "pending-write" => {
                            let body = raw.get_body_mut();
                            body.write_all(b"data").expect("prepare write");
                            assert_eq!(body.known_length(), Some(0));
                        }
                        _ => assert!(!raw.has_body()),
                    }
                },
                |_| (),
                |envelope| {
                    let (response, report) = complete_envelope_with_report(envelope);
                    assert_eq!(response.status(), StatusCode::OK);
                    let bytes = block_on(response.into_body().into_bytes_bounded(4))
                        .expect("response bytes");
                    let expected: &[u8] = match mode {
                        "prefetched" => b"ata",
                        "pending-write" => b"data",
                        _ => b"",
                    };
                    assert_eq!(bytes.as_ref(), expected);
                    response_delivery(FastlyResponseCommitState::Committed, report, Ok(()))
                },
            );
            let FastlyRequestDelivery::Routed { delivery, .. } = request_delivery else {
                panic!("expected routed response");
            };
            assert_eq!(delivery.error(), None);
        }
    }

    #[test]
    fn sdk_body_absence_first_read_retains_sticky_admission_timeout() {
        #[edgezero_core::action]
        async fn read_empty(ctx: RequestContext) -> Result<Response, EdgeError> {
            assert_eq!(ctx.body_kind(), BodyKind::Initial);
            let error = ctx
                .body_bytes(0)
                .await
                .expect_err("first-read deadline applies");
            assert_eq!(error.status(), StatusCode::REQUEST_TIMEOUT);
            assert_eq!(ctx.body_kind(), BodyKind::Poisoned);
            assert_eq!(
                ctx.take_body().expect_err("sticky failure").status(),
                error.status()
            );
            Err(error)
        }

        let mut app = App::new(RouterService::builder().get("/empty", read_empty).build());
        app.set_ingress_admission_policy(|head| AdmissionDecision::Admit {
            completion: ResponseEgressCompletion::empty(),
            grant: IngressGrant::empty(),
            read_deadline: Deadline::at_instant(head.request_start()),
        });
        let response = complete_envelope(
            FastlyService::new(&app)
                .capture_egress_for_test(fastly_request(FastlyMethod::GET, "/empty", None))
                .expect("egress"),
        );
        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
    }

    #[test]
    #[cfg(feature = "test-utils")]
    fn dispatch_runs_router_and_returns_response() {
        let app = build_test_app();
        let req = fastly_request(FastlyMethod::GET, "/uri", None);

        let response = complete_envelope(
            FastlyService::new(&app)
                .capture_egress_for_test(req)
                .expect("egress envelope"),
        );

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            block_on(response.into_body().into_bytes_bounded(64)).expect("response body"),
            Bytes::from_static(b"http://example.com/uri")
        );
    }

    #[test]
    fn helper_batch_owner_is_local_or_reuses_custom_callback() {
        use edgezero_adapter_fastly::lifecycle::run_custom;
        use edgezero_adapter_fastly::outbound::FastlyOutboundClient;
        use edgezero_core::{
            HttpClient, IndependentOutboundProgress, OutboundBatch, OutboundScope,
            OutboundScopeKind,
        };
        use futures_util::future::pending;
        use std::cell::RefCell;
        use std::rc::Rc;

        struct CallbackResource(Arc<AtomicUsize>);

        impl Drop for CallbackResource {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        for (wrapped, timer_fails) in [(false, false), (true, false), (false, true), (true, true)] {
            let app = build_test_app();
            let released = Arc::new(AtomicUsize::new(0));
            let timers_started = Arc::new(AtomicUsize::new(0));
            let saved: Rc<RefCell<Option<(OutboundScope, OutboundBatch)>>> =
                Rc::new(RefCell::new(None));
            let invoke = |request| {
                let now = MonotonicInstant::now();
                let clock = MonotonicClock::new(move || now);
                let timer_starts = Arc::clone(&timers_started);
                let time = OutboundTime::new(clock, move |_, _| {
                    timer_starts.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async move {
                        if timer_fails {
                            Err(EdgeError::bad_gateway("controlled timer failure"))
                        } else {
                            pending().await
                        }
                    })
                });
                let delivered = FastlyService::new(&app).run_request_with_hooks_for_test(
                    request,
                    |_raw, _extensions| {
                        let scope = OutboundScope::capture(Rc::new(IndependentOutboundProgress));
                        assert!(scope.is_managed());
                        assert_eq!(scope.kind(), Some(OutboundScopeKind::Callback));
                        scope.check().expect("callback open during preparation");
                        // A completed exchange may drop its timer before this callback closes.
                        drop(
                            scope
                                .provider_state(|| CallbackResource(Arc::clone(&released)))
                                .expect("callback-family resource"),
                        );
                        assert_eq!(released.load(Ordering::SeqCst), 0);
                        let client = HttpClient::with_client(FastlyOutboundClient::with_time(time));
                        let outbound = OutboundRequest::post("http://127.0.0.1:9/helper-scope")
                            .unwrap()
                            .body("pending");
                        let batch = client.start_batch_until(
                            vec![outbound],
                            Deadline::after(Duration::from_secs(1)),
                        );
                        *saved.borrow_mut() = Some((scope, batch));
                    },
                    |_response| (),
                    |envelope| {
                        let (_response, report) = complete_envelope_with_report(envelope);
                        response_delivery(FastlyResponseCommitState::Committed, report, Ok(()))
                    },
                );
                assert!(matches!(delivered, FastlyRequestDelivery::Routed { .. }));
                let prepared = saved.borrow();
                let (scope, _) = prepared.as_ref().expect("prepared batch");
                assert_eq!(scope.check().is_ok(), wrapped);
                assert_ne!(timers_started.load(Ordering::SeqCst), 0);
                assert_eq!(released.load(Ordering::SeqCst), usize::from(!wrapped));
                Ok::<(), fastly::Error>(())
            };
            let request = fastly_request(FastlyMethod::GET, "/uri", None);
            if wrapped {
                run_custom::<FailingConfiguration, (), fastly::Error, _>(request, |raw, _state| {
                    invoke(raw)
                })
                .unwrap();
            } else {
                invoke(request).unwrap();
            }
            assert_eq!(released.load(Ordering::SeqCst), 1);
            let (scope, batch) = saved.borrow_mut().take().expect("prepared batch");
            assert!(matches!(scope.check(), Err(EdgeError::Internal { .. })));
            assert!(matches!(
                block_on(batch.collect()).unwrap_err().error(),
                EdgeError::Internal { .. }
            ));
            assert_eq!(released.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    #[cfg(feature = "test-utils")]
    fn dispatch_streaming_route_preserves_chunks() {
        use futures_util::StreamExt as _;

        let app = build_test_app();
        let req = fastly_request(FastlyMethod::GET, "/stream", None);
        let envelope = FastlyService::new(&app)
            .capture_egress_for_test(req)
            .expect("egress envelope");
        let Ok((prepared, _, mut attempt, clock)) =
            envelope.begin(ResponseEgressFramingMode::HostAutomatic)
        else {
            panic!("begin streamed response egress");
        };
        assert!(attempt.begin_writing());
        let response = prepared.into_response();
        assert_eq!(response.status(), StatusCode::OK);
        let mut source = response
            .into_body()
            .into_stream()
            .expect("streamed response");
        assert_eq!(
            block_on(source.next()).unwrap().expect("first chunk"),
            Bytes::from_static(b"chunk-1")
        );
        assert_eq!(
            block_on(source.next()).unwrap().expect("second chunk"),
            Bytes::from_static(b"chunk-2")
        );
        assert!(block_on(source.next()).is_none());
        assert!(attempt.complete(clock.now()));
    }

    #[test]
    #[cfg(feature = "test-utils")]
    fn closed_lifecycle_orders_hooks_and_returns_state_after_delivery() {
        #[derive(Clone)]
        struct HookValue(&'static str);

        let events = Arc::new(Mutex::new(Vec::new()));
        let handler_events = Arc::clone(&events);
        let router = RouterService::builder()
            .get("/hook", move |ctx: RequestContext| {
                let request_events = Arc::clone(&handler_events);
                async move {
                    request_events.lock().expect("events").push("handler");
                    assert_eq!(ctx.geo(), &platform_geo());
                    assert_eq!(ctx.extensions().get::<GeoOutcome>(), Some(&forged_geo()));
                    assert_eq!(ctx.client_info(), Some(&platform_client_info()));
                    let value = ctx
                        .extensions()
                        .get::<HookValue>()
                        .map_or("missing", |value| value.0);
                    Ok::<_, EdgeError>(value)
                }
            })
            .build();
        let app = App::new(router);
        let request = fastly_request(FastlyMethod::GET, "/ignored", None);
        let prepare_events = Arc::clone(&events);
        let finalize_events = Arc::clone(&events);
        let delivery_events = Arc::clone(&events);

        let state = FastlyService::new(&app).run_request_with_hooks_for_test(
            request,
            move |raw, extensions| {
                prepare_events.lock().expect("events").push("prepare");
                raw.set_url("http://example.com/hook");
                extensions.insert(HookValue("visible"));
                extensions.insert(forged_geo());
                extensions.insert(ClientInfo::not_exposed());
            },
            move |response| {
                finalize_events.lock().expect("events").push("finalize");
                *response.status_mut() = StatusCode::CREATED;
                response
                    .headers_mut()
                    .insert("x-finalized", "yes".parse().expect("header"));
                42_u8
            },
            move |envelope| {
                delivery_events.lock().expect("events").push("deliver");
                let (response, report) = complete_envelope_with_report(envelope);
                assert_eq!(response.status(), StatusCode::CREATED);
                assert_eq!(
                    response.headers().get("x-finalized"),
                    Some(&"yes".parse().expect("header"))
                );
                assert_eq!(
                    block_on(response.into_body().into_bytes_bounded(64)).expect("response body"),
                    Bytes::from_static(b"visible")
                );
                response_delivery(FastlyResponseCommitState::Committed, report, Ok(()))
            },
        );

        let FastlyRequestDelivery::Routed {
            state: hook_state,
            delivery,
        } = state
        else {
            panic!("closed lifecycle lost routed state");
        };
        assert_eq!(hook_state, 42);
        assert_eq!(delivery.error(), None);
        assert_eq!(
            *events.lock().expect("events"),
            ["prepare", "handler", "finalize", "deliver"]
        );
    }

    #[test]
    #[cfg(feature = "test-utils")]
    fn prepare_synthesized_headers_replace_app_policy_before_head_validation() {
        for replacement in ["request", "invalid", "empty"] {
            let mut app = App::new(RouterService::builder().build());
            let mut app_fields = HeaderMap::new();
            app_fields.insert("x-build", "app".parse().expect("field"));
            app.set_synthesized_response_headers(app_fields)
                .expect("configured");
            let request =
                fastly_request(FastlyMethod::GET, &format!("/{}", "a".repeat(9000)), None);
            let delivery = FastlyService::new(&app).run_request_with_hooks_for_test(
                request,
                |_, extensions| {
                    let mut fields = HeaderMap::new();
                    if replacement != "empty" {
                        let value = if replacement == "invalid" {
                            "a".repeat(4096)
                        } else {
                            "request".to_owned()
                        };
                        fields.insert("x-build", value.parse().expect("value"));
                    }
                    match edgezero_core::SynthesizedResponseHeaders::new(fields) {
                        Ok(headers) => {
                            extensions.insert(headers);
                        }
                        Err(reason) => {
                            assert_eq!(
                                reason,
                                edgezero_core::SynthesizedResponseHeadersError::TooManyBytes
                            );
                        }
                    }
                },
                |_| panic!("detached response must skip finalize"),
                |envelope| {
                    let (response, report) = complete_envelope_with_report(envelope);
                    assert_eq!(response.status(), StatusCode::URI_TOO_LONG);
                    let expected = match replacement {
                        "request" => Some("request"),
                        "invalid" => Some("app"),
                        _ => None,
                    };
                    assert_eq!(
                        response
                            .headers()
                            .get("x-build")
                            .map(|value| value.to_str().expect("text")),
                        expected
                    );
                    response_delivery(FastlyResponseCommitState::Committed, report, Ok(()))
                },
            );
            assert!(matches!(delivery, FastlyRequestDelivery::Detached(_)));
        }
    }

    #[test]
    #[cfg(feature = "test-utils")]
    fn prepare_synthesized_headers_survive_routed_framing_failure() {
        let app = App::new(
            RouterService::builder()
                .get("/", |_ctx: RequestContext| async {
                    Ok::<_, EdgeError>(
                        response_builder()
                            .header("trailer", "private")
                            .body(Body::from("x"))
                            .expect("invalid response"),
                    )
                })
                .build(),
        );
        let result = FastlyService::new(&app).run_request_with_hooks_for_test(
            fastly_request(FastlyMethod::GET, "/", None),
            |_, extensions| {
                let mut fields = HeaderMap::new();
                fields.insert("x-build", "request".parse().expect("field"));
                extensions.insert(
                    edgezero_core::SynthesizedResponseHeaders::new(fields).expect("validated"),
                );
            },
            |_| (),
            |envelope| {
                let Err(failure) = envelope.begin(ResponseEgressFramingMode::HostAutomatic) else {
                    panic!("framing failure");
                };
                let (mut attempt, clock, cause) = failure.into_parts();
                assert!(attempt.begin_fallback(cause));
                let prepared = attempt
                    .prepare_response(
                        ResponseEgressFramingMode::HostAutomatic,
                        &Method::GET,
                        response_builder()
                            .status(StatusCode::INTERNAL_SERVER_ERROR)
                            .body(Body::from("fixed fallback"))
                            .expect("fallback"),
                    )
                    .expect("prepared fallback");
                assert_eq!(prepared.into_response().headers()["x-build"], "request");
                assert!(attempt.begin_writing());
                assert!(attempt.finish_fallback(
                    edgezero_core::ResponseEgressFallbackDisposition::Completed,
                    clock.now()
                ));
                response_delivery(
                    FastlyResponseCommitState::Committed,
                    attempt.into_terminal_report(),
                    Ok(()),
                )
            },
        );
        assert!(matches!(result, FastlyRequestDelivery::Routed { .. }));
    }

    #[test]
    #[cfg(feature = "test-utils")]
    fn detached_ingress_response_skips_routed_response_hook() {
        use edgezero_core::ingress::AdmissionDecision;

        let mut app = build_test_app();
        app.set_ingress_admission_policy(|_head| AdmissionDecision::Refuse {
            completion: edgezero_core::ResponseEgressCompletion::empty(),
            response: response_builder()
                .status(StatusCode::SERVICE_UNAVAILABLE)
                .body(Body::from("refused"))
                .expect("refusal"),
        });
        let finalized = Arc::new(AtomicUsize::new(0));
        let finalized_hook = Arc::clone(&finalized);
        let delivered = Arc::new(AtomicUsize::new(0));
        let delivered_hook = Arc::clone(&delivered);

        let state = FastlyService::new(&app).run_request_with_hooks_for_test(
            fastly_request(FastlyMethod::GET, "/uri", None),
            |_raw, _extensions| {},
            move |_response| {
                finalized_hook.fetch_add(1, Ordering::SeqCst);
                7_u8
            },
            move |envelope| {
                delivered_hook.fetch_add(1, Ordering::SeqCst);
                let (_response, report) = complete_envelope_with_report(envelope);
                response_delivery(FastlyResponseCommitState::Committed, report, Ok(()))
            },
        );

        assert!(matches!(state, FastlyRequestDelivery::Detached(_)));
        assert_eq!(finalized.load(Ordering::SeqCst), 0);
        assert_eq!(delivered.load(Ordering::SeqCst), 1);
    }

    #[test]
    #[cfg(feature = "test-utils")]
    fn dispatch_passes_request_body_to_handlers() {
        let app = build_test_app();
        let req = fastly_request(FastlyMethod::POST, "/mirror", Some(b"echo"));

        let response = complete_envelope(
            FastlyService::new(&app)
                .capture_egress_for_test(req)
                .expect("egress envelope"),
        );

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            block_on(response.into_body().into_bytes_bounded(64)).expect("response body"),
            Bytes::from_static(b"echo")
        );
    }

    #[test]
    #[cfg(feature = "test-utils")]
    fn service_with_config_handle_injects_handle() {
        let app = build_test_app();
        let req = fastly_request(FastlyMethod::GET, "/config", None);
        let handle = ConfigStoreHandle::new(Arc::new(FixedConfigStore("hello from fastly test")));

        let response = complete_envelope(
            FastlyService::new(&app)
                .with_config_handle(handle)
                .capture_egress_for_test(req)
                .expect("egress envelope"),
        );

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            block_on(response.into_body().into_bytes_bounded(64)).expect("response body"),
            Bytes::from_static(b"hello from fastly test")
        );
    }

    #[cfg(feature = "test-utils")]
    fn after_response_router(
        events: &Arc<Mutex<Vec<&'static str>>>,
        budget: Duration,
        started: &Arc<AtomicUsize>,
        dropped: &Arc<AtomicUsize>,
    ) -> RouterService {
        struct TaskDropProbe(Arc<AtomicUsize>);

        impl Drop for TaskDropProbe {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let handler_events = Arc::clone(events);
        let handler_started = Arc::clone(started);
        let handler_dropped = Arc::clone(dropped);
        RouterService::builder()
            .get("/after", move |ctx: RequestContext| {
                let task_events = Arc::clone(&handler_events);
                let task_started = Arc::clone(&handler_started);
                let probe = TaskDropProbe(Arc::clone(&handler_dropped));
                async move {
                    let handle = ctx
                        .extensions()
                        .get::<AfterResponseHandle>()
                        .cloned()
                        .expect("an armed Fastly lifecycle installs the handle");
                    let time = ctx.http_client().expect("outbound client").time();
                    ctx.after_response(budget, async move {
                        let _probe = probe;
                        task_started.fetch_add(1, Ordering::SeqCst);
                        time.wait_until(Deadline::after(Duration::from_millis(10)))
                            .await
                            .expect("timers work inside the callback scope");
                        let nested = handle.schedule(Duration::from_secs(1), async {});
                        task_events
                            .lock()
                            .expect("events")
                            .push(if nested.is_err() {
                                "task"
                            } else {
                                "nested-accepted"
                            });
                    })?;
                    Ok::<_, EdgeError>("queued")
                }
            })
            .build()
    }

    struct HijackingScheduler;

    impl AfterResponseScheduler for HijackingScheduler {
        fn schedule(
            &self,
            _budget: Duration,
            _task: LocalBoxFuture<'static, ()>,
        ) -> Result<(), EdgeError> {
            Err(EdgeError::internal(anyhow::anyhow!(
                "a prepare hook replaced the adapter scheduler"
            )))
        }
    }

    fn run_after_response(
        router: RouterService,
        events: &Arc<Mutex<Vec<&'static str>>>,
        commitment: FastlyResponseCommitState,
    ) -> FastlyRequestDelivery<()> {
        let app = App::new(router);
        let delivery_events = Arc::clone(events);
        let delivered = FastlyService::new(&app).run_request_with_hooks_for_test(
            fastly_request(FastlyMethod::GET, "/after", None),
            |_raw, extensions| {
                // The adapter installs its own handle after the hook's extensions.
                extensions.insert(AfterResponseHandle::new(HijackingScheduler));
            },
            |_response| (),
            move |envelope| {
                let (response, report) = complete_envelope_with_report(envelope);
                assert_eq!(response.status(), StatusCode::OK);
                delivery_events.lock().expect("events").push("deliver");
                response_delivery(commitment, report, Ok(()))
            },
        );
        assert!(matches!(delivered, FastlyRequestDelivery::Routed { .. }));
        delivered
    }

    #[test]
    fn after_response_task_runs_after_delivery_with_timers_and_closed_registration() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let started = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let router = after_response_router(&events, Duration::from_secs(2), &started, &dropped);
        let _delivered = run_after_response(router, &events, FastlyResponseCommitState::Committed);
        assert_eq!(*events.lock().expect("events"), ["deliver", "task"]);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn after_response_task_runs_when_delivery_did_not_commit() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let started = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let router = after_response_router(&events, Duration::from_secs(2), &started, &dropped);
        let delivered =
            run_after_response(router, &events, FastlyResponseCommitState::NotCommitted);
        // The caller may still send a native replacement, after the tasks already ran.
        assert!(delivered.may_send_native_response());
        assert_eq!(*events.lock().expect("events"), ["deliver", "task"]);
    }

    #[test]
    fn after_response_task_runs_through_the_registry_lifecycle_used_by_run_app() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let started = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        let app = App::new(after_response_router(
            &events,
            Duration::from_secs(2),
            &started,
            &dropped,
        ));
        let delivery_events = Arc::clone(&events);
        let delivered = run_request_with_registries_and_hooks_for_test(
            &app,
            StoresMetadata::default(),
            fastly_request(FastlyMethod::GET, "/after", None),
            |_raw, extensions| {
                extensions.insert(AfterResponseHandle::new(HijackingScheduler));
            },
            |_response| (),
            move |envelope| {
                let (response, report) = complete_envelope_with_report(envelope);
                assert_eq!(response.status(), StatusCode::OK);
                delivery_events.lock().expect("events").push("deliver");
                response_delivery(FastlyResponseCommitState::Committed, report, Ok(()))
            },
        );
        assert!(matches!(delivered, FastlyRequestDelivery::Routed { .. }));
        assert_eq!(*events.lock().expect("events"), ["deliver", "task"]);
    }

    #[test]
    fn after_response_task_can_start_outbound_requests_after_delivery() {
        let outcome = Arc::new(Mutex::new(None));
        let handler_outcome = Arc::clone(&outcome);
        let router = RouterService::builder()
            .get("/after", move |ctx: RequestContext| {
                let task_outcome = Arc::clone(&handler_outcome);
                async move {
                    let client = ctx.http_client().expect("outbound client");
                    ctx.after_response(Duration::from_secs(2), async move {
                        let request = OutboundRequest::get("http://127.0.0.1:9/after-response")
                            .expect("request")
                            .timeout(Duration::from_secs(1));
                        // A closed outbound scope fails before any exchange and carries no
                        // provider detail; reaching Fastly's transport (a refused backend
                        // here) yields a Fastly provider failure.
                        let reached_transport = match client.send(request).await {
                            Ok(_response) => true,
                            Err(error) => error.provider_failure_detail().is_some_and(|detail| {
                                detail.adapter() == ProviderFailureAdapter::Fastly
                            }),
                        };
                        *task_outcome.lock().expect("outcome") = Some(reached_transport);
                    })?;
                    Ok::<_, EdgeError>("queued")
                }
            })
            .build();
        let events = Arc::new(Mutex::new(Vec::new()));
        let _delivered = run_after_response(router, &events, FastlyResponseCommitState::Committed);
        let reached_transport = outcome
            .lock()
            .expect("outcome")
            .expect("the task's outbound request completed");
        assert!(
            reached_transport,
            "the task's request reached Fastly's transport after delivery"
        );
    }

    struct FollowUpLayout;

    impl RecordKeyLayout for FollowUpLayout {
        fn id(&self) -> &'static str {
            "after-response-contract"
        }

        fn partition_prefix<'key>(&self, key: &'key str) -> Result<&'key str, KvError> {
            key.find('/')
                .and_then(|split| key.get(..=split))
                .ok_or_else(|| KvError::Validation("missing group".to_owned()))
        }

        fn validate(&self) -> Result<(), KvError> {
            Ok(())
        }

        fn validate_partition(&self, prefix: &str) -> Result<(), KvError> {
            match prefix.strip_suffix('/') {
                Some(group) if !group.is_empty() && !group.contains('/') => Ok(()),
                _ => Err(KvError::Validation("invalid group".to_owned())),
            }
        }

        fn version(&self) -> u32 {
            1
        }
    }

    fn follow_up_records() -> RecordHandle {
        let layout = RecordLayout::new(FollowUpLayout).expect("layout");
        KvHandle::new(Arc::new(
            FastlyKvStore::open_records("cache", layout).expect("Viceroy cache store"),
        ))
        .require_records()
        .expect("record handle")
    }

    // CI runs this binary under a bare `viceroy run`, which has no KV stores. Run it from
    // `crates/edgezero-adapter-fastly`, whose runner loads the demo `fastly.toml` and its
    // `cache` store: `cargo test --features fastly,test-utils --test contract -- --ignored`.
    #[test]
    #[ignore = "needs a Viceroy config that declares the `cache` KV store"]
    fn after_response_task_guarded_record_write_lands_after_delivery() {
        const KEY: &str = "after-response/follow-up";
        block_on(follow_up_records().delete(KEY)).expect("reset follow-up");
        let events = Arc::new(Mutex::new(Vec::new()));
        let outcome = Arc::new(Mutex::new(None));
        let handler_events = Arc::clone(&events);
        let handler_outcome = Arc::clone(&outcome);
        let router = RouterService::builder()
            .get("/after", move |ctx: RequestContext| {
                let task_events = Arc::clone(&handler_events);
                let task_outcome = Arc::clone(&handler_outcome);
                async move {
                    let records = follow_up_records();
                    ctx.after_response(Duration::from_secs(2), async move {
                        let write = RecordWrite {
                            body: b"synced",
                            metadata: None,
                            ttl: None,
                            mode: RecordWriteMode::Add,
                        };
                        let result = records.insert(KEY, write).await;
                        task_events.lock().expect("events").push("write");
                        *task_outcome.lock().expect("outcome") =
                            Some(result.map_err(|error| error.to_string()));
                    })?;
                    Ok::<_, EdgeError>("queued")
                }
            })
            .build();
        let _delivered = run_after_response(router, &events, FastlyResponseCommitState::Committed);
        assert_eq!(*events.lock().expect("events"), ["deliver", "write"]);
        assert_eq!(
            *outcome.lock().expect("outcome"),
            Some(Ok(RecordWriteOutcome::Written)),
            "the guarded Add inside the task was acknowledged"
        );
        let stored = block_on(follow_up_records().lookup(KEY))
            .expect("lookup")
            .expect("the follow-up record is visible after the lifecycle");
        assert_eq!(stored.body.as_ref(), b"synced");
    }

    #[test]
    fn after_response_budget_cancels_a_started_task() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let started = Arc::new(AtomicUsize::new(0));
        let dropped = Arc::new(AtomicUsize::new(0));
        // The task needs 10 ms for its timer; a 1 ms budget cancels it after it started.
        let router = after_response_router(&events, Duration::from_millis(1), &started, &dropped);
        let _delivered = run_after_response(router, &events, FastlyResponseCommitState::Committed);
        assert_eq!(started.load(Ordering::SeqCst), 1, "the task started");
        assert_eq!(
            dropped.load(Ordering::SeqCst),
            1,
            "the budget dropped the task"
        );
        assert_eq!(
            *events.lock().expect("events"),
            ["deliver"],
            "the task never finished"
        );
    }

    mod ingress_contract {
        use std::collections::VecDeque;
        use std::io::{self, Read};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        use edgezero_adapter_fastly::request::{
            dispatch_ingress_reader_for_test, dispatch_ingress_source_error_for_test,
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
        use edgezero_core::router::RouteResolution;
        use edgezero_core::time::{MonotonicClock, MonotonicInstant};

        use super::*;

        #[test]
        fn admission_abort() {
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
                    Ok(Cursor::new(Vec::<u8>::new()))
                },
                move |_response| {
                    observed_delivery_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            )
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

        #[test]
        fn policy_decisions_preserve_closed_delivery_without_finalization() {
            for mode in ["refuse", "admission-abort", "detached-abort"] {
                let mut app = build_test_app();
                let completed = Arc::new(Mutex::new(Vec::new()));
                let completed_hook = Arc::clone(&completed);
                let observed = Arc::new(Mutex::new(Vec::new()));
                app.set_response_egress_observer(RecordingEgressObserver(Arc::clone(&observed)));
                let admitted = Arc::new(AtomicUsize::new(0));
                let admitted_hook = Arc::clone(&admitted);
                let detached = Arc::new(AtomicUsize::new(0));
                let detached_hook = Arc::clone(&detached);
                app.set_ingress_admission_policy(move |_| {
                    admitted_hook.fetch_add(1, Ordering::SeqCst);
                    if mode != "refuse" {
                        return AdmissionDecision::Abort;
                    }
                    let reports = Arc::clone(&completed_hook);
                    AdmissionDecision::Refuse {
                        completion: ResponseEgressCompletion::new(move |report| {
                            reports.lock().unwrap().push(report.clone());
                        }),
                        response: response_builder()
                            .status(StatusCode::FORBIDDEN)
                            .body(Body::empty())
                            .unwrap(),
                    }
                });
                app.set_detached_response_egress_decision_factory(move |_| {
                    detached_hook.fetch_add(1, Ordering::SeqCst);
                    DetachedResponseEgressDecision::Abort
                });
                let path = if mode == "detached-abort" {
                    format!("/{}", "a".repeat(9000))
                } else {
                    "/uri".to_owned()
                };
                let finalized = Arc::new(AtomicUsize::new(0));
                let finalized_hook = Arc::clone(&finalized);
                let delivered = Arc::new(AtomicUsize::new(0));
                let delivered_hook = Arc::clone(&delivered);
                let result = FastlyService::new(&app).run_request_with_hooks_for_test(
                    fastly_request(FastlyMethod::GET, &path, None),
                    |_, _| {},
                    move |_| {
                        finalized_hook.fetch_add(1, Ordering::SeqCst);
                    },
                    move |envelope| {
                        delivered_hook.fetch_add(1, Ordering::SeqCst);
                        let (response, report) = complete_envelope_with_report(envelope);
                        assert_eq!(response.status(), StatusCode::FORBIDDEN);
                        response_delivery(FastlyResponseCommitState::Committed, report, Ok(()))
                    },
                );
                assert_eq!(finalized.load(Ordering::SeqCst), 0, "{mode}");
                assert_eq!(
                    admitted.load(Ordering::SeqCst),
                    usize::from(mode != "detached-abort"),
                    "{mode}"
                );
                assert_eq!(
                    detached.load(Ordering::SeqCst),
                    usize::from(mode == "detached-abort"),
                    "{mode}"
                );
                assert!(!result.may_send_native_response(), "{mode}");
                assert!(observed.lock().unwrap().is_empty(), "{mode}");
                let reports = completed.lock().unwrap();
                if mode == "refuse" {
                    let FastlyRequestDelivery::Detached(delivery) = result else {
                        panic!("detached refusal");
                    };
                    assert_eq!(delivered.load(Ordering::SeqCst), 1);
                    assert_eq!(delivery.commitment(), FastlyResponseCommitState::Committed);
                    assert_eq!(
                        delivery.report().body_kind,
                        edgezero_core::ResponseEgressBodyKind::Application
                    );
                    assert_eq!(delivery.report().outcome, ResponseEgressOutcome::Completed);
                    assert_eq!(reports.as_slice(), &[delivery.report().clone()]);
                } else {
                    assert!(matches!(result, FastlyRequestDelivery::Aborted), "{mode}");
                    assert_eq!(delivered.load(Ordering::SeqCst), 0);
                    assert!(reports.is_empty());
                }
            }
        }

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

        struct TrackedReader {
            body_reads: Arc<AtomicUsize>,
            chunks: VecDeque<Bytes>,
            expire_on_read: Option<(Arc<Mutex<MonotonicInstant>>, MonotonicInstant)>,
            grant_drops: Arc<AtomicUsize>,
            _source_drop: DropSignal,
        }

        struct ErrorReader {
            body_reads: Arc<AtomicUsize>,
            grant_drops: Arc<AtomicUsize>,
            _source_drop: DropSignal,
        }

        #[expect(
            clippy::missing_trait_methods,
            reason = "the test source only needs the production wrapper's read method"
        )]
        impl Read for ErrorReader {
            fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
                if self.grant_drops.load(Ordering::SeqCst) != 0 {
                    return Err(io::Error::other("ingress grant dropped during body read"));
                }
                self.body_reads.fetch_add(1, Ordering::SeqCst);
                Err(io::Error::other("fastly ingress source failure"))
            }
        }

        #[expect(
            clippy::missing_trait_methods,
            reason = "the test source only needs the production wrapper's read method"
        )]
        impl Read for TrackedReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.grant_drops.load(Ordering::SeqCst) != 0 {
                    return Err(io::Error::other("ingress grant dropped during body read"));
                }
                self.body_reads.fetch_add(1, Ordering::SeqCst);
                if let Some((now, deadline)) = &self.expire_on_read {
                    *now.lock()
                        .map_err(|_poisoned| io::Error::other("clock lock poisoned"))? = *deadline;
                }
                let Some(chunk) = self.chunks.pop_front() else {
                    return Ok(0);
                };
                if chunk.len() > buf.len() {
                    return Err(io::Error::other("test chunk exceeds read buffer"));
                }
                buf[..chunk.len()].copy_from_slice(&chunk);
                Ok(chunk.len())
            }
        }

        fn tracked_reader(
            chunks: Vec<Bytes>,
            grant_drops: &Arc<AtomicUsize>,
            source_drops: &Arc<AtomicUsize>,
            body_reads: &Arc<AtomicUsize>,
            expire_on_read: Option<(Arc<Mutex<MonotonicInstant>>, MonotonicInstant)>,
        ) -> TrackedReader {
            TrackedReader {
                body_reads: Arc::clone(body_reads),
                chunks: chunks.into(),
                expire_on_read,
                grant_drops: Arc::clone(grant_drops),
                _source_drop: DropSignal(Arc::clone(source_drops)),
            }
        }

        fn error_reader(
            grant_drops: &Arc<AtomicUsize>,
            source_drops: &Arc<AtomicUsize>,
            body_reads: &Arc<AtomicUsize>,
        ) -> ErrorReader {
            ErrorReader {
                body_reads: Arc::clone(body_reads),
                grant_drops: Arc::clone(grant_drops),
                _source_drop: DropSignal(Arc::clone(source_drops)),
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
                        b"fastly overflow\0response",
                    ),
                    on_timeout: terminal_response(
                        StatusCode::GATEWAY_TIMEOUT,
                        "timeout",
                        b"fastly timeout response\n",
                    ),
                }
            });
            (app, handler_calls, middleware_calls)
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

        fn assert_no_route_dispatch(handler_calls: &AtomicUsize, middleware_calls: &AtomicUsize) {
            assert_eq!(handler_calls.load(Ordering::SeqCst), 0);
            assert_eq!(middleware_calls.load(Ordering::SeqCst), 0);
        }

        fn complete_response(envelope: ResponseEgressEnvelope) -> Response {
            let Ok((prepared, _policy, mut attempt, clock)) =
                envelope.begin(ResponseEgressFramingMode::HostAutomatic)
            else {
                panic!("test egress envelope must prepare");
            };
            assert!(attempt.begin_writing());
            assert!(attempt.terminate(ResponseEgressOutcome::HostHandoff, clock.now()));
            prepared.into_response()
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

            let egress = dispatch_ingress_reader_for_test(
                &app,
                Method::GET,
                "/too-long".parse().expect("URI"),
                Cursor::new(Vec::<u8>::new()),
            )
            .expect("typed response");
            let response = complete_response(egress);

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

            let error = dispatch_ingress_with_for_test(
                &app,
                Method::GET,
                "/too-long".parse().expect("URI"),
                move || {
                    observed_source_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(Cursor::new(Vec::<u8>::new()))
                },
                move |_egress| {
                    observed_delivery_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            )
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
            let response_status = Arc::new(Mutex::new(None));
            let observed_response_status = Arc::clone(&response_status);

            dispatch_ingress_with_for_test(
                &app,
                Method::GET,
                "/known".parse().expect("URI"),
                move || {
                    observed_source_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(Cursor::new(Vec::<u8>::new()))
                },
                move |egress| {
                    *observed_response_status.lock().expect("status lock") =
                        Some(complete_response(egress).status());
                    Ok(())
                },
            )
            .expect("typed policy error response");

            assert_eq!(
                *response_status.lock().expect("status lock"),
                Some(StatusCode::INTERNAL_SERVER_ERROR)
            );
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

            let error = dispatch_ingress_with_for_test(
                &app,
                Method::GET,
                "/known".parse().expect("URI"),
                move || {
                    observed_source_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(Cursor::new(Vec::<u8>::new()))
                },
                move |_egress| {
                    observed_delivery_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            )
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

            let egress = dispatch_ingress_source_error_for_test(
                &app,
                Method::GET,
                "/owned".parse().expect("URI"),
            )
            .expect("owned error egress");
            let response = complete_response(egress);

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

        fn assert_terminal_response(
            response: Response,
            status: StatusCode,
            expected_headers: &HeaderMap,
            body: &[u8],
        ) {
            assert_eq!(response.status(), status);
            assert_eq!(response.headers(), expected_headers);
            assert_eq!(
                block_on(response.into_body().into_bytes_bounded(body.len()))
                    .expect("terminal body"),
                Bytes::copy_from_slice(body)
            );
        }

        #[test]
        fn exact_cap_preserves_not_found_and_method_not_allowed() {
            for (path, expected_status) in [
                ("/missing", StatusCode::NOT_FOUND),
                ("/known", StatusCode::METHOD_NOT_ALLOWED),
            ] {
                let grant_drops = Arc::new(AtomicUsize::new(0));
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_reads = Arc::new(AtomicUsize::new(0));
                let (app, handler_calls, middleware_calls) =
                    fallback_app(4, Duration::from_secs(30), &grant_drops);
                let reader = tracked_reader(
                    vec![Bytes::from_static(b"ab"), Bytes::from_static(b"cd")],
                    &grant_drops,
                    &source_drops,
                    &body_reads,
                    None,
                );

                let response = complete_response(
                    dispatch_ingress_reader_for_test(
                        &app,
                        Method::POST,
                        path.parse().expect("URI"),
                        reader,
                    )
                    .expect("egress envelope"),
                );

                assert_eq!(response.status(), expected_status);
                if expected_status == StatusCode::METHOD_NOT_ALLOWED {
                    assert_eq!(
                        response.headers().get("allow").expect("Allow header"),
                        "GET, HEAD"
                    );
                }
                assert_eq!(body_reads.load(Ordering::SeqCst), 3);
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
                let body_reads = Arc::new(AtomicUsize::new(0));
                let (app, handler_calls, middleware_calls) =
                    fallback_app(4, Duration::from_secs(30), &grant_drops);
                let reader = tracked_reader(
                    vec![Bytes::from_static(b"abcd"), Bytes::from_static(b"e")],
                    &grant_drops,
                    &source_drops,
                    &body_reads,
                    None,
                );

                let response = complete_response(
                    dispatch_ingress_reader_for_test(
                        &app,
                        Method::POST,
                        path.parse().expect("URI"),
                        reader,
                    )
                    .expect("egress envelope"),
                );

                assert_terminal_response(
                    response,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &terminal_headers("overflow"),
                    b"fastly overflow\0response",
                );
                assert_eq!(body_reads.load(Ordering::SeqCst), 2);
                assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[test]
        fn standard_service_enforces_fallback_overflow() {
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let (app, handler_calls, middleware_calls) =
                fallback_app(4, Duration::from_secs(30), &grant_drops);
            let request = fastly_request(FastlyMethod::POST, "/missing", Some(b"abcde"));

            let response = complete_response(
                FastlyService::new(&app)
                    .capture_egress_for_test(request)
                    .expect("egress envelope"),
            );

            assert_terminal_response(
                response,
                StatusCode::UNPROCESSABLE_ENTITY,
                &terminal_headers("overflow"),
                b"fastly overflow\0response",
            );
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_no_route_dispatch(&handler_calls, &middleware_calls);
        }

        #[test]
        fn cooperative_pre_read_expiry_preserves_application_response() {
            for path in ["/missing", "/known"] {
                let grant_drops = Arc::new(AtomicUsize::new(0));
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_reads = Arc::new(AtomicUsize::new(0));
                let start = MonotonicInstant::now();
                let (mut app, handler_calls, middleware_calls) =
                    fallback_app(4, Duration::ZERO, &grant_drops);
                app.set_monotonic_clock(MonotonicClock::new(move || start));
                let reader = tracked_reader(
                    vec![Bytes::from_static(b"body")],
                    &grant_drops,
                    &source_drops,
                    &body_reads,
                    None,
                );

                let response = complete_response(
                    dispatch_ingress_reader_for_test(
                        &app,
                        Method::POST,
                        path.parse().expect("URI"),
                        reader,
                    )
                    .expect("egress envelope"),
                );

                assert_terminal_response(
                    response,
                    StatusCode::GATEWAY_TIMEOUT,
                    &terminal_headers("timeout"),
                    b"fastly timeout response\n",
                );
                assert_eq!(body_reads.load(Ordering::SeqCst), 0);
                assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[test]
        fn cooperative_post_read_expiry_preserves_application_response() {
            for path in ["/missing", "/known"] {
                let grant_drops = Arc::new(AtomicUsize::new(0));
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_reads = Arc::new(AtomicUsize::new(0));
                let start = MonotonicInstant::now();
                let deadline = start.checked_add(Duration::from_secs(1)).expect("deadline");
                let now = Arc::new(Mutex::new(start));
                let observed_now = Arc::clone(&now);
                let (mut app, handler_calls, middleware_calls) =
                    fallback_app(4, Duration::from_secs(1), &grant_drops);
                app.set_monotonic_clock(MonotonicClock::new(move || {
                    *observed_now.lock().expect("clock lock")
                }));
                let reader = tracked_reader(
                    vec![Bytes::from_static(b"body")],
                    &grant_drops,
                    &source_drops,
                    &body_reads,
                    Some((now, deadline)),
                );

                let response = complete_response(
                    dispatch_ingress_reader_for_test(
                        &app,
                        Method::POST,
                        path.parse().expect("URI"),
                        reader,
                    )
                    .expect("egress envelope"),
                );

                assert_terminal_response(
                    response,
                    StatusCode::GATEWAY_TIMEOUT,
                    &terminal_headers("timeout"),
                    b"fastly timeout response\n",
                );
                assert_eq!(body_reads.load(Ordering::SeqCst), 1);
                assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        #[test]
        fn saturated_fallback_refuses_without_reading_body() {
            for path in ["/missing", "/known"] {
                let grant_drops = Arc::new(AtomicUsize::new(0));
                let source_drops = Arc::new(AtomicUsize::new(0));
                let body_reads = Arc::new(AtomicUsize::new(0));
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
                            .body(Body::from("fastly unavailable\n"))
                            .expect("refusal response"),
                    }
                });
                let reader = tracked_reader(
                    vec![Bytes::from_static(b"body")],
                    &grant_drops,
                    &source_drops,
                    &body_reads,
                    None,
                );

                let response = complete_response(
                    dispatch_ingress_reader_for_test(
                        &app,
                        Method::POST,
                        path.parse().expect("URI"),
                        reader,
                    )
                    .expect("egress envelope"),
                );

                let mut expected_headers = HeaderMap::new();
                expected_headers.insert("x-ingress-refusal", HeaderValue::from_static("saturated"));
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(response.headers(), &expected_headers);
                assert_eq!(
                    block_on(response.into_body().into_bytes_bounded(64)).expect("response body"),
                    Bytes::from_static(b"fastly unavailable\n")
                );
                assert_eq!(body_reads.load(Ordering::SeqCst), 0);
                assert_eq!(grant_drops.load(Ordering::SeqCst), 0);
                assert_eq!(source_drops.load(Ordering::SeqCst), 1);
                assert_eq!(completion_calls.load(Ordering::SeqCst), 1);
                assert_no_route_dispatch(&handler_calls, &middleware_calls);
            }
        }

        // Fastly exposes the inbound body as synchronous `Read`; there is no
        // pending future boundary at which a poll-then-drop cancellation can be
        // represented. Source-error termination is the available lifecycle seam.
        #[test]
        fn synchronous_source_error_uses_fastly_response_boundary_and_releases_lifecycle() {
            let grant_drops = Arc::new(AtomicUsize::new(0));
            let source_drops = Arc::new(AtomicUsize::new(0));
            let body_reads = Arc::new(AtomicUsize::new(0));
            let (app, handler_calls, middleware_calls) =
                fallback_app(4, Duration::from_secs(30), &grant_drops);
            let reader = error_reader(&grant_drops, &source_drops, &body_reads);

            let response = complete_response(
                dispatch_ingress_reader_for_test(
                    &app,
                    Method::POST,
                    "/missing".parse().expect("URI"),
                    reader,
                )
                .expect("egress envelope"),
            );

            assert_terminal_response(
                response,
                StatusCode::INTERNAL_SERVER_ERROR,
                &internal_error_headers(),
                br#"{"error":{"kind":"internal","message":"internal server error","status":500}}"#,
            );
            assert_eq!(body_reads.load(Ordering::SeqCst), 1);
            assert_eq!(grant_drops.load(Ordering::SeqCst), 1);
            assert_eq!(source_drops.load(Ordering::SeqCst), 1);
            assert_no_route_dispatch(&handler_calls, &middleware_calls);
        }
    }
}

#[cfg(test)]
#[cfg(feature = "test-utils")]
#[cfg_attr(
    all(feature = "fastly", target_arch = "wasm32"),
    expect(
        clippy::arbitrary_source_item_ordering,
        reason = "the target-runtime probe follows shared batch contracts"
    )
)]
mod outbound_contract_tests {
    use bytes::Bytes;
    use edgezero_adapter_fastly::outbound::validate_batch_request_for_test;
    use edgezero_core::body::Body;
    use edgezero_core::http::{Method, Uri};
    use edgezero_core::outbound::OutboundRequest;
    use futures_util::stream;
    use std::time::Duration;

    #[test]
    fn public_destination_is_rejected_in_preflight() {
        let request = edgezero_core::OutboundRequest::get("https://example.com/resource")
            .expect("request")
            .require_public_destination();
        let error = validate_batch_request_for_test(&request).expect_err("unsupported");
        assert_eq!(error.kind(), "not_implemented");
    }

    #[test]
    fn image_optimizer_batch_rejection_precedes_other_preflight() {
        let request = OutboundRequest::get("https://example.com/image")
            .unwrap()
            .image_optimizer(edgezero_core::OutboundImageOptimizerOptions::new())
            .body(Body::from_stream(stream::pending()))
            .timeout(Duration::ZERO);
        let error =
            validate_batch_request_for_test(&request).expect_err("unsupported batch option");
        assert!(error.message().contains("image_optimizer"));
        assert!(error.message().contains("fastly"));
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
    fn batch_preflight_rejects_streamed_slots_without_poisoning_siblings() {
        let requests = [
            request().body(Bytes::from_static(b"first")),
            request().body(Body::stream(stream::once(async {
                Bytes::from_static(b"streamed")
            }))),
            request().stream_response(),
            request().body(Bytes::from_static(b"last")),
        ];
        let outcomes: Vec<_> = requests
            .iter()
            .map(validate_batch_request_for_test)
            .collect();

        let accepted: Vec<_> = outcomes.iter().map(Result::is_ok).collect();
        assert_eq!(accepted, vec![true, false, false, true]);
    }

    #[cfg(all(feature = "fastly", target_arch = "wasm32"))]
    mod runtime_tests {
        use std::time::Duration;

        use edgezero_adapter_fastly::outbound::FastlyOutboundClient;
        use edgezero_core::HttpClient;
        use edgezero_core::error::EdgeError;
        use edgezero_core::time::Deadline;
        // Exercise provider preflight without a Tokio runtime.
        use futures::executor::block_on;

        use super::*;

        #[test]
        fn image_optimizer_unavailable_is_typed_on_viceroy() {
            let request = OutboundRequest::get("http://127.0.0.1:9/native-image")
                .unwrap()
                .image_optimizer(
                    edgezero_core::OutboundImageOptimizerOptions::new()
                        .region(edgezero_core::OutboundImageOptimizerRegion::UsEast),
                )
                .stream_response()
                .timeout(Duration::from_secs(5));
            let error =
                block_on(HttpClient::with_client(FastlyOutboundClient::new()).send(request))
                    .expect_err("Viceroy has no optimizer");
            assert!(matches!(
                error,
                EdgeError::BadGateway {
                    reason: edgezero_core::BadGatewayReason::ImageOptimizerUnavailable,
                    ..
                }
            ));
            assert!(matches!(
                error.provider_failure_detail(),
                Some(edgezero_core::ProviderFailureDetail::Fastly {
                    cause: edgezero_core::FastlyFailureCause::ImageOptimizerUnsupported,
                    ..
                })
            ));
            assert!(!error.message().contains("127.0.0.1"));
        }

        #[test]
        fn request_preparation_consumes_entry_budget() {
            use std::sync::atomic::{AtomicUsize, Ordering};
            use std::sync::{Arc, Mutex};
            use std::task::Poll;

            for selected in [
                edgezero_core::BudgetSource::PerCallTimeout,
                edgezero_core::BudgetSource::RequestDeadline,
            ] {
                for streamed in [false, true] {
                    let started_at = edgezero_core::MonotonicInstant::now();
                    let observed = Arc::new(Mutex::new(started_at));
                    let clock_now = Arc::clone(&observed);
                    let time = edgezero_core::OutboundTime::new(
                        edgezero_core::MonotonicClock::new(move || *clock_now.lock().unwrap()),
                        |_, _| panic!("preexpired requests must not register timers"),
                    );
                    let client = HttpClient::with_client(FastlyOutboundClient::with_time(time));
                    let polls = Arc::new(AtomicUsize::new(0));
                    let source_polls = Arc::clone(&polls);
                    let body = if streamed {
                        Body::from_stream(stream::poll_fn(move |_cx| {
                            source_polls.fetch_add(1, Ordering::SeqCst);
                            Poll::Pending
                        }))
                    } else {
                        Body::from(Bytes::from_static(b"body"))
                    };
                    let mut outbound = request().body(body).timeout(Duration::from_secs(1));
                    if selected == edgezero_core::BudgetSource::RequestDeadline {
                        outbound = outbound.deadline(Deadline::at_instant(
                            started_at.checked_add(Duration::from_millis(500)).unwrap(),
                        ));
                    }
                    let send = client.send(outbound);
                    *observed.lock().unwrap() =
                        started_at.checked_add(Duration::from_secs(2)).unwrap();
                    assert!(matches!(
                        block_on(send),
                        Err(EdgeError::GatewayTimeout { cause, .. }) if cause == selected
                    ));
                    assert_eq!(polls.load(Ordering::SeqCst), 0);
                }
            }
        }

        #[test]
        fn expired_observation_cutoff_leaves_slot_unresolved() {
            let now = edgezero_core::MonotonicInstant::now();
            let time = edgezero_core::OutboundTime::new(
                edgezero_core::MonotonicClock::new(move || now),
                |_, _| panic!("expired cutoff must not register an outbound timer"),
            );
            let client = HttpClient::with_client(FastlyOutboundClient::with_time(time));
            let request = request().body(Bytes::from_static(b"body"));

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
                Some(edgezero_core::OutboundCollectedSlot::Unresolved)
            ));
        }
    }
}

#[cfg(test)]
#[cfg(all(feature = "fastly", target_arch = "wasm32"))]
mod timing_tests {
    #[test]
    fn request_timing_clock_handle_and_attachment_work_on_runtime() {
        super::request_timing_tests::clock_handle_and_attachment_work_on_runtime();
    }

    #[test]
    fn request_timing_clock_advances_in_viceroy_harness() {
        use std::time::{Duration, SystemTime};

        let deadline = SystemTime::now() + Duration::from_secs(2);
        super::request_timing_tests::clock_advances_on_local_runtime(|| {
            SystemTime::now() >= deadline
        });
    }
}

#[cfg(test)]
#[cfg(all(feature = "fastly", target_arch = "wasm32"))]
#[path = "../../edgezero-core/tests/support/request_timing.rs"]
mod request_timing_tests;
