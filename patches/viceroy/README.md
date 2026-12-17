# Viceroy 0.23.0 Local Runtime Repairs

This patch is part of PR #275. It repairs the local runtime, not the Fastly SDK or hosted
service. Applying it does not change the repository's SDK or runtime version pins. Do not replace
an installed Viceroy silently or describe a patched executable as unmodified 0.23.0 evidence.

Base: official Fastly Viceroy commit `cc939fe9313e5462bbacba73ed4130c0a0e380ab`, tag `v0.23.0`.
The upstream Cargo.lock SHA-256 is
`b21765b918ab7884ec04ba7aa84789abf4803e7195685c63159d99c2b4264abb`.
The readiness and timeout-readback repairs were first written against tag `v0.21.0`
(`a69d982d1d95e13c0fc9f92683b9118639bb4b04`) and the conditional KV insert repair against
`v0.22.0` (`cbc9c97813769f44a7e12fff7745fbb33287adcf`). On `v0.23.0` the timeout-readback and
conditional-insert repairs apply unchanged apart from line offsets. Upstream commit `964ac42`
("Implement `http_body::Body` for our Body type") rewrote `src/body.rs` between the two tags and
fixed most of the readiness defect, so the body repair was rebased down to the part that remains.
Upstream source is licensed under Apache-2.0 WITH LLVM-exception; its license files remain
authoritative. The patch repairs body readiness, dynamic-backend timeout readback and conditional
KV inserts, with co-located regression tests. All three repairs are local-runtime evidence, not
hosted qualification.

## Repair

Stock 0.23.0 already keeps readiness errors and skips empty frames. `Body::await_ready` puts a
source error back as a body that yields that same owned error, so the next read reports it, and
`poll_data` skips empty frames, so readiness no longer reports an empty frame as ready. The skip
itself is the remaining defect: `poll_data` polls the same live source again immediately after an
empty frame, without returning. A source that keeps yielding empty frames, or gzip input that
decodes to no output yet, holds a single readiness poll for as long as it stays ready, and
selection deadlines, the between-bytes timer and sibling exchanges cannot run meanwhile. The
repair still skips an empty frame from a finished source. After an empty frame from a live
source it wakes the task and returns `Pending` through the existing between-bytes timeout check,
so timers and siblings progress before the next poll.

Eleven readiness tests cover one-byte/16 KiB buffers and retained remainder, fresh readiness
after exhaustion, empty frames before data/pending/EOF, repeated error observation with original
error identity, append, cancellation, ready siblings, empty plain and compressed sources against
a selection timer, decoder errors and between-byte timeout. Where readiness reports data, an
error or EOF, they assert the first read poll is ready without another source poll. The
identity test feeds a typed `IoError` straight into the body, because `Body::http_body` wraps
source errors in `HyperError`. The two timer tests fail on stock 0.23.0; the other nine also
pass there and guard the upstream fix. Each timer test panics once its source is polled 1,024
times in one readiness poll, before its timer check runs, so a broken implementation cannot
hang it.

The timeout-readback repair retains the SDK's dynamic connect-timeout setting and implements
the existing connect, first-byte and between-bytes getters in both guest ABIs; stock 0.23.0
still reports all three as unavailable or unsupported. Distinct values remain distinct; absent
settings remain unavailable and overflow is rejected. This permits an actual SDK setter/getter
control rather than inferring registered settings from EdgeZero's helpers. It does **not** add
connect-timeout enforcement to Viceroy's network stack, change backend policy, or establish
hosted connect behavior.

Unmodified `ObjectStores::insert` in `src/object_store.rs` is a non-atomic conditional insert:
it reads the existing entry through `lookup` and stores the new value under a separate write
lock, so two concurrent `Add` or if-generation-match inserts can both pass the precondition and
both write. The repair checks the TTL-aware existing entry, the precondition and the write under
one write lock. Its test races two writers 1,000 times per mode and requires exactly one winner;
EdgeZero's native record race in the Fastly record contract relies on that guarantee.

Under the same lock, the repair also fails an if-generation-match insert when the key has no live
entry. Unmodified Viceroy, 0.23.0 included, compares generations only when a live value exists,
so a generation read before a delete or expiry recreates the key. A generation names one stored
version, so with nothing stored it cannot match. Its test covers never-written, deleted and
expired keys and a live item's own generation; the Fastly record contract's stale CAS after
deletion relies on it.
Fastly's documentation does not state hosted behavior for an absent key, so this is
local-runtime evidence only.

## Apply and Build

Run from the EdgeZero checkout with Rust 1.100.1. Choose a new temporary source directory;
the commands never modify the installed executable or the EdgeZero dependency graph. Fetching
the official source/dependencies needs network access; builds/tests afterward are offline/locked.
Viceroy's build script compiles its component adapter for `wasm32-unknown-unknown`, so that
target is added for the selected toolchain first.

```sh
set -eu
EDGEZERO_ROOT=$(git rev-parse --show-toplevel)
: "${VICEROY_SOURCE:?choose a new absolute temporary directory}"
test ! -e "$VICEROY_SOURCE"
git clone --depth 1 --branch v0.23.0 https://github.com/fastly/Viceroy.git "$VICEROY_SOURCE"
base=$(git -C "$VICEROY_SOURCE" rev-parse --verify HEAD)
test "$base" = cc939fe9313e5462bbacba73ed4130c0a0e380ab
patch="$EDGEZERO_ROOT/patches/viceroy/0.23.0-body-readiness.patch"
git -C "$VICEROY_SOURCE" apply --check "$patch"
git -C "$VICEROY_SOURCE" apply "$patch"
export RUSTUP_TOOLCHAIN=1.100.1
export ASDF_RUST_VERSION=1.100.1
(cd "$VICEROY_SOURCE" && rustup target add wasm32-unknown-unknown)
export CARGO_TARGET_DIR="$VICEROY_SOURCE/target"
export CARGO_PROFILE_DEV_DEBUG=0
export CARGO_INCREMENTAL=0
cargo fetch --locked --manifest-path "$VICEROY_SOURCE/Cargo.toml"
cargo test --offline --locked --manifest-path "$VICEROY_SOURCE/Cargo.toml" -p viceroy-lib --lib
cargo build --offline --locked --manifest-path "$VICEROY_SOURCE/Cargo.toml" -p viceroy
```

Require all 158 library tests, including the eleven readiness tests, the timeout-readback
boundary test, the conditional-insert race and the absent-key generation test, with zero
failures. CI additionally checks that the named readiness, timeout and conditional-insert guards
actually executed; an empty selection cannot pass. Its named readiness guards include the
plain and compressed-source timer tests, which fail against stock 0.23.0's `poll_data`, so a run
without the body repair cannot pass. These counts are not hosted cases.
The development profile has no debug symbols/incremental state; record actual compiler,
profile, source, lockfile, patch and binary hashes rather than inferring identity from version text.

## Guest-Level Control

Run the opt-in full SDK readiness/timing diagnostic with an explicit runtime override and a new
empty evidence directory:

```sh
unset CARGO_TARGET_DIR
VICEROY_BIN="$VICEROY_SOURCE/target/debug/viceroy" scripts/test_integration.sh --adapter fastly --suite outbound-readiness --output NEW_EVIDENCE_DIRECTORY
```

The fixture must still use its own target directory, as the existing launcher enforces. The
expanded suite requires 135 probes and 147 origin receipts, including three direct/selected
error comparisons. The recorded failed control is unmodified 0.21.0. Stock 0.22.0 kept the same
unrepaired readiness code; stock 0.23.0 keeps source errors but still polls a live source through
its empty frames without yielding. No 0.22.0 or 0.23.0 control run is recorded. The repaired
executable must preserve `UnexpectedEof` in both modes. Any HTTP-readiness primitive or
exchange-timing failure exits 1. Timer-only controls are separate observations: lateness
remains recorded, not waived. Even a passing
matrix exits 2: production-path integration, exact-version review, backend policy and hosted
evidence are still required. Do not turn either disposition into an overall gate pass.

The current-operation multiplexer checkpoint extends this same suite with eighteen raw mixed/
full-buffer probes and twelve actual Send/Batch client probes. The 135-probe baseline stays
separately validated. Actual-client probes require exact payloads, typed source errors and
request-correlated origin receipts; preflight failures do not count as exercised receive paths.
CI selects the separate `outbound-client-progress` suite and requires exactly exit 2 and two
inventories, exactly one of each, both passing with `qualification: false`:
`fastly-client-progress-inventory` with twelve probes, twelve expected probes and eighteen origin
requests, and `fastly-p5-inventory` with twenty-three two-origin, pending-head, image-optimizer and
identity/gzip/passthrough parity probes, twenty-three expected probes and forty-three origin
requests. It also requires an explicit unverified/unqualified disposition and no failure records.
This functional gate does not run the full SDK timing matrix. The opt-in
`outbound-readiness` diagnostic above retains that complete matrix, its strict timing validators
and exit-1 failures unchanged; timing misses are not waived or relabeled as passes.

CI keeps its stock Viceroy installation, clones the exact upstream revision, checks lockfile
and patch hashes, and builds/tests the repair in a separate cached target directory. Fastly
runtime tests and the functional CI suite explicitly select that absolute executable through
`CARGO_TARGET_WASM32_WASIP1_RUNNER` and `VICEROY_BIN`. Neither PATH nor the installed runtime pin
is replaced. Adapter scheduling and callback ownership have separate acceptance tests; hosted
runtime promotion and resource qualification remain open. These local checks cannot establish
hosted interruption or cleanup bounds.

Keep the historical failed report and raw evidence unchanged. A separate repair record must
include exact upstream/patch/host-binary/guest-binary identities, commands, counts and outcomes.
Neither unit tests nor this local control approve backend bound B, optimizer horizon H(K),
production dispatch changes, capability promotion, candidate freeze or hosted qualification.

The [local repair record](../../docs/audits/evidence/2026-10-23-viceroy-readiness-repair.json)
retains both stock and repaired probe events with distinct host executable hashes. All 135
Viceroy library tests passed for that earlier body-only repair. The timeout-readback addition is
recorded separately; the earlier report and its binary identities are not rewritten.
The [timeout-readback record](../../docs/audits/evidence/2026-11-02-viceroy-timeout-readback.json)
names the combined patch and actual SDK control, and discloses the prior failed control's missing
binary identity rather than treating it as frozen evidence.
The local repair record's strict upstream clippy run under Rust 1.98.1 reported the same
diagnostics on the untouched v0.21.0 base and the body-only repair (7 library / 25 test errors).
No clippy baseline is recorded for v0.22.0, v0.23.0 or the later repairs. This patch does not
suppress or refactor unrelated upstream warnings. EdgeZero's own strict clippy is separate.
