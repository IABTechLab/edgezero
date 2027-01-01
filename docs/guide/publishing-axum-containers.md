# Publishing Axum containers

Application owners publish application images. EdgeZero does not need a public
application image. This guide adds publishing preparation to the
[Axum packaging recipe](./adapters/axum.md#container-packaging). It does not certify
production readiness, storage recovery or graceful shutdown.

## Build once, test the published bytes

The repository's `.github/workflows/axum-container.yml` prepares one generated
application and one application lockfile. Separate ephemeral Ubuntu amd64 and
arm64 runners build native GNU images. Neither uses QEMU as acceptance evidence.
Framework CI validates packaging and artifact integrity, and retains vulnerability
reports without treating the fixture as an approved application release. The
application-owned publisher separately enforces its strict vulnerability policy.

```mermaid
flowchart TD
    A[One prepared context and lockfile] --> B[Native amd64 build and app checks]
    A --> C[Native arm64 build and app checks]
    B --> D[Scan and retain single-platform OCI bytes]
    C --> E[Scan and retain single-platform OCI bytes]
    D --> F[Same-run immutable artifact selection and verification]
    E --> F
    F --> G[Credential-free localhost import and index check]
    F --> H[Application-owned protected publisher]
    H --> I[Copy unchanged children and create runtime index]
    I --> J[Authenticate and verify each digest]
```

The exporter disables automatic BuildKit attestation descriptors. The retained
archive has one runnable OCI child, its original config and layers. The handoff
uses a digest-pinned localhost registry and Skopeo's `--preserve-digests`. It checks
raw registry manifest bytes and Docker's pulled reference, filesystem identities
and runtime config. Docker's classic and containerd image stores report different
kinds of `.Id`; that field alone is not the config identity check.

The final runtime index contains exactly the accepted amd64 and arm64 children.
Labels are set before testing. Publication never rebuilds, edits a child manifest
or silently converts its media type. A registry/tool that rewrites the manifest
must fail the gate. OCI attestations attach as separate referrers after publication.
They are not runnable children in the runtime index.

## Reproduce the framework preparation locally

Use a new output directory and a checkout you intend to test. These commands use
`SCAN_POLICY=report-only`, like framework packaging CI: they produce packaging
evidence and retain the scan reports, but they do not approve a release. Without
it, the helper defaults to the strict release policy, which checks the entire
prepared lockfile, including dependencies inherited from the framework.

```sh
npm ci --prefix scripts --ignore-scripts
./scripts/prepare_generated_axum_container.sh /tmp/axum-context
SCAN_POLICY=report-only ./scripts/test_axum_container_handoff.sh build \
  /tmp/axum-context/container-probe /tmp/axum-amd64 \
  linux/amd64 "$(git rev-parse HEAD)" local
```

The fixture stages framework sources under `vendor/edgezero`, preserves generated
member dependency features and excludes that nested framework workspace from the
application workspace. It seeds its test-only lockfile from the framework
lockfile and lets Cargo reconcile the fixture members. Before recording inputs,
`recordInputs` requires every derived registry package's name, version and source
tuple to exist in that seed, and rejects local packages outside the application
context. The input record marks `lock_mode: framework-seeded-derived-fixture`
and records `seed_lock_sha256` separately from the derived `lock_sha256`.
This is a derived fixture lockfile, not a claim that both lockfiles are identical.
Consumers still prepare their own lockfiles. This is explicit test preparation,
not a new scaffold dependency-selection option or consumer release recipe.

Context hashes sort relative paths by UTF-8 bytes, then hash each UTF-8 name, one
byte for the owner-executable bit (Git's `100755`, which Docker `COPY` keeps), and
the file payload. The name and payload each have an unsigned 64-bit big-endian
byte length before them. Preparation, fixture recording and the release record
share one file set: regular files only, with links and special files rejected.
Before building, the handoff rechecks the extracted context, excluding only the
root `fixture-inputs.json` receipt. Regenerate prepared inputs when updating the
hash encoding; receipts from a different encoding are not interchangeable.

The build helper uses the existing generated-app HTTP/TLS packaging smoke and the
no-store Compose check. An application-owned `APP_SMOKE_SCRIPT` can replace those
fixture checks in a credential-free build job. It receives `IMAGE_REF PLATFORM`.
It must execute that image, fail on unmet requirements and clean up its containers.
The publisher never executes this script or an application binary.

A successful bundle contains `image.tar`, `receipt.json`, `inputs.json`,
`scan.json`, `scanner.json`, `sbom.json`, `provenance.json` and
`rust-advisories.json`. Import verifies a transferred bundle without rebuilding or
running it. Use the same report-only policy for packaging evidence; strict import
is the release check:

```sh
SCAN_POLICY=report-only ./scripts/test_axum_container_handoff.sh import \
  /path/to/transferred-bundle /tmp/axum-import \
  linux/amd64 "$(git rev-parse HEAD)" local
```

`local` permits explicitly dirty local preparation. Trusted release runs require
clean inputs. Local receipts, archive hashes and declared revisions prove
consistency, not producer authenticity. Do not feed an arbitrary PR bundle to a
credentialed publisher merely because its receipt verifies.

## Application-owned GHCR recipe

`examples/container-publishing/release.yml` is an inactive, copyable recipe. It
runs only from `workflow_dispatch` on `refs/heads/main`. Copy it as
`.github/workflows/release.yml` into the application repository, along with:

- `examples/container-publishing/tools.env`
- `examples/container-publishing/prepare_inputs.mjs`
- `examples/container-publishing/audit_lock.mjs`
- `examples/container-publishing/verify_artifacts.mjs`
- `examples/container-publishing/publish.sh`
- `scripts/test_axum_container_handoff.sh`

Keep those relative locations. The workflow installs Node.js 26.15.0, the version
tested with these helpers. They also require jq but no npm dependencies.
Commit the app's portable dependency manifests,
`Cargo.lock`, `.tool-versions`, Dockerfile and executable
`.ci/test-container.sh`. The context must contain required assets and workspace
members. This sample uses a committed repository-root context without source
symlinks or submodule-only contents. `fixture-inputs.json` is reserved for the
preparation job. The builder and custom bases must be digest-pinned; the scaffold
explicitly permits the floating `gcr.io/distroless/cc-debian13:nonroot` runtime,
which supports the Bookworm-built GNU binary. This tag may resolve to different
base bytes between builds; it is not a reproducible-input guarantee.
Publication and rollback still use only the exact
tested child/index digests, never a rebuild. Private build credentials and generated
assets need a separate reviewed application-owned extension, never credentials in
COPY, ARG or ENV.

Before enabling the workflow, an owner must:

1. Protect `main` and review changes to the workflow, Dockerfile, tools and tests.
2. Configure the `container-release` environment with required owner-designated
   reviewers, prevent self-review and disable administrator bypass. Restrict its
   deployment branches to `main`. Naming an environment alone does not protect it.
   The publisher checks the required-reviewer settings and protected main via the
   GitHub API and fails closed if they are missing or unreadable.
3. Approve the concrete `ghcr.io/<owner>/<repository>` namespace, package access,
   visibility and retention policy. The recipe derives this name from the app
   repository. Adapt the fixed image name if the repository slug is not a valid
   registry name. Do not use EdgeZero's namespace for a consumer application.
4. Reserve the version-tag namespace to this serialized workflow. The release
   input accepts `vMAJOR.MINOR.PATCH` with an optional prerelease suffix, not
   `latest`, `stable` or `prod`. GHCR tags are mutable. Preflight refuses an
   existing different tag, permits creation only on confirmed registry not-found,
   and checks the tag again after copying. Other writers can still race or move a
   tag later. Deploy by digest, never by that alias.

Build jobs have read-only repository permissions, nonpersistent checkout
credentials and no registry/OIDC authority. The publisher needs both native jobs
and protected-environment approval. Only its job has package-write, attestation
and OIDC permissions. This recipe deliberately keeps publication and attestation
in one job and accepts the resulting whole-job signing-authority risk. Any
compromised action, installed tool or script executing in that approved job can
request its OIDC token and exercise signing authority. Environment approval,
trusted-commit checkout, pinned actions and tools, and artifact verification
mitigate this risk; they do not restrict OIDC authority to the attestation steps.
Delaying registry login or passing tokens only to selected steps does not create
a per-step OIDC permission boundary. Application owners must assess and accept
this boundary before enabling the recipe.

The publisher queries this run's artifact metadata, selects exact immutable IDs
whose names bind platform/run/attempt, checks source SHA and artifact digests, and
uses same-run downloads with digest mismatch treated as an error. Uploads never
overwrite artifacts and missing successful outputs are errors. Failed scan
reports are diagnostic artifacts, never accepted release inputs. No
`pull_request_target`, cross-run latest-artifact discovery or automatic PR
promotion is involved.

The publisher checks out its exact trusted commit. Before login, its verifier
recreates the committed source archive and recomputes context, Cargo.lock,
Dockerfile and toolchain traces. It verifies the OCI bundle, subject-bound scan,
sidecar hashes and policy. Registry credentials then live only in a disposable
publisher HOME so the copy tool and `actions/attest` use the same Docker auth file.
Cleanup removes that HOME even on failure.

The recipe pins the GitHub CLI verifier by archive checksum. It attaches and
verifies separate SLSA publisher provenance for each child and the index, plus
CycloneDX SBOM attestations for each child. Standard publisher provenance does
not authenticate test assertions. Separate app-owned acceptance predicates bind
the independently checked input hashes, immutable artifact IDs/digests, child and
index digests, scanner version/database metadata and report/SBOM hashes. The
publisher generates them from verified inputs, never from an artifact-provided
predicate. They describe the application checks, not a SLSA level or framework
production certification.

The build helper retains BuildKit metadata, including resolved image materials,
in `provenance.json`. The verifier checks the metadata's config-digest binding
and requires the floating runtime's material for the child's platform. The signed
release record includes these image material URIs and digests in each
`children.resolved_base_images` entry. This attributes the runtime bytes used by
that build without making the floating Dockerfile input reproducible. The build
receipt itself is unsigned. Trusted publisher authentication is separate;
recording materials alone is not independent build certification.

Consumer verification must constrain repository, signer workflow, source ref,
source SHA, digest and predicate type. For example, using the recipe's pinned CLI:

```sh
gh attestation verify 'oci://ghcr.io/OWNER/APP@sha256:INDEX_DIGEST' \
  --repo OWNER/APP --signer-workflow OWNER/APP/.github/workflows/release.yml \
  --source-ref refs/heads/main --source-digest SOURCE_SHA \
  --predicate-type https://github.com/OWNER/APP/container-acceptance/v1
```

Repeat for the two child digests. Verify SLSA provenance separately with
`https://slsa.dev/provenance/v1`, and child SBOMs with `https://cyclonedx.org/bom`.
A valid signature from some other workflow/repository is not acceptance.

Keep accepted rollback digests and metadata under an application-owned retention
policy. Security updates, including newly resolved bytes behind the runtime tag, require
a fresh build and the same native test/scan/identity gates before publication. Never relabel an old
accepted child after tests. A failed publication may leave immutable children or
a version alias without all required attestations. Treat that as incomplete,
verify the retained bytes and use an explicit owner-approved recovery path. Do
not rebuild with the same version tag and overwrite the partial release.

Because selection binds the run attempt, rerun all preparation/native jobs for a
new attempt. The recipe does not mix a successful old platform with a new retry
or discover a prior successful run automatically.

## Scanner policies

Trivy scans the verified OCI layout, which came directly from the retained
archive. Both policies require a nonempty supported report with matching image
config and filesystem identities, plus a manifest-bound scanner record. Scan
execution errors, malformed reports and artifact-integrity failures still block.

Framework packaging CI sets `SCAN_POLICY=report-only` for its native build and
credential-free handoff jobs. The helpers retain the complete report and warn
with High/Critical counts and how many findings have available fixes. Those
findings do not block packaging validation or the disposable localhost index
check. A passing framework job does not approve an image for application release.
The verifier's `verify` and `index` commands accept `--scan-policy report-only`;
policy comes from the caller, never from a bundle's receipt or scan metadata.

The default is `strict`. The application release workflow and `release-record`
always use strict verification. High and Critical image findings block release,
including findings without a fix. Rust vulnerabilities and `unsound` warnings
also block strict verification, as described below. The publishing helper rejects
report-only policy for GHCR before any publication; only its disposable loopback destination
permits it. Neither policy uses `--ignore-unfixed` or an unreviewed ignore file.

Exceptions must come from an independently trusted, owner-reviewed policy file,
not the artifact. Each entry requires `manifest_digest`, `vulnerability`,
`package`, `owner`, `reason` and ISO-date `expires`. Broad wildcards, missing scope
and expired exceptions fail. The standalone verifier/import/publisher helpers
accept `--exceptions` or `SCAN_EXCEPTIONS`; the sample workflow deliberately has
no automatic waiver path. Review the exact existing candidate bytes and an
explicit approval path before adapting the workflow for an exception. Do not
rebuild a waived image and assume the old digest exemption still applies.

Exporting `SCAN_EXCEPTIONS` does not enable exceptions in the sample release
workflow. Its direct Node `verify` and `release-record` calls omit `--exceptions`,
so both use an empty exception list and strict policy. Although `publish.sh`
reads `SCAN_EXCEPTIONS`, those earlier checks reject a candidate that requires
a waiver before registry login or publication. Supporting exceptions in an
adapted workflow requires a separately reviewed approval path and the same
trusted list supplied to every verification and the signed release record.

## Rust dependency advisory policy

Each native build job installs `cargo-audit` 0.22.2 from its checksum-pinned
source crate at `static.crates.io`, using `cargo install --path --locked` with
the crate's packaged `Cargo.lock`. It audits the prepared application
`Cargo.lock` and retains `rust-advisories.json`. The sidecar records the lockfile
hash, audit tool version, advisory database identity and complete JSON report.
It is checksummed with the other bundle sidecars and its lockfile binding and
unfiltered report shape are verified during handoff and publication.

Inventory collection and framework packaging verification are report-only:
findings are retained, while execution errors, missing database identity,
ignored/filtered reports and lockfile mismatch fail the check. Under `strict`,
`verify`, `index` and `release-record` also reject any Rust vulnerability or
`unsound` warning. Other informational warnings remain report-only. Both
policies require a complete warning inventory, so omitting or corrupting it
cannot bypass the strict gate.

This gate applies to the complete prepared lockfile, including dependencies that
may not be reachable in the final application. It does not certify reachability
or independent analysis of every statically linked Rust dependency. Applications
must fix blocked dependencies before releasing with this recipe. When the
blocked package is constrained by EdgeZero's own dependency requirements, the
application cannot select a fixed version in its lockfile; it needs an EdgeZero
release that admits one. The OS
High/Critical exception file does not waive Rust findings, and the sample has no
automatic Rust advisory exception path. Any adapted advisory waiver policy needs
separate owner review.

Registry publication/attestation verification and production runtime/deployment
acceptance require their own retained execution evidence. See
[Deploying Axum containers](./deploying-axum-containers.md) for those boundaries.
