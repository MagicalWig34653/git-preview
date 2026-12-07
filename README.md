# git-preview

Preview any branch, pull request or commit of one Git repository in the browser.
Open `https://git-preview.example.com/?git=pr-12` once: the service sets a cookie, redirects to the
same URL without the parameter and from then on serves that state under `/`, so absolute paths work.
No banner, the preview looks like the real site.

> **Warning:** whoever can push a branch or open a pull request decides what this service serves.
> Use it only for your own or trusted repositories and only behind a reverse proxy with login.

Status: skeleton. Static files are served by the service itself; PHP, private repositories (token),
webhook and status page follow. Open questions to the project owner: one `git worktree` per state
vs. hard-linked directories (A), and one vs. two containers (B); see `docs/konzept.md`, section 10.

## Run it

The image `ghcr.io/magicalwig34653/git-preview` is public (multi-arch, `linux/amd64` and `linux/arm64`),
no login is needed to pull it:

```sh
docker pull ghcr.io/magicalwig34653/git-preview:latest
```

To build it yourself instead, use `docker build -t ghcr.io/magicalwig34653/git-preview:latest .`.

Then copy [`compose.example.yaml`](compose.example.yaml) to `compose.yaml`, set `REPO_URL` to your
repository and start it:

```sh
cp compose.example.yaml compose.yaml   # then edit REPO_URL in compose.yaml
docker network create proxy            # once; skip if your reverse proxy already has this network
docker compose up -d                   # uses compose.yaml
```

- The service listens on port 8080 **inside** the Docker network `proxy` and publishes no port on
  the host on purpose. Your reverse proxy (TLS and login) joins the same network and forwards
  `https://git-preview.example.com` to `http://git-preview:8080`.
- Only for a quick local test without a proxy: add `ports: ["127.0.0.1:8080:8080"]` and open
  `http://localhost:8080/`. The cookie is marked `Secure`; Chrome and Firefox accept it on `localhost`.
- Health check: `GET /_preview/health` returns `ok`.
- Only public repositories for now; a token for private ones is planned (see `docs/konzept.md`).
- Error pages (invalid or unknown branch/PR/commit, missing page, service busy) are short English
  texts like the rest of the project; each one links `/?git=-` back to the default state.

## Usage


| URL | Meaning |
|---|---|
| `?git=pr-12` | pull request 12 (`refs/pull/12/head`) |
| `?git=9f8e7d6` | commit, 7 to 40 hex chars, must be reachable from a branch or PR |
| `?git=feat%2Fmenu` | branch `feat/menu` |
| `?git=branch:abc1234` | branch whose name looks like a commit |
| `?git=-` | clear the cookie, back to `DEFAULT_REF` (every error page links it) |
| no parameter, no cookie | `DEFAULT_REF` |

The cookie holds the full commit id, so a link shows a fixed state. After a new push, open `?git=…` again.

## Configuration (environment only)

| Variable | Default | Meaning |
|---|---|---|
| `REPO_URL` | required | repository URL without credentials |
| `DATA_DIR` | `/data` | working directory (volume) |
| `LISTEN` | `0.0.0.0:8080` | listen address |
| `DEFAULT_REF` | `main` | branch served without cookie; its state is always kept |
| `REF_PARAM` | `git` | name of the URL parameter |
| `COOKIE_NAME` | `preview_ref` | name of the cookie |
| `DOCROOT_SUBDIR` | empty | subdirectory used as document root (e.g. `public`) |
| `MAX_REFS` | `20` | maximum number of states |
| `CLEANUP_DAYS` | `7` | remove a state after this many days without access |
| `MAX_DISK_MB` | `2048` | limit for `DATA_DIR` (clone and states) |
| `FETCH_INTERVAL_SECS` | `30` | fetch refs from the remote at most this often |

## Storage

One bare, blobless clone (`--filter=blob:none`): history only, file contents are fetched when a state
needs them. One `git worktree` per state at `stands/<commit id>`. Limits: `MAX_REFS`, `CLEANUP_DAYS`,
`MAX_DISK_MB` (least recently used first; a new state that does not fit is rejected with 503).

## Development

```sh
cargo test                      # unit tests and end-to-end tests (needs git)
scripts/image-lokal.sh bauen    # multi-arch image (linux/amd64 + linux/arm64), local only
scripts/smoke.sh linux/arm64    # smoke test of the image per platform
```

## Kurz auf Deutsch

Vorschau-Server für jeden Git-Stand: `?git=<ref>` setzt ein Cookie, danach liefert `/` diesen Stand.
Nur für eigene Repos und nur hinter einer Anmeldung betreiben. Konzept: `docs/konzept.md`,
Entscheidungen: `docs/entscheidungen.md`.

License: MIT
