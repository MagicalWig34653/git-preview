#!/usr/bin/env bash
# Smoke test of the built image for one platform, with the services of compose.example.yaml:
#   scripts/smoke.sh linux/amd64|linux/arm64 [image]
# A throwaway private repository (HTTPS, token) with PHP is served; PHP of main and of a branch
# must answer, and the token must not be reachable from the PHP container.
# Starts only its own compose project (git-preview-smoke-*) and removes only that one.
set -euo pipefail
cd "$(dirname "$0")/.."
PLATFORM=${1:?platform, e.g. linux/arm64}
IMAGE=${2:-git-preview:acceptance}
PROJECT="git-preview-smoke-${PLATFORM#linux/}-$$"
# below the repo (shared with the Docker VM on macOS, e.g. Colima), target/ is ignored by git
mkdir -p target
TMP=$(mktemp -d "$PWD/target/smoke.XXXXXX")
log() { printf '[%s] %s\n' "$(date -u +%H:%M:%S)" "$*"; }
dc() { docker compose -p "$PROJECT" -f compose.example.yaml -f "$TMP/override.yaml" "$@"; }
cleanup() {
  [ -f "$TMP/override.yaml" ] && dc down -v --remove-orphans >/dev/null 2>&1 || true
  docker volume rm "$PROJECT-token" >/dev/null 2>&1 || true
  rm -rf "$TMP"
}
trap cleanup EXIT

# the token is a fresh canary; its prefix is what the probe below searches for
TOKEN="smoketok_$(openssl rand -hex 16)"
printf '%s\n' "$TOKEN" > "$TMP/git_token"

g() { git -c user.name=Smoke -c user.email=smoke@example.com -c commit.gpgsign=false "$@"; }
g init -q --bare -b main "$TMP/srv/site.git"
g -C "$TMP/srv/site.git" config uploadpack.allowFilter true
g -C "$TMP/srv/site.git" config uploadpack.allowAnySHA1InWant true
g init -q -b main "$TMP/work"
echo '<?php echo "<h1>smoke main, PHP ", PHP_MAJOR_VERSION, " computes ", 6 * 7, "</h1>\n";' > "$TMP/work/index.php"
echo 'body{}' > "$TMP/work/style.css"
ln -s /run/secrets/git_token "$TMP/work/leak.txt"
# runs inside the PHP container and looks for the token everywhere it can
cat > "$TMP/work/probe.php" <<'PHP'
<?php
$needle = '/smoke' . 'tok_[0-9a-f]{32}/';
$hits = [];
$read = 0;
$look = function (string $what, $text) use ($needle, &$hits, &$read) {
    if (is_string($text)) { $read++; if (preg_match($needle, $text)) { $hits[] = $what; } }
};
$look('env', json_encode([getenv(), $_ENV, $_SERVER]));
foreach (['/run', '/data', '/etc', '/tmp', '/proc', '/var', '/srv', '/home', '/root'] as $top) {
    if (!is_dir($top) || !is_readable($top)) { continue; }
    $dirs = new RecursiveCallbackFilterIterator(
        new RecursiveDirectoryIterator($top, FilesystemIterator::SKIP_DOTS),
        function ($f) {
            // /proc: only environment and command line of the processes
            if (str_starts_with($f->getPathname(), '/proc/')) {
                return $f->isDir() ? (bool) preg_match('#^/proc/\d+$#', $f->getPathname())
                    : in_array($f->getFilename(), ['environ', 'cmdline']);
            }
            return !($f->isDir() && $f->isLink());
        }
    );
    foreach (new RecursiveIteratorIterator($dirs, RecursiveIteratorIterator::LEAVES_ONLY, RecursiveIteratorIterator::CATCH_GET_CHILD) as $f) {
        $path = $f->getPathname();
        $look($path, @file_get_contents($path, false, null, 0, 1 << 20));
    }
}
echo 'uid=', posix_getuid(), ' files_read=', $read, ' hits=', $hits ? implode(',', $hits) : 'none',
    ' secret=', file_exists('/run/secrets/git_token') ? 'EXISTS' : 'absent',
    ' clone=', file_exists('/data/repo.git') ? 'EXISTS' : 'absent',
    ' writable=', @file_put_contents(__DIR__ . '/x', 'x') === false ? 'no' : 'YES', "\n";
PHP
# runs inside the PHP container: what can repository code connect to?
cat > "$TMP/work/reach.php" <<'PHP'
<?php
$open = [];
foreach (explode(',', $_GET['hosts']) as $ip) {
    if (@fsockopen($ip, (int) $_GET['port'], $e, $m, 2)) { $open[] = "host($ip)"; }
}
if (@fsockopen('1.1.1.1', 443, $e, $m, 2)) { $open[] = 'internet'; }
$f = @fopen('http://git-preview:8080/?git=feat%2Fsmoke', 'r', false,
    stream_context_create(['http' => ['ignore_errors' => true, 'follow_location' => 0, 'timeout' => 5]]));
$back = $f ? explode(' ', stream_get_meta_data($f)['wrapper_data'][0])[1] : 'unreachable';
echo 'open=', $open ? implode(',', $open) : 'none', ' git-preview=', $back, "\n";
PHP
# what repository code sees of the request headers
echo '<?php echo json_encode(array_filter($_SERVER, fn($k) => str_starts_with($k, "HTTP_"), ARRAY_FILTER_USE_KEY)), "\n";' \
  > "$TMP/work/headers.php"
mkdir "$TMP/work/sub" && echo '<p>sub</p>' > "$TMP/work/sub/index.html"
g -C "$TMP/work" add . && g -C "$TMP/work" commit -q -m main
g -C "$TMP/work" checkout -q -b feat/smoke
echo '<?php echo "<h1>smoke feat, PHP computes ", 6 * 7, "</h1>\n";' > "$TMP/work/index.php"
g -C "$TMP/work" commit -q -am feat
g -C "$TMP/work" push -q "$TMP/srv/site.git" main feat/smoke
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=remote -addext subjectAltName=DNS:remote \
  -keyout "$TMP/key.pem" -out "$TMP/cert.pem" 2>/dev/null
cp scripts/smoke-remote.py "$TMP/"
chmod -R a+rX "$TMP"
# the token file exactly as the README says: mode 0600, owned by the uid git-preview runs as
chmod 600 "$TMP/git_token"
own() { docker run --rm --platform "$PLATFORM" --user 0 --entrypoint chown -v "$TMP:/t" "$IMAGE" "$1" "/t/$2"; }
own 10001 git_token
# something listening on the Docker host itself, which `web` must not reach
HOST_PORT=$((20000 + RANDOM % 20000))

# the example file as it is shipped; only image, platform, test remote and a local port differ
cat > "$TMP/override.yaml" <<EOF
services:
  git-preview:
    image: $IMAGE
    platform: $PLATFORM
    environment:
      REPO_URL: https://remote/site.git
      GIT_SSL_CAINFO: /smoke-cert.pem
      FETCH_INTERVAL_SECS: "0"
      RUST_LOG: git_preview=debug
    volumes: ["$TMP/cert.pem:/smoke-cert.pem:ro"]
    ports: ["127.0.0.1::8080"]
    networks: [proxy, php, remote]
    depends_on: [remote]
  web:
    image: $IMAGE
    platform: $PLATFORM
  remote:
    image: python:3.13-alpine
    command: [sh, -c, "apk add -q git git-daemon && git config --system safe.directory '*' && exec python /smoke/smoke-remote.py /smoke/srv /smoke/cert.pem /smoke/key.pem /smoke/git_token"]
    volumes: ["$TMP:/smoke:ro"]
    networks: [remote]
    healthcheck: { test: [CMD, nc, -z, 127.0.0.1, "443"], interval: 1s, retries: 90 }
  hostsvc:
    image: python:3.13-alpine
    command: [python, -m, http.server, "$HOST_PORT", --directory, /tmp]
    network_mode: host
    healthcheck: { test: [CMD, nc, -z, 127.0.0.1, "$HOST_PORT"], interval: 1s, retries: 30 }
secrets:
  git_token:
    file: $TMP/git_token
networks:
  proxy:
    external: false
  remote: {}
EOF

arch=$(docker image inspect --platform "$PLATFORM" "$IMAGE" --format '{{.Architecture}}' 2>/dev/null ||
  docker image inspect "$IMAGE" --format '{{.Architecture}}')
log "image $IMAGE platform $PLATFORM (architecture $arch)"
[ "linux/$arch" = "$PLATFORM" ] || { echo "wrong architecture: $arch" >&2; exit 1; }

fail() { echo "SMOKE FAILED: $*" >&2; dc logs >&2 || true; exit 1; }
dc up -d --wait remote >/dev/null 2>&1 || fail "test remote"
dc up -d --wait hostsvc >/dev/null 2>&1 || fail "host service"
dc up -d git-preview web >/dev/null 2>&1 || fail "compose up"
PORT=$(dc port git-preview 8080 | sed 's/.*://')
BASE="http://127.0.0.1:$PORT"
for _ in $(seq 1 90); do
  curl -fsS "$BASE/_preview/health" >/dev/null 2>&1 && break
  sleep 1
done
[ "$(curl -fsS "$BASE/_preview/health")" = ok ] || fail health
[ "$(dc exec -T git-preview id -u)" = 10001 ] || fail "git-preview not running as uid 10001"
[ "$(dc exec -T web id -u)" = 10002 ] || fail "web not running as uid 10002"

# private repository, PHP of main and of a branch
main=$(curl -fsS "$BASE/") || fail "default stand"
log "GET /                -> $main"
echo "$main" | grep -q 'smoke main, PHP 8 computes 42' || fail "PHP of main"
hdr=$(curl -sS -o /dev/null -D - "$BASE/?git=feat%2Fsmoke")
echo "$hdr" | grep -qi '^location: /' || fail "redirect"
cookie=$(echo "$hdr" | tr -d '\r' | sed -n 's/^[Ss]et-[Cc]ookie: \(preview_ref=branch:feat\/smoke\).*/\1/p')
[ -n "$cookie" ] || fail "cookie"
feat=$(curl -fsS -H "Cookie: $cookie" "$BASE/") || fail "selected stand"
log "GET /?git=feat/smoke -> $feat"
echo "$feat" | grep -q 'smoke feat, PHP computes 42' || fail "PHP of the branch"
[ "$(curl -fsS "$BASE/style.css")" = 'body{}' ] || fail "static file"
[ "$(curl -s -o /dev/null -w '%{http_code}' "$BASE/?git=..%2Fx")" = 400 ] || fail "invalid ref"

seen=$(curl -fsS -H 'Cf-Access-Jwt-Assertion: proxy-login' -H 'X-Forwarded-Access-Token: proxy-login' \
  -H 'X-App: keep' "$BASE/headers.php") || fail "headers"
if echo "$seen" | grep -q proxy-login; then fail "login header of the proxy reaches PHP: $seen"; fi
echo "$seen" | grep -q '"HTTP_X_APP":"keep"' || fail "control: application header lost"
[ "$(curl -s -o /dev/null -w '%{http_code} %{redirect_url}' "$BASE/sub")" = "301 $BASE/sub/" ] || fail "folder without slash"

# the token must stay out of reach of the PHP container
dc exec -T git-preview grep -q "$TOKEN" /run/secrets/git_token || fail "control: git-preview has no token"
probe=$(curl -fsS "$BASE/probe.php") || fail "probe"
log "probe.php in web     -> $probe"
echo "$probe" | grep -Eq '^uid=10002 files_read=[0-9]{2,} hits=none secret=absent clone=absent writable=no$' ||
  fail "token reachable from PHP"
[ "$(curl -s -o /dev/null -w '%{http_code}' "$BASE/leak.txt")" = 404 ] || fail "symlink to the secret served"
web_id=$(dc ps -q web)
if docker inspect "$web_id" | grep -q "$TOKEN"; then fail "token in the configuration of web"; fi
mounts=$(docker inspect "$web_id" --format '{{range .Mounts}}{{.Destination}}:{{.RW}} {{end}}')
log "mounts of web        -> $mounts"
[ "$mounts" = '/data/stands:false ' ] || fail "web may only mount the states, read-only"
if dc exec -T web getent hosts remote >/dev/null; then fail "web reaches the repository host"; fi
# repository code connects neither to the Docker host, the internet, nor back into git-preview
hosts=$(dc exec -T hostsvc ip -4 -o addr | awk '$2 != "lo" { sub("/.*", "", $4); print $4 }' | paste -sd, -)
[ -n "$hosts" ] || fail "control: no address of the Docker host"
reach=$(curl -fsS "$BASE/reach.php?hosts=$hosts&port=$HOST_PORT") || fail "reach"
log "reach.php in web     -> $reach"
[ "$reach" = "open=none git-preview=403" ] || fail "repository code reaches further than it should"
# The same rule on a Linux file system for certain (the macOS file sharing does not enforce owners):
# a token file of mode 0600 is read only by its owner
VOLUME="$PROJECT-token"
as_root() { docker run --rm --platform "$PLATFORM" --user 0 --entrypoint sh -v "$VOLUME:/s" "$IMAGE" -c "$1"; }
start() { # a few seconds are enough: with an unreachable remote the service would keep running
  docker run --rm --platform "$PLATFORM" --entrypoint timeout -e REPO_URL=https://example.invalid/site.git \
    -e GIT_TOKEN_FILE=/s/token -e DATA_DIR=/tmp/data -v "$VOLUME:/s:ro" "$IMAGE" 5 git-preview 2>&1 || true
}
docker volume create "$VOLUME" >/dev/null
as_root 'printf "x\n" > /s/token && chmod 600 /s/token && chown 10001 /s/token'
out=$(start)
echo "$out" | grep -q 'listening on' || fail "token file 0600 of uid 10001 not accepted: $out"
as_root 'chown 0 /s/token'
out=$(start)
echo "$out" | grep -q 'chown 10001' || fail "no refusal and hint for a token file of another user: $out"
log "token file           -> 0600 of uid 10001 works, of root: refused with a hint"
# nor in the log or the data volume (the image is built before this token exists)
if dc logs 2>/dev/null | grep -F "$TOKEN" >/dev/null; then fail "token in a log"; fi
if dc exec -T git-preview grep -rq "$TOKEN" /data; then fail "token in the data volume"; fi
# main and feat/smoke: two stands of hard links; the unchanged file is the same file in both
dc exec -T git-preview sh -c 'set -- /data/stands/*/style.css; [ "$#" -eq 2 ] && [ "$1" -ef "$2" ] && [ "$(stat -c %h,%a "$1")" = 3,444 ]' ||
  fail "stands of hard links"
log "stands               -> style.css is one read-only file, linked by the store and both stands"
# both services come back when their process ends (`restart: unless-stopped`)
for service in git-preview web; do
  id=$(dc ps -q "$service")
  dc exec -T "$service" sh -c 'kill 1' || true
  for _ in $(seq 1 60); do
    [ "$(docker inspect "$id" --format '{{.RestartCount}} {{.State.Running}}')" = '1 true' ] && break
    sleep 1
  done
  [ "$(docker inspect "$id" --format '{{.RestartCount}} {{.State.Running}}')" = '1 true' ] || fail "$service not restarted"
done
log "restart              -> git-preview and web came back"
log "SMOKE OK $PLATFORM"
