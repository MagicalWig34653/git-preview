# git-preview

Preview any branch, pull request or commit of one Git repository in the browser.
Open `https://git-preview.example.com/?git=pr-12` once: the service sets a cookie, redirects to the
same URL without the parameter and from then on serves that state under `/`, so absolute paths work.
No banner, the preview looks like the real site.

> **Warning:** whoever can push a branch or open a pull request decides what this service serves.
> Use it only for your own or trusted repositories and only behind a reverse proxy with login.
> With PHP, that code also runs on your host (in its own container) and can read every checked-out state.

Status: static and PHP sites, public and private repositories. Webhook and status page follow
(decisions: `docs/entscheidungen.md`).

## Run it

The image `ghcr.io/magicalwig34653/git-preview` is **private for now**. Until it is public, build it
yourself from the `Dockerfile`:

```sh
docker build -t ghcr.io/magicalwig34653/git-preview:latest .
```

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
- Error pages (invalid or unknown branch/PR/commit, missing page, service busy) are short English
  texts like the rest of the project; each one links `/?git=-` back to the default state.

## Private repository

Create a token that can only **read** this one repository (GitHub: fine-grained personal access token
with *Contents: read*, plus *Pull requests: read* for `?git=pr-<n>`). Put it into the file `git_token`
next to `compose.yaml`; `git-preview` runs as uid 10001 and must be able to read it:

```sh
( umask 077; cat > git_token )          # paste the token, then Ctrl-D
sudo chown 10001 git_token
```

`compose.example.yaml` mounts it as a Docker secret into `git-preview` only. The token is not part of
the image and is never written to the Git configuration, the volumes, the log or a page; it is only
sent over https to the host of `REPO_URL`. The file is read each time Git asks, so a new token written into it needs no restart.
For a public repository remove `GIT_TOKEN_FILE` and both `secrets` blocks.

## PHP: two containers, one image

| Container | Does | Has |
|---|---|---|
| `git-preview` | fetches, creates states, sets the cookie, serves static files, passes `*.php` on | the token; never runs repository code |
| `web` | runs PHP (PHP-FPM 8.4 with curl, gd, mbstring, xml) | no token, no clone, only the states, read-only |

- `PHP_FPM=web:9000` switches PHP on. Without it only static files are served. Files ending in `.php`, `.phtml`, `.phar` or `.php5` and the like are never shown as source (other names, e.g. `.inc`, are ordinary files).
- `web` is on an internal network: previewed code cannot reach the internet or your proxy network.
  If your pages must call other services, add a network to `web` on purpose.
- Nothing is writable except `/tmp` (sessions, uploads). No database, no Composer, no build step,
  no URL rewriting (`.htaccess`, front controller).
- `Authorization: Basic` (the login of your reverse proxy) is not passed on to PHP.
- For a static site remove `PHP_FPM`, the `web` service and the `php` network.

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
| `REPO_URL` | required | repository URL without credentials (refused otherwise) |
| `GIT_TOKEN_FILE` | empty | file with a read-only token for a private repository; needs an https `REPO_URL` |
| `PHP_FPM` | empty | `host:port` of the PHP-FPM container; empty = static files only |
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
needs them. Each state is a plain directory `stands/<commit id>` made of hard links into one file store
(`stands/.store`): a file that is the same in several states exists once. The files are read-only, and a
file no state uses any more is deleted. They are the files as committed: `.gitattributes` conversions
(such as `eol=crlf`) are not applied, submodules stay empty folders. Limits: `MAX_REFS`, `CLEANUP_DAYS`,
`MAX_DISK_MB` (each file counted once; least recently used state first; a new state that does not fit
is rejected with 503). `DATA_DIR` must be on a file system with hard links.

## Development

```sh
cargo test                      # unit tests and end-to-end tests (needs git and php-fpm)
scripts/image-lokal.sh bauen    # multi-arch image (linux/amd64 + linux/arm64), local only
scripts/smoke.sh linux/arm64    # compose.example.yaml with a private PHP repository, per platform
```

## Kurz auf Deutsch

Vorschau-Server für jeden Git-Stand: `?git=<ref>` setzt ein Cookie, danach liefert `/` diesen Stand.
Private Repos über ein nur lesendes Token (`GIT_TOKEN_FILE`), PHP in einem zweiten Container ohne Token.
Nur für eigene Repos und nur hinter einer Anmeldung betreiben. Konzept: `docs/konzept.md`,
Entscheidungen: `docs/entscheidungen.md`.

License: MIT
