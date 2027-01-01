#!/usr/bin/env bash
set -euo pipefail

# Native build/test or credential-free import of this recipe's accepted OCI bundle.
# build APP_DIR OUTPUT PLATFORM REVISION RUN_ID
# import BUNDLE_DIR OUTPUT PLATFORM REVISION RUN_ID
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=../examples/container-publishing/tools.env
source "$ROOT/examples/container-publishing/tools.env"
VERIFY="$ROOT/examples/container-publishing/verify_artifacts.mjs"
MODE="${1:?build or import}"
INPUT="${2:?input directory}"
OUTPUT="${3:?new output directory}"
PLATFORM="${4:?linux/amd64 or linux/arm64}"
REVISION="${5:?source SHA}"
RUN_ID="${6:?run identity}"
[[ $# -eq 6 && ("$MODE" == build || "$MODE" == import) ]] || {
  echo 'Invalid handoff arguments' >&2; exit 2
}
# Framework packaging CI may retain scan evidence without approving a release.
SCAN_POLICY="${SCAN_POLICY:-strict}"
[[ "$SCAN_POLICY" == strict || "$SCAN_POLICY" == report-only ]] || {
  echo 'Invalid scan policy' >&2; exit 2
}
[[ "$PLATFORM" == linux/amd64 || "$PLATFORM" == linux/arm64 ]] || {
  echo 'Unsupported platform' >&2; exit 2
}
if [[ "$MODE" == build ]]; then
  case "$(docker info --format '{{.Architecture}}')" in
    x86_64 | amd64) HOST_PLATFORM=linux/amd64 ;;
    aarch64 | arm64) HOST_PLATFORM=linux/arm64 ;;
    *)
      echo 'Unsupported native Docker host' >&2; exit 2
      ;;
  esac
  [[ "$PLATFORM" == "$HOST_PLATFORM" ]] || {
    echo 'Native build required; emulation is not acceptance' >&2; exit 2
  }
fi
VERIFY_ARGS=(--scan-policy "$SCAN_POLICY")
if [[ -n "${SCAN_EXCEPTIONS:-}" ]]; then VERIFY_ARGS+=(--exceptions "$SCAN_EXCEPTIONS"); fi
[[ ! -e "$OUTPUT" ]] || {
  echo 'Output must not exist' >&2; exit 2
}
INPUT="$(cd "$INPUT" && pwd)"
mkdir -p "$OUTPUT"
OUTPUT="$(cd "$OUTPUT" && pwd)"
WORK="$(mktemp -d -t edgezero-handoff.XXXXXX)"
ID="edgezero-handoff-$$-$RANDOM"
BUILDER="$ID-builder"
REGISTRY="$ID-registry"
IMAGE=""
cleanup() {
  status=$?
  docker logs "$REGISTRY" >"$OUTPUT/registry.log" 2>&1 || true
  docker rm -f "$REGISTRY" >/dev/null 2>&1 || true
  if [[ "$MODE" == build ]]; then docker buildx rm "$BUILDER" >/dev/null 2>&1 || true; fi
  if [[ -n "$IMAGE" ]]; then docker image rm "$IMAGE" >/dev/null 2>&1 || true; fi
  rm -rf "$WORK"
  exit "$status"
}
trap cleanup EXIT

if [[ "$MODE" == build ]]; then
  node "$ROOT/examples/container-publishing/prepare_inputs.mjs" --verify "$INPUT"
  docker buildx create --name "$BUILDER" --driver docker-container --driver-opt "image=$BUILDKIT_IMAGE" >"$OUTPUT/builder.log"
  BUILDX_METADATA_PROVENANCE=min docker buildx build --builder "$BUILDER" --platform "$PLATFORM" --pull \
    --provenance=false --sbom=false --metadata-file "$WORK/build-metadata.json" \
    --label "org.opencontainers.image.revision=$REVISION" \
    --label "org.opencontainers.image.source=${GITHUB_SERVER_URL:-https://github.com}/${GITHUB_REPOSITORY:-IABTechLab/edgezero}" \
    --output "type=oci,dest=$OUTPUT/image.tar,name=app" "$INPUT" 2>&1 | tee "$OUTPUT/build.log"
  cp "$INPUT/fixture-inputs.json" "$OUTPUT/inputs.json"
else
  node "$VERIFY" verify "$INPUT" --revision "$REVISION" --run-id "$RUN_ID" --platform "$PLATFORM" \
    "${VERIFY_ARGS[@]}" >"$OUTPUT/verified.json"
  cp "$INPUT/image.tar" "$OUTPUT/image.tar"
fi
node "$VERIFY" extract "$OUTPUT/image.tar" "$WORK/oci" --platform "$PLATFORM" >"$OUTPUT/image.json"
DIGEST="$(jq -er '.manifest_digest' "$OUTPUT/image.json")"
docker run -d --name "$REGISTRY" -p 127.0.0.1::5000 "$REGISTRY_IMAGE" >"$OUTPUT/registry-id"
PORT="$(docker port "$REGISTRY" 5000/tcp | awk -F: '{print $NF}')"
REG="127.0.0.1:$PORT"
for _ in $(seq 1 30); do
  curl --fail --silent "http://$REG/v2/" >/dev/null && break
  sleep 1
done
curl --fail --silent "http://$REG/v2/" >/dev/null
# Skopeo talks to loopback in the host namespace; only disposable local registry data is exposed.
docker run --rm --network host --user "$(id -u):$(id -g)" --cap-drop=ALL \
  --security-opt=no-new-privileges:true --mount "type=bind,src=$WORK,dst=/work,readonly" \
  "$SKOPEO_IMAGE" copy --all --preserve-digests --dest-tls-verify=false \
  oci:/work/oci "docker://$REG/app:candidate" 2>&1 | tee "$OUTPUT/copy.log"
curl --fail --silent -H 'Accept: application/vnd.oci.image.manifest.v1+json' \
  "http://$REG/v2/app/manifests/$DIGEST" >"$OUTPUT/registry-manifest.json"
[[ "sha256:$(sha256sum "$OUTPUT/registry-manifest.json" | awk '{print $1}')" == "$DIGEST" ]] ||
  {
    echo 'Registry changed manifest bytes' >&2; exit 1
  }
IMAGE="$REG/app@$DIGEST"
docker pull --platform "$PLATFORM" "$IMAGE" >"$OUTPUT/pull.log"
docker image inspect "$IMAGE" >"$OUTPUT/pulled-image.json"
node "$VERIFY" pulled "$WORK/oci" "$OUTPUT/pulled-image.json" --platform "$PLATFORM" \
  --reference "$IMAGE" >"$OUTPUT/pulled-verified.json"

if [[ "$MODE" == build ]]; then
  if [[ -n "${APP_SMOKE_SCRIPT:-}" ]]; then
    # Application-owned test script is permitted only in the credential-free build job.
    "$APP_SMOKE_SCRIPT" "$IMAGE" "$PLATFORM"
  else
    "$ROOT/scripts/test_generated_axum_container.sh" "$INPUT" --image "$IMAGE" \
      --platform "$PLATFORM" --evidence-dir "$OUTPUT/smoke"
    APP_NAME="$(node "$ROOT/scripts/axum_container_helpers.mjs" app-name "$INPUT/edgezero.toml")"
    "$ROOT/scripts/test_axum_container_deployment.sh" "$IMAGE" "$APP_NAME" --evidence-dir "$OUTPUT/compose"
  fi
  # Audit exactly the prepared lockfile, without repository/user audit configuration.
  rust_pin="$(awk '{ sub(/\r$/, "") } $1 == "rust" { print $2 }' "$INPUT/.tool-versions")"
  [[ "$rust_pin" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || {
    echo 'Expected exact Rust pin' >&2; exit 1
  }
  rustup toolchain install "$rust_pin" --profile minimal
  curl --fail --silent --show-error --location \
    "https://static.crates.io/crates/cargo-audit/cargo-audit-${CARGO_AUDIT_VERSION}.crate" \
    --output "$WORK/cargo-audit.crate"
  [[ "$(sha256sum "$WORK/cargo-audit.crate" | awk '{print $1}')" == "$CARGO_AUDIT_SHA256" ]] ||
    {
      echo 'cargo-audit checksum mismatch' >&2; exit 1
    }
  mkdir "$WORK/audit-source"
  tar -xzf "$WORK/cargo-audit.crate" -C "$WORK/audit-source"
  [[ -f "$WORK/audit-source/cargo-audit-$CARGO_AUDIT_VERSION/Cargo.lock" ]] ||
    {
      echo 'Expected packaged cargo-audit lockfile' >&2; exit 1
    }
  RUSTUP_TOOLCHAIN="$rust_pin" cargo install --path "$WORK/audit-source/cargo-audit-$CARGO_AUDIT_VERSION" \
    --locked --root "$WORK/audit-tools"
  mkdir "$WORK/audit-home"
  (
    cd "$WORK"
    CARGO_HOME="$WORK/audit-home" node "$ROOT/examples/container-publishing/audit_lock.mjs" \
      "$INPUT/Cargo.lock" "$OUTPUT/inputs.json" "$OUTPUT/rust-advisories.json" \
      "$WORK/audit-tools/bin/cargo-audit" "$CARGO_AUDIT_VERSION"
  )
  mkdir "$OUTPUT/scanner-cache"
  docker run --rm --user "$(id -u):$(id -g)" --mount "type=bind,src=$OUTPUT,dst=/work" \
    --mount "type=bind,src=$WORK/oci,dst=/oci,readonly" \
    "$TRIVY_IMAGE" image --cache-dir /work/scanner-cache --input /oci \
    --scanners vuln --ignorefile /dev/null --format json --output /work/scan.json
  docker run --rm --user "$(id -u):$(id -g)" --mount "type=bind,src=$OUTPUT,dst=/work" \
    "$TRIVY_IMAGE" version --cache-dir /work/scanner-cache --format json >"$OUTPUT/scanner.json"
  docker run --rm --user "$(id -u):$(id -g)" --mount "type=bind,src=$OUTPUT,dst=/work" \
    --mount "type=bind,src=$WORK/oci,dst=/oci,readonly" \
    "$TRIVY_IMAGE" image --cache-dir /work/scanner-cache --input /oci \
    --format cyclonedx --output /work/sbom.json
  jq -n --arg subject "$DIGEST" --arg revision "$REVISION" --arg run_id "$RUN_ID" \
    --arg builder "$BUILDKIT_IMAGE" --slurpfile inputs "$OUTPUT/inputs.json" \
    --slurpfile buildkit "$WORK/build-metadata.json" \
    '{subject: $subject, revision: $revision, run_id: $run_id, builder: $builder,
      inputs: $inputs[0], buildkit: $buildkit[0], note: "Unsigned build receipt. Trusted publisher authentication is separate."}' \
    >"$OUTPUT/provenance.json"
  jq --arg digest "$DIGEST" '.SubjectManifestDigest = $digest' "$OUTPUT/scanner.json" \
    >"$WORK/scanner.json"
  mv "$WORK/scanner.json" "$OUTPUT/scanner.json"
  # Seal needs the validated layout, but only the archive/sidecars are transferred.
  ln -s "$WORK/oci" "$OUTPUT/oci"
  node "$VERIFY" seal "$OUTPUT" --revision "$REVISION" --run-id "$RUN_ID" --platform "$PLATFORM" >"$OUTPUT/accepted.json"
  rm "$OUTPUT/oci"
  node "$VERIFY" verify "$OUTPUT" --revision "$REVISION" --run-id "$RUN_ID" --platform "$PLATFORM" "${VERIFY_ARGS[@]}" >"$OUTPUT/verified.json"
  rm -rf "$OUTPUT/scanner-cache"
fi
# Transfer into a distinct directory and verify/import there in a later job with MODE=import.
printf '%s\n' "$DIGEST" >"$OUTPUT/digest"
echo "PASS: preserved $PLATFORM manifest $DIGEST through OCI registry copy and Docker pull."
