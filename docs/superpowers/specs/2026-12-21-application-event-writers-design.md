# Application event writers and Fastly publication checks

Date: 2026-12-21. Status: draft implementation; hosted qualification pending. Base: `b230246ae`.

First consumer: [Trusted Server #1908](https://github.com/IABTechLab/trusted-server/issues/1908).
Companion in `IABTechLab/trusted-server`: `docs/superpowers/specs/2026-12-21-1908-auction-event-delivery-design.md`.

## Outcome and ownership

An application can resolve a logical destination and submit an opaque UTF-8 record without importing a platform SDK. The first writer uses a Fastly Compute named logging endpoint. Changing the destination must not require a new application binary.

Ship two independently testable changes. **A** is the portable writer and the Fastly implementation. **B** checks the intended destinations before publishing configuration or a service version. Neither can substitute for the other: a successful hostcall is not evidence that a configured destination exists or that a warehouse received the row.

This is not the managed diagnostic logger or [request observability #118](https://github.com/IABTechLab/edgezero/issues/118). The logger applies level filters, timestamps, targets and optional stdout echo. None belong on application events. Leave `logging_for`, the global logger and `StoreRegistry` alone. The application owns its schema, privacy policy, event selection, buffering, ordering, sampling and fan-out. EdgeZero does not interpret auctions, ingest into Tinybird, schedule writes automatically or provision external resources.

## A. Portable contract

### Configuration

Expose typed event bindings from `edgezero-core` for embedding in the consuming application's existing runtime config. This is an example application document, **not** a new compile-time `edgezero.toml` table:

```toml
[events.destinations.warehouse.fastly]
endpoint = "ts_auction_events"

[events.destinations.archive.fastly]
endpoint = "ts_auction_archive"

[telemetry.auction]
destinations = ["warehouse", "archive"]
```

EdgeZero owns the data under `events`. The application owns `telemetry` and supplies the selected names **per stream**. Neither the registry nor the deployment tooling should know a stream named `auction`. Resolve bindings from the same config snapshot as the selections. Logical names are dynamic, not compiled identifiers. The same names can resolve to different physical endpoints in different environments. A destination may acquire additional adapter-specific bindings later; select only the current adapter's binding.

Validate declared bindings structurally, even when unused. Validate Fastly names against the pinned SDK rules: nonempty, no LF or colon, not `stdout` or `stderr`. Preserve exact case. Share the validation rule between configuration and the adapter, without importing the Fastly SDK into portable core. Reject duplicate references and two names resolving to the same physical target within a stream. Permit reuse across streams. Unselected bindings need no endpoint lookup. Missing or empty selections are inactive.

Distinguish three outcomes:

- The adapter lacks event writing: expose unsupported capability explicitly. The application can warn at startup, skip the unavailable path and continue serving. Never redirect these records to console or diagnostic logging.
- The adapter supports writing but a selected name or its adapter binding is missing: reject the configuration. Do not infer an endpoint from the logical name.
- A valid binding cannot be opened or written at runtime: return a classified failure. Do not perform a management API lookup or turn telemetry failure into a response failure.

### Interface and lifetime

Keep the public surface small: a registry, reusable writer, capability information, typed errors and binding settings. Names below illustrate usage, not frozen Rust signatures:

```rust
let writer = events.writer("warehouse")?;
let capabilities = writer.capabilities();
writer.write(record.as_str()).await?;
```

Resolve one logical target per writer. Reuse it for multiple records within the adapter's valid execution scope. Expose the registry to normal request code and to a custom Fastly entry point while its serving callback is still alive, including after dispatch returns. Do not require a borrowed request context to outlive dispatch. Retain configuration, not Fastly host handles, across reused sandbox callbacks. Refresh bindings with the application config snapshot.

A write borrows one UTF-8 record through completion. The portable operation is asynchronous; the Fastly implementation can complete on the first poll. Support WASM-local futures without a Tokio dependency or mandatory `Send` future. Do not add required methods to existing adapter or application traits. No writer-owned queues, flush protocol, retries, broadcast, background tasks or delivery promises.

Advertise a maximum record size in **bytes** when known. Unknown is distinct from unlimited. Return extensible, payload-free error categories for unsupported capability, missing binding, failed resolution, unrepresentable or oversized records, short writes and other submission failures. Expose only facts the transport can establish. Success means submission completed without a detectable error, not durable delivery or even downstream acceptance.

### Fastly implementation

Keep SDK interactions in `edgezero-adapter-fastly`, separate from `src/logger.rs`. Open a named endpoint using fallible resolution. Avoid panicking convenience constructors. Review the SDK's handling of unexpected host statuses before selecting the adapter call path; an unexpected status must not be mistaken for success.

1. Check representability and known byte limits before the hostcall. The SDK escapes embedded LF, so reject a literal LF, including a terminating one. A JSON string containing the two escaped characters `\n` is valid. Do not parse JSON, trim, truncate, split or append a delimiter.
2. Issue **one** `write` of the complete byte slice. Compare the reported count with the input byte length. An incomplete write is a failure; never use `write_all` or send the remainder as another message. A partial side effect cannot be undone.
3. Map `BUFLEN` to an oversize failure and preserve distinguishable endpoint and submission errors. Do not include payloads, provider credentials or raw management responses in errors. Continue accepting independent writes after an individual record failure.

[Fastly's logging guide](https://www.fastly.com/documentation/guides/integrations/non-fastly-services/developer-guide-logging/) documents a 64 KB Compute limit and silent drops for nonexistent endpoints. Verify the exact byte boundary before advertising a numeric capability; retain host error handling regardless. Resolution is not an existence probe.

## B. Publication checks

### Inputs and integration points

Pure validation consumes the resolved app config, stream selections and adapter identity. It returns the active physical requirements or a structural error. A cloud check additionally needs the service, environment, selected store and exact candidate or consuming version. The application supplies a typed projection of its selections and bindings; do not hard-code application field paths in EdgeZero or infer usage from all declared bindings.

- For config push, project from the final overlaid config being written. Carry the optional requirements and target information through the CLI to the Fastly adapter before `push_cloud::write_entries`. `AdapterPushContext` in `crates/edgezero-adapter/src/registry.rs` already has a non-exhaustive builder. Keep the existing no-requirements path compatible.
- For managed deploy and rollback, project from the config actually linked to the target, not the shell's local TOML. Provide an opt-in application projection to these commands as well as typed push. The projection must not require resolving runtime secrets. A failed read or decode on a participating path is not an empty destination list.
- Reuse the version-specific resource and logging snapshots in `crates/edgezero-adapter-fastly/src/cli/staging.rs`. Check the final draft after link reconciliation and before publication. Preserve existing source-versus-draft drift and package checks. Do not create, update or delete logging endpoints.

```mermaid
flowchart TD
    A[Resolve config and validate references] --> B{Any active Fastly targets?}
    B -->|No| C[Existing publication path]
    B -->|Yes| D[Identify exact service, version and store links]
    D --> E[Check selected names against versioned logging endpoints]
    E --> F{All required checks passed?}
    F -->|Yes| G[Publish through existing mutation path]
    F -->|No or unknown| H[Stop before config write or activation]
```

### Target selection and sharing

- **Cloud push:** require a resolvable service ID for active destinations. Use the production active or currently staged version, never `latest`. Check that its logical config alias maps to the selected physical store ID. `--staging` is not a store selector. A push to a shared store changes data for other live consumers immediately.
- **Shared store:** inspect the explicitly targeted service's deployed environments and exact version links. Verify every live version consuming the affected store/key. Use deployed environment state, not the unused `staging` boolean. Query [linked services](https://www.fastly.com/documentation/reference/api/services/resources/config-store/) and reject known sharing with another service, identifying additional visible services. A scoped token may not reveal all consumers. Report the scope of verification; never assert account-wide isolation. Failure to perform a required lookup is a failed validation, not evidence of isolation.
- **Deploy:** validate the exact draft to stage or activate against its reconciled links. A deployment that would introduce known cross-service sharing must not bypass the push rule. Recheck relevant inputs at the publication barrier and stop on detected drift. Separate provider calls do not provide an atomic transaction.
- **Rollback:** check the explicit version being reactivated and its config, not the newest draft. For staging deactivation, check the resulting serving target where applicable. Preserve existing rollback checks. An endpoint match cannot prove that an older binary parses a newer blob; document restoration of compatible config first. Never rewrite config implicitly.

Block missing endpoints and unavailable verification with distinct diagnostics before writing config or publishing a version. A failed deployment may leave an unpublished draft; do not change the serving version. Removing the last selected destination requires no logging endpoint lookup. Ordinary store permissions, link checks and unrelated publication requirements still apply. Local validation and recording do not need cloud credentials.

For bootstrap, deploy with no event selections, establish endpoints externally on the intended service version, then validate and push enabled settings. An enabled push with no consuming version is not a bootstrap exception. Use separate stores for staging and production.

## Proof and delivery

1. Run a shared conformance suite against the recording writer and Fastly adapter. Include exact bytes, multibyte UTF-8, escaped and literal LF, size boundaries, a short write with exactly one invocation, host errors, next-record recovery, unknown capabilities and unsupported targets. Provide deterministic failure injection and local inspection using synthetic records only.
2. Exercise Fastly callback lifetimes, reused sandboxes and custom post-dispatch use with the repaired Viceroy harness. Confirm ordinary log level, formatting and stdout echo have no effect on events. Exercise existing applications without the new feature and other adapters' unsupported path.
3. Use CLI fixtures for inactive, unused, duplicate, wrong-store, missing, inaccessible, shared, changed and correctly linked resources, production versus staged versus draft, last-target removal and rollback. Assert no write or activation on failure. Test the public CLI path, not just the lookup helper.
4. Run core, CLI and adapter tests, docs and workspace gates, including the isolated harness. Keep credentialed staging qualification outside routine CI. Verify actual downstream records in the consuming application's release qualification; a local recorder cannot prove ingestion.
5. Release A and B under a compatible tag for the application to adopt. Production writers for Axum, Cloudflare and Spin and managed endpoint provisioning are separate follow-ups. No new provider-specific backend, global telemetry framework or scheduler redesign is required.
