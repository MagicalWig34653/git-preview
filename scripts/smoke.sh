#!/usr/bin/env bash
# Smoke test of the built image for one platform, against a throwaway local repository:
#   scripts/smoke.sh linux/amd64|linux/arm64 [image]
# Starts only its own container (git-preview-smoke-*) and removes only that one.
set -euo pipefail
cd "$(dirname "$0")/.."
PLATFORM=${1:?platform, e.g. linux/arm64}
IMAGE=${2:-git-preview:abnahme}
NAME="git-preview-smoke-${PLATFORM#linux/}-$$"
# below the repo (shared with the Docker VM on macOS, e.g. Colima), target/ is ignored by git
mkdir -p target
TMP=$(mktemp -d "$PWD/target/smoke.XXXXXX")
log() { printf '[%s] %s\n' "$(date -u +%H:%M:%S)" "$*"; }
cleanup() { docker rm -f "$NAME" >/dev/null 2>&1 || true; rm -rf "$TMP"; }
trap cleanup EXIT

g() { git -c user.name=Smoke -c user.email=smoke@example.com -c commit.gpgsign=false "$@"; }
g init -q --bare -b main "$TMP/remote.git"
g -C "$TMP/remote.git" config uploadpack.allowFilter true
g -C "$TMP/remote.git" config uploadpack.allowAnySHA1InWant true
g init -q -b main "$TMP/work"
echo '<h1>smoke main</h1>' > "$TMP/work/index.html"
g -C "$TMP/work" add . && g -C "$TMP/work" commit -q -m main
g -C "$TMP/work" checkout -q -b feat/smoke
echo '<h1>smoke feat</h1>' > "$TMP/work/index.html"
g -C "$TMP/work" commit -q -am feat
g -C "$TMP/work" push -q "$TMP/remote.git" main feat/smoke
# the remote belongs to another uid than the container user; for file:// Git drops GIT_CONFIG_*
# before upload-pack, so safe.directory must come from a global config file
printf '[safe]\n\tdirectory = *\n' > "$TMP/gitconfig"
chmod -R a+rX "$TMP"

arch=$(docker image inspect --platform "$PLATFORM" "$IMAGE" --format '{{.Architecture}}' 2>/dev/null ||
  docker image inspect "$IMAGE" --format '{{.Architecture}}')
log "image $IMAGE platform $PLATFORM (architecture $arch)"
[ "linux/$arch" = "$PLATFORM" ] || { echo "wrong architecture: $arch" >&2; exit 1; }

docker run -d --name "$NAME" --platform "$PLATFORM" \
  --read-only --cap-drop ALL --security-opt no-new-privileges:true \
  --tmpfs /tmp --tmpfs /data:uid=10001,gid=10001 \
  -v "$TMP/remote.git:/remote.git:ro" \
  -e REPO_URL=file:///remote.git -e FETCH_INTERVAL_SECS=0 -e RUST_LOG=git_preview=debug \
  -v "$TMP/gitconfig:/smoke-gitconfig:ro" -e GIT_CONFIG_GLOBAL=/smoke-gitconfig \
  -p 127.0.0.1::8080 "$IMAGE" >/dev/null
PORT=$(docker port "$NAME" 8080/tcp | head -1 | sed 's/.*://')
BASE="http://127.0.0.1:$PORT"

for _ in $(seq 1 60); do
  curl -fsS "$BASE/_preview/health" >/dev/null 2>&1 && break
  sleep 1
done
fail() { echo "SMOKE FAILED: $*" >&2; docker logs "$NAME" >&2 || true; exit 1; }
[ "$(curl -fsS "$BASE/_preview/health")" = ok ] || fail health
[ "$(docker exec "$NAME" id -u)" = 10001 ] || fail "not running as uid 10001"
curl -fsS "$BASE/" | grep -q 'smoke main' || fail "default stand"
hdr=$(curl -sS -o /dev/null -D - "$BASE/?git=feat%2Fsmoke")
echo "$hdr" | grep -qi '^location: /' || fail "redirect"
cookie=$(echo "$hdr" | tr -d '\r' | sed -n 's/^[Ss]et-[Cc]ookie: \(preview_ref=[0-9a-f]\{40\}\).*/\1/p')
[ -n "$cookie" ] || fail "cookie"
curl -fsS -H "Cookie: $cookie" "$BASE/" | grep -q 'smoke feat' || fail "selected stand"
[ "$(curl -s -o /dev/null -w '%{http_code}' "$BASE/?git=..%2Fx")" = 400 ] || fail "invalid ref"
# main and feat/smoke: two stands, each a git worktree
docker exec "$NAME" sh -c 'n=0; for f in /data/stands/*/.git; do [ -f "$f" ] && n=$((n+1)); done; [ "$n" -eq 2 ]' ||
  fail "worktree per stand"
log "SMOKE OK $PLATFORM"
