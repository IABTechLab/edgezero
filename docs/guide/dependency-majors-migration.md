# Dependency Majors Migration

EdgeZero moved several dependencies across major versions at once. An
application generated before that change keeps its own pins, and those
pins have to move together with EdgeZero's — the adapters hand
provider-owned types (`fastly::Request`, `spin_sdk::http::Request`)
straight through, and typed config derives `validator::Validate`.

A crate resolved at two majors produces two unrelated types with the
same name, so the mismatch surfaces as a trait or type error pointing
at your own code:

```
error[E0277]: the trait bound `MyAppConfig: validator::traits::Validate`
is not satisfied
```

Nothing in that message names the real cause, which is why this page
exists.

## What to change

Update these in your application's workspace `Cargo.toml` at the same
time as the EdgeZero dependency:

| Crate        | Old    | New                     | Applies to                  |
| ------------ | ------ | ----------------------- | --------------------------- |
| `fastly`     | `0.12` | `=0.13.3`               | Fastly adapter              |
| `log-fastly` | `0.12` | `=0.13.3`               | Fastly adapter              |
| `spin-sdk`   | `6`    | `=8.0.0` from crates.io | Spin adapter                |
| `validator`  | `0.20` | `0.21`                  | Any typed app config        |
| `rusqlite`   | `0.32` | `0.44`                  | Only if you use it directly |

Keep the audited SDK requirements exact, including
`worker = { version = "=0.10.0", default-features = false, features = ["http"] }`
for Cloudflare applications. Spin applications that name the SDK directly must use
`spin-sdk = "=8.0.0"` from crates.io, not the superseded Git fork.
The [Spin dependency audit](https://github.com/IABTechLab/edgezero/blob/main/docs/audits/2026-10-27-spin-sdk-eager-progress.md) records that source
and the upstream contribution. Migrate SDK spawn calls to `wasip3::spawn_local`; no compatibility
alias or second executor is provided. Exact normal dependencies intentionally constrain
downstream resolution to the source whose error taxonomy and memory charges were audited.
Applications must coordinate SDK/decoder updates with that audit, including security updates;
do not loosen pins merely to resolve a conflicting application dependency. Then refresh the lockfile:

```bash
cargo update
cargo test --workspace --all-targets
```

Cloudflare applications must also install the matching builder,
`cargo install worker-build --version 0.10.0 --locked`, because worker-build 0.9
rejects `worker` 0.10. The new builder no longer bundles its output: `build/index.js`
imports `build/index_bg.js` and any `build/snippets/`, and `build/worker/shim.mjs`
stays as an alias for it. Wrangler bundles that graph by default, but a `--no-bundle`
deployment or a hand-written Miniflare or workerd module list must include the extra
modules. A Wasm abort, such as a panic, now fails every request in flight on its
isolate, and the builder enables Wasm SIMD128 by default. The changelog has the
details.

## Runtime requirement: Spin 4.1

`spin-sdk` 8 uses WASI HTTP 0.3.2, which Spin 4.0.x does not
provide. This one does not fail at build time — the component compiles,
its tests can pass under `wasmtime`, and only `spin up` reports a linker mismatch.
For example, the earlier SDK 7 migration produced this historical diagnostic:

```
Error: component imports instance `wasi:http/types@0.3.0`, but a
matching implementation was not found in the linker
```

Install Spin 4.1 or newer ([install](https://spinframework.dev/install))
before upgrading the SDK. `cargo check` cannot detect this.

## Toolchain

The workspace builds on Rust 1.100.1. If your application pins a
toolchain in `.tool-versions`, move it up with the dependencies; the
`edition = "2024"` crates in EdgeZero need 1.85 or newer regardless.

A scaffolded app's `.tool-versions` also pins the provider CLIs, and
those moved too:

| Tool      | Old         | New         | Applies to                  |
| --------- | ----------- | ----------- | --------------------------- |
| `rust`    | 1.95.0      | **1.100.1** | every app                   |
| `fastly`  | 15.1.0      | **17.3.0**  | Fastly adapter              |
| `viceroy` | 0.17.0      | **0.23.0**  | Fastly local testing        |
| `spin`    | Unspecified | **4.3.1**   | Spin adapter                |
| `nodejs`  | 24.12.0     | **26.15.0** | Cloudflare (wrangler), docs |

The deploy action's `install-fastly.sh` checks its bundled `versions.json` against
the action repository's `.tool-versions`, not the application's file. An application
that leaves its own Fastly pin behind is not rejected by that check. Update application
CLI pins and the selected deploy-action release explicitly; do not rely on the action's
internal consistency check to validate an application's toolchain.

## Adapter crate dependencies

Rust 1.100's Cargo warns about dependencies that a build never uses. A
Fastly, Cloudflare or Spin adapter crate generated earlier lists
`<app>-core` and its EdgeZero adapter under `[dependencies]`, but only
its `wasm32` build uses them, so every host build prints warnings. New
scaffolds declare those dependencies for `wasm32` only. A Fastly
adapter crate generated earlier looks like this:

```toml
[dependencies]
my-app-core = { path = "../my-app-core" }
edgezero-adapter-fastly = { workspace = true }
log = { workspace = true }

[target.'cfg(target_arch = "wasm32")'.dependencies]
edgezero-adapter-fastly = { workspace = true, features = ["fastly"] }
edgezero-core = { workspace = true }
fastly = { workspace = true }
once_cell = { workspace = true }
```

After the move it looks like this:

```toml
[target.'cfg(target_arch = "wasm32")'.dependencies]
my-app-core = { path = "../my-app-core" }
edgezero-adapter-fastly = { workspace = true, features = ["fastly"] }
edgezero-core = { workspace = true }
fastly = { workspace = true }
```

Cloudflare and Spin adapter crates move the same way, and Spin's
`anyhow` moves too. Delete `log` and `once_cell` only if your own code
doesn't use them. Once nothing inherits `once_cell`, remove it from
`[workspace.dependencies]` as well.

## Verifying

The mismatch this page describes is a compile error, so a clean build
is the check:

```bash
cargo build --workspace
cargo test --workspace --all-targets
```

For the Spin runtime requirement, build is not enough — run the app:

```bash
spin --version          # expect 4.1.0 or newer
spin up --from crates/<your-app>-adapter-spin
```
