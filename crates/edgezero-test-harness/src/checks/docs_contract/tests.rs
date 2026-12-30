use super::rust_shape::{
    Shape, example_error, header_normalization_error, live_outbound_error, production_code,
    signature_error,
};
use super::*;

#[test]
fn observation_cutoff_signatures_and_examples_match_the_retired_cases() {
    let signatures = &[
        (
            "fn dispatch_budget(request: Request, observation_cutoff: Deadline) {}",
            1,
            Shape::Plain,
            0,
            None,
        ),
        (
            "fn dispatch_budget(request: Request, observation_cutoff: edgezero_core :: Deadline) {}",
            1,
            Shape::Plain,
            0,
            None,
        ),
        (
            "fn dispatch_budget(request: Request, observation_cutoff: Option < edgezero_core :: Deadline >) {}",
            1,
            Shape::Optional,
            0,
            None,
        ),
        (
            "fn dispatch_budget(request: Request, observation_cutoff: Option<Deadline>) {}",
            1,
            Shape::Plain,
            0,
            Some("dispatch_budget must use plain observation_cutoff: Deadline in 1 signature(s)"),
        ),
        (
            "fn dispatch_budget(request: Request, observation_cutoff: Deadline) {}",
            1,
            Shape::Optional,
            0,
            Some(
                "dispatch_budget must use optional observation_cutoff: Deadline in 1 signature(s)",
            ),
        ),
        (
            "fn dispatch_budget(request: Request, cutoff: Deadline) {}",
            1,
            Shape::Plain,
            0,
            Some("dispatch_budget must use plain observation_cutoff: Deadline in 1 signature(s)"),
        ),
        (
            "fn dispatch_budget(request: Request, _cutoff: edgezero_core::Deadline) {}",
            1,
            Shape::Plain,
            0,
            Some("dispatch_budget must use plain observation_cutoff: Deadline in 1 signature(s)"),
        ),
        (
            "fn dispatch_budget(request: Request, batch_cutoff: Option < Deadline >) {}",
            1,
            Shape::Optional,
            0,
            Some(
                "dispatch_budget must use optional observation_cutoff: Deadline in 1 signature(s)",
            ),
        ),
        (
            "fn dispatch_budget(request: Request, cutoff: Deadline, observation_cutoff: Deadline) {}",
            1,
            Shape::Plain,
            0,
            Some("dispatch_budget must use plain observation_cutoff: Deadline in 1 signature(s)"),
        ),
        (
            "fn dispatch_budget(x: Request, observation_cutoff: Deadline) {}\n/*\nlet cutoff = deadline();\nfn dispatch_budget(x: Request, cutoff: Deadline) {}\n*/",
            1,
            Shape::Plain,
            0,
            None,
        ),
        (
            "fn dispatch_budget(x: Request, observation_cutoff: Deadline) {}\nconst TEXT: &str = r#\"\nlet cutoff = deadline();\nfn dispatch_budget(x: Request, cutoff: Deadline) {}\n\"#;",
            1,
            Shape::Plain,
            0,
            None,
        ),
    ];
    for &(source, count, shape, unused, error) in signatures {
        assert_eq!(
            signature_error(source, "dispatch_budget", count, shape, unused).as_deref(),
            error,
            "{source}"
        );
    }
    let examples = &[
        (
            "fixture.rs",
            "let mut cutoff = deadline();",
            Some("a stale cutoff binding"),
        ),
        (
            "fixture.rs",
            "let _cutoff = deadline();",
            Some("a stale cutoff binding"),
        ),
        (
            "fixture.rs",
            "let batch_cutoff = deadline();",
            Some("a stale cutoff binding"),
        ),
        (
            "fixture.rs",
            "client.start_batch_until(vec![request()], cutoff);",
            Some("a stale batch cutoff argument"),
        ),
        (
            "fixture.rs",
            "client.send_all_until(x, _cutoff);",
            Some("a stale batch cutoff argument"),
        ),
        (
            "fixture.rs",
            "client.send_all_until(x, batch_cutoff);",
            Some("a stale batch cutoff argument"),
        ),
        (
            "fixture.rs",
            "client.start_batch_until(\n    make_requests(),\n    cutoff,\n);",
            Some("a stale batch cutoff argument"),
        ),
        (
            "fixture.rs",
            "client.start_batch_until(make_requests(x, cutoff), observation_cutoff);",
            None,
        ),
        ("fixture.rs", "// let mut cutoff = deadline();", None),
        (
            "fixture.rs",
            "const TEXT: &str = \"send_all_until(requests, cutoff)\";",
            None,
        ),
        (
            "fixture.rs",
            "let source = BudgetSource::BatchCutoff;",
            None,
        ),
        ("fixture.rs", "let batch = OutboundBatch::cutoff(2);", None),
        (
            "fixture.md",
            "Prose: send_all_until(requests, cutoff)\n```rust\nlet observation_cutoff = deadline();\n```",
            Some("a stale batch cutoff argument"),
        ),
        (
            "fixture.md",
            "```rust,no_run\nlet cutoff = deadline();\n```",
            Some("a stale cutoff binding"),
        ),
        (
            "fixture.md",
            "```rust`bad\nlet cutoff = deadline();\n```",
            Some("a stale cutoff binding"),
        ),
        (
            "fixture.md",
            "~~~rust:no_run\nlet cutoff = deadline();\n~~~~",
            Some("a stale cutoff binding"),
        ),
        (
            "fixture.md",
            "   ```rust no_run\nlet cutoff = deadline();\n   ```",
            Some("a stale cutoff binding"),
        ),
        (
            "fixture.md",
            "````rs:ignore\nlet cutoff = deadline();\n`````",
            Some("a stale cutoff binding"),
        ),
        ("fixture.md", "```text\nlet cutoff = deadline();\n```", None),
        (
            "fixture.md",
            "```rust\n// let cutoff = deadline();\nconst TEXT: &str = \"let cutoff = deadline();\";\nconst RAW: &str = r#\"let cutoff = deadline();\"#;\n```",
            None,
        ),
        (
            "fixture.rs",
            "fn dispatch_budget(x: Request, observation_cutoff: Deadline) {}\n/*\nlet cutoff = deadline();\nfn dispatch_budget(x: Request, cutoff: Deadline) {}\n*/",
            None,
        ),
        (
            "fixture.rs",
            "fn dispatch_budget(x: Request, observation_cutoff: Deadline) {}\nconst TEXT: &str = r#\"\nlet cutoff = deadline();\nfn dispatch_budget(x: Request, cutoff: Deadline) {}\n\"#;",
            None,
        ),
    ];
    for &(path, source, error) in examples {
        assert_eq!(example_error(path, source), error, "{source}");
    }
}

#[test]
fn header_normalization_requires_one_shared_head_finalizer() {
    let source = "\n    let (parts, context) = request.into_parts();\n    let headers = OutboundHeaderInput::new(\n      \"cloudflare\", response_headers(&response)?,\n      OutboundHeaderFidelity::ProviderFieldBoundariesUnknown,\n    );\n    OutboundHead::new(status, headers, encoded, context, owner)\n  ";
    let delegated = "mod head; fn response_head() { super::head::response_head(status, native_headers, encoded, context) }";
    let unknown = "ProviderFieldBoundariesUnknown";
    fn check(candidate: &str, fidelity: &str, head: Option<&str>, error: Option<&str>) {
        assert_eq!(
            header_normalization_error(candidate, fidelity, head).unwrap(),
            error,
            "{candidate}"
        );
    }
    check(source, unknown, None, None);
    check(
        &format!(
            "{source}{}",
            "\n#[cfg(all(test, feature = \"test-utils\"))] mod tests { OutboundResponse::new(); }"
        ),
        unknown,
        None,
        None,
    );
    check(
        &format!(
            "{source}{}",
            "\n#[cfg(test)] fn fixture() { OutboundResponse::new(); }"
        ),
        unknown,
        None,
        None,
    );
    check(
        source,
        "AdapterVisibleFields",
        None,
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    check(
        &source.replacen("\n    OutboundHead", "\n    OutboundResponse", 1),
        unknown,
        None,
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    check(
        &source.replacen("OutboundHeaderInput::new", "raw_head", 1),
        unknown,
        None,
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    check(
        &format!("{source}{}", "\nheaders.normalize(limiter);"),
        unknown,
        None,
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    check(
        &format!("{source}{}", "\ninsert_proxy_header(headers);"),
        unknown,
        None,
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    check(
        &format!(
            "{source}{}",
            "\nOutboundResponse::new(method, status, headers, body, clock, provenance);"
        ),
        unknown,
        None,
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    check(
        &source
            .split('\n')
            .map(|line| format!("// {line}"))
            .collect::<Vec<_>>()
            .join("\n"),
        unknown,
        None,
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    check(
        &format!("{}{source}{}", "/* ", " */"),
        unknown,
        None,
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    check(
        &format!("{}{source}{}", "const TEXT: &str = r#\"", "\"#;"),
        unknown,
        None,
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    check(delegated, unknown, Some(source), None);
    check(
        &delegated.replacen("ative_headers", "ormalized", 1),
        unknown,
        Some(source),
        Some(
            "must delegate unchanged native fields, source and context to its single head boundary",
        ),
    );
    check(
        &delegated.replacen("mod head;", "", 1),
        unknown,
        Some(source),
        Some(
            "must delegate unchanged native fields, source and context to its single head boundary",
        ),
    );
    check(
        delegated,
        unknown,
        Some(&format!(
            "{source}{}",
            "\n    let (parts, context) = request.into_parts();\n    let headers = OutboundHeaderInput::new(\n      \"cloudflare\", response_headers(&response)?,\n      OutboundHeaderFidelity::ProviderFieldBoundariesUnknown,\n    );\n    OutboundHead::new(status, headers, encoded, context, owner)\n  "
        )),
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    check(
        delegated,
        "AdapterVisibleFields",
        Some(source),
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    check(
        &format!("{delegated}{}", "\nnormalize_response_headers();"),
        unknown,
        Some(source),
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    check(
        "#[cfg(test)] mod tests {\n    OutboundHeaderInput::new(\"cloudflare\", headers, OutboundHeaderFidelity::ProviderFieldBoundariesUnknown);\n    OutboundHead::new(status, headers, encoded, context, owner);\n  }",
        unknown,
        None,
        Some(
            "must pass original fields and provider fidelity to the single shared head finalizer without adapter normalization",
        ),
    );
    let only_test = "#[cfg(test)] mod tests { OutboundResponse::new(); }";
    assert!(
        !production_code(only_test)
            .unwrap()
            .contains("OutboundResponse::new")
    );
}

#[test]
fn live_outbound_contract_rejects_each_retired_shape() {
    let core = "\n    pub trait OutboundHttpClient: Send + Sync {\n      fn progress(&self) -> Rc<dyn OutboundProgressRuntime>;\n      fn time(&self) -> OutboundTime;\n      fn validate_supported_options(&self, request: &OutboundRequest, mode: OutboundSendMode) -> Result<(), EdgeError>;\n      fn dispatch_head(&self, request: OutboundDispatchRequest) -> OutboundFuture<OutboundHead>;\n      fn begin(&self, request: OutboundDispatchRequest) -> Result<OutboundPending, EdgeError>;\n      fn start_batch_until(&self, batch: OutboundPreparedBatch) -> OutboundBatch;\n    }\n  ";
    let batch = "\n    pub struct OutboundPreparedBatch { context: OutboundBatchContext }\n    pub struct OutboundBatchContext { original: usize }\n    pub struct OutboundBatchItem { identity: Token, index: usize, result: Result }\n    pub struct OutboundBatchResults { identity: Token, slots: Slots, termination: State }\n    pub struct OutboundBatchFailure { identity: Token, error: EdgeError, slots: Slots }\n    pub enum OutboundBatchDriverEvent {\n      Item { index: usize, completed_at: MonotonicInstant, outcome: Result<OutboundResponse, EdgeError> },\n    }\n    pub enum OutboundCollectedSlot { AlreadyDelivered, Resolved(OutboundSlotResult), Unresolved }\n    impl OutboundBatch {\n      pub fn cutoff(context: OutboundBatchContext) -> Self {}\n      pub fn from_driver<S>(context: OutboundBatchContext, events: S, owner: OutboundExchangeOwner) -> Self {}\n    }\n  ";
    let runtime = "\n    pub trait OutboundProgressRuntime {}\n    pub struct IndependentOutboundProgress;\n    impl OutboundProgressRuntime for IndependentOutboundProgress {}\n    pub struct OutboundScopeOwner { scope: OutboundScope }\n  ";
    let body = "\n    pub struct Body { payload: BodyPayload, owner: Option<OutboundScopeOwner> }\n    pub enum BodyPayload { Once(Bytes), Stream(BodyStream) }\n    impl Body {\n      pub fn into_parts(self) -> (BodyPayload, Option<OutboundScopeOwner>) {}\n    }\n  ";
    fn check(core: &str, batch: &str, runtime: &str, body: &str, error: Option<&str>) {
        assert_eq!(
            live_outbound_error(
                &production_code(core).unwrap(),
                &production_code(batch).unwrap(),
                &production_code(runtime).unwrap(),
                &production_code(body).unwrap()
            )
            .as_deref(),
            error,
            "{core}\n{batch}\n{runtime}\n{body}"
        );
    }
    check(core, batch, runtime, body, None);
    check(
        &core.replacen("> ", "> std::rc::", 1),
        batch,
        runtime,
        body,
        None,
    );
    check(
        &core.replacen(
            "fn progress(&self) -> Rc<dyn OutboundProgressRuntime>;",
            "",
            1,
        ),
        batch,
        runtime,
        body,
        Some(
            "outbound trait must require all six hooks including explicit progress runtime, without defaults or retired hooks",
        ),
    );
    check(
        &core.replacen("progress", "capture_scope", 1),
        batch,
        runtime,
        body,
        Some(
            "outbound trait must require all six hooks including explicit progress runtime, without defaults or retired hooks",
        ),
    );
    check(
        &core.replacen(";", " { fallback() }", 1),
        batch,
        runtime,
        body,
        Some(
            "outbound trait must require all six hooks including explicit progress runtime, without defaults or retired hooks",
        ),
    );
    check(
        &core.replacen(
            "Rc<dyn OutboundProgressRuntime",
            "Option<Rc<dyn OutboundProgressRuntime>",
            1,
        ),
        batch,
        runtime,
        body,
        Some(
            "outbound trait must require all six hooks including explicit progress runtime, without defaults or retired hooks",
        ),
    );
    check(
        &core.replacen("R", "Ar", 1),
        batch,
        runtime,
        body,
        Some(
            "outbound trait must require all six hooks including explicit progress runtime, without defaults or retired hooks",
        ),
    );
    check(
        &core.replacen("Rc<dyn OutboundProgressRuntime>", "ProgressAlias", 1),
        batch,
        runtime,
        body,
        Some(
            "outbound trait must require all six hooks including explicit progress runtime, without defaults or retired hooks",
        ),
    );
    check(
        &core.replacen(
            ";\n      fn ",
            ";\n      fn capture_scope(&self) -> Scope; fn ",
            1,
        ),
        batch,
        runtime,
        body,
        Some(
            "outbound trait must require all six hooks including explicit progress runtime, without defaults or retired hooks",
        ),
    );
    check(
        &core.replacen("fn time(&self) -> OutboundTime;", "", 1),
        batch,
        runtime,
        body,
        Some(
            "outbound trait must require all six hooks including explicit progress runtime, without defaults or retired hooks",
        ),
    );
    check(
        &core.replacen("d>;", "d> { lazy() }", 1),
        batch,
        runtime,
        body,
        Some(
            "outbound trait must require all six hooks including explicit progress runtime, without defaults or retired hooks",
        ),
    );
    check(
        &core.replacen("b ", "b unsafe ", 1),
        batch,
        runtime,
        body,
        Some("missing object-safe Send + Sync outbound trait"),
    );
    check(
        &core.replacen("OutboundPreparedBatch", "Vec<OutboundRequest>", 1),
        batch,
        runtime,
        body,
        Some(
            "outbound trait must require all six hooks including explicit progress runtime, without defaults or retired hooks",
        ),
    );
    check(
        &core.replacen(
            ";\n      ",
            ";\n      async fn send(&self, request: OutboundRequest); ",
            1,
        ),
        batch,
        runtime,
        body,
        Some(
            "outbound trait must require all six hooks including explicit progress runtime, without defaults or retired hooks",
        ),
    );
    check(
        core,
        &batch.replacen(", ", ", pub ", 1),
        runtime,
        body,
        Some("OutboundBatchItem must retain private context or identity fields"),
    );
    check(
        core,
        &format!(
            "{batch}{}",
            "\nimpl OutboundBatchItem { pub fn new(index: usize) -> Self {} }"
        ),
        runtime,
        body,
        Some("OutboundBatchItem must not have a public reconstruction constructor"),
    );
    check(
        core,
        &batch.replacen("completed_at: MonotonicInstant,", "", 1),
        runtime,
        body,
        Some("drivers must emit raw index, terminal timestamp and outcome, not consumer receipts"),
    );
    check(core, &batch.replacen(" { index: usize, completed_at: MonotonicInstant, outcome: Result<OutboundResponse, EdgeError> }", "(OutboundBatchItem)", 1), runtime, body, Some("drivers must emit raw index, terminal timestamp and outcome, not consumer receipts"));
    check(
        core,
        &batch.replacen("(context: OutboundBatchContext", "(slot_count: usize", 1),
        runtime,
        body,
        Some("batch constructors must consume opaque context and the driver cancellation owner"),
    );
    check(
        core,
        &batch.replacen("OutboundExchangeOwner", "()", 1),
        runtime,
        body,
        Some("batch constructors must consume opaque context and the driver cancellation owner"),
    );
    check(
        core,
        &batch.replacen("AlreadyDelivered,", "", 1),
        runtime,
        body,
        Some("missing collected ownership state AlreadyDelivered"),
    );
    check(
        &format!("{core}{}", "\nfn from_futures() {}"),
        batch,
        runtime,
        body,
        Some("removed future factories and receipt helpers must not remain in production"),
    );
    check(
        &format!("{core}{}", "\nfn finish_batch_item() {}"),
        batch,
        runtime,
        body,
        Some("removed future factories and receipt helpers must not remain in production"),
    );
    check(core, batch, runtime, body, None);
    check(
        core,
        batch,
        &runtime.replacen("pub trait OutboundProgressRuntime {}", "", 1),
        body,
        Some(
            "outbound progress must expose its runtime trait and one concrete independent implementation, not aliases or test fixtures",
        ),
    );
    check(
        core,
        batch,
        &runtime.replacen(
            "struct IndependentOutboundProgress",
            "type IndependentOutboundProgress = OtherRuntime",
            1,
        ),
        body,
        Some(
            "outbound progress must expose its runtime trait and one concrete independent implementation, not aliases or test fixtures",
        ),
    );
    check(
        core,
        batch,
        &runtime.replacen(
            "impl OutboundProgressRuntime for IndependentOutboundProgress {}",
            "",
            1,
        ),
        body,
        Some(
            "outbound progress must expose its runtime trait and one concrete independent implementation, not aliases or test fixtures",
        ),
    );
    check(
        core,
        batch,
        &runtime.replacen(
            "pub struct OutboundScopeOwner { scope: OutboundScope }",
            "",
            1,
        ),
        body,
        Some("core scope ownership must retain opaque fields"),
    );
    check(
        core,
        batch,
        &runtime.replacen("{ ", "{ pub ", 1),
        body,
        Some("core scope ownership must retain opaque fields"),
    );
    check(
        core,
        batch,
        &format!("{}{runtime}{}", "#[cfg(test)] mod tests { ", " }"),
        body,
        Some(
            "outbound progress must expose its runtime trait and one concrete independent implementation, not aliases or test fixtures",
        ),
    );
    check(core, batch, runtime, body, None);
    check(
        core,
        batch,
        runtime,
        &body.replacen("s(", "s(mut ", 1),
        None,
    );
    check(
        core,
        batch,
        runtime,
        &body.replacen("struct", "enum", 1),
        Some("Body must be an opaque carrier, not the retired public pattern enum"),
    );
    check(
        core,
        batch,
        runtime,
        &body.replacen("{ p", "{ pub p", 1),
        Some("Body must be an opaque carrier, not the retired public pattern enum"),
    );
    check(
        core,
        batch,
        runtime,
        &body.replacen(", ", ", pub ", 1),
        Some("Body must be an opaque carrier, not the retired public pattern enum"),
    );
    check(
        core,
        batch,
        runtime,
        &body.replacen(
            "enum BodyPayload { Once(Bytes), Stream(BodyStream) }",
            "type BodyPayload = OtherBody;",
            1,
        ),
        Some(
            "owned Body inspection must expose canonical BodyPayload variants and transfer its optional owner through into_parts",
        ),
    );
    check(
        core,
        batch,
        runtime,
        &body.replacen("(Body", "(Other", 1),
        Some(
            "owned Body inspection must expose canonical BodyPayload variants and transfer its optional owner through into_parts",
        ),
    );
    check(
        core,
        batch,
        runtime,
        &body.replacen("Once(Bytes),", "", 1),
        Some(
            "owned Body inspection must expose canonical BodyPayload variants and transfer its optional owner through into_parts",
        ),
    );
    check(
        core,
        batch,
        runtime,
        &body.replacen(
            "(BodyPayload, Option<OutboundScopeOwner>)",
            "BodyPayload",
            1,
        ),
        Some(
            "owned Body inspection must expose canonical BodyPayload variants and transfer its optional owner through into_parts",
        ),
    );
    check(
        core,
        batch,
        runtime,
        &format!("{}{body}{}", "#[cfg(test)] mod tests { ", " }"),
        Some("Body must be an opaque carrier, not the retired public pattern enum"),
    );
}

fn guide_files(capability: &str, proxy: &str) -> Files {
    BTreeMap::from([
        (CAPABILITY_PATH, capability.into()),
        (PROXY_GUIDE_PATH, proxy.into()),
    ])
}

#[test]
fn connect_timeout_documentation_rejects_each_weakened_boundary() {
    let capability = "This is not qualified hosted timing.\nViceroy does not enforce connect expiry. It does not establish blocking-call preemption.\nKeep connect settings as configuration constants.\nFastly no longer reserves a fixed connect share or shortens the response-head budget.\nWithout an explicit connect timeout, defaults apply; an explicit connect setting changes only connect.";
    let proxy = "This is not a hosted timing qualification.\nViceroy does not enforce connect expiry; hosted precision and provider DNS/TLS phase coverage still need qualification.\nFirst-byte time is not reduced by a fixed connect share.";
    let check =
        |capability: &str, proxy: &str| check_rules(&guide_files(capability, proxy), CONNECT);
    assert_eq!(
        check(capability, proxy)
            .err()
            .as_deref()
            .map(ToString::to_string)
            .as_deref(),
        None
    );
    assert_eq!(
        check(&capability.replacen("no longer ", "", 1), proxy)
            .err()
            .as_deref()
            .map(ToString::to_string)
            .as_deref(),
        Some(
            "capabilities is missing connect-timeout boundary: Fastly no longer reserves a fixed connect share or shortens the response-head budget"
        )
    );
    assert_eq!(
        check(&capability.replacen("not ", "", 1), proxy)
            .err()
            .as_deref()
            .map(ToString::to_string)
            .as_deref(),
        Some("capabilities is missing connect-timeout boundary: not qualified hosted timing")
    );
    assert_eq!(
        check(
            &capability.replacen("does not establish blocking-call preemption", "", 1),
            proxy
        )
        .err()
        .as_deref()
        .map(ToString::to_string)
        .as_deref(),
        Some(
            "capabilities is missing connect-timeout boundary: does not establish blocking-call preemption"
        )
    );
    assert_eq!(
        check(
            &capability.replacen("an explicit connect setting changes only connect", "", 1),
            proxy
        )
        .err()
        .as_deref()
        .map(ToString::to_string)
        .as_deref(),
        Some(
            "capabilities is missing connect-timeout boundary: an explicit connect setting changes only connect"
        )
    );
    assert_eq!(
        check(capability, &proxy.replacen("not ", "", 1))
            .err()
            .as_deref()
            .map(ToString::to_string)
            .as_deref(),
        Some("proxy guide is missing connect-timeout boundary: not a hosted timing qualification")
    );
    assert_eq!(
        check(
            capability,
            &proxy.replacen("Viceroy does not enforce connect expiry", "", 1)
        )
        .err()
        .as_deref()
        .map(ToString::to_string)
        .as_deref(),
        Some(
            "proxy guide is missing connect-timeout boundary: Viceroy does not enforce connect expiry"
        )
    );
}

#[test]
fn outbound_docs_checker_rejects_drift() {
    let files = load(&crate::repository_root()).unwrap();
    check(&files).unwrap();
    for (index, &(path, find, replacement, expected)) in super::drift::DRIFT.iter().enumerate() {
        let mut mutated = files.clone();
        let source = mutated.get_mut(path).unwrap();
        if find.is_empty() {
            source.push_str(replacement);
        } else {
            assert!(
                source.contains(find),
                "case {}: {path} missing {find:?}",
                index + 1
            );
            *source = source.replace(find, replacement);
        }
        let error = check(&mutated)
            .expect_err("docs drift accepted")
            .to_string();
        assert_eq!(
            error.lines().next(),
            Some(expected),
            "case {}: {path}",
            index + 1
        );
    }
}

#[test]
fn docs_contract_reads_exactly_the_retired_checker_files() {
    use sha2::{Digest, Sha256};
    let paths: Vec<_> = paths().into_iter().collect();
    assert_eq!(paths.len(), 51);
    assert_eq!(
        crate::lower_hex(&Sha256::digest(paths.join("\n"))),
        "2ae0597ee3434d924712bd068165d97dc13cd437695c0398278b93fbeda6b579"
    );
}

#[test]
fn missing_guide_file_is_an_error() {
    let directory = tempfile::tempdir().unwrap();
    for path in paths() {
        if path == CAPABILITY_PATH {
            continue;
        }
        let path = directory.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }
    assert!(
        run(directory.path())
            .unwrap_err()
            .to_string()
            .contains(&format!("cannot read {CAPABILITY_PATH}"))
    );
}

#[test]
fn phrase_and_regex_rules_reject_each_targeted_drift() {
    let files = load(&crate::repository_root()).unwrap();
    let mut checked = 0;
    for rule in all_rules() {
        let verify_target = |path: &str, source: &str| {
            rule.check_text(path, source).unwrap();
            for item in rule.items {
                let changed = match rule.expect {
                    Expect::Contains => source.replace(item, ""),
                    Expect::Absent => format!("{source}\n{item}"),
                    Expect::Matches(flags) | Expect::Count(_, flags) => {
                        js_regex(item, flags).replace_all(source, "").into_owned()
                    }
                    Expect::NotMatches(_) => {
                        let example = match rule.message {
                            "redirect documentation still marks implementation pending" => {
                                "REDIRECT FOLLOWING remains pending"
                            }
                            "Fastly guide must not retain the retired custom-send return signature" => {
                                "Result<Option<State>,\u{2003}fastly::Error>"
                            }
                            "outbound specification recommends Cloudflare for exact deadlines despite its BestEffort capability" => {
                                "targeting Cloudflare and Axum"
                            }
                            unknown => panic!("missing fixture for {unknown}"),
                        };
                        format!("{source}\n{example}")
                    }
                };
                let single = Rule {
                    items: std::slice::from_ref(item),
                    ..*rule
                };
                assert!(
                    single.check_text(path, &changed).is_err(),
                    "{path}: {} ({item})",
                    rule.message
                );
            }
            rule.items.len()
        };
        match rule.source {
            Source::One(path) => {
                checked += verify_target(path, &view(&files[path], rule.view).unwrap())
            }
            Source::Each(paths) => {
                for path in paths {
                    checked += verify_target(path, &view(&files[path], rule.view).unwrap());
                }
            }
            Source::Joined(paths) => {
                let joined = paths
                    .iter()
                    .map(|path| view(&files[path], rule.view).unwrap())
                    .collect::<Vec<_>>()
                    .join("\n");
                checked += verify_target(paths[0], &joined);
            }
        }
    }
    assert_eq!(checked, 484);
}

#[test]
fn redirect_documentation_rejects_each_missing_fragment_row_and_pending_claim() {
    let fragments = REDIRECT[0].items;
    let capability = REDIRECT[1].items.join("\n");
    let table = REDIRECT_ROWS
        .iter()
        .map(|row| format!("| {} |", row.join(" | ")))
        .collect::<Vec<_>>()
        .join("\n");
    let guide = format!("## Following Redirects\n{table}\n{}", fragments.join("\n"));
    let check = |guide: &str, cap: &str| check_redirect(&guide_files(cap, guide)).is_ok();
    assert!(check(&guide, &capability));
    assert!(!check(
        &guide.replace("## Following Redirects", "## Other"),
        &capability
    ));
    assert!(check(
        &format!("{guide}\n## Next Section\n| Other | Table |"),
        &capability
    ));
    assert!(!check(
        &format!(
            "{}\n## Next Section\n{}",
            guide.replacen(fragments[0], "", 1),
            fragments[0]
        ),
        &capability
    ));
    for fragment in fragments {
        assert!(
            !check(&guide.replacen(fragment, "", 1), &capability),
            "{fragment}"
        );
    }
    for fragment in REDIRECT[1].items {
        assert!(
            !check(&guide, &capability.replacen(fragment, "", 1)),
            "{fragment}"
        );
    }
    for row in &REDIRECT_ROWS[2..] {
        assert!(
            !check(
                &guide.replacen(&row.join(" | "), "incorrect", 1),
                &capability
            ),
            "{row:?}"
        );
    }
    assert!(!check(
        &format!("{guide}\nredirect following remains pending"),
        &capability
    ));
    assert!(check(&guide.replace('\n', "\r\n"), &capability));
}

#[test]
fn migration_guidance_rejects_each_missing_or_stale_phrase() {
    const SCAFFOLDS: &str = "my-app-adapter-cloudflare/\nsrc/lib.rs Workers entrypoint\nsrc/main.rs Host-only stub\nmy-app-adapter-axum/\nsrc/main.rs\nmy-app-adapter-spin/\nruntime-config.toml\nsrc/lib.rs\n```";
    let mut valid: Files = BTreeMap::from([(SCAFFOLD_GUIDE_PATH, SCAFFOLDS.into())]);
    for rule in MIGRATION
        .iter()
        .filter(|rule| matches!(rule.view, View::Raw))
    {
        if matches!(rule.expect, Expect::Contains) {
            valid.insert(rule.source.paths()[0], rule.items.join("\n"));
        }
    }
    check_rules(&valid, MIGRATION).unwrap();
    for rule in MIGRATION
        .iter()
        .filter(|rule| matches!(rule.view, View::Raw))
    {
        let path = rule.source.paths()[0];
        for item in rule.items {
            let mut candidate = valid.clone();
            let source = candidate.get_mut(path).unwrap();
            match rule.expect {
                Expect::Contains => *source = source.replacen(item, "removed", 1),
                Expect::Absent => source.push_str(&format!("\n{item}")),
                _ => unreachable!("migration rules are literal"),
            }
            assert!(
                check_rules(&candidate, MIGRATION).is_err(),
                "{path}: {item}"
            );
        }
    }
    for adapter in ["cloudflare", "spin"] {
        let tree = scaffold_tree(SCAFFOLDS, adapter);
        let mut candidate = valid.clone();
        candidate.insert(
            SCAFFOLD_GUIDE_PATH,
            SCAFFOLDS.replacen(tree, &tree.replacen("src/lib.rs", "src/main.rs", 1), 1),
        );
        assert!(check_rules(&candidate, MIGRATION).is_err(), "{adapter}");
    }
}

#[test]
fn fastly_delivery_caveat_requires_close_accounting_wording() {
    let rule = EGRESS_BULLETS
        .iter()
        .find(|rule| matches!(rule.view, View::Bullet("Fastly")))
        .unwrap();
    let valid = format!(
        "## Response Egress Matrix\n- Fastly {}",
        rule.items.join(";\n  ")
    );
    rule.check(&guide_files(&valid, "")).unwrap();
    let changed = valid.replace(
        "writes through close",
        "writes through `stream_to_client` close",
    );
    assert!(rule.check(&guide_files(&changed, "")).is_err());
}

#[test]
fn outbound_limit_rows_must_match_exactly() {
    let limits = TABLES.last().unwrap();
    let rows: Vec<_> = limits.rows.iter().map(|row| row.to_vec()).collect();
    limits.compare(&rows).unwrap();
    let mut duplicated = rows.clone();
    duplicated.push(rows[0].clone());
    let mut changed = rows.clone();
    changed[0][2] = "Unset";
    for invalid in [
        &rows[1..],
        &duplicated,
        &changed,
        &rows.iter().rev().cloned().collect::<Vec<_>>(),
    ] {
        assert!(limits.compare(invalid).is_err());
    }
}

#[test]
fn markdown_table_shapes_and_eof_match_the_contract() {
    let source = "## Outbound test\n| Control | Scope | Default |\n| --- | :---: | ---: |\n| `one` | Whole request | 1 MiB |";
    let table = Table {
        heading: "## Outbound test",
        name: "outbound limits",
        header: &["Control", "Scope", "Default"],
        rows: &[&["one", "Whole request", "1 MiB"]],
        cells: Cells::Capability,
        bounded_rows: false,
    };
    for invalid in [
        source.replacen("## Outbound test", "## Moved", 1),
        source.replacen("| Control", "| Different", 1),
        source.replacen(":---:", "--", 1),
        source.replacen("| Whole request ", "", 1),
        source.replacen("| Control", "## Another section\n| Control", 1),
    ] {
        assert!(table.read(&invalid).is_err(), "{invalid}");
    }
    for valid in [
        source.to_owned(),
        source.replace('\n', "\r\n"),
        format!("{source}\n## At EOF"),
    ] {
        table.compare(&table.read(&valid).unwrap()).unwrap();
    }
    assert_eq!(normalize_support("Native¹[^n]"), "Native");
    assert_eq!(normalize_support("Native[^prefix[^n]"), "Native");
    assert_eq!(normalize_support("Native[^a][^b]"), "Native[^a]");
}

#[test]
fn rust_defaults_reject_malformed_multiplication() {
    assert_eq!(
        rust_default("pub const LIMIT: u64 = 1_024 * 1024;", "LIMIT").unwrap(),
        "1 MiB"
    );
    assert_eq!(
        rust_default("pub const LIMIT: u64 = 1000;", "LIMIT").unwrap(),
        "1000 bytes"
    );
    for source in [
        "",
        "pub const LIMIT: u64 = 1000u64;",
        "pub const LIMIT: u64 = 1 + 2;",
        "pub const LIMIT: u64 = 0xFF;",
    ] {
        assert!(rust_default(source, "LIMIT").is_err(), "{source}");
    }
}
