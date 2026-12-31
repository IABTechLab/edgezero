# Native AWS stores

Native Axum apps can opt into AWS providers per logical store ID. AppConfig Agent supplies
complete configuration documents, and Secrets Manager supplies complete secret values. Both
read at startup and keep immutable in-memory snapshots. Restart to adopt a new document,
secret, or version stage. The [DynamoDB KV provider](./dynamodb-kv) checks the selected table
at startup and then performs live KV operations. None of these providers apply to Fastly,
Cloudflare, or Spin builds.

## Build the providers you use

Generated native targets can opt into `aws-appconfig-agent`, `aws-secrets-manager`, or
`aws-dynamodb` independently. `aws-stores` enables AppConfig Agent and Secrets Manager only.
If you are upgrading an older scaffold, add the aliases to your Axum adapter package's
`Cargo.toml`, keeping any features it already declares:

```toml
[features]
aws-appconfig-agent = ["edgezero-adapter-axum/aws-appconfig-agent"]
aws-secrets-manager = ["edgezero-adapter-axum/aws-secrets-manager"]
aws-stores = ["aws-appconfig-agent", "aws-secrets-manager"]
aws-dynamodb = ["edgezero-adapter-axum/aws-dynamodb"]
```

Keep the aliases out of the package's default features unless you want the corresponding
providers in every native build. To select all three for this app's build and serve commands,
add this to `edgezero.toml`:

```toml
[adapters.axum.build]
features = ["aws-stores", "aws-dynamodb"]
```

All three providers are off by default. A binding cannot enable a provider that the binary
did not compile, even if the CLI was built with Axum support. Generated and built-in Axum
`build` and `serve` commands use `[adapters.axum.build].features`, and so does the generated
`Dockerfile`. If you override either command with a custom shell command, put `--features` in
the Cargo invocation yourself. The CLI warns when the selected custom command will not use the
manifest feature list.

## Validate and start

```sh
edgezero config validate --adapter axum --store-bindings /etc/my-app/native-stores.toml
EDGEZERO__STORE_BINDINGS_FILE=/etc/my-app/native-stores.toml edgezero serve --adapter axum
```

The bindings path must be absolute. The `config validate` command above checks the file
against the manifest only. It rejects `--app-config`, `--strict`, and `--no-env` in this mode.
It reads no deployment environment, runs no Cargo command, and reports provider availability
as unknown. It does not contact AWS or the Agent, load credentials, or prove access to data.

`run_generated_app` selects strict startup when the locator is present and keeps ordinary
local development when it is absent. A missing file, disabled provider, or preparation
failure stops startup. An empty or invalid locator never selects local mode. Older native
entrypoints using `run_app` or `run_app_with_preflight` reject the locator. See the
[Axum entrypoint migration](./adapters/axum#entrypoint).

Strict startup requires existing absolute config and data roots only for stores still using
local files. Set `EDGEZERO__ADAPTER__CONFIG_DIR` for local config and
`EDGEZERO__ADAPTER__DATA_DIR` for local KV. A missing or malformed local config snapshot fails
startup, and the data root must be writable. See [local config stores](./adapters/axum#config-store).

## Declare portable stores

Keep provider resources out of `edgezero.toml`. The application declares logical IDs and
defaults, not AWS resources:

```toml
[stores.config]
ids = ["application"]
default = "application"

[stores.secrets]
ids = ["runtime"]
default = "runtime"
```

A deployment selects providers in a separate native file. This example uses fictional
resource names and account `111122223333`:

```toml
version = 1

[config.application]
provider = "aws-appconfig-agent"
default_key = "settings"
endpoint = "http://127.0.0.1:2772"
access_token_env = "APPCONFIG_AGENT_TOKEN"

[config.application.documents.settings]
application = "checkout"
environment = "production"
profile = "checkout-envelope"

[secrets.runtime]
provider = "aws-secrets-manager"
region = "us-east-1"

[secrets.runtime.entries.signing_key]
secret_id = "arn:aws:secretsmanager:us-east-1:111122223333:secret:checkout-signing-AbCdEf"
version_stage = "AWSCURRENT"
```

The schema rejects unknown fields, unsupported provider tags, empty mappings, undeclared IDs,
and conflicting selectors. The names are case-sensitive. Every configured mapping is required
during preparation. A missing mapped document or secret fails startup. There is no fallback to
`.edgezero/` or an environment secret. An unmapped lookup returns a normal miss and never
triggers another AWS request. Runtime errors use closed, fixed categories; they do not retain
SDK/HTTP error chains or raw resource values in EdgeZero-owned diagnostics.

Strict startup and explicit bindings validation reject more than one implicit local
secret ID. They would otherwise share the same `EDGEZERO__SECRETS__` namespace. This does not
change development without a bindings locator or ordinary manifest validation.

Use at most one selector for each secret. Omitting both means `AWSCURRENT`. Set `version_stage`
for a named stage or `version_id` for a pinned version. Supply a complete secret ARN and an
explicit region. The file contains identifiers and environment variable names, never
credentials, tokens, or secret values. Protect it as deployment configuration nonetheless.

## Start the AppConfig Agent

EdgeZero talks to a local Agent HTTP endpoint. It does not start or supervise the Agent, poll
AWS AppConfig, or run AppConfig Data session-token logic. The Agent owns its AWS role, region,
AWS polling, and cache. At startup the application reuses successful reads of the same mapped
profile with the same authentication settings.

Run the Agent in the same network namespace as the application and configure it to bind to
`127.0.0.1`. The provider accepts only literal loopback IP endpoints, so endpoint hostnames do
not trigger DNS. It rejects redirects, proxy use, and non-identity content encoding. It sends
`Accept-Encoding: identity`. When the binding names a token variable, startup reads it once and
sends `Authorization: Bearer <token>`. A missing or empty configured token fails startup.
Configure the Agent's `ACCESS_TOKEN` to the same value. Never put the token in a URL or the
bindings file.

Choose an Agent release and pin its verified image digest in your deployment. The image in
EdgeZero's emulator suite is a test pin, not a production recommendation. Disable Agent disk
backup and preload for this setup. This does not make the Agent's in-memory cache fresh or
prove that AWS was reachable at application startup. A successful read proves only that the
Agent supplied acceptable bytes.

Do not expose the Agent endpoint to untrusted processes. If processes share its network
namespace, require token authentication. A token does not isolate the endpoint from a
compromised application process.

## Preserve complete values

An AppConfig mapping returns the profile's entire UTF-8 document. It does not select a JSON
field, parse or reserialize a document, unquote a JSON string, or resolve secret references.
A raw profile containing `hello` returns those exact characters. A profile containing a
serialized EdgeZero `BlobEnvelope` returns that serialization unchanged; core validates the
envelope when the app loads typed config.

For example, a free-form profile can contain one serialized envelope:

```json
{
  "version": 1,
  "generated_at": "2026-10-07T12:00:00Z",
  "sha256": "<computed digest>",
  "data": { "message": "hello", "api_token": "signing_key" }
}
```

The `api_token` field in this example is a secret reference name, not a token value. The
application's typed config must declare the appropriate `#[secret]` field and must explicitly
check required config and secret references during its startup initializer before readiness.
The provider does not know which values the application requires. It does not claim that
startup checks or application-specific validation have run merely because snapshots loaded.

Secrets Manager returns each configured value in full. `SecretString` is kept as its exact
UTF-8 bytes; the SDK's `SecretBinary` is already decoded bytes and is not base64-decoded a
second time. JSON secrets remain whole JSON byte values. Typed string references still need
UTF-8; byte-oriented consumers can retain binary values.

## Startup flow

```mermaid
flowchart TD
    Bindings[Capture explicit bindings and named token values] --> Validate[Validate every source and actual compiled providers]
    Validate --> Prepare[Load snapshots and check DynamoDB tables in one preparation session]
    Prepare --> Registries[Publish the complete registries]
    Registries --> Initialize[Run the application-owned startup initializer]
    Initialize --> Listen[Bind listener and report readiness]
    Listen --> Snapshots[Serve config and secrets from memory]
    Listen --> KV[Run live DynamoDB KV operations]
```

The generated entrypoint prepares provider snapshots but does not invent application-specific
startup checks. To require typed config and nested secrets before listening, replace its native
main with `run_production_app_with_initializer::<your_core::App, _>(...)`. The callback receives
`&mut App` and `&PreparedStores`; use core `AppConfig::<YourConfig>::from_binding` with the selected
config binding, secret registry, extraction limits and app clock. Insert validated state with
`app.insert_state(...)`. The callback may borrow both arguments and need not be `Send`. The
framework waits for it before binding. The generated-consumer integration test exercises this
public callback, a complete envelope and nested secret resolution against loopback fixtures.

## Limits and lifecycle

The environment-selected file and structural CLI check use fixed limits of 256 KiB of TOML
and 128 explicit IDs total across config, secrets, and KV. The file cannot change these caps.
In code, set `AxumRunOptions::with_native_bindings_limits` before selecting a file with
`with_store_bindings_file`, or supply typed `NativeStoreBindings` with `with_store_bindings`.

Set `[limits.aws]` in the bindings file to override the shared preparation defaults:

| Field                       | Default   | Scope                                             |
| --------------------------- | --------- | ------------------------------------------------- |
| `max_remote_values`         | 1,024     | Mappings, including aliases and DynamoDB bindings |
| `max_config_document_bytes` | 1,048,576 | Bytes per AppConfig document                      |
| `max_secret_value_bytes`    | 65,536    | Bytes per Secrets Manager value                   |
| `max_snapshot_bytes`        | 8,388,608 | Unique retained config and secret payload bytes   |
| `preparation_timeout_ms`    | 30,000    | Whole AWS preparation session                     |
| `operation_timeout_ms`      | 5,000     | One preparation operation                         |
| `connect_timeout_ms`        | 1,000     | Connection budget                                 |
| `attempt_timeout_ms`        | 2,000     | Attempt budget                                    |

Use positive integers. Counts and byte limits must fit the target platform, and both per-value
byte caps must be at most `max_snapshot_bytes`. Timeouts must be ordered
`connect <= attempt <= operation <= preparation`. Startup rejects a deadline outside the native
clock's range. In code, `AxumRunOptions::with_aws_preparation_limits` selects an explicit policy; set it before
loading the file. It cannot be combined with the file's `[limits.aws]`. Omitted fields in the
file use the defaults; the policies never merge. Live [DynamoDB KV operations](./dynamodb-kv)
have their own limits.

The snapshot cap is per preparation session, not a process memory bound. It excludes local or
supplied stores, SDK response allocations, credential providers, TLS buffers, typed state,
and allocator overhead. Preparation is sequential. Dropping a timed-out future does not prove
that credential discovery, subprocesses, or socket work have stopped. A startup failure drops
the staged stores and stops before readiness. Use the process supervisor for restarts and backoff.

Config values are snapshots by mapped document. The snapshots do not promise a coordinated
revision across profiles or across config and secrets. If multiple documents must change
atomically, place them in one envelope or have application-owned release validation reject
mismatched revisions. Restart to adopt changes.

A running process retains loaded secrets until it exits. Remote deletion, rotation, or revoked
access does not erase those bytes. Restart to adopt the selected version or remove a secret.
`Bytes`/`Arc` ownership does not promise memory zeroization. Do not log values, ARNs, tokens,
credential sources, or response bodies.

### Dependency logging

EdgeZero redacts its own startup errors and diagnostics and adds no per-request store logs.
SDK `DEBUG` and `TRACE` events can expose secret ARNs, credential-source metadata and, when
`LOG_SENSITIVE_BODIES=true`, response details. DynamoDB request, response and model debug output
can expose keys and payload bytes even with sensitive-body logging off. The managed Axum logger
therefore caps the `aws_config`, `aws_runtime`, `aws_sdk*`, `aws_sigv4` and `aws_smithy*` log
targets at `INFO`, even when `EDGEZERO__LOGGING__LEVEL` is `debug` or `trace`. Other dependency
targets follow the configured level. The providers install no logger or filter of their own.
To see SDK `DEBUG` or `TRACE`, set `owns_logging = true` and install your own logger and
filters, after reviewing the process filters, sinks, and sensitive-body settings.

## Account-free integration tests

The required CI checks run deterministic tests, generated SDK loopback fixtures, and runner
unit tests without pulling images. The separate **Native AWS emulator contracts (advisory)**
job runs against independent local services. It reports failures separately and is not part of
`cargo test`. Run it locally with Docker, Node.js and the repository Rust toolchain after
fetching the locked Cargo dependencies:

```sh
node scripts/run_native_aws_integration.mjs
```

The Node runner starts digest-pinned DynamoDB Local, Moto and the actual AWS
AppConfig Agent in local development mode. It creates disposable resources,
builds one CLI-generated Axum application with all three providers, and removes
its containers, network and temporary files afterward. Missing Docker, service
startup failures and zero executed tests are errors, not skips. Fixture
administration uses a dependency-free Node.js helper against the published
loopback endpoints. No Python helper or npm installation is needed.

The suite checks exact binary/config/secret bytes, per-ID namespace isolation,
base-table Query continuation across the 1 MiB evaluation boundary, logically
expired rows that remain stored, TTL renewal/reset, startup rejection before
listening, typed initialization, and persistence/snapshot behavior across
application restarts. It waits until the real Agent independently serves updated
files before checking that the running app retains its old snapshot.

Image acquisition requires network access, but the suite does not require an AWS
account. Generated application children use cleared environments, empty AWS
profile files, dummy credentials, disabled metadata discovery and validated
literal-loopback endpoints. Published container ports bind only to `127.0.0.1`.
The Docker bridge is not a hard outbound-network sandbox. These tests do not
establish deployed IAM/KMS permissions, capacity, production consistency or AWS
TTL cleanup timing. Agent local development mode does not exercise AWS polling,
deployment validation or rollback.

Moto 5.2.2 has a verified limitation: manually moving `AWSCURRENT` updates its
labels but not its no-selector `GetSecretValue` result. The suite therefore tests
default-version adoption through normal `PutSecretValue`, and independently tests
explicit named-stage movement and pinned version IDs. It does not change the
provider to accommodate Moto or claim manual `AWSCURRENT` move parity. Test image
pins are recorded in the runner; they are not production deployment approval.

## Credentials and permissions

Secrets Manager and DynamoDB use the AWS SDK's supported credential chain. Prefer an attached
workload role in production and a named authenticated profile for development. Keep static
access keys out of bindings files and images. Credential-chain failures may appear as
`unavailable` rather than a distinct credentials error. An AppConfig-only app leaves AWS
credentials to the Agent.

The Secrets Manager and DynamoDB binding schemas have no endpoint field. The SDK still honors
its standard profile and environment endpoint settings, such as `AWS_ENDPOINT_URL`,
`AWS_ENDPOINT_URL_SECRETS_MANAGER`, and `AWS_ENDPOINT_URL_DYNAMODB`. Set
`AWS_IGNORE_CONFIGURED_ENDPOINT_URLS=true` to have the SDK ignore configured endpoint overrides.
This is independent of the AppConfig Agent's required loopback endpoint. Explicit
`AxumRunOptions` isolates EdgeZero hosting and bindings selection, not the AWS SDK's credential
or endpoint chain.

EdgeZero pins these clients as a compatible cohort: `aws-config` 1.15.0, the Secrets Manager SDK
1.134.0, the DynamoDB SDK 1.145.0, `aws-smithy-runtime-api` 1.23.1, and `aws-types` 1.8.0. The SDK
clients use behavior version `v2026_12_14`: retries follow Retry Behavior 2.1 (50 ms base backoff
for non-throttling errors, and HTTP 5xx no longer poisons the connection), and each request has a
default read timeout, 5 minutes for these services, from dispatch until response headers arrive.
Credentials are cached with static stability. When a refresh fails with a recoverable error, such as
a timeout or an unreachable credential endpoint, the client keeps signing with the last credentials
it resolved, past their expiry, and retries the refresh with backoff. This covers only expiring
credentials from IMDS, the ECS container endpoint, web identity, SSO, `aws login` or STS
assume-role, including profile role chaining. Credentials from a direct `credential_process` or a
custom provider are used only until they expire, credentials without an expiry are not served after
a failed refresh, and a non-recoverable error fails the request at once. Static stability does not
make AWS accept expired credentials: once AWS rejects them, requests fail until a refresh succeeds.
Keep those pins compatible when resolving a consumer graph. Runtime API 1.23 deprecates every
earlier behavior version, so a warnings-denied consumer that names one must move with it.

Grant the Agent role only the AppConfig Data read actions it needs:

- `appconfig:StartConfigurationSession` for the selected application, environment, and profile.
- `appconfig:GetLatestConfiguration` for that configuration session/resource scope.

Grant the application role `secretsmanager:GetSecretValue` for the explicitly mapped secret
ARNs, and `kms:Decrypt` only when a selected customer-managed key requires it. Runtime roles
do not need resource creation, AppConfig deployment, secret mutation, staging-label changes,
or rotation-Lambda management. Review the exact IAM resource scoping for the deployed AWS
service and account before deployment. This guide is not an IAM acceptance result.

AWS charges and service quotas depend on the selected AWS resources, Agent polling, region, and
traffic. Estimate them from the deployment configuration. Keep a named operator responsible
for stopping the Agent and removing disposable AppConfig/Secrets Manager resources after
experiments; the runtime and CLI do not clean them up.

## Push remains local

Use your app's typed CLI to write local config snapshot files. The bundled `edgezero` binary
cannot push typed app config. For an app named `my-app`, include the bindings file to check that
the selected config ID is local:

```sh
my-app-cli config push --adapter axum --store-bindings /etc/my-app/native-stores.toml
```

The guard rejects an AWS binding for the chosen config ID before reading back, diffing,
prompting, or writing. Push does not consult the runtime locator. With or without the guard,
push does not publish to AppConfig. EdgeZero has no AWS publication, provisioning, secret
mutation, or cleanup command for these stores.
