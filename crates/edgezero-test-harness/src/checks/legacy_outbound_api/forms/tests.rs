use super::*;
use crate::checks::legacy_outbound_api::ACTIVE_SURFACES;

#[test]
fn legacy_forms_reject_every_retired_fixture() {
    for fixture in [
        "Body::Once(bytes)",
        "Body /* carrier */ :: Stream(source)",
        "let edgezero_core::Body::Once(bytes) = body;",
        "match body { edgezero_core::body::Body::Stream(source) => source }",
        "OutboundBatch::from_futures(slots, work)",
        "OutboundBatch /* type */ :: from_futures (slots, work)",
        "finish_batch_item(index, start, end, cutoff, result)",
        "OutboundBatchItem::new(index, result)",
        "OutboundBatch::from_driver(slot_count, events)",
        "OutboundBatch::cutoff(3)",
        "pub struct OutboundBatchItem { pub index: usize, result: Slot }",
        "impl OutboundBatchItem { pub fn new(index: usize) -> Self {} }",
        "impl OutboundHttpClient for Script { async fn send(&self, request: OutboundRequest) {} }",
        "impl OutboundHttpClient for Script { fn start_batch_until(&self, requests: Vec<OutboundRequest>, observation_cutoff: Deadline) {} }",
        "MemoryCeilingSource",
        "pub type MemoryCeilingSource = PlatformResourceSource;",
        "pub /* compatibility */ type /* name */ MemoryCeilingSource = PlatformResourceSource;",
        "Adapter::memory_ceiling",
        "Adapter /* path */ :: /* method */ memory_ceiling",
        "fn /* trait */ memory_ceiling /* call */ ( /* receiver */ & /* borrow */ self /* end */ ) -> Option<MemoryCeiling> {}",
        "pub const fn memory_ceiling(self) -> Option<MemoryCeiling>",
        "pub(crate) unsafe fn memory_ceiling(mut self) -> Option<MemoryCeiling>",
        "pub async fn memory_ceiling(&mut self) -> Option<MemoryCeiling>",
        "pub fn memory_ceiling<'a>(&'a self) -> Option<MemoryCeiling>",
        "pub fn memory_ceiling<F: Fn() -> Option<T>>(&self) -> Option<MemoryCeiling>",
        "PlatformMetadata::new(memory)",
        "PlatformMetadata /* type */ :: /* path */ new /* call */ (memory /*, ignored */)",
        "PlatformMetadata::new(make::<'a, A, B>(memory))",
        "PlatformMetadata::new(make::<A, B>())",
        "PlatformMetadata::new(|left, right| combine(left, right))",
        "PlatformMetadata::new(&|left, right| combine(left, right))",
        "PlatformMetadata::new(&mut |left, right| combine(left, right))",
        "MemoryCeiling::new(total, scope, stack, source)",
        "MemoryCeiling /* type */ :: /* path */ new /* call */ (total, scope /*, ignored */, stack, source)",
        "MemoryCeiling::new(make::<A, B>(), scope, stack, source)",
        "MemoryCeiling::new(total, |left, right| scope(left, right), stack, source)",
        "MemoryCeiling::new(total, &|left, right| scope(left, right), stack, source)",
        "new_with_monotonic_clock",
        "cutoff: Deadline",
        "let batch_cutoff = deadline();",
        "client.send_all_until(requests, cutoff)",
    ] {
        assert!(!forms(fixture, true, true).is_empty(), "{fixture}");
    }
}

#[test]
fn legacy_forms_accept_every_supported_fixture() {
    for fixture in [
        "Body::from(bytes)",
        "Body::from_stream(source)",
        "let (payload, owner) = body.into_parts(); match payload { BodyPayload::Once(bytes) => bytes, BodyPayload::Stream(source) => source }",
        "// Body::Once(bytes)\nconst TEXT: &str = \"Body::Stream(source)\";",
        "OutboundBatch::from_driver(context, events, owner)",
        "OutboundBatch::cutoff(context)",
        "OutboundBatchDriverEvent::Item { index, completed_at, outcome }",
        "pub struct OutboundBatchItem { identity: Identity, index: usize, result: Slot }",
        "impl OutboundBatchContext { pub(super) fn new() -> Self {} }",
        "impl OutboundHttpClient for Script { fn dispatch_head(&self, request: OutboundDispatchRequest) -> OutboundFuture<OutboundHead> {} }",
        "// OutboundBatch::from_futures(requests, cutoff)",
        "const TEXT: &str = \"OutboundBatchItem::new(index, result)\";",
        "PlatformMetadata::new(memory, population, accounting)",
        "PlatformMetadata::new(memory, population /*, ignored */, accounting)",
        "PlatformMetadata::new(make::<A, B>(), population, |left, right| accounting(left, right))",
        "PlatformMetadata::new(make::<A, B>(), population, &|left, right| accounting(left, right))",
        "MemoryCeiling::new(total, scope, stack)",
        "MemoryCeiling::new(total, scope /*, ignored */, stack)",
        "MemoryCeiling::new(make::<'a, A, B>(), |left, right| scope(left, right), stack)",
        "pub const fn memory_ceiling(self) -> PlatformFact<MemoryCeiling>",
        "pub const fn memory_ceiling(&self) -> PlatformFact<MemoryCeiling>",
        "pub fn memory_ceiling<F: Fn() -> Option<T>>(&self) -> PlatformFact<MemoryCeiling>",
        "fn platform_metadata(&self) -> PlatformMetadata {}",
        "observation_cutoff: Deadline",
        "let observation_cutoff = deadline();",
        "client.send_all_until(requests, observation_cutoff)",
        "// MemoryCeilingSource\nconst VALUE: usize = 1;",
        "/* Adapter::memory_ceiling */ const VALUE: usize = 1;",
        "const TEXT: &str = \"PlatformMetadata::new(memory)\";",
        "const RAW: &str = r#\"fn memory_ceiling(&self)\"#;",
        "const RAW_C: &CStr = cr#\"quoted \" MemoryCeilingSource\"#;",
        "const BYTE: u8 = b'c';",
    ] {
        assert!(forms(fixture, true, true).is_empty(), "{fixture}");
    }
}

#[test]
fn prepared_producers_exempt_only_cutoff_forms() {
    for path in [
        "crates/edgezero-core/src/outbound/batch.rs",
        "crates/edgezero-core/tests/outbound_prepared_client.rs",
        "crates/edgezero-adapter-fastly/src/scheduling.rs",
    ] {
        assert!(for_path(path, "fn issue(cutoff: Deadline) { let cutoff = context.observation_cutoff(); client.send_all_until(requests, cutoff); }").is_empty());
        for fixture in [
            "OutboundBatch::from_futures(work)",
            "pub struct OutboundBatchItem { pub index: usize }",
            "type X = MemoryCeilingSource;",
        ] {
            assert!(!for_path(path, fixture).is_empty(), "{path}: {fixture}");
        }
    }
    assert!(
        !for_path(
            "examples/app-demo/src/main.rs",
            "fn issue(cutoff: Deadline) {}"
        )
        .is_empty()
    );
}

#[test]
fn historical_specs_and_plans_skip_only_outbound_forms() {
    let history = "~~~rust\nOutboundBatch::from_futures(work)\n~~~";
    for path in [
        "docs/superpowers/specs/historical-outbound.md",
        "docs/superpowers/plans/historical-outbound.md",
    ] {
        assert!(for_path(path, history).is_empty());
        assert!(!for_path(path, "~~~rust\nMemoryCeilingSource\n~~~").is_empty());
        assert!(!for_path("docs/guide/outbound.md", history).is_empty());
    }
}

#[test]
fn dispatch_slack_symbols_are_rejected_only_as_live_code() {
    for symbol in [
        "BATCH_DISPATCH_SLACK_MAX",
        "inject_dispatch_slack_for_test",
        "DISPATCH_SLACK_INJECTION",
        "DispatchSlackInjection",
        "DISPATCH_SLACK_MESSAGE",
    ] {
        for path in [
            "crates/edgezero-core/src/time.rs",
            "crates/edgezero-core/src/outbound/batch.rs",
            "crates/edgezero-adapter-fastly/src/outbound.rs",
            "examples/app-demo/crates/app-demo-core/src/handlers.rs",
            "crates/edgezero-test-harness/fixtures/reusable-app/crates/fixture-core/src/lib.rs",
        ] {
            for fixture in [
                format!("pub use retired::{symbol} as replacement;"),
                format!("#[cfg(feature = \"test-utils\")] fn probe() {{ {symbol}(); }}"),
                format!("#[cfg(test)] fn probe() {{ {symbol}(); }}"),
            ] {
                assert!(!for_path(path, &fixture).is_empty(), "{path}: {fixture}");
            }
            for non_code in [
                format!("// {symbol}\nconst TEXT: &str = r#\"{symbol}\"#;"),
                format!("fn {symbol}_unrelated() {{}}"),
            ] {
                assert!(for_path(path, &non_code).is_empty(), "{path}: {non_code}");
            }
        }
        let fenced = format!("~~~rust\n{symbol}();\n~~~");
        assert!(!for_path("docs/guide/outbound.md", &fenced).is_empty());
        assert!(for_path("docs/guide/outbound.md", &format!("Removed `{symbol}`.")).is_empty());
        assert!(for_path("docs/superpowers/specs/historical-outbound.md", &fenced).is_empty());
        assert!(
            for_path(
                "docs/audits/evidence/historical-outbound.json",
                &format!("{{\"symbol\":\"{symbol}\"}}")
            )
            .is_empty()
        );
    }
}

#[test]
fn markdown_prose_and_rust_fences_are_scanned_at_original_offsets() {
    let path = "docs/guide/legacy-fixture.md";
    for fixture in [
        "Prose names MemoryCeilingSource.",
        "`PlatformMetadata::new(memory)`",
        "<!-- Adapter::memory_ceiling -->",
    ] {
        assert!(!for_path(path, fixture).is_empty(), "{fixture}");
    }
    for (fixture, expected) in [
        (
            "before 🌱\r\n```rust\r\nPlatformMetadata /* trivia */ :: new(memory)\r\n```\r\nafter",
            "PlatformMetadata",
        ),
        (
            "```rust,no_run\nAdapter /* path */ :: /* method */ memory_ceiling\n```",
            "Adapter",
        ),
        (
            "```rs,ignore\nfn /* trait */ memory_ceiling /* call */ ( & /* receiver */ self ) -> Option<MemoryCeiling> {}\n```",
            "fn",
        ),
        (
            "~~~rust:no_run\nPlatformMetadata /* trivia */ :: new(memory)\n~~~~",
            "PlatformMetadata",
        ),
        (
            "   ```rust no_run\nAdapter /* path */ :: memory_ceiling\n   ```",
            "Adapter",
        ),
        (
            "````rs:ignore\nPlatformMetadata /* trivia */ :: new(memory)\n````",
            "PlatformMetadata",
        ),
        ("```rust\nPlatformMetadata::new(memory)", "PlatformMetadata"),
    ] {
        let matches = for_path(path, fixture);
        assert_eq!(matches.len(), 1, "{fixture}");
        assert_eq!(Some(matches[0].start), fixture.find(expected), "{fixture}");
    }
}

#[test]
fn markdown_follows_non_rust_and_invalid_fence_rules() {
    let path = "docs/guide/legacy-fixture.md";
    for fixture in [
        "```text\nPlatformMetadata /* trivia */ :: new(memory)\n```",
        "```text\nMemoryCeilingSource\n```",
        "```rust\n// MemoryCeilingSource\nconst TEXT: &str = \"pub const fn memory_ceiling(self) -> Option<MemoryCeiling>\";\nconst RAW: &str = r#\"Adapter::memory_ceiling\"#;\n```",
    ] {
        assert!(for_path(path, fixture).is_empty(), "{fixture}");
    }
    let invalid = "```rust`bad\nPlatformMetadata::new(memory)\n```";
    assert!(!for_path(path, invalid).is_empty());
    let single = "```rust\nPlatformMetadata::new(memory)\n```";
    assert_eq!(for_path(path, single).len(), 1);
}

#[test]
fn active_surfaces_cover_the_authoritative_plan_and_exact_allowlist() {
    let plan = "docs/superpowers/plans/2026-09-28-platform-resource-metadata.md";
    let covers_plan = |root: &&str| {
        plan == *root
            || plan
                .strip_prefix(*root)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    assert_eq!(
        ACTIVE_SURFACES
            .iter()
            .filter(|root| covers_plan(root))
            .count(),
        1
    );
    for root in ACTIVE_SURFACES {
        let path = if root.contains('.') {
            root.to_string()
        } else {
            format!("{root}/legacy-fixture.rs")
        };
        if !is_allowlisted(&path) {
            assert!(!for_path(&path, "MemoryCeilingSource").is_empty(), "{path}");
        }
    }
    assert_eq!(ALLOWLIST.len(), 2);
    for path in ALLOWLIST {
        assert!(is_allowlisted(path));
        let near_miss = format!("{path}.active");
        assert!(!is_allowlisted(&near_miss));
        assert!(!for_path(&near_miss, "MemoryCeilingSource").is_empty());
    }
}

#[test]
fn source_mask_preserves_offsets_and_javascript_character_classes() {
    let source = "// MemoryCeilingSource 🌱\n/* outer /* MemoryCeilingSource */ nested */\nconst TEXT: &str = br#\"MemoryCeilingSource🌱\"#;\nconst C: char = '\\u{1234}';\nfn αMemoryCeilingSource() {}";
    let matches = for_path("crates/example.rs.hbs", source);
    assert_eq!(matches.len(), 1);
    assert_eq!(
        matches[0].start,
        source.rfind("MemoryCeilingSource").unwrap()
    );
    assert_eq!(
        for_path(
            "docs/guide/metadata.md",
            "Adapter\u{FEFF}::\u{A0}memory_ceiling"
        )
        .len(),
        1
    );
    assert!(for_path("docs/guide/metadata.md", "Adapter\u{85}::memory_ceiling").is_empty());
}

#[test]
fn legacy_accessor_spelling_includes_qualified_option_and_call_signature() {
    let path = "crates/example.rs";
    assert!(
        !for_path(
            path,
            "fn f() -> PlatformMetadata::memory_ceiling() -> Option<MemoryCeiling> {}"
        )
        .is_empty()
    );
    assert!(
        !for_path(
            path,
            "fn memory_ceiling(&self) -> core::option::Option<MemoryCeiling> {}"
        )
        .is_empty()
    );
}
