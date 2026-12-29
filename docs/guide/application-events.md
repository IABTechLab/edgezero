# Application events

Use event writers for application records, not diagnostic messages. A writer
submits one UTF-8 record without adding a prefix, timestamp, or newline. Log
levels, logger filters, and stdout echo do not apply. The application owns the
schema, privacy rules, collection, timing, and response to errors.

## Bind destinations at runtime

Embed `edgezero_core::events::EventBindings` under `events` in the application's
runtime config. The application defines which logical destinations each stream
uses. For example, in the **application TOML**, not `edgezero.toml`:

```toml
[events.destinations.archive.fastly]
endpoint = "order_archive"

[orders]
destinations = ["archive"]
```

Validate each stream with `bindings.validate_selection(&destinations)`. On
Fastly, use `bindings.resolve_fastly(&destinations)` to require a binding and
reject duplicate physical endpoints as well. Neither call contacts the provider.
An empty selection is valid. If older binaries reject unknown keys, omit empty
sections when serializing, and restore a compatible document before rollback.

## Submit a record

On Fastly Compute, create a registry using
`edgezero_adapter_fastly::events::event_registry(&bindings)`. In a custom
serving callback, insert its clone into the request extensions before dispatch.
Handlers can then use `ctx.events()`. A callback that writes after dispatch can
use the registry directly, before the callback returns.

```rust
use edgezero_core::events::{EventError, EventRegistry};

async fn archive(events: &EventRegistry, record: &str) -> Result<(), EventError> {
    let writer = events.writer("archive")?;
    writer.write(record).await
}
```

Resolve once per destination per callback when submitting multiple records.
Never cache a writer across requests. A missing registry reports
`UnsupportedTarget`; check `is_supported()` before enabling a stream on an
unsupported adapter. There is no fallback to diagnostic logging.

The Fastly writer rejects literal LF in a record to avoid changing its bytes. For JSON,
serialize one compact object without NDJSON framing. Fastly documents a
[64 KB Compute limit](https://www.fastly.com/documentation/guides/integrations/non-fastly-services/developer-guide-logging/);
`max_record_bytes: None` means the exact byte boundary is unknown, not unlimited.
A partial write can have side effects: the writer does not split, retry, or
send the remainder. Even a successful submission is not an ingestion receipt.

## Verify before publishing

Create endpoints separately. A missing Fastly endpoint can silently drop
records, so opening a writer is not an existence check. Applications using the
typed CLI can pass an `edgezero_cli::EventConfigProjection` to
`run_config_push_with_events`, `run_deploy_with_events`, and
`run_rollback_with_events`. Use the same logical Config Store alias and
projection for all three. Return the active physical names from the verified
document's data without resolving secrets. Return an error for malformed
configuration, not an empty list.

If the CLI also uses
[application validation hooks](/guide/configuration#application-validation-hooks), pass
the projection to `run_config_push_typed_with_hooks` instead of calling
`run_config_push_with_events`. One push then runs both checks.

- A Fastly cloud write checks the proposed document against the selected
  service's deployed version and other live versions using the affected store
  and key. Select the service with `FASTLY_SERVICE_ID` or the adapter manifest.
  The check calls the Fastly API with `FASTLY_API_TOKEN` and reads both
  variables from the process environment; a Fastly CLI profile alone is not
  enough. `--staging` does not select a different store. A dry run does not
  verify endpoints.
- Managed deploy checks the actual draft and its linked document. A deploy that
  is not adapter-managed refuses the projection instead of skipping the check.
  Rollback checks the version that would serve, not the CLI's local file. A
  version that does not link the projection's store alias cannot read linked
  selections, so rolling back to it, or deactivating staging while production
  serves it, needs no endpoint check. Publish a base config with no selected
  destinations before the first managed deployment.
- Required checks fail closed. Visible sharing across services blocks publication;
  scoped credentials cannot prove account-wide isolation. Isolate stores
  operationally. Removing the last selection requires no event endpoint check.

Enable the `edgezero-core` feature `test-utils` to test application policy with
`events::testing::RecordingEventWriter`. Verify actual downstream records on
staging before enabling production.
