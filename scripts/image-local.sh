#!/usr/bin/env bash
# Build the image for linux/amd64 and linux/arm64 and load it into the local Docker – no push.
#   scripts/image-local.sh build   build the platforms one after another, then load one multi-arch
#                                  image (one manifest) as git-preview:acceptance
#   scripts/image-local.sh clean   remove only our own leftovers: images git-preview:acceptance*
#                                  and our builder git-preview-build including its build cache
# A dedicated builder (docker-container) is used so that its cache can be removed without prune.
# The platforms run one after another because small Docker VMs get overloaded otherwise; the final
# multi-arch run then comes entirely from the cache. Requires Docker with the containerd image
# store (local multi-arch images) and emulation for the foreign architecture.
set -euo pipefail
cd "$(dirname "$0")/.."

IMAGE=${IMAGE:-git-preview:acceptance}
PLATFORMS=${PLATFORMS:-linux/amd64 linux/arm64}
BUILDER=${BUILDER:-git-preview-build}

log() { printf '[%s] %s\n' "$(date -u +%H:%M:%S)" "$*"; }

case "${1:-}" in
  build)
    if [[ "$(docker info --format '{{json .DriverStatus}}')" != *io.containerd.snapshotter* ]]; then
      echo "Docker without the containerd image store: multi-arch images cannot be loaded locally" >&2
      exit 1
    fi
    docker buildx inspect "$BUILDER" >/dev/null 2>&1 ||
      docker buildx create --name "$BUILDER" --driver docker-container >/dev/null
    # The first start of the builder occasionally fails ("lease does not exist"); a second try is enough.
    docker buildx inspect "$BUILDER" --bootstrap >/dev/null 2>&1 ||
      docker buildx inspect "$BUILDER" --bootstrap >/dev/null
    log "Builder $BUILDER, platforms: $PLATFORMS"
    for p in $PLATFORMS; do
      log "Building $p ..."
      docker buildx build --builder "$BUILDER" --platform "$p" -t "$IMAGE-${p#linux/}" --load .
      log "$p done: $IMAGE-${p#linux/}"
    done
    log "Multi-arch image $IMAGE (from the cache) ..."
    docker buildx build --builder "$BUILDER" --platform "${PLATFORMS// /,}" -t "$IMAGE" --load .
    for p in $PLATFORMS; do
      log "$IMAGE $p: $(docker image inspect --platform "$p" "$IMAGE" --format '{{.Os}}/{{.Architecture}} {{.Id}}')"
    done
    ;;
  clean)
    for p in $PLATFORMS; do docker image rm "$IMAGE-${p#linux/}" >/dev/null 2>&1 || true; done
    docker image rm "$IMAGE" >/dev/null 2>&1 || true
    docker buildx rm "$BUILDER" >/dev/null 2>&1 || true
    log "Removed: $IMAGE, $IMAGE-* and builder $BUILDER"
    ;;
  *)
    echo "Usage: scripts/image-local.sh build|clean" >&2
    exit 2
    ;;
esac
