# Native Geo providers

Native Axum hosting can resolve protected CloudFront assertions or look up a checked reader IP
in a pinned KV index. It resolves geography once per admitted request. Geo is off by default.
Select it from the manifest and `EDGEZERO__` settings, or in Rust. There is no fallback
provider.

Geography is an estimate, not proof of residence, identity, consent, or permission. Applications
own jurisdiction recognition and policy. A missing subdivision stays unknown, and a
syntax-valid subdivision is not necessarily assigned or recognized.

## Select from the manifest and settings

`run_production_app` and the runners that take `AxumRunOptions` read `[adapters.axum.geo]` from
the app's baked `edgezero.toml`, so an application reads `RequestContext::geo()` without its own
startup code. The development runner does not; see below.

```toml
[adapters.axum.geo]
provider = "cloudfront"
origin_credential_header_name = "x-origin-verify-randomsuffix"
```

Each key is a default. The matching setting overrides it when the server starts, which keeps
deployment-only values such as ALB networks out of the compiled manifest:

```sh
EDGEZERO__ADAPTER__GEO__ALB_PEER_CIDRS=10.42.1.0/24,10.42.2.0/24
# EDGEZERO__ADAPTER__GEO__PROVIDER=off turns a baked selection off for one deployment
# EDGEZERO__ADAPTER__GEO__ORIGIN_CREDENTIAL_HEADER_NAME=x-origin-verify-other
```

Precedence, highest first: `AxumRunOptions::with_geo`, then the settings, then the manifest,
then off. Settings come from the options the runner receives: `from_env` and
`run_production_app` read them from the process, and options built with `new` carry none, but
the manifest still applies. The development runner reads only the settings and ignores the
manifest table, because its deployment-only values are usually absent locally. That runner is
`run_app`, and also the scaffold's `run_generated_app` unless `EDGEZERO__STORE_BINDINGS_FILE` is
set; call `run_production_app` to apply the table. When the app bakes a table, the development
runner logs a warning that it is ignored and names it in any geo startup error.
`geo_capability_for::<A>()` reports the selection the runner will use. `geo_capability()`
reports only an explicit `with_geo` selection.

The merged values pass the same validation as the Rust policy below, before the server listens.
Misconfiguration never falls back to off. An unknown provider, network or header settings with
no provider selected, settings-supplied policy fields with `provider = "off"`, and a CloudFront
selection missing networks or a header all fail startup. In the manifest, `provider = "off"`
with policy fields fails to load.

## Serve a CSV-backed KV index

1. Build and publish an artifact with the [standalone Geo tool](https://github.com/IABTechLab/edgezero/tree/main/examples/geo-kv-prototype#readme).
   Use the publisher's credential for writes. Verify the entire generation and sampled CSV
   results from the serving path before choosing a pin. The tool does not provision a store.
2. Compile with `geo-kv` plus the feature for your ordinary KV binding, such as `celld-kv`
   or `aws-dynamodb`. Declare a dedicated logical KV ID in the app's `[stores.kv]`.
   Bind it to a read-only namespace using the existing
   [celld](native-celld-stores.md) or [DynamoDB](dynamodb-kv.md) store configuration.
3. Select `kv` and supply the pin and lookup budgets. Use `forwarded-required` behind a
   trusted reverse proxy. Configure the trusted peer networks and forwarding family as
   described in the [Axum ingress guide](adapters/axum.md). Without at least one trusted peer
   network, `forwarded-required` fails startup. Use `direct-peer` only when the listener
   receives reader connections directly.

```toml
[adapters.axum.geo]
provider = "kv"
store_id = "geo_index"
reader_ip = "forwarded-required"
# Example budgets. Set them for your traffic and request latency requirements.
lookup_timeout_ms = 100
max_in_flight = 32
```

Set `EDGEZERO__ADAPTER__GEO__PIN` to the tool's `<generation>@<manifest-sha256>` pin.
Override it as a single setting. The store ID, mode and budgets can likewise be overridden
by `EDGEZERO__ADAPTER__GEO__STORE_ID`, `READER_IP`, `LOOKUP_TIMEOUT_MS` and `MAX_IN_FLIGHT`
under the same prefix.

The runner validates the manifest and both nonempty roots before readiness. It does not scan
the full dataset at startup. After admission and before dispatch, Axum awaits KV Geo on every
request with a usable checked reader IP, even on health and static routes that never read
`ctx.geo()`. Size `lookup_timeout_ms` and `max_in_flight` for that traffic, not just the routes
that use the outcome. Each lookup holds one slot; it fails without waiting if all slots are
busy. A cold lookup can read up to three objects. The cache holds up to 4 MiB of validated
payload and 256 entries.

A missing checked reader requires no reads. A missing or corrupt required object, timeout, or
saturated lookup limit yields a provider error. A verified gap yields `NoMatch`. A source code
outside the supported country set, such as `XK`, yields `UnsupportedGeography`. Neither is a
storage error.

A provider error also logs a warning on the `edgezero::native` target:
`event=geo_lookup_failed reason=saturated`, `reason=timeout`, or `reason=store` for a failed
read or a missing or corrupt object. Each reason is logged once until lookups recover. The first
completed lookup at least 60 seconds after the last failure logs `event=geo_lookup_recovered`.
These lines never include the reader IP or a store key.

With celld, grant the application only `read` on the Geo alias. With DynamoDB, the serving role
needs `DescribeTable` and `GetItem` on the chosen table; restrict `GetItem` to the Geo namespace
with `dynamodb:LeadingKeys` where applicable. The operator can publish and retire with the
same credential; no separate cleanup identity is needed. Geo never uses an EC record binding.

Update or roll back by verifying another permitted generation and restarting with its pin.
There is no `active` pointer and no automatic fallback. Keep the CSV, artifacts and backups
within the [GeoLite license](https://www.maxmind.com/en/geolite/eula). Retire old objects after
stopping readers and within the license deadline. Apply attribution to your deployment.

With the `geo-kv` feature, embedding applications can also select the provider with
`NativeGeoSelection::Kv(geo::kv::KvGeoSelection::new(...))`. The default dev runner can select through
settings and uses its declared local KV; use a managed production runner for remote bindings.

### Reproduce the local backend proof

From the EdgeZero checkout, build the operator tool and managed listener fixture. Use the
official celld 0.6.3 binary, OpenSSL and a local Docker daemon. Pull the DynamoDB Local image
pinned in `crates/edgezero-cli/tests/support/local_aws.rs` first. The Rust test starts
disposable loopback services. It does not use hosted AWS or ambient AWS credentials.

```sh
cargo build --locked --manifest-path examples/geo-kv-prototype/Cargo.toml \
  --target-dir "$PWD/examples/geo-kv-prototype/target" --all-features
cargo build --locked -p edgezero-adapter-axum \
  --target-dir "$PWD/target" --features geo-kv,celld-kv,aws-dynamodb,test-utils \
  --bin edgezero-hosting-fixture

CELLD_BIN=/absolute/path/to/official/celld \
GEO_KV_TOOL_BIN="$PWD/examples/geo-kv-prototype/target/debug/geo-kv-prototype" \
GEO_KV_HOST_BIN="$PWD/target/debug/edgezero-hosting-fixture" \
RUST_TEST_NOCAPTURE=1 scripts/run_test_nonzero.sh --ignored \
  geo_kv_local_backends_publish_verify_and_serve \
  cargo test --offline --locked --manifest-path examples/geo-kv-prototype/Cargo.toml \
  --all-features --test geo_kv_integration
```

For the production-size comparison, set `GEO_KV_CSV_DIR` to an absolute path to a permitted
GeoLite City CSV extraction on Linux. The proof builds 16 KiB and 64 KiB artifacts, verifies
both backends against the CSV oracle, and reports process peak RSS, latency and backend reads.
The tool defaults to 16 KiB. In the local comparison, these objects fit the repeated-request
working set on both backends; 64 KiB used fewer reads on the first pass. The first pass starts
with an empty object cache; the second repeats its sampled addresses.
Response-body byte counts include backend serialization. Results describe this local workload
and build, not production SLOs, hosted IAM, or durability.

## Select a provider in Rust

The public selection API lives in `edgezero_adapter_axum::geo` with the `axum` feature.
The built-in CloudFront implementation needs the default-off `geo-cloudfront` feature:

```toml
[dependencies]
edgezero-adapter-axum = { version = "<your-edgezero-version>", default-features = false, features = ["geo-cloudfront"] }
```

Use the same pinned EdgeZero release as your application. This feature enables `axum`, not
AWS stores or an AWS SDK. A CloudFront-only application needs no AWS credentials, config/data
roots, or declared stores. Existing declared stores keep their own startup requirements.

### Off

Without a manifest table or settings, every options constructor resolves to `Off`, including
`from_env` and `from_vars`. An explicit `Off` here overrides both.

```rust
use edgezero_adapter_axum::dev_server::AxumRunOptions;
use edgezero_adapter_axum::geo::{NativeGeoCapability, NativeGeoSelection};
let options = AxumRunOptions::new("127.0.0.1:8787".parse()?)?
    .with_geo(NativeGeoSelection::Off);
assert_eq!(options.geo_capability()?, NativeGeoCapability::Off);
```

### CloudFront

First deploy and verify the [protected origin](#protect-the-cloudfront-origin). Selecting the
policy below declares that those infrastructure controls are enforced. It does not configure
or inspect AWS.

```rust
use edgezero_adapter_axum::dev_server::{AxumRunOptions, run_app_with_options_and_initializer};
use edgezero_adapter_axum::geo::{NativeGeoSelection, ProtectedCloudFrontAlb};
use edgezero_core::app::Hooks;

fn run<A: Hooks>() -> anyhow::Result<()> {
    let policy = ProtectedCloudFrontAlb::new(
        ["10.42.1.0/24", "10.42.2.0/24"], "x-origin-verify-randomsuffix",
    )?;
    let options = AxumRunOptions::new("0.0.0.0:8787".parse()?)?
        .with_geo(NativeGeoSelection::CloudFront { policy });
    let capability = options.geo_capability()?;
    run_app_with_options_and_initializer::<A, _, _>(
        options, std::future::pending::<()>(), move |_app, _stores| {
            Box::pin(async move {
                let _configured_capability = capability;
                // Validate application requirements here, without inferring
                // that every request will have geographic metadata.
                Ok(())
            })
        },
    )
}
```

The constructor accepts literal IPv4/IPv6 addresses or CIDRs, not DNS names or provider aliases.
The list must be nonempty, with at most 256 supplied entries and 16,384 input bytes including
separators. Duplicates count before normalization. Whole-address-family coverage, including
unions and unrestricted mapped-IPv4 ranges, is rejected. IPv4-mapped IPv6 peers match their
IPv4 equivalents. Use the narrowest actual ALB peer ranges and enforce their ownership through
security groups. A matching private address alone does not authenticate a distribution.

The dedicated credential-header name must be a valid ASCII HTTP token of at most 128 bytes.
After case normalization it must start with `x-`. These names are forbidden:

- Every `x-forwarded-*`, `x-amz-*`, `x-amzn-*`, and `x-edge-*` name.
- `x-real-ip`, `x-request-id`, and `x-correlation-id`.

The `x-` rule also excludes standard authorization, cookie, transport, and CloudFront geographic
headers. Do not include a credential value in this policy. EdgeZero never compares that value.
Policy debug output and configuration errors omit both the name and network literals.

Selecting `CloudFront` without compiling `geo-cloudfront` is a startup error, not `Off`.
The selector remains available so a missing implementation cannot silently disable a required
configuration. Invalid selections fail before runner resources, deferred store setup, the
application initializer, and listener binding.

### Application-supplied provider

Supply a local implementation of `edgezero_core::geo::GeoProvider`. It works with only `axum`
enabled, without the built-in `geo-cloudfront` implementation. This composition-only example
always returns missing metadata; replace `ExampleProvider` with your own bounded implementation:

```rust
use std::sync::Arc;
use edgezero_adapter_axum::dev_server::AxumRunOptions;
use edgezero_adapter_axum::geo::{NativeGeoSelection, ProtectedCloudFrontAlb};
use edgezero_core::geo::{GeoInput, GeoProvider, GeoProviderId, GeoResolution};

struct ExampleProvider;
impl GeoProvider for ExampleProvider {
    fn resolve(&self, _input: &GeoInput) -> GeoResolution {
        GeoResolution::MissingMetadata
    }
}
let policy = ProtectedCloudFrontAlb::new(
    ["10.42.1.0/24"], "x-origin-verify-randomsuffix",
)?;
let options = AxumRunOptions::new("127.0.0.1:8787".parse()?)?
    .with_geo(NativeGeoSelection::Supplied {
        policy,
        id: GeoProviderId::new("example.local")?,
        provider: Arc::new(ExampleProvider),
    });
let _capability = options.geo_capability()?;
```

Provider IDs are public diagnostic labels, never secrets. They match
`[a-z][a-z0-9._-]{0,63}`. Built-in IDs `cloudfront`, `cloudflare`, `fastly`, and `kv` are
reserved. Use an application-specific label for a supplied provider, not a built-in ID.

`GeoProvider::resolve(&self, input: &GeoInput) -> GeoResolution` is synchronous, bounded local
computation. The input has only a country slot of at most two bytes and a subdivision slot of
at most three bytes. Each slot is absent, bounded, or marked invalid. Preserve invalid markers;
do not turn them into missing data. Results use validated `CountryCode`, `SubdivisionCode`,
and `GeoLocation` types or bounded `GeoError` categories.

Do not perform blocking I/O, remote requests, filesystem access, or background preparation.
The portable trait has no `Send`/`Sync` supertraits; native ownership adds these bounds to the
supplied object. Application Rust is trusted code, not a sandbox. In v1 the supplied provider
uses the same protected CloudFront/ALB source contract, not an alternative raw-header source.
Report a recoverable execution failure with `GeoResolution::Error(GeoError::ProviderFailure)`.
EdgeZero does not turn a panic into a Geo outcome. If the provider panics and unwinds, the
managed Axum runner closes that connection.

There is exactly one selection. A later `with_geo` call replaces the entire earlier selection;
it does not merge policies or create a fallback chain. Provider failures do not switch providers.

### Inspect startup capability

Capture capability from the final options, then pass those same options to the existing
initializer-based runner. No extra initializer argument or App registry is needed.

Capability is `NativeGeoCapability::Off` or `NativeGeoCapability::Selected { provider, source,
trust_basis }`. The CloudFront example above captures it in the initializer closure.

This embedding example waits indefinitely; supply your own stop future in a real host.
Explicit-options runners install no process-wide signal handlers. Capability inspection returns
`Result<NativeGeoCapability, NativeGeoConfigError>`. It confirms validated selection, not
per-request coverage, infrastructure protection, or readiness of a downstream policy.

## Read the immutable request outcome

Middleware and handlers read `RequestContext::geo()`. An outcome does not set an HTTP status
or grant access. Call `describe(ctx.geo())` with the following classifier. Its labels describe
data availability, not permission. Applications must separately recognize each subdivision,
preserving unknown values rather than treating them as known non-regulated jurisdictions:

```rust
use edgezero_core::geo::{GeoError, GeoOutcome, GeoStatus, GeoUnavailableReason};
fn describe(outcome: &GeoOutcome) -> &'static str {
    match outcome {
        GeoOutcome::NoSelection => "not configured",
        GeoOutcome::Selected { status, .. } => match status {
            GeoStatus::Unavailable(GeoUnavailableReason::UntrustedIngress) => "source not admitted",
            GeoStatus::Unavailable(GeoUnavailableReason::MissingMetadata) => "metadata missing",
            GeoStatus::Unavailable(GeoUnavailableReason::MissingReaderIp) => "no checked reader",
            GeoStatus::Unavailable(GeoUnavailableReason::NoMatch) => "no geographic coverage",
            GeoStatus::Unavailable(GeoUnavailableReason::UnsupportedGeography) => "unknown country code",
            GeoStatus::Unavailable(_) => "geography unavailable",
            GeoStatus::Error(GeoError::InvalidAssertion) => "assertion rejected",
            GeoStatus::Error(GeoError::ProviderFailure) => "provider failed",
            GeoStatus::Located { location, .. } if location.subdivision().is_none() => "country only",
            GeoStatus::Located { .. } => "country and estimated subdivision",
        },
    }
}
```

Every selected outcome retains the provider identity, even when source admission fails before
invocation. Located results also identify the source and trust basis: protected CloudFront
assertions through a declared ALB path, Fastly or Cloudflare platform metadata, or a KV lookup
using a checked direct peer or forwarded client. None attests to the reader's identity.

This diagram shows the protected CloudFront path, including application-supplied providers
using the same ingress policy:

```mermaid
flowchart TD
    Head[Validate and count the original head] --> Selection{Provider selected?}
    Selection -->|No| Off[Leave raw Geo headers untouched]
    Selection -->|Yes| Capture[Capture bounded input only for a matching socket peer]
    Capture --> Strip[Remove credential and both raw Geo fields]
    Strip --> Admission[Prepare head and admit ingress]
    Off --> Admission
    Admission -->|Refused or aborted| Stop[No provider invocation]
    Admission -->|Admitted| Resolve[Resolve captured input once, or report no input]
    Resolve --> Context[Store private outcome before middleware and handlers]
```

With Geo selected, the managed Axum runner removes every instance of both raw Geo fields before
the received-head preparer, admission callbacks, and middleware, even if the socket peer does
not match the protected policy. The original fields still count toward head limits. With Geo
`Off`, the headers are untouched and carry no trust. Read `ctx.geo()` for checked facts.

Ordinary trusted-proxy configuration, effective reader IP, forwarding headers, public
extensions, and caller-supplied `ConnectInfo` cannot admit protected CloudFront assertions.
Head preparation and admission run before Geo resolution. Header changes or extension insertion/removal by
application code cannot replace the managed outcome. Response finalization never resolves it again.

The unmanaged request converter, legacy dispatch, and unconfigured Spin applications expose
`NoSelection`. Fastly and Cloudflare managed dispatch select their own platform geography
automatically; absent platform geography yields `MissingMetadata`. Cloudflare reads it only with
[direct ingress](./adapters/cloudflare.md#client-info) declared and otherwise reports
`UntrustedIngress`. Unsupported well-formed countries such as `XK` currently yield
`MissingMetadata` on Fastly/Cloudflare platform geo, `UnsupportedGeography` on KV geo,
and `InvalidAssertion` on Axum CloudFront assertions. Applications that need a portable
unsupported-region policy must account for these provider-specific outcomes. Returning a context to an
ordinary request and constructing a new unmanaged context does not preserve its private Geo result.

For application-owned response headers, use middleware on `Ok(Response)` and install
`App::set_admitted_error_response_finalizer` for admitted dispatch errors. This optional
synchronous callback receives `&GeoOutcome` and `&mut Response` after the existing error
renderer, without resolving the provider again. EdgeZero preserves failure classification,
rendered status, and required protocol headers. The callback runs only for errors from
routing, extractors, middleware, and handlers. Errors an adapter raises after admission but
before routing (opening the request body, record-store requirement validation, and Axum
outbound transport initialization) bypass it even when Geo was already resolved, as do
detached and pre-admission errors.

## CloudFront assertion rules

CloudFront must generate both `CloudFront-Viewer-Country` and
`CloudFront-Viewer-Country-Region` through an explicit origin request policy. Generic viewer
header forwarding is not enough. Never install static custom geographic values or an edge
function that rewrites the generated geography.

| Received assertions from an admitted source                                 | Outcome                                                                      |
| --------------------------------------------------------------------------- | ---------------------------------------------------------------------------- |
| Neither present                                                             | `MissingMetadata`                                                            |
| Country only                                                                | `Located`, subdivision unknown                                               |
| `us` and `ca`                                                               | `Located` with `US` and `CA`                                                 |
| `US` and `01`                                                               | `Located` with syntax-checked numeric subdivision                            |
| `US` and `ZZ`                                                               | `Located` with a syntax-valid assertion, not verified subdivision membership |
| Subdivision without country                                                 | `InvalidAssertion`                                                           |
| Unsupported/reserved country, including `XX`, `ZZ`, `UK`, or `XK`           | `InvalidAssertion`, no aliases                                               |
| Duplicate field instances, even identical, or comma-joined values           | `InvalidAssertion`                                                           |
| Empty, whitespace, non-ASCII, malformed, or oversized value in either field | `InvalidAssertion` for the whole result                                      |

Country is exactly two ASCII letters, normalized to uppercase and checked against the pinned,
checked-in list of 249 officially assigned ISO 3166-1 alpha-2 codes. The source revision and
checksum live beside `edgezero-core/src/geo/country_codes.rs`; updates are reviewed code changes,
not runtime downloads. Subdivision is one to three ASCII letters/digits, normalized to uppercase,
without a country prefix or separator. There is no subdivision catalogue. No trimming, decoding,
truncation into validity, or guessed geography occurs. These rules apply to values exposed by
the HTTP parser; upstream parser-stripped whitespace cannot be detected retroactively.

## Subdivision level

`GeoLocation::subdivision()` is the first-level ISO 3166-2 subdivision where the provider
supplies one. CloudFront's `CloudFront-Viewer-Country-Region` and Cloudflare's `cf.regionCode`
are both first level. Fastly supplies the more specific subdivision in countries with several
levels: a visitor in Brighton and Hove is `GB` and `BNH` on Fastly, but `GB` and `ENG` (England)
on CloudFront and Cloudflare. Spain, France and Italy split the same way. Single-level
countries, such as US states, give the same code on every provider.

A policy keyed on a first-level code does not match Fastly results in multi-level countries.
EdgeZero has no subdivision catalogue to map one level to the other, so an application that
runs on Fastly and another provider must recognize both levels itself.

## Protect the CloudFront origin

Use AWS's [origin-secret ALB pattern](https://docs.aws.amazon.com/AmazonCloudFront/latest/DeveloperGuide/restrict-access-to-load-balancer.html).
All of these controls are required together:

1. Give the intended CloudFront distribution a dedicated high-entropy custom origin credential.
   Do not share it with unrelated distributions. Keep both header name and value out of request
   logs, responses, diagnostic exports, and test artifacts.
2. Require viewer HTTPS. Set the CloudFront origin protocol to HTTPS-only. For AWS's HTTPS ALB
   recipe, include `Host` in the origin request policy and configure the ALB certificate to match
   the routed hostname. Restrict served public hostnames; a viewer's arbitrary host is not an
   authorization decision.
3. Forward from the ALB listener to the application target group only when that credential
   matches an explicit non-wildcard value. The default action denies access. No alternate
   listener or rule may forward unchecked traffic to this target group.
4. Restrict the ALB security group to CloudFront origin-facing managed prefix lists for every
   enabled IP family. These ranges admit CloudFront infrastructure, not one distribution;
   they do not replace the credential gate.
5. Keep the Axum port private and reachable only from the intended ALB security group. Keep
   the ALB-to-Axum HTTP hop inside the isolated VPC. No public target, alternate proxy, listener,
   or network route may bypass the gate. This feature adds no native TLS server.

AWS documents that [custom origin headers replace viewer-supplied values](https://docs.aws.amazon.com/AmazonCloudFront/latest/DeveloperGuide/add-origin-custom-headers.html).
The ALB validates the credential. EdgeZero stores only its removal name, strips every occurrence
before application callbacks, and never receives the expected value as runtime configuration.
If your received-head preparer authenticates a forwarder, use a separate header for that
application credential. A correctly matched socket peer with an incorrectly configured ALB is still unsafe. EdgeZero
cannot inspect listener rules or security groups.

### Generated headers and missing subdivision

AWS documents [generated-header replacement after the viewer-request event](https://docs.aws.amazon.com/AmazonCloudFront/latest/DeveloperGuide/lambda-at-edge-function-restrictions.html#lambda-at-edge-restrictions-cloudfront-headers).
No Lambda@Edge function is required. The [header reference](https://docs.aws.amazon.com/AmazonCloudFront/latest/DeveloperGuide/adding-cloudfront-headers.html)
says subdivision is omitted for requests originating from the AWS network. Test spoofed viewer
subdivision in that case. Do not assume that omission of generated data safely removes a
viewer-supplied value.

### Disable shared caching

Apply CloudFront's managed [CachingDisabled policy](https://docs.aws.amazon.com/AmazonCloudFront/latest/DeveloperGuide/using-managed-cache-policies.html)
to these application routes, with minimum/default/maximum TTL zero. Set
[Error Caching Minimum TTL](https://docs.aws.amazon.com/AmazonCloudFront/latest/DeveloperGuide/custom-error-pages-expiration.html)
to zero for cacheable application-error statuses too; the default is ten seconds. Prevent any
other shared cache from reusing these responses. Forwarding geographic headers does not partition
cached responses by geography or permission. A custom Geo-aware cache-key recipe and automatic
response/cache-header mutation are outside this feature.

### Rotate the credential value

Keep the header name fixed during live rotation:

1. Generate a new high-entropy value through your secret-management process, without printing it.
2. Temporarily configure the ALB gate to accept old and new exact values.
3. Update the intended distribution's custom origin value and wait for deployment completion.
4. Verify intended traffic, denial of unrelated traffic, and application-side header removal.
5. Remove the old accepted value and verify it no longer passes the gate.

Renaming the credential header requires coordinated stop/reconfigure/restart so no in-flight
configuration leaves an unremoved credential field. V1 has no dual-name removal state.

## Acceptance boundaries

Local EdgeZero tests prove bounded parsing, selection failures, credential removal, real-socket
peer matching, one invocation, immutable outcomes, lifecycle preservation, and portable dependency
isolation. They do not prove AWS configuration or application permission policy.

Before production use, record separate evidence against the actual distribution, ALB, and target:

- Intended distribution traffic reaches the app. Direct ALB traffic and a different distribution
  without the credential cannot. A network denial is valid when prefix lists block connection.
- Direct target access, alternate listeners/proxies, and unintended security-group sources cannot
  bypass the credential gate.
- Forged viewer country/subdivision does not become accepted geography. Include the AWS-network
  missing-subdivision case.
- Credential replacement, validation, removal, and value rotation work without exposing name or
  value to application code, responses, or logs.
- Missing subdivision stays country-only and absent metadata stays missing, without fallback.
- Observe what country code CloudFront sends for a Kosovo viewer when possible. If it sends
  `XK`, the current ISO allowlist returns `InvalidAssertion`; record that as a deployment finding.
- Successful and cacheable error responses are not reused across requests by any shared cache.

A failed deployment check blocks production use of the declared policy. It does not justify
broader header trust or a fallback. Downstream policy-path tests remain another acceptance gate.
Trusted Server adoption, jurisdiction lists, consent interpretation, and Edge Cookie/identity
behavior are separate work; this feature does not relax their fail-closed requirements.

[AWS VPC origins](https://docs.aws.amazon.com/AmazonCloudFront/latest/DeveloperGuide/private-content-vpc-origins.html),
other adapters/sources, GeoIP databases, reader-IP inputs, remote providers, hot reload, and
subdivision catalogues are deferred. VPC origins are not a second supported trust mode here.
See [Axum diagnostics and trusted proxies](./axum-diagnostics.md) for ordinary forwarding policy,
which remains independent from Geo source admission.
