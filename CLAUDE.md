# Leitplanken für dieses Repo

- **Öffentliches Repo.** Keine Kunden-URLs, Kundennamen, Tokens oder Server-Adressen in Code, Tests, Doku
  oder Commit-Nachrichten. Alles Betreiberspezifische ist ENV. Beispiele nur mit `example.com`.
- **Kein Deploy, keine Eingriffe an Live-Systemen** (kein Server, kein Reverse-Proxy).
- **Test zuerst rot.** Erst den Test schreiben und scheitern sehen, dann umsetzen, dann grün.
- **Jede Funktion mit echtem E2E-Test** (`tests/e2e.rs`: Programm als Prozess gegen ein lokales `file://`-Remote,
  für private Repos gegen ein lokales HTTP-Remote mit Anmeldung).
- **Images immer linux/amd64 + linux/arm64** (ein Multi-Arch-Manifest), Push nur nach
  `ghcr.io/magicalwig34653/git-preview` mit `:<kurzer sha>` und `:latest`, erst nach grünen Tests und Smokes.
- Git nur als Argumentliste aufrufen (`tokio::process::Command`), nie über eine Shell; Verzeichnisnamen nur
  aus Commit-IDs von Git, nie aus der Eingabe.
- Entscheidungen kurz in `docs/entscheidungen.md`; Konzept in `docs/konzept.md`.
- Commits gezielt mit `git add <pfade>`, nie `git add -A`. Nur eigene Container (Präfix `git-preview-`).

## Befehle

- `cargo test` – Einheiten- und E2E-Tests (braucht `git` und `php-fpm`, sonst `PHP_FPM_BIN` setzen)
- `cargo fmt --check && cargo clippy --all-targets -- -D warnings`
- `~/Development/orchestrator/tools/sparsam scripts/image-lokal.sh bauen` – Multi-Arch-Image lokal, ohne Push
- `scripts/smoke.sh linux/amd64|linux/arm64 [image]` – Smoke-Test des Images je Architektur
