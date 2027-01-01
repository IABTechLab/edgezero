#!/usr/bin/env bash
set -euo pipefail

# Trusted publisher only: verify two same-run bundles, copy their exact OCI bytes,
# and publish a two-platform index. Never builds or executes application images.
# Usage: publish.sh REPOSITORY TAG AMD64_BUNDLE ARM64_BUNDLE OUTPUT REVISION RUN_ID
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=tools.env
source "$HERE/tools.env"
REPO="${1:?registry repository}"
TAG="${2:?version tag}"
AMD="${3:?amd64 bundle}"
ARM="${4:?arm64 bundle}"
OUTPUT="${5:?new output directory}"
REVISION="${6:?approved source SHA}"
RUN_ID="${7:?approved workflow run}"
[[ $# -eq 7 && "$TAG" =~ ^[a-zA-Z0-9_][a-zA-Z0-9_.-]{0,127}$ ]] || {
  echo 'Invalid publication arguments' >&2; exit 2
}
LOCAL=false
if [[ "$REPO" =~ ^127\.0\.0\.1:[0-9]+/[a-z0-9/-]+$ ]]; then
  LOCAL=true
elif [[ ! "$REPO" =~ ^ghcr\.io/[a-z0-9_.-]+/[a-z0-9_.-]+$ ]]; then
  echo 'This recipe supports app-owned GHCR or a disposable loopback registry only' >&2; exit 2
elif [[ ! "$TAG" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[a-zA-Z0-9.-]+)?$ ]]; then
  echo 'GHCR publication requires a version tag, not a reserved alias' >&2; exit 2
fi
SCAN_POLICY="${SCAN_POLICY:-strict}"
[[ "$SCAN_POLICY" == strict || "$SCAN_POLICY" == report-only ]] || {
  echo 'Invalid scan policy' >&2; exit 2
}
# Report-only evidence may exercise a disposable loopback index, never GHCR.
if ! "$LOCAL" && [[ "$SCAN_POLICY" != strict ]]; then
  echo 'GHCR publication requires strict scan policy' >&2; exit 2
fi
[[ ! -e "$OUTPUT" ]] || {
  echo 'Output must not exist' >&2; exit 2
}
AMD="$(cd "$AMD" && pwd)"
ARM="$(cd "$ARM" && pwd)"
mkdir -p "$OUTPUT"
OUTPUT="$(cd "$OUTPUT" && pwd)"
WORK="$(mktemp -d -t axum-publisher.XXXXXX)"
trap 'rm -rf "$WORK"' EXIT
VERIFY_ARGS=(--scan-policy "$SCAN_POLICY")
if [[ -n "${SCAN_EXCEPTIONS:-}" ]]; then VERIFY_ARGS+=(--exceptions "$SCAN_EXCEPTIONS"); fi
node "$HERE/verify_artifacts.mjs" verify "$AMD" --revision "$REVISION" --run-id "$RUN_ID" \
  --platform linux/amd64 "${VERIFY_ARGS[@]}" >"$OUTPUT/amd64.json"
node "$HERE/verify_artifacts.mjs" verify "$ARM" --revision "$REVISION" --run-id "$RUN_ID" \
  --platform linux/arm64 "${VERIFY_ARGS[@]}" >"$OUTPUT/arm64.json"
node "$HERE/verify_artifacts.mjs" extract "$AMD/image.tar" "$WORK/amd64" --platform linux/amd64 >/dev/null
node "$HERE/verify_artifacts.mjs" extract "$ARM/image.tar" "$WORK/arm64" --platform linux/arm64 >/dev/null
node "$HERE/verify_artifacts.mjs" index "$AMD" "$ARM" --revision "$REVISION" --run-id "$RUN_ID" \
  "${VERIFY_ARGS[@]}" >"$OUTPUT/index.json"
mkdir -p "$WORK/merged/blobs/sha256"
for arch in amd64 arm64; do
  for blob in "$WORK/$arch/blobs/sha256/"*; do
    target="$WORK/merged/blobs/sha256/$(basename "$blob")"
    if [[ -e "$target" ]]; then
      cmp "$blob" "$target" || {
        echo 'Conflicting content-addressed blob' >&2; exit 1
      }
    else
      cp "$blob" "$target"
    fi
  done
done
digest="$(sha256sum "$OUTPUT/index.json" | awk '{print $1}')"
size="$(wc -c <"$OUTPUT/index.json")"
cp "$OUTPUT/index.json" "$WORK/merged/blobs/sha256/$digest"
printf '%s' '{"imageLayoutVersion":"1.0.0"}' >"$WORK/merged/oci-layout"
jq -n --arg digest "sha256:$digest" --argjson size "$size" \
  '{schemaVersion: 2, manifests: [{
    mediaType: "application/vnd.oci.image.index.v1+json", digest: $digest, size: $size,
    annotations: {"org.opencontainers.image.ref.name": "release"}
  }]}' >"$WORK/merged/index.json"
printf 'sha256:%s\n' "$digest" >"$OUTPUT/digest"
# Optional arrays may stay empty. Expand them with ${A[@]+"${A[@]}"}: under set -u,
# Bash before 4.4 treats an empty "${A[@]}" as unbound and can exit 0 from here.
AUTH=()
TLS=()
if "$LOCAL"; then
  TLS=(--dest-tls-verify=false)
else
  # Docker-compatible auth file must live outside artifacts. Login is workflow-owned.
  AUTH_FILE="${REGISTRY_AUTH_FILE:?provide a protected GHCR auth file}"
  [[ -f "$AUTH_FILE" && "$AUTH_FILE" == /* ]] || {
    echo 'Expected absolute auth file' >&2; exit 2
  }
  AUTH=(--mount "type=bind,src=$AUTH_FILE,dst=/auth.json,readonly")
fi
COPY_AUTH=()
if ! "$LOCAL"; then COPY_AUTH=(--authfile /auth.json); fi
INSPECT_TLS=()
if "$LOCAL"; then INSPECT_TLS=(--tls-verify=false); fi
# Same version may be retried. Only HTTP 404 with a registry not-found code
# permits creation; all other preflight errors abort before any publication.
TAG_AUTH=()
if ! "$LOCAL"; then TAG_AUTH=(--auth-file "$AUTH_FILE"); fi
node "$HERE/verify_artifacts.mjs" tag-check "$REPO" "$TAG" "$(<"$OUTPUT/digest")" \
  ${TAG_AUTH[@]+"${TAG_AUTH[@]}"} >"$OUTPUT/prior-tag.json"
docker run --rm --network host --user "$(id -u):$(id -g)" --cap-drop=ALL \
  --security-opt=no-new-privileges:true --mount "type=bind,src=$WORK,dst=/work,readonly" \
  ${AUTH[@]+"${AUTH[@]}"} "$SKOPEO_IMAGE" copy --all --preserve-digests ${TLS[@]+"${TLS[@]}"} ${COPY_AUTH[@]+"${COPY_AUTH[@]}"} \
  oci:/work/merged:release "docker://$REPO:$TAG"
docker run --rm --network host --user "$(id -u):$(id -g)" --cap-drop=ALL \
  --security-opt=no-new-privileges:true ${AUTH[@]+"${AUTH[@]}"} "$SKOPEO_IMAGE" inspect --raw \
  ${INSPECT_TLS[@]+"${INSPECT_TLS[@]}"} ${COPY_AUTH[@]+"${COPY_AUTH[@]}"} "docker://$REPO:$TAG" >"$OUTPUT/tag.json"
[[ "sha256:$(sha256sum "$OUTPUT/tag.json" | awk '{print $1}')" == "$(<"$OUTPUT/digest")" ]] ||
  {
    echo 'Version tag moved during publication' >&2; exit 1
  }
for subject in "$(<"$OUTPUT/digest")" \
  "$(jq -er '.manifest_digest' "$OUTPUT/amd64.json")" \
  "$(jq -er '.manifest_digest' "$OUTPUT/arm64.json")"; do
  raw="$OUTPUT/${subject#sha256:}.json"
  docker run --rm --network host --user "$(id -u):$(id -g)" --cap-drop=ALL \
    --security-opt=no-new-privileges:true ${AUTH[@]+"${AUTH[@]}"} "$SKOPEO_IMAGE" inspect --raw \
    ${INSPECT_TLS[@]+"${INSPECT_TLS[@]}"} ${COPY_AUTH[@]+"${COPY_AUTH[@]}"} "docker://$REPO@$subject" >"$raw"
  [[ "sha256:$(sha256sum "$raw" | awk '{print $1}')" == "$subject" ]] ||
    {
      echo 'Published manifest digest mismatch' >&2; exit 1
    }
done
INDEX_DIGEST="$(<"$OUTPUT/digest")"
cmp "$OUTPUT/index.json" "$OUTPUT/${INDEX_DIGEST#sha256:}.json"
echo "Published unchanged runtime children and index: $REPO@$(<"$OUTPUT/digest")"
