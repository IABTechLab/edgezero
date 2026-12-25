//! Real hostcall control for `viceroy run` on wasm32-wasip1. Running the same
//! guest with `viceroy serve` and two sequential requests also checks reuse.

#![cfg(all(feature = "fastly", target_arch = "wasm32", target_env = "p1"))]

#[cfg(test)]
mod runtime {
    use std::time::Duration;

    use edgezero_adapter_fastly::delivery::{FastlyRequestDelivery, FastlyResponseCommitState};
    use edgezero_adapter_fastly::events::event_registry;
    use edgezero_adapter_fastly::lifecycle::serve_custom;
    use edgezero_adapter_fastly::request::FastlyService;
    use edgezero_adapter_fastly::{FASTLY_PLATFORM, Serve};
    use edgezero_core::app::{App, Hooks};
    use edgezero_core::context::RequestContext;
    use edgezero_core::events::testing::submit_utf8_records;
    use edgezero_core::events::{EventBindings, EventError, EventWriter};
    use edgezero_core::http::Method;
    use edgezero_core::manifest::{LogLevel, ResolvedLoggingConfig};
    use edgezero_core::router::RouterService;
    use edgezero_core::{EdgeError, action};
    use futures::executor::block_on;

    struct TestApp;

    #[expect(
        clippy::missing_trait_methods,
        reason = "unrelated hooks use their defaults"
    )]
    impl Hooks for TestApp {
        fn logging_for(_adapter: &str) -> ResolvedLoggingConfig {
            ResolvedLoggingConfig {
                endpoint: Some("event_fixture_diagnostics".to_owned()),
                echo_stdout: Some(true),
                level: LogLevel::Off,
            }
        }

        fn routes() -> Result<RouterService, EdgeError> {
            Ok(RouterService::builder()
                .route("/", Method::GET, route)
                .build())
        }
    }

    #[action]
    async fn route(ctx: RequestContext) -> Result<&'static str, EdgeError> {
        let registry = ctx.events();
        let writer = registry.writer("warehouse").map_err(EdgeError::internal)?;
        writer
            .write("from request code")
            .await
            .map_err(EdgeError::internal)?;
        Ok("event callback routed")
    }

    #[test]
    fn sends_application_events_inside_and_after_dispatch() {
        let mut previous_writer: Option<Box<dyn EventWriter>> = None;
        let summary = serve_custom::<TestApp, App, _, fastly::Error>(
            Serve::new()
                .with_max_requests(2)
                .with_timeout(Duration::from_secs(2)),
            |request, sandbox| {
                if let Some(writer) = previous_writer.take() {
                    assert_eq!(
                        block_on(writer.write("stale record")),
                        Err(EventError::ScopeClosed)
                    );
                }
                sandbox.initialize(|| App::build::<TestApp>(FASTLY_PLATFORM))?;
                assert_eq!(sandbox.initialization_attempts(), 1);
                let endpoint = format!("event_fixture_{}", sandbox.requests());
                let bindings: EventBindings = serde_json::from_value(serde_json::json!({
                    "destinations": { "warehouse": { "fastly": { "endpoint": endpoint } } }
                }))?;
                let registry = event_registry(&bindings)?;
                let result = FastlyService::new(sandbox.state().expect("retained app"))
                    .send_request_with_hooks(
                        request,
                        |_request, extensions| {
                            extensions.insert(registry.clone());
                        },
                        |_response| (),
                    );
                let FastlyRequestDelivery::Routed { delivery, .. } = result else {
                    panic!("fixture must dispatch a routed response");
                };
                assert_eq!(delivery.commitment(), FastlyResponseCommitState::Committed);
                assert_eq!(delivery.error(), None);
                let writer = registry.writer("warehouse")?;
                assert_eq!(writer.capabilities().max_record_bytes, None);
                assert_eq!(
                    block_on(writer.write("literal LF\n")),
                    Err(EventError::UnrepresentableRecord)
                );
                block_on(submit_utf8_records(writer.as_ref()))?;
                previous_writer = Some(writer);
                Ok(())
            },
        );
        summary.into_result().expect("successful custom callback");
        let writer = previous_writer.expect("first request served");
        assert_eq!(
            block_on(writer.write("outside callback")),
            Err(EventError::ScopeClosed)
        );
    }
}
