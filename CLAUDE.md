# CLAUDE.md — EdgeZero

## Project Overview

EdgeZero is a portable HTTP workload toolkit in Rust. Write once, deploy to
Fastly Compute, Cloudflare Workers, Fermyon Spin, or native Axum servers. The
codebase has a ten-crate production Cargo workspace and an isolated test
runner under `crates/`, an example app under `examples/app-demo/`, a VitePress
documentation site under `docs/`, and CI workflows under `.github/workflows/`.

## Workspace Layout

```
crates/
  edgezero-core/              # Core: routing, extractors, middleware, outbound HTTP, body, errors
  edgezero-macros/            # Proc macros: #[action], #[app]
  edgezero-adapter/           # Adapter registry and traits
  edgezero-adapter-fastly/    # Fastly Compute bridge (wasm32-wasip1)
  edgezero-adapter-cloudflare/# Cloudflare Workers bridge (wasm32-unknown-unknown)
  edgezero-adapter-spin/      # Fermyon Spin bridge (wasm32-wasip2)
  edgezero-adapter-axum/      # Axum/Tokio bridge (native, dev server)
  edgezero-cli/               # CLI lib + bin: new, build, deploy, serve, auth, provision, config (validate|push), demo
  edgezero-store-aws/         # Native AWS stores for Axum: AppConfig Agent, Secrets Manager, DynamoDB KV
  edgezero-store-celld/       # Native live KV for Axum through the EdgeZero store service on stock celld
  edgezero-test-harness/      # Standalone native integration-test runner (own workspace/lockfile)
examples/app-demo/            # Reference app with all 4 adapters (excluded from workspace)
docs/                         # VitePress documentation site (Node.js)
scripts/                      # Build/deploy/test helper scripts
```

## Toolchain & Versions

- **Rust**: 1.100.1 (from `.tool-versions`)
- **Node.js**: 26.15.0 (for docs site only)
- **Fastly CLI**: 17.3.0
- **Edition**: 2024
- **Resolver**: 2
- **License**: Apache-2.0

## Build & Test Commands

```sh
# Full workspace test (primary CI command)
cargo test --workspace --all-targets

# Core doctests (not included by --all-targets)
cargo test -p edgezero-core --doc

# Local iteration (works in noninteractive agent shells)
mise run test-crate edgezero-core
mise exec -- forge test -p edgezero-adapter-fastly --lib
mise exec -- forge build -p edgezero-cli

# Lint & format (must pass CI)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings

# Feature compilation check
cargo check --workspace --all-targets --features "fastly cloudflare spin"

# Spin wasm32 compilation check
cargo check -p edgezero-adapter-spin --target wasm32-wasip2 --features spin

# Run the demo server
mise run demo

# Docs site
cd docs && npm ci && npm run dev
```

Default to Forge for local Rust builds, checks, runs and tests. Use the mise
tasks or `mise exec -- forge <command>` so agents get the pinned compiler even
without shell activation. Keep the exact Cargo commands under CI Gates for
verification. Keep each worktree's target private; Forge shares dependencies.

### With mise

`mise install` installs every pinned tool; `mise run ci` runs the gates above in
order; `mise tasks ls` lists the rest. See `docs/guide/mise.md`.

## Compilation Targets

| Adapter    | Target                   | Notes                              |
| ---------- | ------------------------ | ---------------------------------- |
| Fastly     | `wasm32-wasip1`          | Requires Viceroy for local testing |
| Cloudflare | `wasm32-unknown-unknown` | Requires `wrangler` for dev/deploy |
| Spin       | `wasm32-wasip2`          | Requires `spin` CLI for dev/deploy |
| Axum       | Native (host triple)     | Standard Tokio runtime             |

## Coding Conventions

### Routing

Use matchit 0.8+ brace syntax for path parameters:

```rust
// CORRECT
"/resource/{id}"
"/static/{*rest}"

// WRONG — legacy colon syntax is not supported
"/resource/:id"
```

### Handlers

Use the `#[action]` macro for all new handlers:

```rust
use edgezero_core::{action, Json, Path, Query, ValidatedJson, Response, EdgeError};

#[action]
async fn my_handler(
    Json(body): Json<MyPayload>,
    Path(params): Path<MyParams>,
) -> Result<Response, EdgeError> {
    // handler body
}
```

- Import HTTP type aliases from `edgezero_core` (`Method`, `StatusCode`,
  `HeaderMap`, etc.) — never from the `http` crate directly.
- Extractors implement `FromRequest`. Use `ValidatedJson<T>` / `ValidatedPath<T>` /
  `ValidatedQuery<T>` for automatic `validator` crate integration.
- `RequestContext` can be destructured: `RequestContext(ctx): RequestContext`.

### Error Handling

- Use `EdgeError` with semantic constructors: `EdgeError::validation()`,
  `EdgeError::internal()`, etc.
- Map to provider-specific errors only at the adapter boundary.
- Prefer `Result<Response, EdgeError>` as handler return type.

### Middleware

Implement the `Middleware` trait. Chain via `Next::run()`:

```rust
struct MyMiddleware;
impl Middleware for MyMiddleware {
    async fn handle(&self, ctx: RequestContext, next: Next) -> Result<Response, EdgeError> {
        // before
        let response = next.run(ctx).await?;
        // after
        Ok(response)
    }
}
```

### Outbound HTTP

Handlers obtain `HttpClient` from `RequestContext::http_client()`, construct
`OutboundRequest` values, and consume `OutboundResponse` or per-slot
`OutboundSlotResult` outcomes. Keep provider transport logic in adapter-specific
`*OutboundClient` implementations and use the capability matrix for behavioral
differences.

### Logging

- Standard runners initialize managed logging before assembly unless `owns_logging` is true.
  Cloudflare and Spin manual setup requires `init_logger(level)`; Fastly additionally requires
  its endpoint and stdout policy. See the adapter guides for exact signatures.
- Use `simple_logger` for local/Axum builds.
- Use the `log` / `tracing` facade, not direct dependencies.

### Style Rules

- **WASM compatibility first**: keep production code in core and adapter crates
  free of runtime-specific dependencies. The native Axum adapter uses Tokio.
  Use `async-trait` without `Send` bounds and `web-time` instead of `std::time::Instant`.
- **Colocate tests** with implementation modules (`#[cfg(test)]` in the same file).
- **Async tests** use `#[tokio::test]`, with Tokio as a dev-dependency only (native-only where
  the crate's wasm tests can't run a Tokio runtime, as in Cloudflare on
  `wasm32-unknown-unknown`). Keep `futures::executor::block_on` where a test must prove no
  runtime is present, such as the Fastly contract tests, the shared store contract macros and
  core's `production_handlers` fixture test.
  Scaffold templates generated by `edgezero new` keep `block_on` so new projects don't need Tokio.
- **Minimal changes**: every change should impact as little code as possible.
  Avoid unnecessary refactoring, docstrings on untouched code, or premature abstractions.
- **JSON construction**: use `serde_json::json!` for ordinary JSON values and fixtures;
  serialize typed structs directly. Keep raw JSON for syntax or exact-byte tests,
  static-input APIs, and last-resort fallbacks that must avoid serialization.
- **Feature gates**: platform-specific code goes behind `fastly`, `cloudflare`,
  `spin`, or `axum` features. Core stays `default-features = false` for WASM targets.
- **No direct `http` crate imports** in application code — use `edgezero_core` re-exports.

## Adapter Pattern

Each adapter follows the same structure:

- `context.rs` — platform-specific request context
- `request.rs` — platform request → core request conversion
- `response.rs` — core response → platform response conversion
- `outbound.rs` — platform-specific outbound HTTP client
- `logger.rs` — platform-specific logging init
- `cli.rs` — adapter dispatch behind the `cli` feature: `build` / `deploy` / `serve` (legacy) plus `Adapter::execute` for `auth` (login/logout/status) and dedicated trait methods `provision` (Stage 6 — platform-resource creation) and `push_config_entries` (Stage 7 — `config push` writeback). Self-registers via `#[ctor]` into the `edgezero-adapter` registry.

Contract tests live in `tests/contract.rs` within each adapter crate.

## Manifest (`edgezero.toml`)

The manifest drives routing, env bindings, and per-adapter build/deploy config.
Key sections: `[app]`, `[[triggers.http]]`, `[environment]`, `[adapters]`.

## CI Gates

Every PR must pass:

1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`
3. `cargo test --workspace --all-targets`
4. `cargo test -p edgezero-core --doc`
5. `cargo check --workspace --all-targets --features "fastly cloudflare spin"`
6. `cargo check -p edgezero-adapter-spin --target wasm32-wasip2 --features spin`

The isolated integration harness has its own workspace and lockfile. Also run
`cargo test --offline --locked --manifest-path crates/edgezero-test-harness/Cargo.toml`.
The complete prescribed suite is `scripts/run_tests.sh`; it includes the
adapter feature matrices, excluded demo/generated projects and harness checks.
It requires `VICEROY_BIN` to name the repaired Viceroy built per
`patches/viceroy/README.md`; the pinned stock release cannot pass the Fastly suite.
Runtime/hosted qualification is separate; see `crates/edgezero-test-harness/SUITES.md`.

Docs CI additionally runs ESLint + Prettier on the `docs/` directory.

## Standard Workflow

1. **Read & plan**: think through the problem, read the codebase for relevant
   files, and present a plan as a checklist inline in the conversation.
2. **Get approval first**: show the full plan and get approval before commencing
   any coding work.
3. **Implement incrementally**: work through the checklist items. Make every
   task and code change as simple as possible — every change should impact as
   little code as possible.
4. **Test after every change**: run `mise run test-crate <crate>` or
   `mise run test:rust` after touching code.
5. **Explain as you go**: after completing each item, give a high-level
   explanation of what changes you made.
6. **If blocked**: explain what's blocking and why.

## Verification & Quality

- **Verify, don't assume**: after implementing a change, prove it works. Run
  tests, check `cargo clippy`, and compare behavior against `main` when relevant.
  Don't say "it works" without evidence.
- **Plan review**: for complex tasks, review your own plan as a staff engineer
  would before implementing. Ask: is this the simplest approach? Does it touch
  too many files? Are there edge cases?
- **Escape hatch**: if an implementation is going sideways after multiple
  iterations, step back and reconsider. Scrap the approach and implement the
  simpler solution rather than patching a flawed design.
- **Use subagents**: for tasks spanning multiple crates or requiring broad
  codebase exploration, use subagents to parallelize investigation and keep the
  main context clean.

## Subagents

Specialized agents live in `.claude/agents/`. Use them to distribute work:

| Agent             | Purpose                                                                   |
| ----------------- | ------------------------------------------------------------------------- |
| `code-simplifier` | Simplifies code after work is done — dead code, duplication, nesting      |
| `verify-app`      | End-to-end verification: tests, lint, WASM builds, dev server smoke test  |
| `build-validator` | Validates builds across all targets and feature combinations              |
| `code-architect`  | Architectural review — evaluates designs against project principles       |
| `pr-creator`      | Creates or updates GitHub PRs using the project template and CI gates     |
| `issue-creator`   | Creates GitHub issues with proper types (Task/Bug/Story/Epic) via GraphQL |
| `pr-reviewer`     | Staff-engineer PR review with inline GitHub comments (user approves)      |
| `repo-explorer`   | Read-only codebase mapping for unfamiliar areas and cross-crate flow      |

Invoke with "use subagents" in your prompt or reference a specific agent by name.

### Subagent Workflow (Required for Complex Tasks)

For tasks spanning multiple crates, adapters, or unclear failures, use this flow:

1. **Phase 1 — Parallel investigation (read-only)**:
   launch 2-4 subagents with non-overlapping scopes (tests, diff review, architecture checks).
   Each subagent must return concrete findings with file paths and line references.
2. **Phase 2 — Parallel solution proposals (no edits)**:
   launch at least 2 subagents to propose minimal fix strategies based on Phase 1 findings.
   Compare tradeoffs (scope, risk, CI impact) before coding.
3. **Phase 3 — Single-path implementation**:
   pick one plan (smallest safe change) and implement centrally.
   Do not let multiple subagents edit overlapping files at the same time.
4. **Phase 4 — Verification handoff**:
   run `verify-app` or `build-validator` for broad changes, then summarize pass/fail by step.
5. **Phase 5 — Decision log**:
   report which subagents were used, what each found, and why the chosen plan was selected.

Default trigger:

- If work touches 2+ crates or includes both runtime behavior and build/tooling changes, use this workflow.

### Subagent Selection Matrix

| Situation                  | Use first         | Optional follow-up                  | Expected output                    |
| -------------------------- | ----------------- | ----------------------------------- | ---------------------------------- |
| Unfamiliar code area       | `repo-explorer`   | `code-architect`                    | File map and risk hotspots         |
| Multi-crate feature change | `repo-explorer`   | `code-architect`, `build-validator` | Change plan and validation scope   |
| CI/build failures          | `build-validator` | `repo-explorer`                     | Failing combos and fault area      |
| Design/API proposal        | `code-architect`  | `repo-explorer`                     | Architecture concerns and options  |
| Cleanup/refactor pass      | `code-simplifier` | `build-validator`                   | Simplification summary and checks  |
| Pre-PR readiness           | `build-validator` | `verify-app`, `pr-creator`          | Pass/fail report and PR draft      |
| PR review                  | `pr-reviewer`     | `code-architect`, `repo-explorer`   | Inline GitHub review with findings |

Use at least 2 subagents when:

- The task touches 2+ crates.
- The change affects both runtime behavior and CI/build tooling.

## Slash Commands

Custom commands live in `.claude/commands/`:

| Command           | Purpose                                            |
| ----------------- | -------------------------------------------------- |
| `/check-ci`       | Run all 6 CI gate checks locally                   |
| `/test-all`       | Run full workspace test suite                      |
| `/test-crate`     | Run tests for a specific crate                     |
| `/review-changes` | Staff-engineer-level review of uncommitted changes |
| `/verify`         | Prove current changes work vs main                 |

## Available MCPs

- **Context7 MCP**: use for up-to-date library docs and coding examples.

## Key Files Reference

| Purpose            | Path                                    |
| ------------------ | --------------------------------------- |
| Workspace manifest | `Cargo.toml`                            |
| Core crate entry   | `crates/edgezero-core/src/lib.rs`       |
| Router             | `crates/edgezero-core/src/router.rs`    |
| Extractors         | `crates/edgezero-core/src/extractor.rs` |
| Action macro       | `crates/edgezero-macros/src/action.rs`  |
| CLI entry          | `crates/edgezero-cli/src/main.rs`       |
| Demo app           | `examples/app-demo/`                    |
| Demo manifest      | `examples/app-demo/edgezero.toml`       |
| CI tests           | `.github/workflows/test.yml`            |
| CI format/lint     | `.github/workflows/format.yml`          |
| Docs site          | `docs/`                                 |
| Test script        | `scripts/run_tests.sh`                  |

## Dependencies Philosophy

- Workspace-level dependency management via `[workspace.dependencies]` in root `Cargo.toml`.
- Minimal, carefully curated for WASM compatibility.
- `Cargo.lock` is committed for reproducible builds.
- Key crates: `matchit` (routing), `tower` (middleware), `async-trait`,
  `async-compression`, `serde`/`serde_json`, `validator`, `clap` (CLI),
  `handlebars` (templates).

## What NOT to Do

- Don't use legacy `:id` route syntax — always use `{id}`.
- Don't import from `http` crate directly — use `edgezero_core` re-exports.
- Don't add Tokio as a production dependency to core or adapter crates other than Axum.
- Don't write tests that require a network connection or platform credentials.
- Don't make large, sweeping refactors — keep changes minimal and focused.
- Don't commit without running `cargo test` first.
- Don't skip `cargo fmt` and `cargo clippy` — CI will reject the PR.
- Don't include `Co-Authored-By` trailers, "Generated with" footers, or any AI bylines in commits or PR bodies.
