use futures::executor::block_on;

use super::testing::{RecordingEventWriter, UTF8_RECORDS, submit_utf8_records};
use super::{EventBindingError, EventBindings, EventError, EventRegistry, EventWriter as _};

#[test]
fn resolves_only_selected_bindings_in_selection_order() {
    let bindings: EventBindings = toml::from_str(
        r#"
[destinations.archive.fastly]
endpoint = "Archive"
[destinations.warehouse.fastly]
endpoint = "archive"
[destinations.unused.fastly]
endpoint = "unused"
"#,
    )
    .expect("valid bindings");
    assert!(!bindings.is_empty());
    let selected = ["warehouse".to_owned(), "archive".to_owned()];
    let resolved = bindings.resolve_fastly(&selected).expect("distinct names");
    assert_eq!(resolved[0].as_str(), "archive");
    assert_eq!(resolved[1].as_str(), "Archive");
    assert_eq!(
        bindings.resolve_fastly(&selected[..1]),
        Ok(resolved[..1].to_vec())
    );
    assert_eq!(bindings.resolve_fastly(&[]), Ok(Vec::new()));
    assert!(EventBindings::default().is_empty());
}

#[test]
fn validates_even_unused_bindings() {
    for endpoint in ["", "literal\nlf", "with:colon", "stdout", "stderr"] {
        let bindings: EventBindings = serde_json::from_value(serde_json::json!({
            "destinations": { "unused": { "fastly": { "endpoint": endpoint } } }
        }))
        .expect("well-formed JSON bindings");
        assert!(matches!(
            bindings.resolve_fastly(&[]),
            Err(EventBindingError::InvalidFastlyEndpoint { destination }) if destination == "unused"
        ));
    }
}

#[test]
fn validates_logical_reference_and_physical_alias_uniqueness_per_stream() {
    let bindings: EventBindings = serde_json::from_value(serde_json::json!({
        "destinations": {
            "warehouse": { "fastly": { "endpoint": "sink" } },
            "archive": { "fastly": { "endpoint": "sink" } },
            "unbound": {},
        }
    }))
    .expect("valid declarations");
    assert!(matches!(
        bindings.validate_selection(&["unknown".to_owned()]),
        Err(EventBindingError::UnknownDestination { .. })
    ));
    assert!(matches!(
        bindings.validate_selection(&["warehouse".to_owned(), "warehouse".to_owned()]),
        Err(EventBindingError::DuplicateSelection { .. })
    ));
    let unbound = ["unbound".to_owned()];
    assert_eq!(bindings.validate_selection(&unbound), Ok(()));
    assert!(matches!(
        bindings.resolve_fastly(&unbound),
        Err(EventBindingError::MissingFastlyBinding { .. })
    ));
    let selected = ["warehouse".to_owned(), "archive".to_owned()];
    assert_eq!(bindings.validate_selection(&selected), Ok(()));
    assert!(matches!(
        bindings.resolve_fastly(&selected),
        Err(EventBindingError::DuplicateFastlyEndpoint { endpoint }) if endpoint.as_str() == "sink"
    ));
    assert_eq!(
        bindings.resolve_fastly(&selected[..1]),
        bindings.resolve_fastly(&selected[1..])
    );
}

#[test]
fn recording_registry_exposes_exact_records_and_recovers_after_failure() {
    let unsupported = EventRegistry::default();
    assert!(!unsupported.is_supported());
    assert!(matches!(
        unsupported.writer("warehouse"),
        Err(EventError::UnsupportedTarget)
    ));

    let recording = RecordingEventWriter::default();
    let inspect = recording.clone();
    let registry = EventRegistry::new(move |name| match name {
        "warehouse" => Ok(Box::new(recording.clone())),
        _ => Err(EventError::MissingBinding),
    });
    assert!(registry.is_supported());
    assert!(matches!(
        registry.writer("unknown"),
        Err(EventError::MissingBinding)
    ));
    let writer = registry.writer("warehouse").expect("bound writer");
    assert_eq!(writer.capabilities().max_record_bytes, None);
    block_on(submit_utf8_records(writer.as_ref())).expect("shared records accepted");
    assert_eq!(inspect.records(), UTF8_RECORDS);

    inspect.fail_next(EventError::SubmissionFailed);
    assert_eq!(
        block_on(writer.write("do not record")),
        Err(EventError::SubmissionFailed)
    );
    block_on(inspect.write("literal\nnewline\n")).expect("recorder permits LF");
    assert_eq!(
        inspect.records(),
        [UTF8_RECORDS.as_slice(), &["literal\nnewline\n"]].concat()
    );
}
