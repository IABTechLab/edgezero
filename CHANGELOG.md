# Changelog

## Unreleased

### Dependency updates

- Crates move to their latest releases in every workspace, including `tokio 1.55.1`,
  `tracing 0.1.45`, `rustls 0.23.49` and `chrono 0.4.46`. The test harness pins `mio 1.2.6` and
  `socket2 0.6.7`. The docs toolchain and the request-fidelity fixture's Wrangler (`4.177.0`) move
  to their latest releases too.
- The pinned response-decoder stack moves to `async-compression 0.4.55`, `compression-codecs 0.4.50`,
  `brotli 9.1.6` and `flate2 1.2.0`. Both decoder memory audits were repeated: the decoders
  themselves (`brotli-decompressor`, `miniz_oxide`) did not move, and the charges are unchanged.
  `flate2`'s default features now name an optional `sirocco` backend, so the lockfiles list
  `sirocco` and `adler32furious`; nothing enables or builds them.
- **Behavior change:** an upstream gzip response whose header sets a reserved FLG bit now fails as
  `bad_gateway` with reason `Decode(Gzip)`, as RFC 1952 requires. It used to decode.
- `rusqlite` moves to `0.44`, whose bundled SQLite moves from 3.54.1 to 3.55.0 for the Spin local
  config writer. The vendored Spin KV schema still matches byte for byte.
- The CLI's provision lock uses `std::fs::File::lock` instead of the `fs4` crate, which is removed.
- **Behavior change:** the native AWS stores move to `aws-config 1.15.0`, the DynamoDB SDK
  `1.145.0`, the Secrets Manager SDK `1.134.0` and `aws-smithy-runtime-api 1.23.1`, and their
  clients to behavior version `v2026_12_14`. Credentials are now cached with static stability: when
  a refresh of expiring credentials from IMDS, the ECS container endpoint, web identity, SSO,
  `aws login` or STS assume-role fails with a recoverable error, the client keeps signing with the
  last credentials it resolved, past their expiry, and retries the refresh with backoff. AWS still
  rejects credentials it no longer accepts. Credentials from a direct `credential_process` or a
  custom provider, and credentials without an expiry, behave as before, and a non-recoverable
  error still fails the request at once. Runtime API 1.23 deprecates `v2026_11_17`, so an
  application that names it under `deny(warnings)` must move to `v2026_12_14` or allow
  `deprecated`.
- **Breaking:** the Cloudflare adapter and scaffolded projects pin `worker = "=0.10.0"` with
  `wasm-bindgen 0.2.131`, and need worker-build `0.10`, which refuses to build `worker` 0.9.
  - worker-build no longer bundles its output. `build/index.js` is the entry of a module graph that
    imports `build/index_bg.js` and any wasm-bindgen `build/snippets/`, and
    `build/worker/shim.mjs` stays as an alias for it. Wrangler bundles the graph by default. A
    `--no-bundle` run or a hand-written Miniflare or workerd module list must include the extra
    modules, or bundle them first.
  - A Wasm abort, such as a panic under the default `panic=abort`, now condemns the isolate
    instead of reinitializing the instance in place, so every request in flight on that isolate
    fails. This needs workerd 1.20260429.1 or later, which Wrangler 4.159 and newer bundle.
  - worker-build compiles with Wasm SIMD128 enabled by default. Set `-Ctarget-feature=-simd128`
    in `RUSTFLAGS` to opt out.

### HEAD requests on GET routes

- **Behavior change:** on every adapter, a GET route now answers `HEAD` with the GET handler's
  status and headers and no body, instead of `405`. A matching `HEAD` route still takes
  precedence, even one with a broader pattern than the GET route's.
- A `HEAD` request served by a GET route resolves to that route's metadata. On admitted adapter
  dispatch, admission policies (`IngressHead::route_resolution()`), middleware and
  `RequestContext::route_metadata()` therefore see `GET` and the GET route's class, while
  `IngressHead::method()` and `RequestContext::method()` report `HEAD`. Direct
  `RouterService::oneshot` calls still have no route metadata. `ResponseEgressHead::route()` and
  `ResponseEgressReport::route` also report the GET route and carry no request method; capture
  `IngressHead::method()` in the admission policy's `ResponseEgressCompletion` to tell them apart.
- `405` responses list `HEAD` in `Allow` wherever `GET` is allowed.
  `RouteResolution::MethodNotAllowed { allowed }` still lists only registered routes.

### AppConfig serde guards

- **Breaking:** The `#[derive(AppConfig)]` serde guards no longer stop at the first option that
  takes a value. They check all top-level options in each field's `#[serde(...)]` attributes, and
  in the container's when the struct has a `#[secret]` or `#[app_config(nested)]` field. The
  contents of list options such as `bound(...)` are not inspected. A rejected option written
  after an allowed option that takes a value (`= "..."` or `(...)`) used to compile, for example
  `#[serde(default = "...", rename = "x")]` on a `#[secret]` field, `flatten` after
  `default = "..."` on any field, or a container `rename_all` after `bound(...)`. The serde
  rename then desynced the wire key from `secret_fields()`, and an optional secret silently kept
  its store key name. These combinations are now compile errors.
- **Breaking:** `#[serde(alias)]` is rejected on `#[secret]` and `#[app_config(nested)]` fields,
  because secrets are looked up by the Rust field name only. `alias` on other fields still
  compiles.
- The `AppConfig` derive now also reports a malformed option list in the `#[serde(...)]`
  attributes it checks. Serde handles the others as before.

### JSON extractors require a JSON Content-Type

- **Breaking:** `Json`, `ValidatedJson` and `ValidatedJsonWithin` reject a request whose
  `Content-Type` is not `application/json` or `application/*+json` with HTTP 415 and the new
  `EdgeError::UnsupportedMediaType` (kind `unsupported_media_type`). Clients that omit
  `Content-Type` or send `text/plain` must now send `application/json`. This stops cross-site
  HTML forms from posting JSON-shaped bodies to cookie-authenticated handlers.
  `RequestContext::json_within` still accepts any type for explicit callers; the scaffolded
  `/fanout` handler, which uses it, now makes the same check. The RFC 9110
  media-type parser moved from the Axum adapter to `edgezero_core::media_type`.

### Cloudflare application KV

- **Breaking:** All `[stores.kv]` IDs now use SQLite Durable Objects, not Workers KV.
  Existing application data is **not migrated**. Back it up and plan the
  [cutover](docs/guide/adapters/cloudflare.md#upgrading-from-workers-kv) before
  provisioning and deploying: Cloudflare can't roll a Worker back past this migration.
  Verify that config bindings and tracked namespace IDs do not refer to old application
  data before running `config push`.
- **Breaking:** The Cloudflare body limit is now **1 MiB**, including ordinary KV.
  Larger writes within the portable 25 MiB limit return `KvError::LimitExceeded`
  (503 when converted to `EdgeError`). Follow listing cursors even through empty pages.
- **Breaking:** The Cloudflare adapter's `key_value_store` module and `CloudflareKvStore`
  are removed. Use `run_app` or `dispatch_app` for manifest stores. Manual
  `CloudflareService::with_kv` requires a Durable Object namespace and uses the
  literal ordinary store name `default`, not the manifest's default selection.

### Toolchain and dependency upgrades

- The workspace, app-demo and scaffolded projects build on Rust `1.100.1`. Clippy 1.100's new
  `rest_pattern_accessible_field` restriction lint is allowed workspace-wide; generated
  projects that copy EdgeZero's strict lint table need the same allow.
- Scaffolded Fastly, Cloudflare and Spin adapter crates declare every dependency for `wasm32` only.
  Their host build is a stub, so Cargo 1.100's `unused_dependencies` lint no longer warns about
  them. New projects no longer get `once_cell` or the Fastly adapter's `log`. Projects generated
  earlier can make the same move by hand.
- Node.js moves to `26.15.0` (the active LTS line) for docs, wrangler and scaffolded Cloudflare
  projects; the docs toolchain moves to the newest releases of its dev dependencies.
- Fastly CLI moves to `17.3.0` in `.tool-versions`, scaffolded Fastly projects and the deploy
  action's verified installer pin.
- Spin CLI moves to `4.3.1` (verified tarball digest in CI) and Wasmtime, the wasm32-wasip2 test
  runner, to `51.0.1`. Spin's local KV schema is byte-identical at 4.3.1, so `config push --adapter
  spin --local` is unchanged.
- **Behavior change:** on Spin, a request-completion failure whose code does not describe the
  request body (Wasmtime 50 and later repeat the response future's error there) now waits for the
  response future. Without a response head, the failure reports the response's error in the `Send`
  phase instead of `RequestBodyUpload`. Body-size and trailer codes, and failures after a head
  arrived, keep `RequestBodyUpload`.
- Crates move to their latest releases: `reqwest 0.13.5` with `base64 0.23`, `rustls 0.23.48`,
  `tokio-rustls 0.26.6`, `toml 1.2`, `walkdir 3` and `rusqlite 0.43`, whose bundled SQLite moves
  from 3.53.2 to 3.54.1 for the Spin local config writer. The test harness moves to `nix 0.32`,
  `sha2 0.11` and `syn 3`.
- **Breaking:** the native AWS stores move to `aws-config 1.14.0`, the DynamoDB SDK `1.143.0`, the
  Secrets Manager SDK `1.132.0`, `aws-smithy-runtime-api 1.22.3` and `aws-types 1.8.0`, and their
  clients to behavior version `v2026_11_17`. Retries use Retry Behavior 2.1 (50 ms base backoff for
  non-throttling errors; HTTP 5xx no longer poisons connections), and requests get a default
  5-minute read timeout until response headers arrive. Applications that name an earlier
  `BehaviorVersion` under `deny(warnings)` must move to `v2026_11_17` or allow `deprecated`.
- **Breaking:** Axum's local KV store moves to `redb 5.0.1`. redb 5 encodes `Option<&str>`
  differently, so a `.edgezero/kv-*.redb` file holding KV records written by an earlier release
  fails to open, and startup fails with `file format upgrade required`; delete it to start empty.
  Plain KV values still open.
- Standalone Viceroy moves to `0.23.0` in `.tool-versions` and scaffolded Fastly projects. The
  local runtime patch is rebased as `patches/viceroy/0.23.0-body-readiness.patch`: upstream now
  keeps readiness errors and skips empty frames, so the body repair only makes readiness yield
  after an empty frame from a live source. The timeout-readback and conditional KV insert repairs
  carry over unchanged, and CI's repair guard also requires both timer tests, plain and
  compressed, which fail on stock 0.23.0.
- The pinned response-decoder stack moves to `async-compression 0.4.54`,
  `compression-codecs 0.4.49`, `compression-core 0.4.34`, `brotli 9.1.5`,
  `brotli-decompressor 6.4.2`, `alloc-no-stdlib 3.0.0`, `alloc-stdlib 0.3.0`, `flate2 1.1.11`,
  `miniz_oxide 0.9.1`, `crc32fast 1.5.6` and `simd-adler32 0.3.10`. Both decoder memory audits were repeated. The
  Brotli subtotal rises from 3,442,530 to 13,610,932 bytes, because the decoder now regrows its
  ring buffer and keeps the previous ring live while copying. The 16 MiB
  `BROTLI_DECODER_FIXED_CHARGE_BYTES` still covers it, and the flate subtotal and charge are
  unchanged.
- **Behavior change:** the pinned Brotli decoder is now strict (RFC 7932). An upstream `br`
  response that uses the large-window extension (RFC 9841) fails as `bad_gateway` with reason
  `Decode(Brotli)` even within `max_brotli_window_bits` and `max_decoder_bytes`; it used to
  decode. Over-limit windows still fail first with `BrotliWindow` or `DecoderMemory`.
- `http` moves to `1.6.0`, `hyper` to `1.13.1`, `bytes` to `1.12.2` and `serde_json` to
  `1.0.157`; scaffolded projects pin `bytes = "=1.12.2"`. The Axum receive-scratch, header-map
  and config-store JSON decoder allocation audits were repeated on Rust 1.100.1. Their
  formulas still hold, but http 1.6 now heap-allocates one node per header map for the
  duplicate list and adaptive hash state. `parser_header_map_allocation_bytes()` therefore
  charges `size_of::<RandomState>()` plus eight machine words more, which is 80 bytes on 64-bit
  hosts. Hyper 1.13 rejects bare-LF line endings in chunked trailers.
- **Behavior change:** Axum outbound no longer rejects an upstream response that carries both
  `Transfer-Encoding` and `Content-Length`. Hyper 1.13's client drops `Content-Length` when
  `Transfer-Encoding` is present (RFC 9112 §6.3), so core's ambiguous-framing check (502 with
  reason `Protocol`) never sees both fields on Axum, and the body decodes by its transfer coding.
  The check still applies to any transport that passes both fields through.
- **Behavior change:** with http 1.6, `HeaderValue::from_str` and `TryFrom<&str | String>`
  reject non-ASCII characters. Build opaque (obs-text) field values with
  `HeaderValue::from_bytes` instead. Every adapter builds received field values from bytes, so
  wire values are unaffected.
- **Breaking:** The Cloudflare adapter and scaffolded projects move from `worker` 0.8 to 0.9, with
  `wasm-streams` `0.7.1`. This release then moves them to `worker` 0.10, so build with worker-build
  `0.10` as the Dependency updates section above describes; each builder rejects other `worker`
  minor releases. Cloudflare applications need Wrangler `4.159` or newer. Since 0.9, `worker`
  imports `tracing` from `cloudflare:workers`, so under Wrangler 4.84 or older the Worker fails to
  load; releases before 4.159 bundle a workerd without
  the `tracing.withActiveSpan` that keeps handler work in the request's Workers Observability
  span. The adapter schedules after-response and response-delivery tasks through the raw
  `waitUntil`, so unlike `worker::Context::wait_until` they do not re-enter that span. When the
  host rejects a registration, where `worker::Context::wait_until` panics, after-response
  scheduling returns an error and response delivery fails before handoff, without polling the task.
  The Wrangler manifest that `provision --local` generates, for scaffolds and app-demo alike,
  moves `compatibility_date` from `2023-05-01` to `2026-12-07`,
  the date of the workerd that Wrangler 4.172.1 bundles, and drops `enable_request_signal`,
  `enable_weak_ref` and `cache_option_enabled`, which that date enables by default. New scaffolds
  therefore need Wrangler 4.172.1 or newer, whose bundled workerd supports that date.
  Applications that keep an older date keep the flags their date predates.
- The Fastly adapter and the CLI replace `chrono`, unmaintained per RUSTSEC-2026-0543, with
  `time` 0.3, which the Fastly SDK and `simple_logger` already use. Fastly log timestamps,
  `config gc` age parsing and the `generated_at` field of config blobs keep their exact formats.
  `chrono` now enters only through `worker` 0.9 in Cloudflare builds.

### Local provisioning

#### Breaking changes

- **Generated adapter manifests.** `axum.toml`, `wrangler.toml`, `fastly.toml`,
  `spin.toml`, and `runtime-config.toml` are local, gitignored outputs. Back up
  custom contents before pulling their removal: Git deletes teammates' clean
  tracked copies. After cloning, run the project CLI's `provision --local` for
  each adapter. Preserve shared customizations in supported tracked declarations
  or templates; provisioning regenerates defaults, not arbitrary old settings.
- **Declared local paths.** Local provision and config operations require both
  `[adapters.<name>.adapter].manifest` and `.crate`. Adapter manifest validation
  now receives `allow_component_refresh: bool`; update external implementations
  and callers of `Adapter::validate_adapter_manifest`.
- **Scaffold adapter defaults.** `ManifestSpec` literals require
  `adapter_defaults`; use `""` when no tracked defaults are needed. Spin scaffolds
  declare HTTPS outbound access for their proxy route. Provisioning derives HTTP access from the canonical
  `[capabilities.outbound].hosts` policy; explicit Spin adapter hosts must match
  that policy. Preserve custom declarations before removing local manifests.
- **Axum KV location.** Runtime KV databases now live under the application
  project root's `.edgezero/`, rather than the launch directory. Stop the old
  runtime, back up its databases, and copy their existing filenames into the
  project's `.edgezero/` before restarting.
- **Cloudflare config namespace adoption.** Cloud provision skips unverified IDs
  held only in local Wrangler state. Verify the account, binding and primary/
  preview IDs, then record them in the corresponding tracked deployed maps.
  Commit verified IDs before removing manifests or asking teammates to pull.
  Local provisioning can then restore them without creating duplicates.
- **Unset typed secrets.** Fresh Axum and Cloudflare secret hints are commented;
  Spin secret variables set `required = true`, have no default and require a
  provider value. Uncomment and fill hints or export the documented variable
  before serving. Existing operator values remain untouched.
- **Fallible preview output.** Config diff and push previews fail when output
  cannot be written.
- **Adapter CLI execution and lifecycle contexts.** `Adapter::execute` takes
  `&AdapterExecContext`, and `deploy` takes both `&AdapterDeployContext` and
  `&AdapterExecContext`. `preflight_deploy` and `finalize_deploy` now also receive
  execution context. Apply `exec.env()` to every child process and credential
  lookup while retaining the adapter's selected working directory. Build
  contexts with `AdapterExecContext::new().with_env(...).with_cwd(...)`; honor
  declared manifest/crate/component paths instead of rediscovering them.
- **Adapter-owned local CLI metadata.** Implement `Adapter::local_layout` to
  describe provision artifacts and the optional serve env file. Paths are
  project-relative and receive the manifest, crate, and component declarations
  through `AdapterLocalContext`. Mark secret-bearing env files with
  `LocalArtifactKind::Env`, including custom filenames, and credential-bearing
  TOML with `LocalArtifactKind::SensitiveToml`. The default describes
  only the declared manifest. `AdapterBlueprint` literals now require
  `tool_pins`, `install_notes`, and `local_ignore_patterns`; use empty slices
  when unnecessary. Logging endpoints support the command template vocabulary
  plus `{project_mod}`. `CommandTemplates` also requires `emit_commands`: choose
  `false` when registry execution must honor the adapter manifest.
- **Explicit config cloud target.** `AdapterPushContext::cloud_target` and
  `.with_cloud_target(bool)` replace deploy-command inference. Set
  `[adapters.spin.adapter].cloud = true` for a Spin cloud target and use the context
  builder instead of the removed deploy-command context field.
- **Adapter option ownership.** CLI adapters declare supported option names
  through `Adapter::manifest_option_fields`. Explicit unsupported `cloud` and
  `allowed_outbound_hosts` settings fail validation, including `false` and `[]`.
  Spin owns both; custom adapters can declare support without CLI type checks.
  `ManifestAdapterDefinition::allowed_outbound_hosts` is now
  `Option<Vec<String>>`; use `None` for absence and `Some(hosts)` when configured.
- **Shared CLI utilities.** `edgezero-adapter` filesystem helpers and local
  layout metadata require its `cli` feature, which also enables `regex`.
  Runtime-only builds omit them. Unix atomic replacement syncs the parent
  directory after rename and reports if installation succeeded but that sync
  failed.

- **`edgezero-adapter::Adapter::provision` trait method changed shape.** Was
  `fn provision(&self, root, adapter_manifest, component, stores, dry_run) -> Result<Vec<String>, String>`
  with an `Ok(Vec::new())` default. Is now
  `fn provision(&self, root, adapter_manifest, component, stores, deployed: Option<&AdapterDeployedState>, mode: ProvisionMode, dry_run) -> Result<ProvisionOutcome, String>`
  with **no default** — every `impl Adapter` must supply it. Any
  out-of-tree adapter written against the previous shape will fail to
  compile with two errors: the method's arity and its return type. To
  migrate:
  1. Add a `mode: ProvisionMode` match arm and a `deployed: Option<&AdapterDeployedState>` parameter.
  2. Return `ProvisionOutcome::from_status_lines(lines)` (or
     `::with_deployed(lines, deployed_state)` when the cloud arm has
     an id to write back) instead of `Ok(vec![...])`.
  3. Add a fall-through arm `other => Err(...)` on the `match mode` —
     `ProvisionMode` is `#[non_exhaustive]` and may gain variants.

  `ProvisionOutcome` and `AdapterDeployedState` are `#[non_exhaustive]` too:
  build the deployed state with `AdapterDeployedState::default()` and insert
  into its `fields` / `sub_tables`.

#### Added

- **`provision --local`.** Generate adapter manifests, local store bindings and
  typed secret hints from tracked application configuration. Dry-run uses
  private, bounded staging and redacted previews without modifying the project.
  Re-provisioning preserves operator-authored env records. Env files and
  deployed manifest state are replaced atomically; env files are mode 0600 on
  Unix, and values containing line breaks are rejected. Provision and
  `config push` refuse a manifest symlinked from another directory, because
  build and serve use the link target's directory.

- **`edgezero provision` / `edgezero config push` cross-process advisory
  lock** (`.edgezero/provision.lock` under the manifest's project root).
  Serialises concurrent invocations against the same tree so
  read-modify-write on `.env` / `.dev.vars` / `edgezero.toml` no
  longer silently drops a competing writer's edits. Dry-run skips
  the lock, and `config push` releases it while waiting at an interactive
  consent prompt, then re-checks before writing. Auto-released on process
  exit; the sentinel file itself
  is git-ignored per-machine and safe to delete when no invocation
  is running.

#### Fixed

- Resolve relative Cargo homes from the adapter build directory and treat an
  empty `CARGO_HOME` as unset, avoiding stale WASM selection across adapters.
- Generate correct Cloudflare entrypoint and source-watch paths for root crates,
  optional `./` prefixes, and nested Wrangler manifests.
- Keep Fastly's temporary startup manifests private and use Spin's guarded
  normalized destination for component copies. Infer Spin-compatible component
  IDs independently of Cargo artifact names and validate explicit selectors.
- Match Cargo target-directory precedence and configuration-file selection,
  preserve standalone CLI audit builds, and let authentication run before
  application secrets and runtime paths are ready.
- Select Wrangler preview namespaces consistently for local KV writes/reads
  and primary namespaces for remote reads. Accept Axum secret keys whose
  derived environment names do not collide with runtime configuration.
- Stop all captured smoke-test descendants before restoring files, isolate
  explicitly selected Spin cloud smoke state, and correct Axum/Spin secret
  setup instructions. Preserve valid TOML structure in redacted previews.
- Redact native TOML values and comments in local provisioning previews and
  omit source excerpts from native provision parse errors. Serialize Fastly
  local provision with deploy writeback under the same manifest lock.
- Preserve relative application-manifest selection across child working
  directories, accept root adapter crates, and guard Spin artifact copies and
  SQLite paths against intermediate symlinks, including paths containing `..`.

- Preserve quoted multiline env records and original line endings during
  provisioning. Readers, writers, and preview redaction share dotenv grammar;
  generated values are encoded losslessly or rejected explicitly.
- Targeted provision/config commands validate the selected adapter's policy;
  whole-project config validation still checks all registered adapters. Derived
  artifacts are checked in the original tree before previews are staged.
- Rust provision/config transactions hold real exclusive locks. Native Fastly deploy
  writes a private manifest and merges only `service_id`, preserving unrelated
  concurrent edits and refusing conflicting service changes. Immutable managed
  deploys use a private native startup directory and forward execution context
  to both Fastly and curl. Native Fastly serve requires a `fastly.toml` basename.
- Reject symlinked Cloudflare local persistence before reads as well as writes;
  Wrangler can initialize local state while reading.

- Cloud `config push` now honours the spec's path-containment MUST
  (absolute path + `..` traversal rejection). The strict-local
  "manifest inside adapter crate" check stays `--local`-gated so
  existing cloud fixtures with root-level manifest paths keep
  working.

### Axum diagnostics and proxy trust

- **Breaking:** Managed Axum hosting now removes raw `Forwarded` and every `X-Forwarded-*`
  field before admission, under every proxy policy, including the default no-trust policy.
  Use checked metadata in place of those headers. Invalid or unresolved assertions from a
  trusted proxy leave the client unavailable; the socket peer is still available separately.
- **Breaking:** On managed Axum, `edgezero_core::ForwardedHost` returns the trust-checked
  public host and never reads raw `X-Forwarded-Host`. Without trusted proxy configuration
  that is the direct `Host`, or `localhost` when there is none. Fastly, Cloudflare, Spin, and
  the low-level `request::into_core_request` converter still return the raw,
  client-controlled header.
- **Breaking:** Managed framework path, query, and form parse errors return fixed text with
  HTTP 400, and managed `Validated*` extractors return `validation failed` with HTTP 422. JSON
  parse errors on bodies carrying the native buffering policy, including those from the
  low-level converter, return `invalid JSON payload` without serde detail.

See the [Axum diagnostics guide](docs/guide/axum-diagnostics.md) for migration, readiness
settings, and request records.

### Native AWS stores on Axum

- Opt into AppConfig Agent and Secrets Manager for read-only startup snapshots, or DynamoDB
  for live KV. Select providers per logical store ID. All are off by default. `aws-stores`
  enables the two snapshot providers; add `aws-dynamodb` for KV. The managed Axum logger caps
  AWS SDK log targets at `INFO`, so `trace` logging does not emit SDK request or response bodies.
- Generated Axum entrypoints preserve local development without a bindings file. With an
  explicit `EDGEZERO__STORE_BINDINGS_FILE`, startup checks compiled features and prepares
  the selected stores before listening. Legacy `run_app` and `run_app_with_preflight` reject
  the locator. Strict startup and explicit bindings validation reject multiple implicit
  environment-backed secret IDs, which otherwise share one namespace.
- `config validate --adapter axum --store-bindings <absolute-path>` checks the manifest and
  bindings structure without claiming provider availability. The typed CLI can use the same
  explicit file to guard local `config push` against AWS-bound config IDs. Push never
  publishes to AWS. See the [native AWS stores guide](docs/guide/native-aws-stores.md).

### Axum container build

- `edgezero new` writes a root `Dockerfile` and `.dockerignore` for projects with the Axum adapter.
  The image compiles `[adapters.axum.build].features` in release mode and runs as a non-root user
  on a distroless base. Prepare portable dependencies and a committed `Cargo.lock` first; see the
  [Axum guide](docs/guide/adapters/axum.md#container-packaging). Existing projects are unchanged.
- `examples/container-publishing/` holds an application-owned recipe for testing, verifying and
  publishing multi-architecture images by digest.

### Native Geo providers

- Add `RequestContext::geo()`, which returns the request's immutable `GeoOutcome`. It is
  `NoSelection`, or `Selected` with the provider ID and a `GeoStatus`: `Located`,
  `Unavailable` (`MissingMetadata` or `UntrustedIngress`), or `Error` (`InvalidAssertion` or
  `ProviderFailure`). An outcome never sets an HTTP status or grants access, and request
  extensions cannot replace it. Spin and unmanaged Axum dispatch report `NoSelection`; Fastly
  and Cloudflare managed dispatch report platform geography (see Platform Geo and Axum Geo
  settings below).
- Add `edgezero_core::geo` with validated `CountryCode`, `SubdivisionCode`, `GeoLocation` and
  `GeoProviderId` values, and the `GeoProvider` trait for synchronous, local-only providers.
- Managed Axum hosting selects one provider with `AxumRunOptions::with_geo`,
  `EDGEZERO__ADAPTER__GEO__*` settings or `[adapters.axum.geo]`. Geo is `Off` by default, and
  there is no CLI selector. `NativeGeoSelection::CloudFront` reads `CloudFront-Viewer-Country` and
  `CloudFront-Viewer-Country-Region` and needs the default-off `geo-cloudfront` feature;
  selecting it without the feature fails at startup. `NativeGeoSelection::Supplied` plugs in an
  application `GeoProvider` under its own ID, and `cloudfront` is reserved.
  `AxumRunOptions::geo_capability_for::<A>()` validates the selection the runner will use
  before the server listens; `geo_capability()` validates only an explicit `with_geo` selection.
- Both selections require a `ProtectedCloudFrontAlb` policy: the ALB peer networks and the name
  of a dedicated origin-credential header. Geo headers are read only when the socket peer
  matches those networks; trusted-proxy settings do not admit them. EdgeZero stores only the
  header name, never compares the credential value and does not configure AWS, so the ALB must
  enforce the credential. See the
  [native Geo guide](docs/guide/native-geo.md#protect-the-cloudfront-origin) for the required
  ALB, network and caching controls.
- Existing applications need no changes, and with Geo `Off` request headers are untouched.
  Once Geo is selected, the runner removes the credential header and both `CloudFront-Viewer-*`
  Geo headers before the received-head preparer, admission and middleware run. Read
  `ctx.geo()` instead of those headers.

### Admitted error response finalizer

- Add `App::set_admitted_error_response_finalizer`, an optional synchronous callback for
  rendered admitted dispatch errors. It runs once after the error renderer with the request's
  existing `GeoOutcome` and `&mut Response`, and never resolves Geo again. EdgeZero then
  restores the rendered status, required protocol headers and failure classification. Without
  a finalizer, behavior is unchanged.
- The callback covers errors from routing, extractors, middleware and handlers. Errors an
  adapter raises after admission but before routing (opening the request body, record-store
  requirement validation and Axum outbound transport initialization) bypass it even when Geo
  was already resolved, as do detached and pre-admission errors. Use middleware for
  successful responses, including application-returned error statuses. See
  [Read the immutable request outcome](docs/guide/native-geo.md#read-the-immutable-request-outcome).

### Outbound client identities (mTLS)

- Declare a TLS client identity with `[capabilities.outbound.client-identities.<name>]`. Names are
  1 to 64 characters of `[a-z0-9-]` and cannot start or end with `-`. The optional `config-store`
  and `secret-store` fields default to the declared store defaults. The new
  `outbound-client-identity` capability is `Native` on Fastly, `BestEffort` on Cloudflare, and
  `Unsupported` on Spin and Axum. Select an identity per request with
  `OutboundRequest::client_identity(ClientIdentityName)`. Redirect hops keep the identity and are
  checked again, and identity responses bypass the provider's response cache. See
  [Client Certificates (mTLS)](docs/guide/proxying.md#client-certificates-mtls).
- Refusals return `EdgeError::ClientIdentity`, and `EdgeError::client_identity_error()` gives the
  `ClientIdentityError`. `Undeclared`, `RequiresHttps` and `Unsupported` answer 500.
  `MaterialMissing`, `MaterialInvalid` and `HostNotAllowed` answer 503, or 502 for a redirect hop,
  including a redirect to `http`. Response bodies carry only fixed text for the status.
- `App` gives the manifest's identity policy to the request's `HttpClient` and to one registered
  as router state. Build a client the application keeps elsewhere in `configure` with
  `HttpClient::with_client_identity_policy(Arc::clone(app.client_identity_policy()))`.
- An `HttpClient` installed after assembly with `App::insert_state` or `App::set_router` now gets
  the manifest's identity policy too. Through v1.1.0, replacing the client dropped the policy, so
  its identity requests failed as `Undeclared`. An app that declares no identities no longer
  attaches an empty policy to its router-state client, so an app that does declare them can reuse
  that router.
- Cloudflare selects a Wrangler mTLS binding per identity and checks the accompanying hosts
  variable before each fetch. Only the request's `HttpClient` holds the Worker bindings; a client
  registered as router state rejects identities as `Unsupported`. See
  [Cloudflare client certificates](docs/guide/adapters/cloudflare.md#client-certificates).
- On Fastly, provision `<name>.certificate` and `<name>.hosts` in the identity's Config Store and
  `<name>.private-key` in its Secret Store. `edgezero build`, `serve` and `deploy` reject an
  identity whose stores cannot be resolved, through the new `Adapter::validate_client_identities`
  hook, which the CLI capability gate calls for the selected adapter. Rotate by writing the key
  before the certificate. See
  [Fastly client certificates](docs/guide/adapters/fastly.md#client-certificates).
- Fastly dynamic backend names now use the `ez_b31v2_` prefix instead of `ez_b31v1_`. Hashes for
  backends without an identity are otherwise unchanged.

### Outbound public destinations

- `OutboundRequest::require_public_destination()` opts one request in to refusing destinations in
  the `edgezero_core::is_non_public_ip` address set; `requires_public_destination()` reads it back.
  The option is off by default, survives request parts and is copied to prepared redirect hops.
  The new `outbound-public-destination` capability (`Capability::OutboundPublicDestination`) is
  `Native` on Axum and `Unsupported` on Fastly, Cloudflare and Spin, which reject an opted-in
  request with `not_implemented` (501) before dispatch.
- On Axum, opted-in requests use a separate proxy-free client that checks IP literals and filters
  resolved addresses before connecting. A refusal returns the new
  `EdgeError::OutboundDestinationRefused` (403, kind `outbound_destination_refused`), which
  carries no URL or address. See
  [Public Outbound Destinations](docs/guide/proxying.md#public-outbound-destinations).

### Portable conditional KV records

- Declare a record layout for a logical KV ID with `App::require_record_store(id, layout)` in
  `Hooks::configure`. The application implements `RecordKeyLayout`: a stable ID and version
  plus disjoint, complete partition prefixes. Assembly validates it into a `RecordLayout` and
  seals declarations before stores open; an undeclared ID fails assembly. A record-bound store
  must hold only keys its layout covers. See the [records guide](docs/guide/kv-records.md).
- `KvHandle::require_records()` returns a `RecordHandle` over the same value rows as ordinary
  KV. It performs no I/O and never upgrades an ordinary-only binding. `lookup` returns the
  body, optional UTF-8 metadata and an opaque generation; `exists_strong` checks authoritative
  existence.
- `insert` takes a `RecordWrite` with `RecordWriteMode::Add`, `IfGenerationMatch` or
  `Overwrite` and returns `Written` or `PreconditionFailed`. A mutation that may have
  committed returns the new `KvError::MutationUncertain` (503) and is never replayed.
- `list_partition` returns strongly consistent pages of one complete partition. Cursors are
  opaque and bound to the binding, layout and partition; they carry a SHA-256 digest of the
  binding scope, never the scope itself. Continue through short or empty pages until the
  cursor is absent.
- Fastly KV and Axum's local redb support records natively; existing redb ordinary tables are
  not converted. Cloudflare supports records on SQLite Durable Objects. Spin rejects record
  requirements during assembly.
- Opt into native Axum record providers with the `aws-dynamodb-records` or `celld-records`
  feature and the matching bindings `provider` tag. Both are off by default; `aws-dynamodb`
  and `celld-kv` stay ordinary-only and their rows are not migrated. The standalone provider
  features are `dynamodb-records` on `edgezero-store-aws` and `records` on
  `edgezero-store-celld`. DynamoDB records need an ACTIVE table with String `pk`/`sk` keys and
  native TTL on `ttl_epoch_s`; never delete their per-key allocator rows. celld records need
  the stock store service's record API version 1.

### KV TTL limit errors

- KV writes with a TTL above the portable 365-day cap, including record
  `insert` and `update`, now return
  `KvError::TtlLimitExceeded { requested, maximum }` instead of
  `KvError::Validation`. Callers matching `Validation` for excessive TTLs must
  handle the new variant explicitly; existing catch-all branches still compile
  because `KvError` is non-exhaustive. The inclusive 60-second minimum and
  365-day maximum, rejection before backend writes, and HTTP 400 mapping are
  unchanged. Multi-year retention and configurable caps remain unsupported.
  See the [KV migration guidance](docs/guide/kv.md#retention-longer-than-one-year)
  for explicit retention-policy handling.

### Surrogate-key size limits

- **Behavior change:** `OutboundCachePolicy::PlatformDefaultWithSurrogateKey` now rejects a
  key longer than 1,024 bytes, or a supplied value longer than 16,384 bytes including spaces,
  with `BadRequest` before body polling or provider I/O. These are Fastly's documented
  `Surrogate-Key` limits, past which Fastly ignores the overflowing key and every later one.
  The check is shared preflight, so Send, Begin, Follow and Batch reject the same lists on
  every adapter that accepts tags, Axum and Spin included. Lists within both limits are
  unchanged, with spacing and duplicate keys preserved. Preflight cannot see keys the origin
  adds; see [Request-local cache metadata](docs/guide/proxying.md#request-local-cache-metadata).

### Application event writers

- `edgezero_core::events` adds a portable writer for application records: `EventBindings` for
  logical destinations in the app's runtime config, `EventRegistry` and `EventWriter` to submit
  one opaque UTF-8 record, payload-free `EventError` categories, and `RequestContext::events()`.
  Adapters without event writing report `UnsupportedTarget`; records never fall back to
  diagnostic logging. The `test-utils` feature adds `events::testing::RecordingEventWriter`.
- `edgezero_adapter_fastly::events::event_registry` submits each record to a Fastly named
  logging endpoint with one host write. It rejects a literal LF and reports short writes and
  host size rejections.
- Typed CLIs can opt in to endpoint checks by passing an `EventConfigProjection` to
  `run_config_push_with_events`, `run_deploy_with_events` and `run_rollback_with_events`. On
  Fastly, selected endpoints must exist on every deployed version that consumes the pushed
  store, on the managed draft before publication, and on the rollback target. Missing
  endpoints, unavailable verification and visible Config Store sharing with another service
  stop the command before any write or activation. A deploy that is not adapter-managed
  refuses a projection. See [Application events](docs/guide/application-events.md).
- **Behavior change:** managed Fastly deploys also preserve and revalidate Fastly Object Storage
  logging endpoints (`/logging/fos`), one more logging API read per version snapshot. Fastly
  API responses must be valid UTF-8; a non-UTF-8 body is refused instead of decoded lossily.

### Spin-only runtime config for config commands

- **Behavior change:** `config push` and `config diff` accept `--runtime-config` only with
  `--adapter spin`. With Axum, Cloudflare or Fastly the option used to be accepted and ignored.
  It now fails before the manifest, the runtime file or any provider is read, with
  ``--runtime-config is only supported with --adapter spin (got `--adapter <name>`)``.
  Generated CLIs and the demo exit `2`; direct callers of `run_config_push_typed` and
  `run_config_diff_typed` get the same error. Drop the option from non-Spin invocations.
  `--app-config` still works with every adapter, and Spin's explicit and default runtime-config
  paths are unchanged.

### KV-backed Geo

- Axum can opt into lookup from a pinned KV dataset with the `geo-kv` feature. Off is still
  the default. See the [native Geo guide](docs/guide/native-geo.md#serve-a-csv-backed-kv-index)
  for setup and request budgets. Request-time lookup failures log
  `event=geo_lookup_failed reason=saturated|timeout|store` once per reason, then
  `event=geo_lookup_recovered`, without reader IPs or keys.
- `GeoUnavailableReason` adds `MissingReaderIp`, `NoMatch`, and `UnsupportedGeography` and is
  now non-exhaustive. Handle the new reasons where relevant and keep a wildcard that treats
  unknown reasons as unavailable. Add wildcard arms to exhaustive matches on `GeoSource` and
  `GeoTrustBasis` when upgrading from the earlier CloudFront-only API. `NativeGeoSelection`
  and `NativeGeoConfigError` are now non-exhaustive, so Axum callers that match either need
  a wildcard arm. `NativeGeoSelection::Kv` exists only with the `geo-kv` feature.
- `kv` is reserved for the built-in provider. If an application uses `kv` as a supplied
  provider label, rename it to an application-specific value, such as `example.kv`.

### Spin KV Geo and Cloudflare platform Geo

- Spin can resolve `ctx.geo()` from a pinned KV dataset. Select it in `[adapters.spin.geo]`
  with `provider = "kv"`, `store_id`, `pin`, `reader_ip = "authenticated-header"` and
  `credential_variable`. `lookup_timeout_ms` defaults to 250 and accepts 1–30000. Off is still
  the default, and each `EDGEZERO__ADAPTER__GEO__*` variable overrides its key;
  `EDGEZERO__ADAPTER__GEO__PROVIDER=off` turns a baked selection off without a rebuild. See
  [Geographic context from a pinned KV dataset](docs/guide/adapters/spin.md#geographic-context-from-a-pinned-kv-dataset).
- The visitor IP is trusted only from an operator proxy that replaces `x-edgezero-geo-ip` and
  sends `x-edgezero-geo-token`. The adapter compares the token in constant time with the Spin
  variable named by `credential_variable`, which must hold 32–128 visible ASCII bytes. A missing
  or wrong token, or an invalid or repeated IP, is `UntrustedIngress`; an authenticated request
  without an IP is `MissingReaderIp`. `Forwarded`, `X-Forwarded-For` and `spin-client-addr` are
  never used. Located results report provider `kv`, `GeoSource::Kv` and the new
  `GeoTrustBasis::AuthenticatedIngressHeader`.
- An invalid selection fails assembly, so every request gets a redacted 500. This covers
  unknown `EDGEZERO__ADAPTER__GEO__*` keys, undeclared stores, malformed pins, out-of-range
  timeouts, Axum-only fields and settings left beside `provider = "off"`.
- A Spin KV lookup that fails for a deployment reason logs
  `event=geo_lookup_failed reason=credential|binding|timeout|store` on the `edgezero::boot`
  target, once per reason per component instance, without the visitor IP, token, keys or
  error text. Spin keeps no state between instances, so it logs no `event=geo_lookup_recovered`.
- Publish datasets with the operator-only loader in `examples/geo-spin-loader`. Serving performs
  exact-key reads and never writes to KV.
- The Cloudflare guide now documents platform geography through `run_app` and `dispatch_app`
  with `[adapters.cloudflare.client_info] direct_ingress = true`: country from `cf.country`,
  subdivision from `cf.regionCode`, and `MissingMetadata` for a missing country or Cloudflare's
  `XX` and `T1`, with no `CF-IPCountry` fallback. Without the declaration, and always through
  `CloudflareService`, `ctx.geo()` reports `UntrustedIngress`; see Portable client info below.
- `EnvConfig::keys_below` lists the keys under a settings prefix without their values.
- Managed Spin dispatch now strips `x-edgezero-geo-ip` and `x-edgezero-geo-token` before admission, middleware
  and handlers, even when geo is off. Rename application headers that use these names. Axum
  rejects `credential_variable` in `[adapters.axum.geo]` and
  `EDGEZERO__ADAPTER__GEO__CREDENTIAL_VARIABLE`.

### After-Response Tasks (#476, #478)

- Cloudflare runs gated `waitUntil` tasks after terminal response egress, with fresh
  outbound scopes and budgets measured from release. Workers lifetime limits
  still apply; tasks have no persistence or automatic retries.

- Add `RequestContext::after_response(budget, task)` and the adapter-facing
  `edgezero_core::after_response::{AfterResponseScheduler, AfterResponseHandle}`. A task becomes
  eligible after the response attempt ends; its budget starts then, and the adapter cancels it
  before its next poll once the budget expires. A request may register at most 64 tasks, each with
  a budget of at most 30 s (`MAX_AFTER_RESPONSE_TASKS`, `MAX_AFTER_RESPONSE_BUDGET`). Adapters
  without support return `501 Not Implemented` when no handle is installed or after an installed
  handle's budget and task-limit checks pass.
- Add the `after-response-tasks` capability: Axum and Fastly `BoundedCooperative`,
  Cloudflare `BoundedCooperative` (#478), and Spin `Unsupported`.
- Spin installs a rejecting after-response scheduler on every converted request. Registrations
  that pass core's budget and task-limit checks receive a `501` naming the adapter
  (`edgezero_adapter_spin::AFTER_RESPONSE_UNSUPPORTED`), instead of core's generic message (#483).
  A zero or over-limit budget on Spin now returns `500` before reaching the scheduler, instead
  of the generic `501` returned when no handle was installed.
- Axum production shutdown (`run_production_app*`, `run_app_with_options*`,
  `run_app_with_native_stores`) now waits for registered after-response tasks within the existing
  shutdown grace, after connections drain. Tasks still pending at the grace make shutdown fail with
  `grace exhausted`. The development `run_app` and `AxumDevServer` paths cancel pending tasks and
  log how many were abandoned.

### Portable client info

- Add `RequestContext::client_info()` and `PreDispatchRequest::client_info()`. They return the
  adapter's `ClientInfo` snapshot: `direct_peer()`, `effective_client()` with its
  `ClientIpSource`, `effective_client_ip()`, and the viewer's `tls_version()` and `tls_cipher()`.
  Each field is a `Capture`: `Captured`, or `Unavailable` with `Missing`, `NotExposed` or
  `Rejected`. `None` means the adapter made no claim. Header or extension changes by application
  code do not alter the snapshot, and `Debug` output redacts addresses. See
  [Client metadata](docs/guide/handlers.md#client-metadata).
- Fastly reports its runtime client address, TLS protocol and OpenSSL cipher name. Axum reports
  the listener's socket peer and the client accepted by its trusted proxy policy, or
  `PeerFallback` when a trusted proxy names no usable client; viewer TLS is `NotExposed`.
- Cloudflare and Spin expose nothing until the baked manifest declares a source.
  `[adapters.cloudflare.client_info] direct_ingress = true` reads `CF-Connecting-IP`,
  `cf.tlsVersion` and `cf.tlsCipher`. `[adapters.spin.client_info] direct_ingress = true` reads
  the last `spin-client-addr`. A Spin authenticated-header KV Geo selection reports the same
  visitor IP that `ctx.geo()` uses. Combining the two Spin sources fails assembly, so every
  request gets a redacted 500. Spin viewer TLS is always `NotExposed`. `direct_ingress` has no
  runtime override, and other adapters reject a `client_info` table. See
  [Client info](docs/guide/configuration.md#client-info-cloudflare-and-spin).
- Cloudflare `ctx.geo()` and `ctx.ja4()` now read `cf` only with `direct_ingress = true`, because
  a service-binding caller can supply the whole `cf` object. Without it, geo reports
  `GeoStatus::Unavailable(GeoUnavailableReason::UntrustedIngress)` and JA4 reports
  `Unavailable(NotExposed)`. `CloudflareService` has no manifest, so every dispatch through it
  gets both outcomes, and the `into_core_request` converter now reports JA4 as `NotExposed`.
  Declare direct ingress once Cloudflare routes only direct visitor traffic to the Worker, and
  dispatch through `run_app` or `dispatch_app` to keep Cloudflare geo and JA4.
- `SpinRequestContext`'s `client_addr` and `full_url` now come from the last `spin-client-addr`
  and `spin-full-url` field. Spin appends its own copy after any the client sent.

### JA4 request interface

- Add `RequestContext::ja4()`, which returns the adapter's `CapturedJa4` for the request.
  `Captured` holds a validated `Ja4Fingerprint` and its `Ja4Source` (`RuntimeTls` or
  `TrustedProxyHeader`). `Unavailable` gives the reason: `Missing` when the provider exposes JA4
  but supplied none for this request (an empty value counts as none), `Malformed` when the
  provider's value failed validation and was discarded, or `NotExposed` when no trusted JA4
  source exists. `None` means the adapter made no claim, as for a custom adapter or a
  hand-built request. Adapters record the value with `RequestIngress::with_ja4`, and
  pre-dispatch hooks can read it through `RequestIngress::ja4`. JA4 is read from a request
  header only on Axum, and only from a configured trusted proxy or protected CloudFront peer.
- Fastly captures JA4 from the runtime TLS accessor (`get_tls_ja4()`) and reports `Missing` for
  plain HTTP, local development and tests. Cloudflare reads `cf.botManagement.ja4` only with
  `[adapters.cloudflare.client_info] direct_ingress = true`, and then reports `Missing` on zones
  without Enterprise Bot Management and in local development and tests; without the
  declaration it reports `NotExposed`. Spin reports `NotExposed`.
- Axum serves plain HTTP, so it reports `NotExposed` by default and ignores JA4 headers. To read
  JA4 computed by a TLS-terminating proxy, set `EDGEZERO__ADAPTER__JA4_HEADER` and
  `EDGEZERO__ADAPTER__JA4_TRUSTED_PROXY_CIDRS` for `run_app`, or pass a `TrustedJa4Header` to
  `AxumDevServer::with_trusted_ja4_header`. The header is read only when the direct peer is in
  that allowlist, and the proxy must overwrite it on every request. Startup fails when only one
  variable is set, or on an invalid entry, an empty list or a `/0` network. IPv4-mapped entries
  such as `::ffff:192.0.2.7` are stored as IPv4, and an IPv6 entry spanning `::ffff:0:0/96` is
  rejected because it would trust every IPv4 peer. Startup also fails, including through
  `with_trusted_ja4_header`, when the header is `Forwarded` or an `X-Forwarded-*` name, because
  the listener removes those before it reads JA4. See
  [JA4 from a trusted proxy](docs/guide/adapters/axum.md#ja4-from-a-trusted-proxy).
- **Breaking (Axum):** `TrustedJa4Header::new` now validates the allowlist and returns
  `Result<Self, ProxyTrustConfigError>` instead of `Self`. It is no longer `const`.
  Handle the error with `?` or `match`. Both constructors reject empty lists, more than
  256 entries, `/0` networks and lists that together trust all of IPv4. `parse` and the
  environment settings also reject lists over 16 KiB, empty entries (including trailing
  commas) and ASCII control characters other than horizontal tabs. Proxy list errors no
  longer include the invalid entry.
- Behind CloudFront and an ALB, `[adapters.axum.ja4] source = "protected-cloudfront"` reads
  `CloudFront-Viewer-JA4-Fingerprint` only from peers the CloudFront Geo selection admits.
  Startup fails when Geo is off or uses KV, or when `EDGEZERO__ADAPTER__JA4_*` is also set.
  Other adapters reject a `ja4` table. See
  [JA4 from protected CloudFront](docs/guide/adapters/axum.md#ja4-from-protected-cloudfront).
- `Ja4Fingerprint::parse` accepts only the 36-character `a_b_c` form. Its `Debug` output is
  redacted, and it has no `Display` or `Serialize`.
- Fastly applications that copy `get_tls_ja4()` into extensions through `run_app_with_hooks`
  can read `ctx.ja4()` instead.

### Axum buffered JSON limits and body API

- **Breaking:** On Axum, ordinary `Json` and `ValidatedJson` now default to 2 MiB
  (2,097,152 bytes) instead of 8 MiB. Explicit caps above the native ceiling are clamped
  for JSON helpers and for generic buffered reads on JSON ingress, including form helpers and
  pre-dispatch reads. To accept larger requests, set `EDGEZERO__ADAPTER__JSON_BODY_LIMIT_BYTES`
  for standalone hosting or use the fallible `with_json_body_limit_bytes` builder on
  `AxumRunOptions` or `AxumDevServer`. Overflow returns typed HTTP 413; malformed JSON
  remains 400. Taken streams, forwarding, manual collection, and other providers' defaults
  are unchanged.
- `Body` still exposes the same struct and exhaustive `BodyPayload`. The private policy
  field changes `Body`'s size and debug output, but there is no source migration for payload
  consumers. Policy and cache provenance follow the original body through reconstruction,
  even after header or extension edits. Raw payload handoff drops the policy and preserves
  exact egress ownership.

### Platform Geo and Axum Geo settings

- Fastly and Cloudflare managed dispatch now report the platform's own geography through
  `ctx.geo()`, with no setting or store. Fastly looks up the client address; Cloudflare reads
  `cf.country` and `cf.regionCode`. Results use provider `fastly` or `cloudflare`,
  `GeoSource::Fastly` or `GeoSource::Cloudflare`, and `GeoTrustBasis::PlatformMetadata`.
  A missing or unusable country, including Cloudflare's `XX` and `T1`, is `MissingMetadata`;
  an unusable subdivision leaves a country-only location. For countries with several levels
  of subdivision, Fastly reports the more specific one. Spin still reports `NoSelection`.
- Add `GeoOutcome::platform` for adapters that build an outcome from platform metadata.
- Axum can select Geo from `[adapters.axum.geo]` in `edgezero.toml`, with `provider`
  (`cloudfront` or `off`), `alb_peer_cidrs` and `origin_credential_header_name`. Each key is a
  default that the matching `EDGEZERO__ADAPTER__GEO__*` setting overrides at startup, so ALB
  networks can stay out of the compiled manifest. `AxumRunOptions::with_geo` still takes
  precedence over both. The development runner, `run_app` and the scaffold's `run_generated_app`
  without `EDGEZERO__STORE_BINDINGS_FILE`, reads only the settings, warns that a baked table is
  ignored and names it in geo startup errors; `run_production_app` applies it. Misconfiguration
  fails startup instead of turning Geo off. See the
  [native Geo guide](docs/guide/native-geo.md#select-from-the-manifest-and-settings).
- `AxumRunOptions::geo_capability()` now reports only an explicit `with_geo` selection. Use
  `geo_capability_for::<A>()` for the selection the runner will use.
- `GeoSource` and `GeoTrustBasis` are now non-exhaustive; add wildcard arms to exhaustive
  matches. `fastly` and `cloudflare` are reserved provider IDs, so rename a supplied provider
  that uses either. A `geo` table under any adapter other than Axum now fails to load.

### Native celld KV on Axum

- Opt into live KV backed by celld with the default-off `celld-kv` feature. There is no celld
  config provider. A `celld-kv` binding names an `endpoint` origin, a service `store` alias and an
  access mode: `trusted-network`, where remote plain HTTP needs `allow_remote_http`, or
  `authenticated`, which requires HTTPS and reads its token from `token_env`. AWS features and the
  `aws-stores` alias are unchanged.
- With `EDGEZERO__STORE_BINDINGS_FILE`, startup checks compiled features, captures tokens once and
  builds each handle without contacting the service, so startup success does not prove
  connectivity or grants. Set limits through `[limits.celld]` or `with_celld_preparation_limits`,
  not both. Defaults: 1 MiB values, 2 MiB pages, 1,024 bindings, and 30 s preparation, 5 s
  operation and 1 s connect timeouts. Startup fails above 128 distinct clients.
- Deploy the EdgeZero store service in `services/celld-store` unmodified to an official celld
  release (tested with v0.6.3). Its policy maps aliases to namespaces and holds grants or token
  SHA-256 verifiers. Each namespace is one Durable Object that replies once a write is durable and
  answers a repeated mutation ID with its first outcome. The client sends each mutation once, with
  its remaining time budget. The service rejects a mutation that reaches its object after that
  budget, counted from the service's receipt and capped at 10 s. A failed write can still land
  after the error, and after a later write to the same key.
- After a store reset, every call on a handle that saw the old instance fails until the app
  restarts, and a write that fails this way may already have committed. Offline validation checks
  structure only:
  `config validate --adapter axum --store-bindings <path>`. See the
  [native celld stores guide](docs/guide/native-celld-stores.md).

### Typed path parameters (#590)

`Path<T>` now parses boolean, floating-point and integer fields of up to 64
bits from their captured text, so `/users/{id}` binds `id: u64` instead of
answering 400. `i128`, `u128` and numbers inside `#[serde(flatten)]` remain
unsupported. Captured strings, including percent-encoded ones, come out
unchanged. Path parameters bind to
named struct fields; scalar targets such as `Path<String>` or `Path<u64>` were
never supported, and the routing and handlers guides no longer show them.

#### Breaking changes

- **Path parameter error type.** `PathParams::deserialize` returns
  `serde_urlencoded::de::Error` instead of `serde_json::Error`. Update callers
  that name or match the old type.
- **Path parameter target shapes.** `Path<Option<Params>>`, a tuple struct
  wrapping `Params` and an externally tagged enum worked when their fields were
  strings, and now answer 400. Use the named struct directly in place of the
  `Option` or enum, and add `#[serde(transparent)]` to a wrapper you want to keep.

### Bounded record update (#535)

`RecordHandle::update` reads a record, asks a caller's planner for its replacement and writes
it with `IfGenerationMatch`, or `Add` after a miss. After a lost precondition it reads and
plans again, up to a caller-supplied number of attempts, and reports `Written`, `Skipped`,
`Conflict` or `StaleRead` with the number of conflicts. A re-read that returns the rejected
generation or misses ends the update as `StaleRead`. Errors are not retried and
`MutationUncertain` is never replayed. Providers without record operations report
`Unsupported`.

### Portable HTTP And Request Lifecycles (PR #275)

The changes below cover [PR #275](https://github.com/IABTechLab/edgezero/pull/275), including its
implementation and review follow-ups. This is a hard API migration: retired APIs and enum variants
are removed rather than retained as compatibility aliases. Provider limitations are published
separately from the portable API and must be considered when declaring required capabilities.
The current outbound migration is summarized first. Earlier checkpoint entries below describe
their scope when introduced; the current summary supersedes their then-pending API work.
For adoption, start with [the outbound migration guide](docs/guide/proxying.md#hard-cut-adoption),
then [dependency coordination](docs/guide/dependency-majors-migration.md) and
[target capabilities](docs/guide/capabilities.md). The entries below retain the historical
checkpoints and unverified qualification gates rather than presenting them as new guarantees.

### Head-First Outbound Hard Cut

- Destroy rejected scoped outputs and uncalled action captures under their original owner,
  including provider-runtime rejection and unwind. Manual response bodies recheck revocation
  after source polling and release the source before exposing a terminal scope error.
- Clone and retire Fastly progress/driver wakers outside mutable borrows. Reuse only slots
  relinquished by their unique leases; retain live indices, captured outcomes and rotating service.
- Supervise all Axum fixture Cargo builds through the harness's existing process-group owner,
  retaining separate stdout/diagnostics and proving controller cancellation also reaps descendants.
- Pin native Cloudflare and Fastly deploy/serve passthrough to the selected source, manifest and
  destination. Preserve ordinary option values and validated typed service IDs; Fastly named
  manifests select their exact environment. Declared application shell-command policy is unchanged.
- Replace private Fastly response ABI integers with non-Copy owned handles. Streaming sends retain
  guest body ownership; terminal cleanup relinquishes it once, without retrying uncertain host work.
- Align demo and generated URL configuration failures as sanitized server errors while retaining
  client-path errors and redirect-policy denials. Clarify route-aware admission precedes the
  pre-dispatch hook on canonical application ingress.
- Retain Fastly body failures as well as head failures at their original observation time,
  even when another producer advances their shared clock before collection. Later timer
  observations cannot replace an already-terminal typed error. Replace the Fastly-private
  receipt with core `OutboundExchangeFailure`, lazily shared through
  `OutboundResponseContext::exchange_failure()` for plain Send, Begin and batches. Preserve
  scope/clock checks, original-chain deadlines, timeout equality and provider diagnostics.
- Add `OutboundHead::with_body_checkpoint` for adapters requiring real host-event fairness
  in the shared finalizer. Cloudflare checkpoints decoded output every 64 items and all
  body-terminal/cap decisions under the original timer and clock history, without a second
  decoder or transport. Streamed handoff remains lazy; cancellation releases owned work.
- Notify every revoked outbound waiter after payload release even when another payload's
  destructor unwinds. Preserve the original panic and exactly-once cleanup.
- Replay persisted redirect cases through the existing ordered wire matrix for all adapters,
  rejecting missing reports, substituted cases and corrupted receipts despite matching totals.
- Attest Fastly assembly fixtures on their original first canonical error response using
  scoped, bounded `test-utils` diagnostic headers at the existing commit boundary. Preserve
  standard entrypoint coverage, failed-app isolation and all response/deadline/cleanup checks;
  production serving behavior and provider qualification claims are unchanged.
- Preserve Fastly head failures and their original observation instant when another driver
  advances the shared family past that exchange's deadline. Keep timer-first arbitration for
  unfinished work and reject genuinely late results.
- Share one response-field counter across normalized final headers, the synthetic proxy
  marker and SDK-exposed Spin trailers. Buffered overflow fails before returning a response;
  streamed overflow is a terminal body error, without acknowledging successful completion.
- Return Spin upload source/cap failures immediately, dropping the request writers with their
  failure defaults instead of awaiting a peer's completion acknowledgment. Successful uploads
  still follow the existing two-way completion protocol.
- Anchor Axum inbound and response-egress native timers before sampling the paired clock,
  including empty-stream validation. Clock sampling cannot extend the absolute native target.
- Retain authoritative framework `Allow` and config `Retry-After` headers through final egress
  normalization, even when custom renderers nominate them as hop-by-hop. Invalid framing is
  still rejected before those fields are restored.
- Reject invalid effective Fastly logging endpoint names during manifest loading and
  `app!` expansion, with field-specific, value-free diagnostics. Preserve whole-section
  logging overrides and other adapters' endpoint formats.
- Add `edgezero_core::logging_config!("edgezero.toml", adapter)` (#504) for
  hand-written `Hooks`, sharing `app!`'s compile-time logging resolution without
  runtime manifest parsing or generated routes. Logger ownership, filters and
  runtime overrides are unchanged.
- Deliver a bounded, redacted 500 when managed Fastly logging fails before a custom
  callback, suppress HEAD payloads and return the original typed setup error even if
  delivery fails. Report secondary delivery degradation without relying on that logger.
  Callback errors never trigger an automatic response or a second send.
- Require the application Hooks type on Fastly `serve_custom` and `run_custom`, with
  callback errors convertible from `ManagedLoggerError`. Standard/custom lifecycles
  now share managed setup. Fastly lines include targets; complete endpoint/level/stdout
  settings are idempotent and immutable. Manual initialization uses shared typed errors
  and off-target calls return UnsupportedTarget rather than silently succeeding.
  The optional logging-only `edgezero_logging` Config Store accepts a 16-byte level
  override, allowing local Debug from the same production wasm. Absent overrides keep
  the manifest level; invalid values use Info. No compatibility signature remains.
- Generalize `ManagedLoggerInstallation<Configuration>` to compare complete settings;
  Cloudflare and Spin explicitly use their level as the identity.
- Replace Cloudflare/Spin no-op log initializers with fallible `init_logger(level)`: Workers
  console and Spin stderr backends apply the resolved runtime filter and independent Warn boot
  filter before assembly. Same-level initialization is idempotent; changed instance configuration
  and foreign loggers fail explicitly. Application-owned logging remains untouched.
  Align the reusable test fixture's bindings with the production lock so one CLI validates
  ingress and reusable runtime probes; provider SDK/runtime and audited decoder pins stay intact.
- Preserve an eligible inbound streamed Content-Length as body-owned scalar metadata before
  stripping raw framing. Spin reconstructs that length without Transfer-Encoding and validates
  observed chunks/clean EOF against it. Replacement bodies clear it; unknown streams remain
  unknown, and early responses abandon unread upload bytes without a validation drain.
  The scalar declaration adds 16 inline bytes: measured Body layouts are 56 native / 40 WASM
  bytes with Rust 1.98.1. Recalculate application structure charges; this is not a stable ABI size.
- Require an explicit `AxumOutboundExecutorHandle` in native outbound client constructors
  and request conversion. Standard servers own one LocalSet; missing, dropped or foreign
  ownership returns Internal without panic probing, including in abort-profile builds.
  Preserve eager dispatch, callback/body cancellation, pooling and paired time semantics.
- Replace the Spin SDK fork with exact published SDK 8.0.0 across root, demo, fixtures and
  generated projects. Revalidate resource/executor behavior without borrowing historical
  qualification. Keep exact decoder pins and registry source/checksum guards.
- Make the watchdog EOF assertion retry interrupted reads without changing timing bounds
  or cleanup assertions. Document the standalone harness in the contributor gate list.
- Restore isolated CLI-only compilation by enabling the adapter's CLI helpers explicitly;
  check that feature selection independently of provider feature unification.
- Keep qualification lifecycle JSON unwrapped at the fixture telemetry sink, permitting Info
  only for that target while ordinary fixture logs retain Warn/Error filtering.
- Supervise progress fixture builds, Cargo metadata and version probes through the existing
  process owner, preserving separate stdout/diagnostics and direct-signal descendant cleanup.
  Exclude only the selected canonical evidence subtree from fresh source/build identities;
  keep dirty/untracked source detection and scoped restoration intact.
- Omit synthesized zero lengths and unnecessary body writers for known-empty Spin
  DELETE/OPTIONS. Retain empty POST/PUT/PATCH lengths and document the host's possible empty
  chunked framing without relaxing GET/HEAD suppression or any upload/deadline limit.
- Include the codec-wrapper reserve in the flate audit subtotal (77,824 bytes). The conservative
  decoder charge stays 1 MiB; no dependency pin, allocation policy or capability is promoted.
- Keep startup-attestation test listeners owned from bind through shutdown. The child publishes
  its ephemeral endpoint, PID and launch nonce atomically; the fixture validates bounded metadata
  before its first prescribed HTTP request. Preserve response attestation, sticky failures and
  the original absolute startup deadline without changing the portable process controller.
- Pin the signed-origin image migration's per-request cache split: bypass for plain signed HEAD
  preflights and raw error-body GETs, default caching for the optimized GET. Extend existing
  Fastly cache-selection coverage to HEAD/GET and check prepared/native signing-header and
  target preservation. Keep signing/preflights in application policy and hosted qualification open;
  no production API, optimizer or transport change.
- Anchor Axum's native outbound timer before sampling its paired clock, then use an absolute
  Tokio target so clock sampling or intervening preemption cannot extend that target. Add
  deterministic clock-delay and early-wake regressions; retain the existing deadline limits.
  Historical wall-clock timing misses remain unexplained, not retrospectively qualified.
- Record native workerd shutdown stacks and a JavaScript-only control without retaining
  temporary profiling code. Preserve original TERM cleanup and all failures; native event-loop
  stacks narrow the investigation but do not establish a shutdown repair.
- Wait for the original Fastly guest's native reuse registration and matching wait before
  dispatching each remaining custom-initialization probe. Preserve the five original requests,
  callback identity and 500 ms reuse window; reject stale, malformed, partial or late witnesses.
- Retain the direct workerd routing probe's exact inputs, native log and process identity in
  its existing output directory, including startup and shutdown failures. Add an opt-in idle
  versus request shutdown diagnostic without relaxing the five-second TERM gate. Intermittent
  native shutdown failure remains unresolved and earns no qualification credit.
- Make Fastly helper-ownership coverage independent of early connection failure. Observe the
  actual callback scope and exactly-once family-resource release with both pending and failed
  timers, retaining the closed-scope batch assertion without changing production lifetimes.
- Qualify HTTP/3 per adapter/deployment, retaining the original Fastly HTTP/1.1/HTTP/2 legs.
  Add three HTTP/3 disposition legs without dropping any existing identity; unknown support,
  disabled deployments and missing clients cannot silently become N/A.
- Apply Fastly SDK parity to content-bearing buffered responses and strict suppression to
  HEAD/204/205/304. Separate six local parity comparisons from twelve bodiless reference
  observations; retain historical failures and add bounded clean-EOF HTTP/1 HEAD checks.
  Hosted qualification remains open; no production behavior or capability is promoted.
- Repair exact selected-manifest execution for Spin and Fastly serve; reject native source
  overrides before launch. Fix macro name hygiene and CLI-only demo feature gates.
- Reject ambiguous upstream payload TE+CL framing before body-limit decisions, preserve
  bodyless precedence, ignore at most 32 empty Connection members, and remove HTTP2-Settings
  at shared normalization boundaries.
- Retain actual Spin connect-setting acceptance for timeout provenance; advisory refusals do
  not become a later ConnectTimeout cause, and expired aggregate budgets remain authoritative.
- Consolidate response-egress evidence validation in the Rust harness with the exact canonical
  26-probe/104-event schedule. Remove the collector's validation mode without changing its hosted
  interruption behavior or promoting qualification.
- Document JSON/ValidatedJson body defaults of 8 MiB and Form/ValidatedForm defaults of 1 MiB,
  typed 413 overflow, explicit validated-extractor limits, and bounded context alternatives.
- Consolidate acceptance inventory, coverage, sentinel selection, draft assembly, frozen export
  and release reporting in the existing Rust test harness. Delete the JavaScript checker/tests
  and migrate CI, guards and active instructions without a compatibility command. Inventory
  guards reuse the prebuilt binary rather than starting nested Cargo. Preserve captured negative
  cases and authenticated source/build/artifact provenance; reject empty approval identities
  without promoting pending, failed, pre-freeze or hosted evidence.
- Let Fastly nonblocking readiness observations service ready heads and demanded body reads
  through the existing scheduler, without entering a native wait. Record original arrivals,
  preserve cached outcomes and paired deadlines, and retain the 16 KiB raw-read bound.
- Dispatch every live Fastly batch slot before setup returns, even when an earlier slot
  completes synchronously. Buffer immediate outcomes through the existing scheduler without
  waiting for provider readiness; retain indices, deadlines and undrained-prefix cleanup.
- Replace Workers response-egress abort polling with one owned event listener per active
  operation. Unregister it on completion or drop, release retained wakers, and keep cancellation,
  absolute deadlines and native accepted-byte accounting intact. This removes periodic abort
  wakeups; it does not establish hosted disconnect notification or stronger capabilities.
- Keep Workers response-write waits on the existing paired absolute timer, including operation
  setup and source polls that remain pending. Recheck cancellation, expiry and clock regression
  without waiting for every timer notification. Preserve already-ready native write results for
  accepted-byte accounting without polling expired body producers or retrying native I/O; timer
  failures remain transport failures. Hosted lifecycle qualification remains separate.
- Give Workers batches an independent absolute observation-cutoff wait. At expiry, final-poll
  parked exchanges once to preserve earlier request timeouts and registered timer errors, then
  release the task group before terminal notification. Recheck expiry across child cleanup;
  retain normal completion, partial outcomes and synchronous cleanup costs without changing APIs,
  provider capability levels or qualification tolerances.
- Keep Workers outbound deadlines absolute through callback construction and host timer lookup.
  Recompute the remaining budget immediately before registration, reject clock regression and
  avoid registering expired timers. Preserve genuine zero-delay fairness yields, scheduling
  failures and exactly-once callback, clock and waker release; no runtime pin or public API changes.
- Add bounded lifecycle-fixture entry timing, including request-owned admission samples on three
  existing routes, to distinguish pre-admission, pre-handler and wait/resumption intervals without
  resetting request epochs, reinterpreting Begin results or relaxing acceptance.
- Recognize completed test results immediately followed by known Viceroy host diagnostics,
  including completions already split from their named result by another diagnostic. Retain
  exact sentinels, positive zero-failure summaries and command/stream failure checks.
- Keep deferred lifecycle-fixture batch dispatch on its original absolute target using the
  existing paired timer, without adding body-poll delay to the budget or changing validation.
- Bound and cross-check native Spin response-result observations before stream EOF using the
  existing SDK controls and timer. Preserve early-success retirement, original cancellation gates
  and separate teardown failures; add no production polling or transport workaround.
- Distinguish ordinary client close from explicitly requested TCP reset in the Rust lifecycle
  harness. Keep every original gate on close; run the reset control only after cancellation
  fails, with isolated runtime evidence, unchanged budgets and no acceptance or qualification credit.
- Direct the existing Workers test launcher to the native application socket with its real
  compatibility flags, bypassing Miniflare entry forwarding. Retain one bounded ephemeral SDK
  control listener, strict address verification and owned shutdown, with no fallback path.
- Preserve failed pending-source cancellation evidence through the original coordination deadline,
  keeping strict errors and proof credit unchanged. Bound and label the separate diagnostic capture
  rather than letting an unrelated survivor timeout end observation early.
- Observe a cached Workers writer-closed promise while response production is pending. Preserve
  deadline/abort precedence, accepted bytes and exactly-once cleanup without classifying every
  transport rejection as client disconnect. Guest SDK cancellation tests do not qualify hosted delivery.
- Measure the unobserved batch interval with its paired timer, separately from completion of the
  same unrelated HTTP Send. Preserve the original timing window and causal origin-clock checks.
- Correct single-exchange parity-origin connection framing and exact-cap accounting, preserving
  Spin's provider-hidden Connection boundary. Keep production pooling/retries and limits unchanged.
  Align new fixture names with observation-cutoff terminology and fix the published audit's source link.
- Derive acceptance coverage from the reviewed inventory, separating required local and external
  proofs, pending conditions and unpromoted follow-ups. Enforce local binding completeness in
  the existing evidence CI owner; binding readiness never implies passing qualification or approval.
- Complete all 217 required-local acceptance bindings and record the approved fixed-strict-TLS
  baseline clarification, without promoting configurable TLS, hosted evidence or pending scope.
  Distinguish actual SDK polls, native head-readiness waits, guest release and wire termination.
  Bound cleanup captures and coordination by one absolute deadline, retain partial failed proof,
  and require explicit controller abort intent instead of accepting prefix-validation failures.
  Release held test origins on failed validation before collecting events, and replace signal
  helper processes with typed, bounded Unix PID/group cleanup that preserves probe errors.
- Prioritize already-registered Fastly backend configurations before cold registrations using
  the complete canonical identity. Preserve input positions, original budgets, callback ownership
  and the B31 policy; preparation neither polls bodies nor performs SDK I/O.
- Extend native Send/Begin parity and response-owned cleanup acceptance across all four adapters.
  Observe actual SDK operation ownership separately from body reads, keep callback work isolated,
  and require release before retained handles are consumed. Guest ownership is not host teardown.
- Execute Fastly fixture counter tests and Spin response-coordinator models in their existing CI
  phases. Require independent same-candidate ownership companions and runtime proofs without
  adding jobs, selectors, transports or executors. Add Linux-only silent-connect qualification
  with bounded socket/process observations and unchanged phase/aggregate deadlines.
- Extend the explicitly selected local Viceroy repair with distinct dynamic-backend timeout
  readback in both guest ABIs. Verify the real SDK setters against the unchanged logical budget;
  retain the prior failed control and leave network connect-timeout enforcement and hosted gates open.
- Add request-owned, test-only native SDK head/read/release witnesses for Axum, Cloudflare and Spin.
  Require them in the existing pending-cutoff fixture instead of treating origin-written headers
  as SDK body-read evidence. Preserve strict timing and leave other-provider and hosted gates open.
  Observe Spin's borrowed WASI read inside the unchanged deadline race and release after dropping
  the complete SDK-owning source, before cooperative wrappers. Keep Fastly readiness distinct.
- Add Fastly's distinctly labelled native body-readiness wait witness around the existing select
  call. Bind observations to the actual submitted body owners, preserve selected/other/timeout/error
  outcomes and record SDK-handle destruction through the shared test-only resource owner. Require
  a real cutoff-spanning timeout and release before return; add no SDK probes or timing exceptions.
- Extend the existing Fastly lifetime fixture with origin-body-only progress: preserve bidder
  arrival times across the 100/800 ms body reads, original batch cutoff and late collection.
  Reject premature batch polling and contradictory evidence without another runner or transport.
- Cover trickling bidder bodies and Send during a live batch in that same Fastly fixture.
  Bound and validate actual byte/Next-return observations, preserving stream progress, the
  original cutoff and per-slot arrival times without new transport or compatibility APIs.
- Exercise three-slot batch execution after canonical Fastly response handoff with the same
  retained client. Delay collection to distinguish arrival timing, and verify actual SDK body
  releases before collection and after callback return through the existing bounded protocol.
- Validate Wrangler's optional fixture `rootPath` against the owned config directory before
  constructing its local runtime. Materialize a bounded Rust-owned staged-module inventory using
  the selected SDK's rules and official Miniflare 5 converter, with one native constructor and
  no legacy fallback. Preserve KV IDs and local persistence; verify smoke and process-restart
  visibility while retaining the separate cold-case lifetime timing failures and hosted gates.
- Bind Fastly's post-preparation dispatch acceptance to its existing SDK-pending proof and
  expiry/clock guards, without changing production behavior or adding CI invocations.
- Bind numeric and compiler focus acceptance to the existing grouped Rust check, reusing its
  compiler runner. Retain raw proof output and reject missing, skipped or substituted proofs
  without adding CI jobs or changing production behavior.
- Clarify the approved crop-focus invariant: invalid numeric options retain client-class errors;
  smart-plus-offset and one-coordinate shapes are prevented by the type and compile-fail examples.
  Preserve acceptance identities and qualification gates without adding a parser or compatibility API.
- Bind four provider-boundary acceptance legs with mandatory same-candidate core companions.
  Verify real Spin host options, Cloudflare aggregate fetch deadlines, Axum shared-pool acceptance,
  and Fastly prepared Send/Follow SDK mapping without changing production behavior. Retain the
  pinned Viceroy timeout-getter limitation and hosted optimizer qualification gates.
- Bind twelve unit-settings proofs to existing CI owners: zero-connect rejection and capability
  metadata on all four adapters, plus optimizer readback and unsupported-mode precedence.
  Preserve original deadlines and leave provider-setter, native optimizer Follow and hosted proofs open.
- Consolidate Brotli/flate/JSON-map dependency audits and the mandatory forwarding doctest
  into the existing Rust test harness. Share Cargo metadata per workspace, retain real
  compiler-negative controls, and remove five JavaScript files and three redundant CI steps.
- Bind local body-reader, declared-length, Axum pipeline/custom-renderer and actual scaffold/demo
  fallback acceptance. Preserve exact byte boundaries, sticky errors and recovery controls;
  run one inventory-guarded core library without adding CI phases or changing production behavior.
- Bind eleven local overflow acceptance legs to the existing suite after checked runtime cleanup
  and bounded persisted-evidence validation. Verify all four runtimes, including Cloudflare
  recovery through its canonical native listener; retain historical proxy failures and hosted gates.
- Record bounded lifecycle-source wait-return, write-start and completion phases, and report
  source-timeline and guest head/body verdicts independently. Keep whole-case assertions and
  strict timing targets unchanged; diagnostic passes cannot override an elapsed or other failure.
- Repair local lifecycle-source scheduling and EOF evidence, and stamp custom Fastly callback
  responses with the existing launch identity. Preserve strict timing failures, original
  deadlines and capability levels; local measurement repairs are not hosted qualification.
- Bind local original-coding, negotiation, mixed-batch and Cloudflare relay acceptance to the
  existing wire suites, reusing the shared coding handler and bounded origins. Preserve exact
  encoded bytes/metadata, observed framing and failed evidence without changing production APIs,
  decoder pins, capabilities or CI jobs.
- Bind Axum's pending chunked-GET deadline acceptance to the existing grouped TCP gate.
  Preserve the original 200/205 ms and 100/105 ms windows, prove Pending and source release,
  and measure framed responses before connection cleanup without changing production timers.
- Add real-ingress forwarding acceptance to the existing Fastly, Cloudflare and Spin wire
  suites, including empty GET/HEAD framing, first-byte rejection, streamed uploads, eager Begin,
  cached batches, redirects and zero-read unsupported-option rejection. Preserve Spin's explicit
  `Content-Length: 0` as buffered empty input without constructing a read stream or timer.
  Launch Cloudflare fixtures on one direct Miniflare/workerd listener using Wrangler's public
  configuration mapper; remove the dev-proxy launcher without changing application build,
  deployment or local CLI commands. Keep hosted qualification and strict timing evidence separate.
- Remove the implicit Ruby requirement from CI workflow guards. Use a locked Node YAML parser,
  preserving existing assertions and check names with fail-closed CI/local dependency setup.
- Publish `outbound-connect-timeout`: Fastly declares independent provider-backed support;
  Axum, Cloudflare and Spin retain BestEffort acceptance. Remove Fastly's fixed connect share
  without shortening the response-head budget, and declare flexible phase budgeting Native.
  Hosted timing qualification, DNS/TLS phase coverage and blocking-call interruption stay separate.
- Add Fastly request-scoped backend registration observations through `context::FastlyOutboundObservation`.
  Count eligible configurations independently of provider attempts, time failed and late returns,
  and warn at 50 ms without exposing request or provider details. Freeze numeric snapshots at
  callback exit without retaining configuration keys, response bodies or outbound work.
- Consolidate cross-runtime fixtures and acceptance assets under `edgezero-test-harness`.
  Replace the lifecycle-specific smoke launcher with `scripts/test_integration.sh` and
  use the same explicit per-adapter CI suites locally and in Actions. Move shared Spin
  guest scenarios into an ordinary fixture dependency instead of cross-tree source includes;
  retain separate native/guest lockfiles, SDK exports, assertions and qualification limits.
- Consolidate Spin runtime checks into one shared Rust harness suite, with CLI/HTTP
  scenarios in the fixture workspace and crate-owned unit/SDK tests. Remove the
  separate ingress supervisor and bootstrap; validate persisted evidence in Rust.
  Reuse identity-checked runtime caches and run common CI audits once, without
  changing required check names, outbound guarantees or qualification status.
  Replace random guest build IDs with content-bound identities, retain fresh
  launch nonces, and keep command cancellation/reaping independent of log consumers.
- Hard-cut pre-dispatch hooks to protected requests: share the admitted body cell,
  preserve original input caps/deadlines through bounded transformations, and revalidate
  modified request heads. Remove unrestricted hook body replacement.
- Reject unsupported Workers response statuses before SDK conversion, preserving bounded
  fallback and exactly-once completion. Explicitly disable reqwest retries, recover
  transient listener errors, and yield on empty Axum response chunks without DATA frames.
- Make legacy API scans and selected-test execution guards fail closed on command errors,
  empty runs and missing executed sentinels. Preserve provider qualification limitations.
- Share unsupported-option preflight conformance under core's `test-utils` feature and bind
  adapter-owned execution without duplicating client wrappers. Add persisted ten-case native
  proxy-marker proofs within existing wire suites, sharing fixture logic and bounded origins;
  retain all prior inventories, SDK/runtime pins and separate hosted qualification gates.
- Bind fixture readiness to an owned launch, embedded build identity and prescribed response,
  with absolute startup/capture deadlines and finite header/body capture. Keep unattested fault
  observations uncredited until recovery, reject later identity conflicts, and preserve failed
  evidence. This mitigates port handoff races without claiming atomic socket reservation.
- Preserve concrete streaming source errors through protected body maps and forwarding while
  retaining sticky error snapshots for repeated access. Keep original deadlines and uncapped
  streaming semantics rather than introducing a platform-sized cumulative limit.
- Replace implementer `send` and raw-request batch hooks with paired `time`, explicit `progress`, synchronous
  support validation, prepared `dispatch_head`, eager `begin` and prepared batching. Core
  captures invocation time, performs validation/settlement once and finalizes provider heads.
  Remove duplicate adapter preparation, header normalization, decoding and response collection.
- Return owned local futures from facade `send`, `begin` and `send_all_until`; no caller stack
  frame is borrowed. Preserve original budgets, typed failures, independent caps, coding and
  provenance, direct native Image Optimizer dispatch and provider capability limitations.
- Settle unknown GET/HEAD bodies to EOF or the first nonempty byte before provider dispatch,
  racing paired timers with outbound and admitted inbound deadlines. Preserve certified empty
  bodies without reading, source errors and the inbound 408/outbound 504 distinction.
- Replace public batch receipt/collection fields and Option slots with identity-bound receipts,
  accessors, consuming decomposition and explicit AlreadyDelivered/Resolved/Unresolved states.
  Add nonblocking observation and lossless accumulator recovery. Producers emit raw indexed
  terminal observations from eagerly scheduled work; remove `from_futures`, `finish_batch_item`
  and public receipt construction rather than retaining compatibility helpers.
- Preserve malformed/trailing driver validation, partial results, logical own-deadline timing,
  strict cutoff equality and exactly-once local teardown. Migrate supplied clients, fixtures,
  demo, generator and documentation together. Explicit redirect policy uses the same pipeline;
  hosted qualification remains separate and this migration does not promote provider guarantees.
- Use one core scope implementation for callback/body ownership and revocable operation roots.
  Capture retained Send futures, begun exchanges and batches at invocation, before first polling.
  Retained clients resolve fresh request ownership, and later polling cannot reparent the work.
  Require the typed provider-progress hook; Axum, Cloudflare and Spin share the same independent
  implementation, while Fastly reuses its cooperative native multiplexer. Remove its private
  lifetime registry rather than maintaining an alternate ownership path.
- Retain response-owned work through terminal egress, not source EOF; revoke retained source
  handles before releasing completion resources. Transfer successful streamed outbound responses
  independently of their original callback. Keep recorded batch partials and typed scope failures.
- Start early response-owned work with `OutboundScopeOwner::response_body()` and attach the exact
  owner to its response. An unaccepted owner remains callback-bound; canonical egress accepts it
  before policy, framing or suppression. Share provider progress across the handoff without
  sharing callback cancellation. Failed application bodies close before bounded fallback delivery.
  Run source disposal under its captured identity, preserve terminal notifications after supported
  cleanup unwinding, and keep lifecycle rejection distinct from HTTP framing diagnostics.
- Replace public `Body::Once`/`Stream` construction and patterns with a private body carrier,
  `Body::from_bytes`/`from_stream` and `BodyPayload` at transport boundaries. Carry local body
  ownership without HTTP extensions, streamifying buffered bytes or extra payload copies.
- Share the revocable local task runner across Axum, Cloudflare and Spin. Fail scope registration
  before spawning and release work on executor drop even while its cancellation owner is retained.
  Use one source-binding implementation for outbound and downstream bodies, one core earlier-own-
  deadline cutoff predicate, and observation-only nonblocking readiness. Remove copied task states
  and the second Workers response-deadline wrapper without removing host yielding or abort ownership.
- Remove Fastly's elapsed-preparation slack rejection, its public constant and test-injection hook.
  Dispatch and cold registration still reject expired budgets and backwards clocks. Preserve B31
  backend identity/timers and original absolute deadlines instead of restarting time after settlement.
- Preserve earlier own-deadline timeout results when Fastly or Spin preparation crosses the
  observation cutoff, without starting expired provider work. Make supplied fixtures return
  cutoff rather than premature EOF for exact-cutoff requests. Race Fastly's pending response
  source against its write deadline without cancelling callback-owned siblings.
- Add core acceptance proofs through actual forwarding and shared-head boundaries: empty-chunk
  settlement, unread expired requests, dispatch-lazy POST, taken/failed inbound bodies and literal
  two-slot completion versus input order. Preserve existing three-slot and normalization tables.
- Add actual Axum TCP forwarding acceptance for POST/OPTIONS/DELETE, eager Begin, a 307 redirect,
  cached-empty batching and unsupported options before inbound polling. Observe one source EOF
  and release across redirect hops. Select guarded tests by their declared command/environment
  so wire markers do not enter the same Rust suite; retain one grouped CI execution.
- Exercise normalization, opaque fields, independent identity caps, original/206 representation
  fields and bodyless/205 source release under both decoding choices and response modes. Bind
  reviewed core proofs without promoting provider qualification or optional metadata changes.
- Verify Spin's independent decoded, encoded and buffered caps through 26 real host-wire cases,
  including original gzip, declared zero-poll rejection and source release. Preserve the separate
  68-exchange redirect inventory; acceptance readiness does not qualify hosted behavior.
- Bind Spin normalization acceptance to colocated shared-head tests, native SDK bodyless/205
  disposal and eight real-wire 200/206 representation controls. Validate all owning phases,
  effective settings, source release and persisted HTTP evidence without changing requirements,
  raw-header fidelity claims or hosted qualification.
- Exercise mixed and fresh batch collection on all four native runtimes with exact receipt,
  cutoff, typed failure and lossless recovery checks. Require same-candidate core identity
  evidence and persisted runtime readback; reuse existing CI phases and one focused matrix.
  Keep unrelated runtime failures and hosted qualification open.
- Launch Cloudflare fixtures through the selected Wrangler API without inspector body previews,
  preserving Rust supervision, bindings, telemetry and shutdown. Restore the unchanged full
  redirect matrix and consolidate batch evidence into that run; remove the temporary batch-only
  selector. Retain the inspector defect and hosted qualification as separate limitations.
- Extend bodyless policy through all four native adapter head/source paths and the full policy
  matrix through Axum, Cloudflare and Fastly. Keep unsupported
  raw fields explicitly shared-head-only, distinguish adapter buffer failures from reporter limits,
  and verify local stream release. Group inventory discovery without duplicating suite execution.
- Tighten evidence validation: eager batches on every target, original scheduled write starts,
  head-before-payload phase order and payload-based receipt causality. Preserve timing thresholds
  and failed runtime evidence; local SDK tests do not establish hosted or real-time guarantees.

### Explicit Redirect Following

- Add `HttpClient::follow` with a required synchronous target policy and validated 1..=20 limit.
  Plain send, begin and batches remain unfollowed. Every hop uses the same supplied client and
  shared preparation/head finalization; no alternate transport or compatibility wrapper is added.
- Apply the specified status/method/body decision order, relative Location resolution and original
  duplicate/nontext evidence. Replay buffered `Bytes` without copying; never buffer a streamed
  upload for replay. Discard followed heads unread, including pending, erroneous, compressed and
  oversized bodies. Stopped/final responses retain ordinary response policies and typed failures.
- Strip only Authorization, Cookie and authority overrides from automatically prepared cross-origin
  requests. Preserve deliberate policy replacements, unchanged caps/options and arbitrary local
  policy errors with their redirect number. Applications retain initial and per-hop target policy.
- Keep the initial absolute deadline through policy replacements and final streamed consumption,
  while renewing per-hop timeouts and retaining a fresh request's normal default budget.
  Capture invocation ownership and cancel through the same scoped operation machinery as send.
- Publish `outbound-redirect-following` for the portable policy, separate from provider deadline,
  cancellation, allocation and hosted qualification guarantees. Preserve the native optimizer call.
  Add real-TCP Axum parity and two-origin tests, deterministic supplied-client tests, documentation
  guards, a mandatory core sentinel and execution of the existing Spin eager SDK component in CI.
- Stop reentrant scope cancellation before another dispatch, upload chunk or response-source
  read, including cancellation from terminal source disposal instead of exposing clean EOF.
  Reuse the shared source binder and retain clock history through stopped responses and
  transport cleanup. Borrow the existing collection engine for buffered finalization instead of
  allocating another payload box; keep public collector signatures and typed error precedence.
- Exercise the actual provider clients at their existing dispatch boundaries: Cloudflare guest
  fetch fixtures, local Spin HTTP wire controls and repaired-Viceroy Fastly progress probes.
  Compare plain Send with Follow for coding, caps and streamed final responses; verify unread
  intermediate heads, stopped-body failures, hop metadata and native optimizer unavailability.
  Run the Spin wire harness in its existing CI job and require the separate Fastly redirect
  inventory without weakening the original progress inventory. These tests do not qualify
  hosted cancellation, successful optimizer transformation or resource guarantees.
- Run the Spin host wire fixture in the existing Rust harness and remove the Python runner.
  Preserve all 68 redirect exchanges, 84 correlated origin requests and existing raw-framing
  and lifecycle controls. Reuse bounded HTTP capture, file-backed runtime logs and process-group
  teardown; reject late worker failures and unexpected runtime exits before publishing success.
  Keep one runner and no compatibility wrapper or additional host-language dependency.
- Reuse the Rust wire matrix for local Cloudflare workerd/origin redirect checks through the
  standard request-context client. Preserve the Spin inventory and require exact provider-specific
  source errors. Cover cleanup before runtime startup and distinguish confirmed requested SIGTERM
  wrapper exits from premature runtime exits. These local checks do not qualify hosted behavior.
- Add fixed Begin/Batch lifetime probes to the same Rust harness and production-client guests.
  Preserve actual host writes, guest observations, original cutoffs, typed failures and mixed
  collection states. Reject late or incomplete evidence; keep timeline misses and provider
  progress failures visible rather than widening tolerances or promoting qualification.
- Extend those probes with pending-head/body cutoff waits, explicit post-response origin
  release and malformed-evidence rejection. Capture operation return before report formatting
  and require origin phases before the actual guest-response return, not just later release.
  Keep the 200 ms cutoff and 205 ms return target, and distinguish a host-written head from
  proven SDK body-read entry. Production behavior and qualification levels are unchanged.
- Add a bounded local CPU-stretch probe with causal clock intervals, actual write-overlap
  validation and strict receipt cutoff checks. Reject clock stalls, ambiguous timing evidence,
  collection-stamped arrivals and early C bodies hidden behind late connection closure.
  Keep unresolved outcomes distinct from proof of the required source timing; no public API,
  transport or capability changes are introduced.
- Calibrate that probe with one bounded, same-client request while A can make progress.
  Keep the original observation/CPU targets independent of calibration, validate native
  payload-write causality, and reject uncertain timing without relaxing acceptance bounds.
- Replace test-origin accept sleeps with harness-only readiness and explicit shutdown wakes.
  Preserve connection/worker limits and I/O budgets; prove stop/admission races and bounded
  fallback after failed wakes without adding production dependencies or relaxing timing gates.
- Expose underlying version-probe failures in request-fidelity test assertions instead of
  hiding a subprocess error behind an expected-version assertion.
- Add the fourth-slot per-call timeout lifetime case through the existing production clients.
  Preserve the original slow-origin case, 300 ms timeout provenance, completed siblings and
  exact cutoff collection states. Record timeout-contract diagnostics separately without
  waiving source timing failures or claiming hosted qualification.
- Add the compressed-response cap lifetime case to the existing Rust harness and production-client
  fixtures. Preserve independent decoded/encoded/buffered limits and healthy siblings, require
  the original typed slot failure rather than a report-reader error, and prove early return in
  the source's host clock. Bound native encoding and partial-write evidence without adding guest
  dependencies or relaxing existing timing and qualification gates.
- Bind the core mixed-observation acceptance leg to real receipt/accumulator tests. Strengthen
  the three-slot Completed/Cutoff/typed-failure matrix, preserving bodies and original errors;
  discover all redirect and receipt sentinels before one existing grouped CI run. Adapter and
  hosted legs remain open, and command readiness does not imply qualification.
- Add response-handoff lifetime evidence on local Axum, workerd and Spin. Keep one pending begun
  origin and original batch under the exact attached response owner, and release source heads
  only after the client validates a bounded canonical prelude and the dispatch/scope witnesses.
  Collect the original jobs in the response body; test preexisting resource retention, no replay,
  strict arrival cutoffs, valid late collection and exactly-once terminal family release.
  Harden the shared fixture reader against ambiguous framing and premature prefix notification;
  preserve primary/partial client failures through cleanup. Fastly keeps all nine existing cases
  and records handoff as inapplicable. Local handoff passes do not waive full-suite timing failures,
  activate inventory legs or qualify hosted behavior. No production API or runtime-pin changes.
- Add a local Fastly normal-completion isolation probe: retain response-owned Begin/Batch handles
  through canonical egress, then successfully collect an already-pending callback sibling and
  send fresh work through the same real client. Bound and validate causal source/log witnesses;
  distinguish fixture-driven socket closure from provider cancellation. Extend the actual-route
  core unit with terminal-injection/drop rows that release pending owners before retained
  wrappers drop and prevent further producer polls. Fix a test-only accept-readiness assumption
  with bounded retries, preserving readiness, drain and peer assertions. Adapter failure paths,
  SDK teardown, strict timing and hosted qualification remain separate; no production API changes.
- Extend that same Fastly cleanup helper with an intentional response source error and a real
  write deadline while its original batch remains pending. Validate the exact client prefix,
  peer interruption, matching canonical terminal report and subsequent callback/fresh same-client
  success. Keep prefix acknowledgment separate from original source release. Reject reader and
  framing errors as interruption evidence; bound all three cases with one log cursor, observed-length
  checks and a post-shutdown tail check. Fixture socket closure is not host cancellation or SDK
  release certification. No production API, runtime pin, capability or timing relaxation.
- Exercise callback exit through both existing Fastly custom entrypoints with normal/error return,
  early error and setup failure, retaining original Send/Begin/Batch handles outside the callback.
  Share bounded protocol parsing with response cleanup, preserve original errors through `main`,
  and retain simultaneous suite/tail/wrapper diagnostics. Label pre-delivery HTTP 500 provenance
  unverified rather than treating it as no-replacement proof.
- Expand response-owned terminal coverage using real Axum outbound sockets, Cloudflare SDK/JS
  abort/reader operations, and Spin's existing mock committer. Check pre-terminal liveness,
  immediate release before retained handles are consumed, typed closed outcomes and stable later
  drops. Keep HostHandoff, mock-resource evidence and hosted teardown guarantees distinct.
- Bind four existing core cutoff/cancellation/marker acceptance legs to exact tests through the
  existing grouped guard, without another CI command or qualification promotion. Preserve all
  source identities and pending provider/application decisions.
- Validate cap timing against original slot termination rather than diagnostic HTTP delivery.
  Use conservative shared clock/epoch bounds, reject contradictory or insufficient evidence,
  and disclose the equal-rate assumption without changing production deadlines or qualification.
- Add exact connect-setting, partial-range, facade-upload and same-client marker conformance
  proofs using existing private clients. Bind seven complete core legs through the existing
  grouped CI guard, preserving all provider legs, frozen source identities and qualification gates.
- Pin the coordinated Spin SDK executor upgrade to published `spin-sdk = "=8.0.0"`, including
  [spin-rust-sdk#169](https://github.com/spinframework/spin-rust-sdk/pull/169).
  Hard-migrate SDK spawn calls to `spawn_local`, using WASIp3 0.10.0 / wit-bindgen 0.63.0
  through one SDK executor. Align the root, demo, reusable/request-fidelity fixtures and generated manifests;
  compare registry source, checksum and package version in dependency guards.
  Preserve absolute deadlines, cutoffs and all limits; scheduler-latency and hosted qualification
  remain separate gates. See the [dependency audit](docs/audits/2026-10-27-spin-sdk-eager-progress.md).
- Adapt to the reviewed SDK's join-handle return at one private provider launcher, keeping
  eager task cancellation with EdgeZero's existing owner. Run the native-request conversion
  contract inside the SDK executor without weakening admission/refusal assertions. Preserve
  the full Spin wire matrix and keep strict lifetime timing failures explicitly unqualified.

### Main Integration

- Integrate main's pre-dispatch hooks and immutable request-ingress fidelity metadata without
  bypassing route-aware admission, lazy inbound reads or owned response egress. Canonical
  adapters admit first, then run the hook exactly once before dispatch or fallback reads;
  refusals and aborts do not invoke the hook. Direct router calls run it before route lookup.
  Preserve method/path continuation checks and conservative provider-fidelity reporting.
- Route Cloudflare runtime-head conversion failures through detached Send/Abort policy and
  exactly-once egress completion. `CloudflareRequestContext::insert` now accepts `Arc<Context>`
  so request and error delivery share the same runtime ownership; no legacy overload remains.
- Migrate main's request-fidelity fixture to fallible application assembly, adapter-owned
  streaming delivery and the same signed Spin SDK source/revision. Extend the structured
  dependency guard and retain both Node contracts and separate browser-only ingress tests.
  Historical runtime observations do not qualify this merged candidate or promote capabilities.
- Move the shared native HTTP test runner to the unpublished, standalone
  `crates/edgezero-test-harness` workspace. Keep fixture applications separate, preserve guest
  build/output paths, record both lockfiles and remove the old runner package without aliases.
  Update active CI and commands; preserve all four redirect inventories and bind exact core/runtime
  acceptance tests without promoting hosted qualification or optional idle-body policy.

- Integrate main's IABTechLab repository transfer; align outbound guide links,
  generated READMEs and capability diagnostics with the canonical repository
  and GitHub Pages site.
- Merge main's Rust 1.98.1 toolchain and dependency upgrades without restoring
  retired outbound or lifecycle APIs. Keep audited decoder and SDK requirements
  exact across the workspace, demo and generated applications. Adapt SHA-256
  digest formatting without reintroducing full canonical-output staging.
- Validate shared scaffold, demo and fixture dependency requirements with TOML
  parsing, including exact SDK pins; regenerate all three workspace lockfiles.
- Retain the fallible application assembly, pinned runtime targets and adapter-owned
  ingress/egress while integrating immutable release deployment from main. Deployment
  capability checks run before preflight or provider work; fallback dispatch retains
  the selected target instead of rediscovering source from the working directory.
  Remove the Fastly direct-deploy wrapper; callers supply `AdapterDeployContext`.
- Retire Fastly runtime selector-store setup. Applications open stable logical store
  aliases; deployment selects and reconciles physical resource links. Logging policy
  comes from baked `Hooks::logging_for("fastly")`, including custom entrypoints.
- Align bounded Axum secret reads with the prefixed uppercase environment mapping
  used by unbounded reads, preserving independent byte caps and deadlines.

### Guest Validation

- Honor cooperative source wakes in Fastly's existing progress loop instead of entering a
  blocking host selection after a ready-to-repoll body yield. Preserve expiry publication,
  nested progress, retained wakers and normal waits on later pending polls. Keep the caller's
  waker out of persistent progress state, without changing deadlines, read sizes or runtime pins.
- Compile Spin's test-only helpers only with the feature that calls them. Verify both
  `spin` and `spin,test-utils` WASM all-targets builds, without suppressing unused-code
  diagnostics or changing runtime behavior.
- Keep Fastly's declaration ordering valid in CLI-only tests, where the runtime-feature
  ordering exception does not apply. Extend the existing conflicting module-file lint
  exception to native test builds without changing scheduling or transport behavior.
- Run Cloudflare guest contracts on pinned Node, matching the library guest suite. Assert
  native request-body presence before conversion, reuse scoped numeric-timer guards, and
  model only the fixed-length byte-stream surface missing from that host in a test fixture.
- Test exact bytes, length violations, backpressure, cancellation, abort and large declared
  lengths. Preserve exact canonical response-header assertions and exercise the default
  configuration-error renderer rather than a bodyless workaround. Guest tests are not
  Workers-host qualification; production transport and capability declarations are unchanged.

### Forwarding Documentation Gate

- Compile the forwarding example directly from the guide using offline/locked Cargo artifacts
  and rustdoc. Require one non-ignored passing test without invoking the network handler.
- Add real compiler regressions and workspace CI activation with pinned Node. This compile-only
  prerequisite does not replace runtime forwarding tests or provider qualification.

### Fastly Cooperative Receive Progress

- Replace blocking pending-request waits and selected-body drains with one private progress
  engine shared by the existing Send and Batch receive paths. Select borrowed handle identities,
  validate every result, rotate slot service, and perform at most one 16 KiB raw read per fresh
  matching readiness observation. Remove the superseded ownership-reassociation implementation.
- Preserve SDK cache selection for buffered Send and Batch under both PlatformDefault and
  Bypass, with nonblocking opaque-head polling and one shared positive 1 ms pulse. This includes
  uncached heads; CPU cost grows with pending slot count and wait duration.
  Keep B31, original deadlines/cutoffs, typed source errors and response policies;
  leave direct native Image Optimizer dispatch unchanged. Ready results backpressure only their
  own slot, with exactly-once local lease cleanup on cancellation/terminal paths.
- Release batch drivers on terminal or poisoned observations even when callers retain the batch.
  Preserve provider details through the outer Fastly deadline guard and release stream sources
  before publishing terminal errors. Neither local cleanup nor a dropped pending request proves
  provider-side cancellation.
- Validate local/CI Fastly receive paths using the explicitly selected, hash-verified Viceroy
  source repair without replacing the installed runtime. Do not upgrade capabilities or claim
  hosted qualification. Later head-first checkpoints implement callback-wide ownership, eager
  public modes and the shared pipeline, and retire dispatch-slack rejection; qualification remains open.
- Gate the actual-client functional inventory through the existing harness's explicit
  `outbound-client-progress` suite. Preserve the broader `outbound-readiness` SDK diagnostic,
  strict timing assertions and failed observations separately. Functional CI requires complete
  client evidence and exactly the unqualified exit-2 disposition, not a qualification pass.

### Fastly Batch Lifetimes

- Retain the fixture callback's effective injected HTTP client for post-delivery work, including
  routed handler errors. Remove its manual Fastly client construction and prepare-time override;
  preserve state precedence, request isolation, streaming and fallback/no-attempt gates.

- Give each custom callback a fresh private batch owner; standalone send helpers establish a
  fallback owner, while nested helpers reuse the callback. Resolve ownership per operation so
  retained clients work in the next callback without retaining the previous request's scope.
- Release complete drivers, processing state and queued outcomes at scope exit even when batch
  handles are retained. Wake pending consumers and report typed internal scope closure once;
  do not misclassify it as a cutoff or discard results collected before failure.
- Revoke all roots before reentrant cleanup, keep the closing owner active until teardown ends,
  and reject new sends/batches before preparation or provider work. Clone/drop wakers outside
  driver borrows and observe closure before returning Pending.
- Independently own batches created during response-body production through transmission cleanup.
  Normal completion and source/write failure release them without cancelling callback work or
  post-delivery operations. Keep driver EOF validation and exactly-once guest cleanup intact.
- Preserve current transport, clocks, limits, B31, direct native image optimization and public
  APIs. Full Send-root cancellation, eager/head-first migration, callback-wide progress and
  provider cancellation/hosted qualification remain open; capabilities are unchanged.

### Fastly Mixed-Phase Readiness Diagnostic

- Extend the existing local SDK/ABI suite with pending-head/ready-body and pending-body/delayed-head
  cases, plus a multi-buffer truncated response. Require full 16 KiB reads, exact payload evidence,
  fresh per-read readiness and preserved terminal errors for buffered and streamed consumers.
- Append separately validated observations without changing the original 135-probe inventory or
  replaying earlier failures under a weaker rule. Retain stock and explicitly repaired runtime
  outcomes, including timing failures. This does not migrate production dispatch, approve a read
  maximum, change installed runtime pins, upgrade capabilities or qualify hosted behavior.
- Remove the Axum partial-result contract test's wall-clock race: gate the slow origin response
  and advance injected time only after collection stores the successful fast slot. Keep the
  25 ms logical cutoff, exact result assertions and an independent finite containment watchdog.

### Shared Outbound Header Policy

- Route all four adapter response paths and `OutboundHead::new` through
  `OutboundHeaderInput::normalize`. Charge original fields before filtering, retain Content-Type
  and Location evidence, then charge the optional synthetic marker once. Preserve unknown
  provider fidelity, bodyless/205 disposition and marker-off upstream fields. Reuse static
  adapter-marker bytes without another allocation or retained raw-header copy.
- Remove the separate public `normalize_response_headers` and `insert_proxy_header` helpers
  and their root exports. Adapter implementations use the shared operation; defensive final
  response normalization remains private and does not repeat accounting or marker insertion.
- Document hard-cut adoption without a second application transport, while retaining current
  positional/partial batch results, cancellation, cutoff, timing, typed errors, limits, encoding,
  provenance and ingress/egress ownership. Demo and template request APIs are unchanged here.
  This checkpoint does not complete eager/head-first/redirect dispatch or change SDK ownership,
  provider deadlines, backend policy, capability levels or hosted qualification.
- Correct existing Spin fallback contract expectations to require the exact `Content-Length`
  added by explicit buffered framing. Preserve status/body checks and all resource-release assertions.

### Spin Supported-Option Precedence

- Reject unsupported Host authority overrides before portable method/body/policy validation on
  both existing single-send and batch paths. Keep Image Optimizer rejection first and preserve
  the authority diagnostic. Pending GET/HEAD bodies, nonportable methods, invalid Brotli settings
  and zero timeouts cannot mask the unsupported setting or cause body polling.
- Add native and actual WASI SDK preflight regressions. This changes no public signature,
  transport, timer, capability, runtime pin or batch-cutoff semantics; full shared preparation
  and the head-first/eager migration remain pending.

### Shared Dispatch Validation

- Hard-cut the public adapter helper to `validate_for_dispatch(&request, OutboundSendMode)`.
  Migrate every in-tree caller without a one-argument wrapper. Core owns buffered Batch shape
  checks instead of four adapter copies; supported-option checks remain adapter-owned and first.
- Preserve method/upload-cap precedence, existing batch diagnostics, zero source polling and
  observation-cutoff behavior. Begin requires buffered uploads but permits streamed responses;
  Image Optimizer remains unavailable in Begin/Batch. This does not implement eager dispatch
  or redirect following, change handler/demo/template APIs, or upgrade provider capabilities.

### Spin Connect-Setting Fallback

- Treat every host connect-timeout setter refusal as advisory under the existing aggregate
  deadline race. Do not turn `Immutable` or `Other` into a request-fatal 500 or expose provider
  text. Keep first-byte/between-bytes typed setup failures unchanged.
- Add SDK outcome coverage and a local asynchronous Spin service probe for actual timer wakeup,
  ready success, expired-entry zero polling, timeout provenance and guest-owner release. This
  does not add independently configured connect timeouts or upgrade provider capabilities.

### Outbound Response Handoff Deadlines

- Check the selected absolute budget immediately before returning any successful outbound
  response on all four adapters. Fix Axum, Cloudflare and Spin bodyless/streamed head handoffs
  that could return late success after normalization; retain Fastly's existing enforcement.
- Replace duplicated early-success constructors with one checked return per adapter. Keep
  header/source/cap errors, body suppression, 205 handling, application clocks and lazy streams
  unchanged. A rejected handoff releases its native source; Cloudflare's already-disarmed
  known-empty 205 guard stays disarmed. No public API, capability or runtime pin changes.

### Axum Host-Known-Empty Ingress

- Preserve transport-certified `is_end_stream()` bodies as buffered empty after admission on
  Axum, for every method, without polling the native body. Keep request-context state Initial,
  not Cached, and ingress framing HostManaged. At that checkpoint, unknown streams and all
  other adapters were unchanged.
- Forward actual HTTP/1 GET/HEAD requests with absent framing or `Content-Length: 0` through
  the existing client API, even after the inbound read deadline. Chunked-empty and nonempty
  streamed GET controls still return 400 without contacting the origin and preserve connection
  boundaries. Demo and generated proxy handlers benefit from the same converter without API changes.
- Implement only P2's existing known-empty conversion subtask as an engineering sequencing
  clarification, not a new approval or full P2 completion. Core first-`body_bytes` deadline
  precedence stays unchanged. General outbound settlement and support/time/head hooks remain
  with atomic P1; no capability row, promotion, backend policy, timer or slack changes.

### Fastly SDK Body Absence

- Preserve only actual SDK body absence (`try_take_body() == None`) as core `Body::empty()`
  in direct conversion and admitted dispatch, without creating an SDK body. Every present
  SDK body remains lazy, even with known host length zero. Preserve prefetched read bytes
  and pending writes after the prepare hook, with no header/hint inference, repacking, read
  or flush during conversion. Request-context state remains Initial, not Cached; core's first
  `body_bytes` read-deadline check can still return 408.
- Add actual WASI SDK regressions showing payload remains in prefetched read and pending-write
  buffers despite zero host length. Host length is not EOF even beyond SDK buffering:
  Viceroy uses Hyper exact size hints, not a terminal-body signal.
- G3's actual `from_client()` requests always supplied a body, including absent framing and
  CL0. This checkpoint does not fix ordinary Fastly bodiless forwarding or general settlement.
  Demo/generated proxy APIs remain unchanged and share the converter; this does not establish
  raw Fastly GET proxy success. This is scope selection, not new user approval or a Native
  claim; no capability rows/promotions, B/backend policy, slack, timers or SDK/runtime pins change.

### Cloudflare Native Body Absence

- Preserve native Fetch `Request.body == null` as buffered empty in direct conversion and
  admitted dispatch, without a read. Remove the unsupported ArrayBuffer-only fallback and unused
  attachment helper. Every present body remains streamed, including an empty ArrayBuffer or
  Uint8Array; headers and SDK bookkeeping do not imply absence. Admission refusal/abort still
  precedes source inspection, and consumed present bodies keep their construction error.
- Keep context state Initial, HostManaged framing and the first-read deadline/poisoning contract.
  Demo/generated entrypoints inherit the converter unchanged. Add native WASM and actual local
  workerd source-presence regressions; this does not complete general settlement, eager/head-first
  migration, provider qualification or change SDK pins, capabilities or backend policy.

### Native Image Optimizer

- Record the requester's scoped 2026-10-24 timing/native-integration approval: original logical
  deadlines and late-result rejection remain; +5 ms stays a measured qualification target/test,
  not a hard scheduler guarantee. The synchronous optimizer blocking horizon is explicitly UNKNOWN
  until provider evidence. Preserve historical failures; hosted/performance qualification stays blocked.
- Add a Send-first optimizer checkpoint through existing `execute`/`process_response`, with typed
  request/parts attachment, support-first checks on all four adapters, direct SDK single-Send mapping,
  `BadGatewayReason::ImageOptimizerUnavailable` on the non-exhaustive core reason enum and post-return
  original attributed 504. Map SDK `SendErrorCause::ImageOptimizerUnsupported` to a 502 while preserving
  the existing message `Fastly outbound request failed` exactly; only the typed reason/provider detail
  distinguish this cause. Keep the ordinary SDK send branch
  and current trait unchanged; add no separate transport, default, alias or compatibility helper.
  This is an implementation sequencing decision, not approval of different signatures or a claim
  of full migration completion. Full EZ-1 settlement, Follow, B/backend policy, engine and atomic head-first
  migration stay open. Backend B/resource constraints, policy, timers and slack are not approved or
  changed; typed body-error/readiness safety remains required. No deployment or performance claim.
- Clarify the checkpoint's timing anchor: the current async `send` selects its budget at adapter
  method entry on first poll, before SDK preparation/registration, and preserves it across the native
  call. Facade-invocation capture and full P1 remain pending with the later atomic head-first/trait
  cut. Static inspection confirms native SDK `.send` selection, not runtime host entry. The
  `image_optimizer_unavailable_is_typed_on_viceroy` test proves option retention and typed unavailable
  errors only; SDK `.send_async` can return the same unsupported error without host entry. Synthetic
  successful-response cap/laziness checks do not establish hosted image transformation or qualification.
- Publish `outbound-image-optimizer` as BestEffort for Fastly single sends and Unsupported on
  other adapters. Add a Fastly-only `/image-demo` example to the demo and matching generated
  projects, retaining response limits, native default caching and explicit typed settings.
- Remove the redundant conditional source-error drop from Fastly's no-attempt constructor;
  retain original private source ownership and check the native `cli,test-utils` build too.

### Fastly B31 Backend Policy

- Adopt the approved Fastly B31 aggregate backend policy: stable versioned names, a shared
  verified registration registry, ceiling-rounded coupled timers and unchanged logical deadlines.
  Remove client namespaces and the exact-budget/quarter-split policy. Readiness, dispatch guards,
  runtime pins and hosted/resource qualification remain separate and unchanged.

### Qualification Evidence Preparation

- Exercise the B31 proposal's 62 timer vectors across coupled/explicit Connect scopes through
  the pinned SDK and stock local Viceroy, with typed overflow and setter-omission controls.
  This is local registration evidence only; production policy and qualification remain open.
- Prepare a pending Fastly G2/G4 backend-policy/readiness review packet. Compare literal B31/B1,
  execute full-domain boundary/timeout-anchor arithmetic, and retain separate SDK/provider,
  runtime, resource and qualification gates. No production policy or runtime changes.
- Reject empty measurement lists for comparison-required legs and mark hosted Image Optimizer
  acceptance as comparison-required. This checks evidence presence, not metric-policy sufficiency.
  Retain a fresh stock/repaired local recheck and replay its negative cleanup/timing/error results;
  runtime integration, hosted performance and Fastly policy approval remain open. No deployment.
- Record native Image Optimizer parity requirements and exact integration/test steps. Require
  direct typed SDK mapping, lazy bodies, unchanged backend reuse and no extra fetch, plus paired
  hosted application/SDK-only performance evidence. Runtime integration, numerical horizon/policy
  approval and performance qualification remain open; no optimizer execution is enabled.
- Add bounded native/WASI/empty-select timer controls and raw ABI timing inside the opt-in Fastly
  diagnostic. Retain lateness and matched stock/repaired artifacts without inferring a timer fix,
  changing +5 ms acceptance or replacing previous failed evidence. Production APIs/pins are unchanged.
- Expand the opt-in Fastly readiness diagnostic to eleven controlled origin cases, buffered and
  pull-streamed consumption, two read capacities and three repetitions: 135 probes / 147 requests.
  Require complete inventories, fresh per-slot readiness, unchanged absolute deadlines, typed
  source errors and joined bounded origins. Persist partial traces before failures. Retain negative
  timing evidence without widening +5 ms or promoting production/hosted guarantees.
- Carry a Viceroy 0.21.0 source patch with co-located readiness regressions and an explicit build/
  runtime-override recipe. Preserve typed errors and yield on empty/no-output frames. Retain
  stock-versus-repaired guest evidence separately; version pins, installed runtime, production
  transport and full G2/hosted qualification remain unchanged.
- Add an unaccepted TS qualification runbook source template with explicit freeze/build inputs,
  command/count ownership and separate approval/authorization gates. Mark full-outbound execution
  and frozen export as unimplemented; existing egress probes do not qualify the full package.
- Add `--assemble` and `--report` to the existing outbound evidence checker. Preserve per-leg
  outcomes, counts and raw SHA-256 hashes; drafts remain explicitly pre-freeze and unqualified.
- Require explicit clean/frozen provenance and linked SHA-256 build identities for release
  records. Aggregate independent blockers using the same rules as fail-closed release validation.
- Bound artifact hashing to regular files of at most 256 MiB with 64 KiB scratch space; refuse
  unsafe paths and evidence overwrites. Exercise the actual Node CLI from the fixture's Rust
  sentinel and existing workspace CI. No transport contract, runtime pin or capability changes.

### Policy-Aware Axum Servers

- **Breaking:** `AxumDevServer::{new, with_config}` consume an assembled `App`, not a router.
  Preserve configured ingress/admission, renderers, extraction limits, clocks, state, platform
  metadata and response-egress policies. `run_app` uses the same construction/serving path.
- Add `AxumDevServer::serve(listener, shutdown)` and `test-utils::AxumTestServer`, with a real
  bounded HTTP/1 listener and local executor. Explicit shutdown cancels connections and awaits
  worker cleanup and the serving result; drop only signals cancellation. Document skipped
  startup orchestration and absent foreign provider contexts in host-parity tests.
- Prefer the router's supplied `HttpClient` without constructing an unused default transport;
  otherwise construct the default once with the app clock. Remove the obsolete transport-only
  request-conversion helper. Warn once when normalized head limits exceed the raw parser budget.
- Add TCP policy, upload, streaming, HEAD, raw-head, local-work, store/state and cleanup controls.
  These do not promote capabilities or replace consumer/hosted qualification.

### Bounded Synthesized Response Headers

- Add `App::set_synthesized_response_headers` and immutable `SynthesizedResponseHeaders` for
  detached ingress errors, admitted source errors, canonical 404/405 errors and adapter-built
  fallbacks. Routed responses, routed handler errors, application admission refusals and
  unconfigured assembly failures remain undecorated.
- Validate at most 32 field values and 4096 serialized field-section bytes before installation;
  reject framing/coding fields and nonportable values with payload-free typed errors. Compact
  retained maps and field backing storage. Invalid replacements leave the valid policy intact.
- Preserve response-owned names and ordered repeated configured values. Canonical `Allow`,
  effective config retry policy and typed generated-overflow `Retry-After` suppression take
  precedence. Fallback decoration performs no application callback or repeat validation.
- Let Fastly `prepare` install a validated per-request replacement through its extension bag,
  including an explicitly empty set. Retain snapshots through initial preparation failures and
  Axum's emergency fallback without changing completion ownership or fallback deadlines.
- Align demo/scaffold configuration and tests. Local contract checks are separate from consumer,
  deployed runtime and frozen-candidate qualification; no capability is promoted.
- Add an independent four-runtime HTTP/1 wire suite for maximum-size repeated fields, normalized
  Fastly rejections, GET/HEAD fallbacks, request replacements and undecorated application paths.
  Preserve failed captures and verify actual EOF and final correlated terminal reports.
- Verify partial-configuration header exclusion on canonical assembly failures and generation-two
  policy after retained recovery. Cover Axum's startup-failure precedence without an HTTP response;
  correlate Fastly delivery reports per request and observe failed-state release before retry.

### Buffered Response Framing

- Derive exact buffered response lengths, including empty and framework fallback bodies, on
  Axum, Cloudflare and Spin. Preserve explicit source-length validation and lazy stream framing;
  suppressed HEAD/204/205/304 bodies gain no core-derived length.
- Stage Fastly buffers before a single SDK-equivalent Automatic handoff. Check deadlines around
  each staging write; never pump, finish or abandon a body consumed by a successful bulk send.
  Preserve strict body suppression and zero payload accounting. Do not restore HEAD bytes for
  size inference: pinned local SDK controls expose HTTP/2 failures and forbidden 205 payloads;
  exact HEAD/205 SDK parity remains unqualified pending hosted evidence. Host compression owns
  final wire lengths; hint-bearing declared streams use
  Automatic framing while retaining source-length enforcement.
- Hard-cut framework egress preparation and `ResponseEgressEnvelope::begin` to require an explicit
  `ResponseEgressFramingMode`; migrate demos, scaffolds and fixtures without compatibility aliases.
- Add `buffered-response-content-length`: Native on Axum, BestEffort on serverless adapters pending
  qualifying runtime/hosted evidence. Local probes do not complete hosted compression or consumer
  parity gates, and do not alter the failed Fastly outbound body-read readiness gate.

### Bounded Local Config Snapshots

- Hard-cut `ConfigStore::{get, get_bounded}` and matching handle APIs from owned `String`
  to shared `ConfigValue` UTF-8 payloads across all adapters and fixtures. Borrow via
  `as_str()`/`as_ref()`; ownership copies are explicit. Debug output is redacted.
- Load Axum immutable local snapshots before listener binding, with validated finite
  `EDGEZERO__ADAPTER__CONFIG_STORE__*` file/entry/key/value/resident/startup budgets.
  Enforce actual reads and decoder/index/payload staging charges, reject duplicate keys,
  fail startup on allocation-limit violations, and retain typed failed declared bindings.
- Make Axum `from_path`, `from_local_file` and `from_map` require `ConfigStoreLimits`;
  `from_map` is now fallible. Publish `resident_allocation_bytes`; push updates require
  server restart. Shared reads preserve independent byte caps and the application clock.
- Pin the decoder allocation audit to `serde_json 1.0.150`; stream canonical hashing
  without full-output staging and release the extractor's raw handle before secret reads.
- Add native TCP proofs for suppressed-body completion ownership, stalled producer and
  non-reading client deadlines, disconnect cleanup, exactly-once release and capacity
  recovery. These are local evidence, not hosted provider qualification; broad config
  allocation remains Unsupported and response egress remains BestEffort.

### Bounded Provider Config Reads

- Replace Cloudflare bounded KV text materialization with capped BYOB byte-stream reads,
  reusable 16 KiB buffers and acquired-reader cancellation on overflow, timeout or drop.
  Require valid UTF-8 without lossy expansion; raw `get` remains explicitly unbounded.
  Cancel late-arriving streams after an abandoned acquisition, consume rejected cancellation
  promises, and yield cooperatively between bounded groups of clock-checked reads.
  Require runtime GC cleanup support before KV dispatch; demo/generated Workers enable
  `enable_weak_ref` explicitly. GC retention is still excluded from allocation certification.
- Replace Fastly SDK auto-growing config reads with one caller-sized host-ABI buffer.
  Reject over-cap chunk declarations before fetching or allocating reassembly; borrow
  discriminator tokens rather than building a JSON tree. Bounded storage resolution checks
  transport integrity; typed envelope verification remains behind the extractor's structural scan.
- Hard-cut `FastlyConfigStore::try_open` to return `ConfigStoreError` rather than the SDK's
  error type. Reject duplicate pointer discriminators and preserve future-format overwrite guards.
- Publish narrow guest allocation charges and the remaining Spin/hosted evidence gaps.
  Broad config allocation stays Unsupported and config deadlines stay BestEffort.
- Add opt-in, revision-pinned lifecycle qualification fixtures for all four standard entrypoints,
  a bounded HTTPS probe runner and a fail-closed correlated ownership-evidence validator.
  Compilation and local tests are not hosted qualification; no capability is promoted.

### Declared KV Failure Bindings

- Preserve all declared KV bindings on Fastly, Cloudflare and Spin without opening stores
  before admission or routing. First use returns payload-free `KvError::OpenFailed` with
  `KvStoreOpenFailure::{MissingBinding, InvalidConfiguration, Unavailable}` (500/500/503).
- Share settled opening results within one request, retry on subsequent requests, and
  deduplicate boot warnings by compiled logical ID without caching provider availability.
  Spin cancellation leaves unfinished initialization retryable; operations release the
  initialization lock before provider I/O. Validate Cloudflare namespace method shapes.
- Retain explicit fail-before-dispatch required-store behavior and Axum startup semantics.
  Add SDK/source-harness tests and real local runtime cases for unused declarations,
  sanitized errors, warning deduplication, completion ownership and linked-store CRUD.
  Extend local wire checks to failed writes, deletes and lists, verify deleted state,
  correlate actual typed operation results, and recheck every completion after shutdown.
  These do not qualify hosted outage recovery, KV allocation, or stronger capabilities.

### Fastly Custom Delivery Reports

- Hard-cut `send_request_with_registries_and_hooks`, `send_with_registries_and_hooks`
  and `FastlyService::send_request_with_hooks` from `Result<Option<State>, _>` to
  owned `FastlyRequestDelivery<State>`. Distinguish no attempt, policy abort, detached
  and routed delivery; preserve routed finalizer state after failure.
- Retain exact terminal completion reports, last-body commitment and separate delivery
  errors. Permit native replacement only for no attempt or confirmed non-commitment,
  never unknown commitment, policy abort or committed failure. Public pre-attempt
  diagnostics are typed and payload-free; standard serving preserves original errors.
- Add consuming `ResponseEgressAttempt::into_terminal_report` with the existing live
  Drop semantics and no second terminal clock sample or notification. Standard Fastly
  run/serve/send policy is unchanged, including successful fallback handling.
- Migrate fixture callers and publish synthetic `delivery::testing` utilities. Demo
  and generated applications retain the unchanged standard entrypoints. Local runtime
  characterization does not qualify hosted delivery or promote capabilities.

### Fallible Application Assembly

- Hard-cut `Hooks::routes` and macro-generated `build_router` to
  `Result<RouterService, EdgeError>`. Route/state assembly failures return unchanged,
  skip configuration and never produce a partially configured application.
- Add `App::from_router::<A>` for externally built routes, applying the same name,
  configuration and complete platform-metadata check once. Raw constructors remain
  low-level tools, not compatibility assembly wrappers.
- Add borrowed `App::state::<T>` and `RouterService::state::<T>` access to the existing
  registry. Configuration, entrypoints and request extractors share registered interiors.
- Migrate adapter contracts, demo, generator and reusable fixtures. Verify real
  successful-only `Sandbox<App>` retention after route and configuration failures.
- Adopt one assembly-failure delivery contract across all serverless entrypoints and
  fallible macro state expressions (`state = load_state()?`). Add app-free
  `App::assembly_error_egress` and adapter `request::send_assembly_error` helpers;
  use the existing default renderer and owned converters, preserving typed status,
  internal-error redaction, HEAD suppression and one full boot diagnostic per attempt.
- Hard-remove host-generic assembly-error mappings and their test-only wrappers.
  Failed apps supply no configured callbacks or headers. The default finite write
  deadline uses the captured pre-assembly start and supplied clock; it does not
  interrupt synchronous construction. Axum logs the original failure on the boot target
  and still fails before listener binding, without constructing an HTTP response.
- Standard retained Fastly serving answers assembly failures and retries on the next
  request after successful delivery; custom callbacks receive the detached terminal
  report without building a temporary app. Preserve commitment-safe no-resend rules.
  Demo and generated entrypoints inherit this behavior without extra application plumbing.
  Local runtime characterization remains separate from consumer and hosted qualification.

### Outbound HTTP And Batches

- Add standalone validated Image Optimizer values with typed format/filter/focus selectors,
  a public seven-variant region enum with exact pinned-SDK token conversions, private settings
  and complete builder readback. Remove the string-backed region wrapper. Validate
  quality, nonzero dimensions and paired percentage focus without provider dependencies.
  Request attachment, support-first preflight and Fastly execution remain unimplemented/gated;
  these values do not enable optimization or add ignored request options.
- Add the portable head/finalizer foundation: original Location evidence and field fidelity,
  pre-normalization header caps, policy-controlled markers and exactly-once exchange ownership.
  Discard never reads payloads; finalization preserves coding, independent caps, bodyless/205
  semantics, paired-clock deadlines and typed failures. Yield between encoded reads before
  decoding so ready empty/no-output input cannot starve the deadline race. Contexts remain opaque;
  the live facade/adapter trait migration, progress scopes and redirect API are still pending.
  No compatibility path, new transport, provider pin or capability promotion is introduced.
- Add a separate bounded local overflow characterization suite through all four standard
  entrypoints. Preserve exact cap boundaries, typed 413/no-retry rendering and ordinary upstream
  413 metadata. Axum, Viceroy and Spin pass; retain Cloudflare's post-overflow proxy failure,
  reproduced independently by a JavaScript-only control. No hosted capability is promoted.
- Add the exact 2 KiB chunked-ingress proof on all four local runtimes, preserve the original
  overflow/recovery sequence, and exercise built-in JSON-extractor overflow with custom rendering
  over Axum TCP. Prove collector drop waits for worker cleanup. Narrow Cloudflare's retained
  recovery failure to the local front-proxy path without substituting a diagnostic entrypoint.
- Exercise freshly generated Axum applications and the bundled demo over real TCP, including
  fixed/chunked fallback cap boundaries, exact 413/no-retry responses, canonical 405 Allow,
  stalled-read 408 responses and deferred unread-body/pipeline handling. Reuse the existing
  generated-project CI gate and demo contract tests; require the fallback sentinel and execute
  ignored demo tests explicitly. No application policies are replaced.

- Return typed `EdgeError::PayloadTooLarge` (413) for inbound reader/extractor and outbound
  upload overflow, with non-wire `RequestBodyOverflowOrigin`. Reject oversized buffered uploads
  before every adapter dispatch; retain existing prebuffered or aborting stream behavior.
  Reject oversized normalized declared lengths without polling or poisoning reusable bodies;
  expired inbound deadlines still win with 408 and consumed overflow stays sticky.
  Suppress `Retry-After` on generated overflow after rendering and final egress preparation,
  while preserving upstream 413 and config-503 retry policies. Align demo/scaffold fallback status.
- Half-close and drain a declared upload of at most 8 MiB on Axum HTTP/1 before closing a
  connection whose response came before its body was read, for at most 2 s and until 250 ms pass
  without a byte, so a client that writes its whole body first receives the 413 instead of a
  reset. Larger declared or chunked uploads and clients that have stopped sending close at once.
- Verify actual downstream encoded relay through all four local entrypoints: 24 cases per
  adapter across gzip/deflate/Brotli, buffered/streamed modes, Original/206 preservation and
  Decode controls. Capture binary wire payloads without decoding, retain representation metadata
  and origin receipts, and reject conflicting framing. Keep hosted qualification separate.
- Retain local Cloudflare workerd 2026-09-10 characterization: 24 coding, 46 marker, five
  scheduling and five HTTP/1 framing checks. Require the original Workers body signal in framing
  assertions and continue independent scheduling checks after policy-probe failures. Record exact
  tool, source, JS/WASM and compatibility-setting identities without claiming hosted qualification.
- Add the portable `OutboundExchangeOwner` / `OutboundPending` ownership foundation. Teardown
  is local and exactly once; readiness caches success or the original error without polling body
  bytes, and cancellation releases uncollected work. Successful collection disarms pending
  cancellation before handing off a live streamed response. Producers must supply already-scheduled
  completion receivers and separate body cleanup, not lazy transport futures or duplicate SDK
  release guards. This does not yet add `HttpClient::begin` or migrate the dispatch trait.
- Add client-wide proxy-marker defaults and per-request `OutboundProxyMarker::{Inherit, On, Off}`,
  with effective-policy inspection and resolution before supplied-client delegation. Default stays
  on; off skips synthetic header insertion/accounting while preserving ordinary upstream fields.
  Relay demo/templates configure their client handle off. Carry the policy through single sends,
  batches, bodyless responses and parts round-trips on all four adapters.
  Adapter implementers must pass the request policy to `insert_proxy_header`; its prior
  unconditional signature is removed rather than retained as a compatibility overload.
- Correct Spin `outbound-header-fidelity` to BestEffort: a local direct-WASI control proves the
  host hides `Connection` before normalization while retaining a nominated extension field.
  Preserve visible-header normalization and upstream marker opt-out; do not claim raw fidelity.
- Add `ResponseDecoding::{Decode, Original}` with per-request readback and parts round-tripping
  across all four adapters. Original delivers recognized encoded bytes without decoder allocation;
  every 206 response now retains original coding, even with Decode selected. Keep normalization
  precedence, identity decoded caps, encoded/final limits, bodyless handling and provenance.
  Relay demo/templates select Original; JSON fanout keeps Decode. Local Axum/Viceroy/Spin/workerd
  probes do not constitute hosted qualification; hosted relay evidence remains pending.
- Add the portable `OutboundFuture` / `OutboundTime` foundation for pairing the application
  clock with an adapter-owned wakeup factory. Preserve absolute deadlines across early wakes,
  yield cooperatively, propagate timer errors unchanged, reject observed clock regression and
  release timer/factory state on termination or cancellation. All four adapters now use the pair
  for live upload, fetch and response deadline handling. Hard-migrate clock-only constructors to
  Axum `try_with_time` / internal `with_transport_and_time` and serverless `with_time`, with no
  compatibility aliases. Standard request injectors pair the application clock with the existing
  runtime timer. Timer setup/failure precedes source polling; Fastly timer-only waits share its
  progress multiplexer, Workers validate scheduling/cancellation together, and Axum has no
  independent reqwest total-timeout clock. Dispatch-trait migration and hosted qualification
  remain separate; provider capability levels are unchanged.
- Replace the proxy-client/service API with `HttpClient`, `OutboundHttpClient`, `OutboundRequest`,
  and `OutboundResponse`. Standard adapters inject the client into request extensions; handlers
  access it through `RequestContext::http_client()`. Missing manual wiring remains explicit.
- Add buffered and streamed uploads/responses, absolute deadlines, request-body bounds, explicit
  cache policy, and HTTP authority override independent of URI routing and TLS identity where
  supported. Automatic redirects and implicit provider response decoding are disabled.
- Request construction is fallible and validates absolute HTTP(S) targets. Dispatch accepts GET,
  HEAD, POST, PUT, PATCH, DELETE, and OPTIONS; GET/HEAD reject nonempty bodies. Ordinary `Host`
  headers are normalized away; use the explicit authority override instead.
- Default to a 1 MiB buffered response, an 8 MiB upload cap, a 32 MiB decoder budget, a 24-bit Brotli
  window limit, and a 30-second exchange budget when no timeout/deadline is supplied. Response-mode
  setters are last-write-wins; `stream_response()` opts into streamed delivery. Encoded, decoded,
  header, and chunk limits are separate opt-in controls.
- Accept streamed upload sources under the request cap and deadline, but collect them before
  provider dispatch on Axum and Cloudflare. Cloudflare no longer forwards upload chunks directly
  to Fetch as the old proxy implementation did; this API does not promise wire-streamed uploads.
- Expose `OutboundCachePolicy::{PlatformDefault, Bypass}`. Bypass disables provider caching on
  Cloudflare/Fastly and is a no-op on Axum/Spin, which do not install an outbound response cache.
- Add completion-driven fanout through `start_batch_until`, indexed `next`, explicit `cancel`,
  ordered `collect`, and `send_all_until`. Batch slots require buffered requests and responses;
  streaming exchanges use `send`.
- Return per-slot elapsed time and outcomes, preserving input indices while yielding observed
  completion order. Timing uses one batch-entry snapshot and includes preflight, provider setup,
  complete body collection, and guest-observation delays rather than claiming pure transport RTT.
- Define `observation_cutoff` as the point where batch observation stops, even if individual slots
  retain request budget. Earlier cutoffs are valid partial-result operations, not request timeouts.
- Distinguish `Completed`, `Cutoff`, and typed batch failure. Only cutoff permits unresolved slots
  in successful collection; `OutboundBatchFailure` retains both the precise error and previously
  collected, index-aligned slots. Cancellation releases the driver and returns unresolved indices.
- Require clean driver EOF before `Completed`, including zero-slot drivers. Trailing failures,
  duplicate/out-of-range indices, premature EOF, and cutoff after all slots resolve are rejected;
  poisoned batches cannot resume driver polling. External adapters have a documented, public
  `OutboundBatchDriverEvent` / `OutboundBatch::from_driver` construction protocol.
- Axum, Cloudflare, and Spin drive complete eligible exchanges concurrently. Fastly dispatches
  eligible inputs before harvesting ready pending handles, preserves handle-to-slot identity, and
  uses deterministic dynamic-backend identities that include exact timer budgets. An early
  `BatchCutoff`-attributed provider phase timeout terminates only its slot unless the actual
  observation cutoff has expired.
- Share the future-based batch driver through `OutboundBatch::from_futures` on Axum, Cloudflare,
  and Spin. Preserve recorded terminal timestamps, ready-result retention, index validation,
  and clean-EOF completion; Fastly retains its provider-handle driver.
- Add `ContentTypeProvenance::{Ineligible(ContentTypeIneligibility), SingleTextUnchanged, Unknown}`
  from original response-header multiplicity and UTF-8 evidence before filtering. Reasons are
  `Missing`, `Modified`, `MultipleValues`, `NonText`, and `Removed`. Axum/Fastly/Spin retain
  evidence on every response path; Cloudflare always reports `Unknown` because Fetch strings
  lose original bytes and field boundaries. No MIME validation, trimming, comma splitting,
  raw-header/body copies, or new capability is added. A known textual singleton containing a
  comma can remain eligible; application MIME validation, acceptance, and redaction still apply.
- Expose `content_type_provenance()`. `headers_mut()` conservatively invalidates an originally
  eligible result as `Ineligible(Modified)` without rewriting private original evidence;
  original ineligible/unknown evidence never upgrades. `into_response()` carries the effective
  enum as a response extension describing the historical outbound boundary only, not certifying
  later ordinary `http::Response` edits.
- Hard-cut response construction to
  `OutboundResponse::new(method, status, headers, body, clock, content_type_provenance)`,
  decomposition to `(method, status, headers, body, provenance)`, and normalization to
  `Result<ResponseHeadNormalization, EdgeError>` containing body disposition and provenance.
  Metadata is mandatory, never inferred from normalized headers; no old signatures remain.

| Retired outbound API                                                           | Required replacement                                                                                                                    |
| ------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------- |
| four- or five-argument `OutboundResponse::new`                                 | six-argument `new(method, status, headers, body, clock, content_type_provenance)` requiring the application clock and original evidence |
| four-element `OutboundResponse::into_parts()`                                  | five-tuple `(method, status, headers, body, provenance)` with effective `ContentTypeProvenance`                                         |
| `normalize_response_headers(..) -> Result<ResponseBodyDisposition, EdgeError>` | `Result<ResponseHeadNormalization, EdgeError>`; use `.body_disposition` and retain original `.content_type_provenance`                  |

### Encoding, Limits, And Error Classification

- Enforce independent encoded-transport, decoded-output, and final buffered-response caps.
  Decoded caps apply to identity and EdgeZero-decoded bodies, not raw passthrough encodings.
  Checks occur incrementally before appending excess output; response collection retains the
  configured bounds and original absolute deadline.
- Share the response-body policy through `ResponseBodyPolicy` and `apply_response_body_policy`
  across all four adapters. Declared lengths, encoded limits, decoding/header rewriting, decoded
  limits, and rechunking retain their order; transport lifetimes remain adapter-owned.
- Add `into_bytes_bounded`, `into_bytes_bounded_until`, `json_bounded`, and `json_bounded_until`
  for explicit response consumption. The `_until` helpers check the retained application clock
  cooperatively; pending-stream cancellation still depends on the adapter's deadline wrapper.
- Add response-header byte/count caps with typed overflow origins. Accounting includes every
  adapter-visible upstream field before normalization and the synthetic `x-edgezero-proxy` field.
  Preserve repeated headers, including `Set-Cookie`, and strip hop-by-hop fields consistently.
- Decode single bare `gzip`, zlib-wrapped `deflate`, and `br` codings. Validate multi-member gzip
  through transport EOF, reject trailing data after deflate/Brotli completion, and remove compressed
  representation headers only when EdgeZero decodes. Request bodies retain their declared encoding
  without implicit recompression.
- Replace bare `ContentEncoding::Passthrough` with `Passthrough(PassthroughReason)`, distinguishing
  `Stacked`, `Unsupported(token)`, and `Malformed` while retaining encoded bodies and headers.
- Reject excessive Brotli window bits before decoder allocation. Publish pinned Brotli and flate
  decoder memory-charge contracts and enforce the codec-independent `max_decoder_bytes` budget.
  Add opt-in `max_chunk_bytes` rechunking as an emitted-item bound, not a receive-allocation bound.
- Add `Deadline`, `DispatchBudget`, the EdgeZero-owned `MonotonicInstant` alias, and injectable
  `MonotonicClock`. Ingress, outbound clients, deferred response drains, config extraction, and
  egress use one application clock domain. Equality expiry wins; far-future deadlines are clamped
  and remaining dispatch budgets cannot grow beyond their entry duration. Backwards batch terminal
  observations and Fastly dispatch samples fail closed.
- Add typed timeout provenance (`BudgetSource`, including `BatchCutoff`), gateway transport/decode
  reasons, response-limit reasons, and store-extraction reasons. Distinguish initial unreachable
  failures, midstream transport failures, protocol failures, and content-coding layers without
  requiring message parsing where the provider exposes those distinctions. Opaque Cloudflare Fetch
  failures retain `BadGatewayReason::Unspecified`. Preserve timeout causes through decoder error
  conversion; upstream/response-limit failures use 502 and exhausted exchange budgets use 504.
- Use category-only public diagnostics for provider-backed failures so URLs, credentials, and
  provider error details cannot escape in framework HTTP error bodies.
- Add fixed-size, text-free `ProviderFailureDetail` catalogs for the pinned adapters and
  `EdgeError::provider_failure_detail()`. Explicit gateway/request/timeout/internal constructors attach
  detail without changing Display, messages, statuses, typed reasons or wire bytes. Retain it
  through response-body policies, buffered collection, pending handles, batch failures and sticky
  request-body replay. Existing internal sources and `From<anyhow::Error>` remain intact.
  Populate existing send/body SDK boundaries on all four adapters, Fastly backend/upload I/O,
  and Spin request completion. Preserve observed detail when existing deadline checks select a
  timeout, including bounded response collection. Record Cloudflare constructor/header/setup
  failures and Spin's five header errors, typed timeout-option rejections and unit-returning
  target rejections as `RequestPreparation`. Keep SDK-erased causes Unknown, advisory timeout
  options successful, and shared response conversion unmodified. Retain the first observed
  body-source failure in `ResponseEgressReport::source_failure` on all four adapters. Completion
  and observer receive the same bounded category/provider snapshot and original body tag, even
  if a deadline, cancellation or fallback wins. Recording changes no polling, clocks, terminal
  precedence or wire bytes. Rendered application errors and transport-only failures are not
  source failures. Exact report literals must add the new optional field; no compatibility
  shape remains. Hosted qualification remains follow-up work.
- Publish `outbound-failure-diagnostics`: Native for Fastly/Spin's existing typed SDK-cause
  projection and BestEffort for Axum/Cloudflare's reduced cause visibility. Manifest parsing,
  required/optional gates, adapter support and published matrices use the same capability.
  This adds no transport guarantee, reconstructs no host-hidden cause and does not complete
  hosted qualification or the remaining outbound migration.
- Retain precommit response framing rules in `ResponseEgressReport::framing_failures`, with
  independent first-observed application/fallback slots using the existing `ResponseEgressFramingError`.
  Use shared attempt-owned normalization on all four adapters, including fallback and Axum
  revalidation, and log only fixed rule text at error level. Add `EdgeError::response_framing_error()`
  for an already-owned internal cause. Preserve Display, statuses, fallback bytes, terminal
  precedence, source categories, clocks and ownership. Exact report literals must add the new
  carrier; no compatibility report shape is retained. Consumer and hosted qualification remain open.
- Correct Fastly lifecycle test-helper gating so plain `fastly` WASM unit builds retain the
  required-store failure regression without enabling `test-utils` or changing production behavior.
- Hard-cut exact field construction/matching of `EdgeError::{BadGateway, BadRequest, GatewayTimeout, Internal}`
  to include `provider_detail: Option<ProviderFailureDetail>`; prefer semantic constructors and
  `..` in patterns. No wrapper variant or compatibility error type is introduced.

### Ingress Admission And Routing

- Resolve routes before admission and body polling on all four standard adapters. Publish stable
  `RouteId`, `RouteMetadata`, and `RouteResolution::{Matched, MethodNotAllowed, NotFound}`, including
  optional manifest-sourced route `class` metadata.
- Stamp request start with the application clock, expose absolute read deadlines, and retain an
  opaque `IngressGrant` through admitted processing. Request contexts can consume the grant once.
- Replace eager unbounded inbound reads with bounded body consumption and deadline-aware wrappers.
  Cloudflare and Spin race pending asynchronous reads with timers; Axum owns its connection-local
  read future. Fastly retains its synchronous-hostcall limitation.
- Add cached, fallible `RequestContext::body_bytes(max)` and bounded JSON/form consumption.
  Failed or cancelled drains poison the body cell so later readers cannot retry a partially consumed
  source. Default extractors are bounded; `ValidatedJsonWithin<T, MAX>` and
  `ValidatedFormWithin<T, MAX>` let handlers select their own compile-time caps.
- Add `ReadBodyBeforeFallback` for bounded discard before canonical 404/405. It carries the
  application grant, byte cap, read deadline, and buffered `on_exceeded` / `on_timeout` responses.
  Overflow or timeout takes precedence without invoking a route handler or middleware; refusal
  remains the zero-read overload path.
- Add non-response `AdmissionDecision::Abort`. It starts no response lifecycle, invokes no handler,
  middleware, or completion callback, and polls no body. Axum closes the owned HTTP/1 connection;
  other adapters delegate the final transport effect to their providers.
- Add defensive normalized request-target/header/framing checks and typed accounting summaries.
  These do not claim access to raw parser-boundary memory or ambiguous raw framing.
- Emit a sorted, deduplicated `Allow` header for canonical 405 responses, including successful
  fallback drains. Add an application-controlled framework-error renderer while preserving status,
  `Allow`, and the effective config `Retry-After` policy after custom rendering. Applications remain
  responsible for bounding their renderer's output.

### Bounded Axum HTTP/1 Ingress

- Enforce finite pre-admission limits through the existing Axum server entrypoints: 256 live
  connections, 64 KiB combined raw request heads, 100 raw fields, and a non-resetting 10-second
  idle-plus-header deadline by default. Explicit invalid settings fail startup before application
  configuration or listener binding. `AxumIngressConfig` publishes validated effective limits and
  parser receive-allocation assumptions.
- Replace per-connection spawned tasks with one bounded connection-future owner. At capacity,
  close the single transient accepted socket without a parser, HTTP refusal response, or waiter
  queue. Keep-alive retains its slot; disconnect, failure, timeout, cancellation, and shutdown
  release connection state. Preserve existing application body-read and response-write deadlines.
- Pin Hyper 1.12.0, bytes 1.12.1, and http 1.4.2 for the audited HTTP/1 resource boundary. Raw head and duplicate
  field-count limits precede admission, but independent raw-target/header accounting and strict
  ambiguous-framing rejection remain unsupported. HTTP/2 and socket upgrade ownership are not
  enabled. Kernel buffers, allocator overhead, and application allocations are not RSS-certified.
- Bound and compact response headers before Hyper reuses their map for request parsing, preserving
  duplicates and sensitive flags. Response fields share the configured head-byte budget and a
  derived `max(100, request_field_limit)` count cap; overflow closes the connection. Custom Hyper
  reason phrases are removed. Oversized spare capacity/backing buffers cannot persist in the
  parser cache.
- **Breaking:** `AxumDevServerConfig` now requires its validated `ingress` field in complete struct
  literals. Use `AxumIngressConfig::default()`, `from_env`, or `new`; generated entrypoints still
  delegate to `run_app`. Axum CLI Cargo children receive selected manifest environment defaults,
  respecting parent environment precedence and declaration order. The demo manifest and scaffold
  document the ingress settings without duplicating runtime enforcement.
- Recognize case-insensitive `EDGEZERO__` prefixes on Windows, where child environment-key aliases
  retain their first spelling. Unix key identity stays unchanged, and explicit invalid limits
  cannot be bypassed through a Windows case alias.

### Response Egress And Application Assembly

- Carry every response-producing admission outcome through `ResponseEgressEnvelope` and one
  `ResponseEgressAttempt`, retaining the application clock, policy, and response-scoped completion
  resource until the exactly-once terminal transition.
- Add non-clone `ResponseEgressCompletion`, generic `late_bound` resource installation, and
  left-to-right `join` composition. Completion runs before the global observer; abandonment and
  competing terminal paths release resources without duplicate reports.
- Refusal/fallback responses retain their admission-decision-owned completion resources. Detached
  normalized errors use `DetachedResponseEgressDecision::{Send { completion, deadline }, Abort}`;
  the application factory can reserve resources or abort without creating a response. Raw parser
  failures remain outside the application lifecycle.
- Support per-response absolute and egress-start-relative deadlines through
  `ResponseEgressDeadline`. An absolute `at(deadline)` can include preceding application queue time;
  `after(Duration)` resolves in `ResponseEgressEnvelope::begin` and excludes time before egress
  starts. Preserve the selected deadline through policy, framing, conversion, and delivery.
- Replace response-object handoff and whole-stream buffering with adapter-owned response pumps:
  Axum's Hyper connection, Cloudflare's writer/abort lifetime, Fastly's adapter-owned streaming body handle,
  and Spin's owned WASI response/body/result writers. Account accepted payload prefixes and release
  sources on timeout, disconnect, source failure, and terminal transport errors.
- Fix Spin streamed egress when its host response-result future succeeds before body production
  finishes. Retire that observation once, continue the same pending source/write under its deadline,
  and finish only after stream closure and successful body-result publication. Keep late success,
  disconnects and source/write failures distinct from end-client delivery guarantees.
- Share response framing rules for HEAD, body-forbidden statuses, declared-length validation,
  hop-by-hop stripping, unsupported upgrades, and bounded pre-commit error fallbacks. Fastly manual
  framing is enabled only when a body is actually transmitted.
- Validate Axum exact-length stream EOF before handing Hyper the final frame; preceding frames
  remain incremental. Validate transmitted zero-length streams before handoff under the original
  deadline. Excess/late-error tails fail, pending/empty tails stay deadline-bounded, detached finite
  fallbacks retain GET payloads, and HEAD remains bodyless. Registration expiry selects 504 rather
  than a conversion 500.
- Keep an Axum response's write deadline on its HTTP/1 connection after Hyper takes the final
  frame, until the queued bytes flush. A client that stops reading is closed at that deadline
  instead of holding a connection slot; the attempt still reports `HostHandoff`, which can now be
  followed by the deadline close.
- Make assembly core-owned and fallible through `App::build::<A>(platform)` and
  `Hooks::configure(&mut App) -> Result<(), EdgeError>`. Install target metadata before configuration,
  propagate hook errors unchanged, and reject successful configuration that changes any platform
  fact, provenance, or unknown reason. Add `app!(..., configure = ...)` with a fallible callback
  whose errors propagate through `App::build`. Axum completes assembly before listener binding.
- Add Fastly's closed `run_app_with_hooks` lifecycle for raw-request preparation and routed-response
  finalization while retaining adapter-owned delivery and returning routed hook state only after
  terminal delivery.
- Integrate opt-in reusable application lifecycles with fallible assembly and canonical admission/
  egress. Cloudflare and Spin expose prebuilt `dispatch_app`; Fastly exposes `serve_app`,
  `serve_app_with_hooks`, and successful-only `lifecycle::Sandbox` retention. Fastly custom serving
  callbacks own delivery and return `Result<(), E>` without an SDK-generated second response.
  Reuse no request handles, bodies, extensions, registries, or pending transport work.

### Bounded Config And Secret Extraction

- Add `ConfigExtractionLimits` and typed bounded config/secret reads with per-value, backend-byte,
  and cumulative extraction caps under one extraction-start-relative timeout and application clock.
  Fastly chunk reconstruction and secret hydration share the same cumulative accounting/deadline.
- Bound JSON depth and node count before materializing a config envelope as `serde_json::Value`,
  so nested or oversized structural shapes are rejected before allocating the retained tree.
- Distinguish missing binding/value/secret, malformed envelope, unsupported envelope version,
  integrity failure, deserialization, validation, overflow, deadline, and provider-read failures
  through `StoreExtractionReason` and typed store errors rather than the previous coarse extraction
  classifications.
- Classify a secret key name that its store rejects (for example Axum's environment-variable
  charset or Spin's `InvalidName`) as `StoreExtractionReason::InvalidSecretKey`: 503
  `config_out_of_date` with `Retry-After: 60` and the secret's `field_path`, as before. The name
  comes from the pushed config blob, so `InvalidKey` (400 `bad_request`) covers only the root
  config-store key.
- Require provider implementations of `ConfigStore::get_bounded` and
  `SecretStore::get_bytes_bounded`; there is no default unbounded-read-then-check implementation.
  Return `BoundedStoreRead` with explicit backend bytes and an optional value.
- Preserve declared Cloudflare/Fastly config bindings when opening fails by installing typed failing
  handles. Optional missing-config policy cannot reinterpret a broken declared binding as absence.
  Defer Spin config-store opening until bounded extraction, after admission, so unrelated routes
  can still dispatch and opening participates in extraction timing.
- Race asynchronous Cloudflare/Spin reads with platform timers and recheck injected-clock expiry
  around ready results. Synchronous Axum/Fastly provider calls remain non-preemptible; byte and
  timeout controls do not certify provider allocation or finite cancellation latency.

### Safe app-config validation diagnostics (#496)

- **Breaking:** Typed app-config validator failures no longer publish the violating field.
  The response stays HTTP 503 with kind `config_out_of_date` and `Retry-After: 60`, but the
  message is always `app config failed validation` and `field_path` is omitted. Validator
  keys can come from configuration data, such as map keys, so they are redacted.
  Deserialization and missing-secret failures keep their field paths.
- Applications can declare static approved diagnostics with
  `#[app_config(diagnostics = RULES)]`. A failure matching an approved path and code returns
  `EdgeError::ConfigValidation`, which renders publicly like the generic failure.
  `validation_diagnostics()` and `operator_message()` expose the approved explanation to
  operators, and `RequestLogger` and the CLI include it. Validator messages and parameters
  are never retained.
- `store_extraction_reason()` returns `Some(StoreExtractionReason::Validation)` for both
  generic and approved validation failures. `is_config_out_of_date()` matches every failure
  with the `config_out_of_date` kind.

See [safe operator validation diagnostics](docs/guide/configuration.md#safe-operator-validation-diagnostics).

### Platform resource metadata

- Add `Adapter::platform_metadata()` and application-visible `PlatformMetadata` with typed
  `PlatformFact::{Known, Unknown}` values, provenance, and unknown reasons for memory ceilings,
  concurrent live inbound population, and host ingress/framing memory accounting.
- Distinguish per-instance from per-execution ceilings and separate stack allowances. Publish
  canonical Axum, Cloudflare, Fastly, generic Spin, and opt-in Akamai Functions profiles; generic
  Spin remains runtime-configured rather than inheriting a hosted quota.
- Add checked, scope-aware `validate_memory_envelope` with `Fits`, `Exceeds`, and typed
  `Indeterminate` results. Reject scope mismatch and arithmetic overflow; unknown platform facts
  remain indeterminate rather than being replaced with guessed population or parser-memory bounds.

Applications and adapter implementations must migrate to the current platform-fact and response
construction APIs. The migration record includes APIs from earlier PR revisions as well as the
pre-PR release surface, so consumers pinned to intermediate commits can update directly. No
compatibility aliases are retained.

The focused platform-design table below preserves that earlier migration record. Its outbound
constructor row is historical and superseded by the six-argument outbound migration above.

| Removed or changed API                                      | Replacement                                                                               |
| ----------------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| `MemoryCeilingSource`                                       | `PlatformResourceSource` inside `PlatformFact::Known`                                     |
| `MemoryCeiling::new(total, scope, stack, source)`           | `MemoryCeiling::new(total, scope, stack)` wrapped in `PlatformFact::known(value, source)` |
| `MemoryCeiling::source()`                                   | Match or inspect the enclosing `PlatformFact`                                             |
| `PlatformMetadata::new(Option<MemoryCeiling>)`              | `PlatformMetadata::new(memory, inbound_population, host_ingress_accounting)`              |
| `PlatformMetadata::memory_ceiling() -> Option<_>`           | `PlatformMetadata::memory_ceiling() -> PlatformFact<_>`                                   |
| `Adapter::memory_ceiling()`                                 | `Adapter::platform_metadata()`                                                            |
| overridable `Hooks::build_app()` and infallible `configure` | `App::build::<A>(platform)` plus fallible `Hooks::configure`                              |
| four-argument `OutboundResponse::new`                       | five-argument constructor requiring the application `MonotonicClock`                      |

### Logging Ownership And Boot Diagnostics

`owns_logging = true` now explicitly owns backend installation, backend filters, and the facade
maximum before entering an adapter runner. `resolve_logging_level(&EnvConfig)` shares runtime
level resolution. Managed Axum/Fastly loggers retain `edgezero::boot` warnings and errors at
`Warn` even when ordinary logging is `Error` or `Off`. Cloudflare and Spin managed runners install
their console/stderr backends, with the same boot filter, through fallible `init_logger(level)`;
a preinstalled foreign logger fails the request unless the app sets `owns_logging = true`.

Fastly `runtime_env_config`, `FastlyRuntimeConfig`, and `emit_boot_diagnostics()` are removed.
Custom entrypoints use baked `Hooks::logging_for("fastly")` and logical store aliases through
`Hooks::stores()`. Managed runners initialize logging before application configuration. Axum
returns logger-setup errors instead of ignoring them; preinstalled backends must use
`owns_logging = true`.

Axum's `run_app_with_preflight` supports checks after logger setup and before configuration or
listener binding. The bundled demo uses it without first installing the CLI logger. Terminal CLI
errors remain visible on stderr regardless of runtime logging level.

### CLI, Capabilities, Demo, And Generator

- Add typed manifest capabilities and `Adapter::capability` with `Native`, `BoundedCooperative`,
  `BestEffort`, and `Unsupported`. Runtime-producing CLI operations validate required support
  before side effects; optional support emits boot diagnostics without blocking execution.
  Unknown names, duplicates, overlap, and malformed baked contracts fail closed.
- Add canonical outbound-host declarations, with an omitted declaration defaulting to HTTPS only
  and explicit `"*"` enabling HTTP and HTTPS. These configure platform plumbing, not destination
  authorization. Spin's selected component must match the canonical host contract.
- Pin CLI execution to the resolved application root, platform manifest, and component through
  `AdapterExecutionTarget` / `execute_target`, including manifest-defined shell commands. Reject
  ambiguous or escaping manifest selection instead of checking one project and executing another.
  Fastly deployment honors the selected manifest path.
  **Breaking for external adapters:** implement `Adapter::execute_target` and populate
  `AdapterDeployContext.execution_target`; the default refuses runtime operations instead of
  rediscovering a target through `execute`. Preserve the supplied manifest/component identity.
- Migrate checked-in demos and generated applications to the new client, buffered fanout,
  passthrough classification, response limits, clocks, ingress policy, and fallible assembly.
  Include explicit missing-client 501 behavior and partial-result/failure examples.
- Keep runtime setup in reusable adapter runners rather than copying transport or logging code
  into templates. The demo illustrates completion composition and late-bound ownership; generated
  scaffolds retain finite admission/egress policies with core-owned empty lifecycle tokens.
- Gate `handlebars` behind the existing `edgezero-cli/cli` feature so runtime-only library consumers
  do not pull scaffolding or implicitly enable its `serde_json/preserve_order` dependency feature.
- Add `cache_option_enabled` to the generated and demo Worker `compatibility_flags`.
  `OutboundCachePolicy::Bypass` sets the fetch `cache` option, which workerd rejects before
  compatibility date `2024-11-11`. **Migration:** existing Workers on an older date must add the
  flag, or every bypass request fails with 500.

### Additional Hard Migrations

| Removed or changed API                                                                                | Replacement                                                                                                                                                        |
| ----------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `ProxyClient`, `ProxyHandle`, `ProxyRequest`, `ProxyResponse`, `ProxyService`, adapter `*ProxyClient` | `OutboundHttpClient`, `HttpClient`, `OutboundRequest`, `OutboundResponse`, client forwarding, adapter `*OutboundClient`                                            |
| Infallible proxy request constructors and tuple `into_parts()`                                        | Fallible `OutboundRequest` constructors / `from_parts` and structured `OutboundRequestParts`                                                                       |
| Proxy request extension access and `body_mut()`                                                       | Application-owned state and outbound request builders / structured parts                                                                                           |
| `Body::from_stream` with arbitrary external errors                                                    | Typed `EdgeError` items, or `Body::from_external_stream` for external errors                                                                                       |
| Synchronous/unbounded request-context body access                                                     | Async `body_bytes(max)`, `json_within(max)`, `form_within(max)`; fallible `take_body()` / `into_request()`                                                         |
| `EdgeError::MethodNotAllowed.allowed: String`                                                         | Structured `Vec<Method>` used to render the mandatory `Allow` header                                                                                               |
| `config_out_of_date_from_serde`                                                                       | `store_deserialization_from_serde` and `EdgeError::StoreExtraction { reason, .. }`                                                                                 |
| Store implementations with only unbounded reads                                                       | Required `ConfigStore::get_bounded` / `SecretStore::get_bytes_bounded` implementations                                                                             |
| Decoder helpers without a memory policy                                                               | Codec helpers accepting decoder budgets and Brotli window policy                                                                                                   |
| Response-returning Fastly entrypoints and `#[fastly::main]`                                           | An undecorated `main` calling a send-owning adapter runner                                                                                                         |
| Transport-blind response converters and stream-buffer fallback constants                              | Adapter-owned response-egress coordinators                                                                                                                         |
| Spin `SpinFullResponse` from `run_app`, `dispatch_app`, `AppExt::dispatch` and `request::dispatch*`   | `SpinResponse`, the raw WASIp3 response whose body the adapter's egress coordinator writes. Return it unchanged; change responses in middleware or handlers        |
| Fastly `runtime_env_config(...) -> EnvConfig`                                                         | Removed. Use `run_app`, `run_app_with_hooks`, or `request::send_request_with_registries_and_hooks` with baked `Hooks::stores()` and `Hooks::logging_for("fastly")` |
| Fastly `request::into_core_request_with_registries` (convert, then drive `oneshot`)                   | `request::send_request_with_registries_and_hooks` with `prepare` / `finalize` hooks, or `run_app_with_hooks`; `request::into_core_request` without registries      |
| Fastly `run_app_with_request_extensions` / `serve_app_with_request_extensions`                        | `run_app_with_hooks` / `serve_app_with_hooks`. `prepare` receives `&mut fastly::Request` and the extensions; `finalize` borrows routed responses                   |
| Fastly logging `endpoint` `stdout` / `stderr`, or containing `:` or a line feed, previously accepted  | Rejected at load and when `app!` compiles. Name a provisioned Fastly log endpoint (for example `app_log`); use `echo_stdout = true` for stdout output              |
| `RequestContext::request()` and `request_mut()`                                                       | `method()`, `uri()`, `version()`, `headers()`/`headers_mut()`, `extensions()`/`extensions_mut()`, `parts()`/`parts_mut()`; `take_body()` or `into_request()`       |
| `PreDispatchHook::handle(&mut Request)` and hook body replacement through `body_mut()`                | `handle(&mut PreDispatchRequest)` with bounded `body_bytes(max)`, `transform_body(max_in, max_out, f)`, `map_body(max_out, f)`. Changed heads are revalidated      |
| Public Axum `EdgeZeroAxumService` and the `service` / `response` modules (now private)                | `dev_server::run_app` / `run_app_with_preflight`, or `AxumDevServer::with_config` with its store setters and `run()` / `serve(listener, shutdown)`                 |
| Unknown top-level `edgezero.toml` keys, previously ignored                                            | Rejected at load and when `app!` compiles. Use only `adapters`, `app`, `capabilities`, `environment`, `logging`, `stores` and `triggers`                           |
| Spin `allowed_outbound_hosts`, previously unchecked                                                   | HTTP entries of the configured, else app-root, `spin.toml` must equal `[capabilities.outbound].hosts` (default `["https://*:*"]`) for `build`/`serve`/`deploy`     |
| `validate_for_dispatch` / `image_optimizer::validate_options` contract violations as 400              | 500 `Internal`, `message()` `internal error: <text>`; match `EdgeError::Internal`. Forwarding a non-portable method or buffered GET/HEAD body answers 500          |
| Adapter unsupported-option, Spin host-denial and `OutboundRedirectLimit::new` rejections as 400       | 500 `Internal`: Image Optimizer on Axum, Cloudflare, Spin or Fastly begin/batch; Spin Host override or host denial; non-UTF-8 Cloudflare header value              |
| Validated extractor 422 messages echoing rejected values from the validator's `Display`               | `` {field}: failed `{rule}` validation ``, naming only the first violating field                                                                                   |

Earlier PR revisions additionally require these migrations:

| Superseded intermediate API                                      | Current API                                                                       |
| ---------------------------------------------------------------- | --------------------------------------------------------------------------------- |
| `send_all` returning bare positional outcomes                    | `start_batch_until` / `next` / `cancel` / `collect`, or fallible `send_all_until` |
| Batch `cutoff` parameter described as a batch deadline           | Explicit `observation_cutoff` that stops observation regardless of slot budgets   |
| Bare `ContentEncoding::Passthrough`                              | `ContentEncoding::Passthrough(PassthroughReason)`                                 |
| Codec-specific `max_brotli_decoder_bytes`                        | Codec-independent `max_decoder_bytes`                                             |
| Admission refusal/fallback without response completion ownership | Decision-owned `ResponseEgressCompletion` transferred through ingress and egress  |
| Detached completion-only factory                                 | `DetachedResponseEgressDecision::Send { completion, deadline }` or `Abort`        |

### Dependencies And Toolchain

- Hard-cut platform SDKs to Fastly `0.13.3` (SDK/shared/sys/logger), Cloudflare `worker 0.8.5`, and
  `spin-sdk 8.0.0`, adapting Spin to its WASI HTTP 0.3 response/body/result resource protocol.
- Pin native outbound dependencies (`reqwest 0.13.4`, `url 2.5.9`) and audited decoder graphs,
  including `async-compression 0.4.43`, `compression-codecs 0.4.38`, `brotli-decompressor 5.0.1`,
  and `flate2 1.1.9`. Decoder charge changes require explicit pin/audit updates, not lockfile-only
  assumptions. Spin's SQLite config writer is reverified against Spin 4.1.0.
- Update runtime/tool pins to Spin CLI `4.1.0`, Viceroy `0.22.0`, and Wasmtime `48.0.2`; generated
  projects select corresponding SDK generations and applicable platform CLI/Viceroy pins. Root
  workspace dependencies use exact SDK pins. Rust `1.98.1`, Node `24.20.0`, and Fastly CLI `17.2.0`
  remain the workspace toolchain.

### Tests, Documentation, And Maintenance

- Expand native and provider contract coverage for deadlines, decoding, limits, batch ordering,
  driver failure/cancellation, admission/fallback precedence, clocks, framing, and resource release.
  Add Hyper raw-socket, Spin SDK-resource, Fastly closed-lifecycle, and demo logging regressions.
- Gate native/WASM feature combinations independently, include `test-utils` runtime paths, and
  require named nonzero test sentinels. Consolidate adapter clippy into one workflow matrix while
  retaining distinct per-target check names, including native Axum.
- Verify generated all-adapter projects and the excluded demo workspace. Fetch both locked
  dependency graphs before offline audits; enforce decoder dependency, JSON-map, documentation,
  public-rustdoc, and retired-API contracts in CI.
- Update outbound, ingress, egress, and configuration specs/plans, capability matrices, migration
  guides, and examples. Replace ordinary hand-built JSON values/fixtures with `serde_json::json!`,
  retaining raw input only for syntax, exact-byte, static-input, and serialization-free fallback
  requirements.

### Capability And Evidence Boundaries

- Axum alone reports native outbound and inbound-read deadline enforcement. Cloudflare outbound
  and streamed-upload deadlines remain `BestEffort` pending deployed host-observed cancellation
  evidence; Fastly and Spin retain their documented phase-timer/teardown limitations.
- Fastly fanout is dispatch-before-harvest, not guaranteed simultaneous overlap. Synchronous
  registration/body drain and bounded handle-selection groups limit completion order, cancellation,
  and slot isolation; dynamic backends require provider enablement. The former dispatch-slack
  rejection is removed; original deadlines still apply across heterogeneous hosts and budgets.
  Cloudflare header fidelity and authority override remain `BestEffort`; Spin authority
  override is rejected because routing and authority cannot be separated through its provider API.
- Response-egress abort, backpressure, completion, and write deadlines remain `BestEffort` on all
  adapters. An exactly-once guest lifecycle report does not prove end-client receipt or a finite
  provider teardown interval. Configuration-read deadlines also remain `BestEffort` everywhere.
- Raw ingress head limits/framing guarantees, complete outbound resource accounting, and complete
  config-read allocation bounds remain `Unsupported`. Provider parsing, materialization, SDK copies,
  hidden informational fields/trailers, allocator overhead, and host buffering are not certified by
  guest-visible byte, header, chunk, or decoder-policy caps.

See [the capability guide](docs/guide/capabilities.md) for the exact per-target matrix, accounting
boundaries, canonical platform facts, and evidence required before promoting support.
