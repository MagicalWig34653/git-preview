# git-preview: jeder Git-Stand live im Browser

Ein generischer Vorschau-Server für statische und PHP-Repos, zum Selbst-Hosten.
Fassung 5, Stand 05.12.2026. Umsetzung in **Rust**. Lizenz MIT. Was davon gebaut ist, steht in
Abschnitt 8; was entschieden und was noch offen ist, in Abschnitt 10.

## 1. Worum es geht

Ein Container zeigt *jeden* Stand eines Git-Repos im Browser: einen Pull Request, einen Branch oder
einen Commit. Ein Link wie `https://git-preview.example.com/?git=pr-12` genügt, ohne Upload und ohne
eigene Subdomain je Stand. Der Dienst setzt ein Cookie, leitet auf dieselbe Adresse ohne Parameter
um und liefert danach unter `/` genau diesen Stand aus, damit absolute Pfade in der Seite
funktionieren. Es gibt kein Banner: die Vorschau sieht aus wie die echte Seite.

| Gesetzt | Festlegung |
|---|---|
| Projekt | Eigenes, öffentliches, generisches Projekt. Nichts deutet auf ein bestimmtes Unternehmen, eine Domain, IP oder ein Repo hin. Beispiele nur mit `example.com`. |
| Konfiguration | Nur Umgebungsvariablen (ENV), keine Konfigurationsdatei im Image (Abschnitt 6). |
| Zugang | Nicht im Container. Ein Reverse-Proxy mit Anmeldung und TLS steht davor. Der Dienst setzt zusätzlich `X-Robots-Tag: noindex, nofollow`. |
| Stände | `pr-<n>`, Commit (7 bis 40 Hex-Zeichen) oder Branch. Nur Refs, die es im Remote gibt; nie ein Pfad aus der Eingabe. |
| Speicher | Ein bares, blobloses Repo (`--filter=blob:none`), je Stand ein Verzeichnis, benannt nach der 40-stelligen Commit-ID (Abschnitt 5). |
| Betrieb | Eine Compose-Datei, Image bei GHCR für `linux/amd64` und `linux/arm64`, Tags `:<kurzer sha>` und `:latest`. Kein Deploy durch das Projekt. |

*Nicht Teil:* Bauen von Anwendungen (kein `npm build`, kein Composer), Datenbanken,
Vergleichsansicht zweier Stände, Anmeldung, TLS.

## 2. Bedienung

| Aufruf | Bedeutung | Prüfung (nur gegen das Remote) |
|---|---|---|
| `?git=pr-12` | Pull Request 12, aktueller Kopf | `refs/pull/12/head` muss existieren |
| `?git=9f8e7d6` | Commit, 7 bis 40 Hex-Zeichen | eindeutig und von einem Branch oder PR erreichbar |
| `?git=feat%2Fmenu` | Branch, URL-kodiert | `refs/heads/feat/menu` muss existieren |
| `?git=branch:abc1234` | Branch, dessen Name wie ein Commit aussieht | wie Branch |
| `?git=-` | Cookie löschen | – |
| ohne Parameter, ohne Cookie | `DEFAULT_REF` (z. B. `main`), aktueller Stand | – |

Parametername (`REF_PARAM`, Vorgabe `git`) und Cookie-Name (`COOKIE_NAME`) sind einstellbar. Der
Parameter funktioniert auf jeder Unterseite (`/contact.php?git=feat%2Fmenu`); Pfad und übrige
Parameter bleiben bei der Umleitung erhalten, das `#fragment` behält der Browser. *Cookie:* Wert ist
die 40-stellige Commit-ID (ein Link zeigt also einen unveränderlichen Stand),
`Secure; HttpOnly; SameSite=Lax; Path=/`, 24 Stunden. Nach einem neuen Push erneut `?git=…` aufrufen.
Der Pfad-Präfix `/_preview/` ist reserviert (Gesundheit, später Status und Webhook).

## 3. Technik (Rust)

Ein Programm `git-preview`, geschrieben in Rust (Edition 2024) mit **tokio** (asynchrone Laufzeit)
und **axum** (HTTP), aufgebaut wie die übrigen Rust-Dienste des Betreibers (z. B. ein
Newsletter-Dienst): ein statisches Binary, ein schlankes Image ohne Root.

| Baustein | Aufgabe |
|---|---|
| `config` | Liest alle Einstellungen aus der Umgebung, prüft Pflichtwerte und Zahlen beim Start. |
| `refs` | Prüft die Eingabe von `?git=` rein syntaktisch (Abschnitt 7) und ordnet sie einer Art zu: PR, Commit, Branch, Löschen. Keine Ein- oder Ausgabe, voll durch Einheitentests abgedeckt. |
| `repo` | Spricht mit Git, nur als Argumentliste über `tokio::process::Command`, nie über eine Shell, mit `GIT_TERMINAL_PROMPT=0`. Legt das bare, blobless Repo an, holt Refs (höchstens alle `FETCH_INTERVAL_SECS`), löst eine Eingabe gegen die lokalen Kopien der Remote-Refs zu einer Commit-ID auf, legt Stände an und entfernt sie. Alle schreibenden Git-Schritte laufen nacheinander hinter einer Sperre. |
| `state` | Merkt sich je Stand Anlage und letzten Aufruf in `/data/state.json` und entscheidet beim Aufräumen, welche Stände gehen (reine Funktion mit Zeit als Argument, dadurch ohne Warten testbar). |
| `server` | axum-Router: `?git=` → Auflösen → Stand anlegen → `302` mit Cookie; sonst Auslieferung der Datei aus dem Stand im Cookie, ohne Cookie aus `DEFAULT_REF`. Feste, neutrale Fehlerseiten (400, 404, 503), nie mit Pfad, Token oder Git-Ausgabe. |

**Ablauf.** (1) Browser ruft `/?git=pr-12`. (2) `repo` holt die Refs (gedrosselt), (3) löst
`refs/pull/12/head` zur Commit-ID auf, (4) legt den Stand `/data/stands/<sha>/` an, falls er fehlt,
(5) `state` merkt den Aufruf, das Aufräumen läuft. (6) Antwort `302` auf dieselbe Adresse ohne
`git=`, mit `Set-Cookie`. (7) Jeder weitere Aufruf liest das Cookie, prüft es auf
`^[0-9a-f]{40}$` und liefert die Datei aus `/data/stands/<sha>/<DOCROOT_SUBDIR>/<pfad>`.

**Auslieferung.** Im Grundgerüst liefert der Rust-Dienst die Dateien selbst aus (entspricht
`RUNTIME=static`), mit MIME-Typ nach Dateiendung, `index.html` für Verzeichnisse, ohne Symlinks zu
folgen, die aus dem Stand führen. Für PHP-Repos ist ein zweiter Container `web` (nginx plus PHP-FPM,
Volume nur lesend, kein Token) vorgeschlagen; der Rust-Dienst bliebe dann der Teil, der Refs holt,
Stände anlegt und das Cookie setzt, und führte nie Code aus dem Repo aus. Ob es dazu kommt, ist
Frage B in Abschnitt 10.

**Abhängigkeiten.** `axum`, `tokio`, `serde`/`serde_json`, `mime_guess`, `form_urlencoded`,
`tracing`. Für Tests `reqwest` und `tempfile`. Git selbst ist im Image enthalten (`git` aus Debian
bookworm), weil blobless Klone und Worktrees die Git-Logik brauchen; eine Git-Bibliothek in Rust
(gix, git2) bildet Promisor-Nachladen und Worktrees nicht vollständig ab.

**Tests.** Einheitentests für `refs` und `state`; End-to-End-Tests starten das echte Binary als
Prozess gegen ein lokales Test-Remote (`file://`, mit Branches und `refs/pull/*`) und prüfen
`?git=` → `302` → Cookie → `/` liefert den Stand, Wechsel, Unterseiten, ungültige und unbekannte
Refs sowie die Grenzen. CI: GitHub Actions mit `cargo fmt --check`, `cargo clippy -D warnings`,
`cargo test`.

## 4. Volume `data`

| Pfad | Inhalt |
|---|---|
| `/data/repo.git` | bares, blobloses Repo; nur der Dienst schreibt |
| `/data/stands/<sha>/` | ein Stand je Commit-ID (Abschnitt 5) |
| `/data/state.json` | je Stand Anlage und letzter Aufruf |

## 5. Speicher

(1) *Ein* Klon, bare und blobless: die Historie liegt einmal da (gemessen 0,6 MB statt 176 MB für ein
Beispielrepo mit großen Bildern), Dateiinhalte kommen erst, wenn ein Stand sie braucht. (2) Je Stand
ein Verzeichnis `stands/<sha>/`. Gebaut ist derzeit ein `git worktree` je Stand. Die Alternative,
Verzeichnisse aus harten Links auf einen gemeinsamen Dateispeicher, ist noch nicht entschieden
(Abschnitt 10, Frage A). Das Anlegen ist in einer Funktion gekapselt, ein Wechsel betrifft nur sie. (3) Grenzen per ENV: `MAX_REFS`, `CLEANUP_DAYS`, `MAX_DISK_MB`; der Stand von
`DEFAULT_REF` bleibt immer.

*Messung (Beispielrepo mit großen Bildern, 295 Commits, 63 MB je Stand, 20 Stände):* als Worktrees 1.247 MB (dicht) bzw. 751 MB
(gestreut) an Dateien, mit harten Links 186 bis 299 MB samt Klon. `MAX_DISK_MB` begrenzt in jedem
Fall; Vorgabe 2048 MB.

*Aufräumen.* Nach jedem neu angelegten Stand und stündlich entfernt der Dienst einen Stand, wenn er
seit `CLEANUP_DAYS` Tagen nicht aufgerufen wurde, wenn mehr als `MAX_REFS` Stände da sind (der am
längsten nicht aufgerufene zuerst) und wenn `MAX_DISK_MB` für `/data` überschritten ist (gleiche
Reihenfolge, bis die Grenze wieder eingehalten wird). Passt ein neuer Stand nicht unter
`MAX_DISK_MB`, wird er wieder entfernt und abgelehnt (neutrale Seite, 503). Geschlossene PRs
verschwinden ohne Webhook über Tage und Grenzen (Abschnitt 10, Punkt 7).

## 6. Konfiguration: nur ENV

| Variable | Vorgabe | Bedeutung |
|---|---|---|
| `REPO_URL` | Pflicht | URL des Repos ohne Zugangsdaten (`https://github.com/example/site.git`) |
| `DATA_DIR` | `/data` | Arbeitsordner (Volume) |
| `LISTEN` | `0.0.0.0:8080` | Adresse und Port |
| `DEFAULT_REF` | `main` | Branch ohne Cookie; sein Stand bleibt immer erhalten |
| `REF_PARAM` | `git` | Name des URL-Parameters |
| `COOKIE_NAME` | `preview_ref` | Name des Cookies |
| `DOCROOT_SUBDIR` | leer | Unterordner des Repos als Dokumentwurzel (z. B. `public`) |
| `MAX_REFS` | `20` | Höchstzahl der Stände |
| `CLEANUP_DAYS` | `7` | Stand ohne Aufruf nach so vielen Tagen löschen |
| `MAX_DISK_MB` | `2048` | Obergrenze für `/data` (Klon und Stände) |
| `FETCH_INTERVAL_SECS` | `30` | Refs höchstens so oft vom Remote holen |
| `GIT_TOKEN_FILE` / `GIT_TOKEN` | leer | *später:* Token für private Repos über einen `GIT_ASKPASS`-Helfer, nie in der Remote-URL |
| `ALLOWED_REFS` | leer | *später:* Regex gegen den Ref-Namen (z. B. `^(main\|feat/.*\|pr-[0-9]+)$`); ein Commit nur, wenn ein erlaubter Ref ihn enthält |
| `WEBHOOK_SECRET` / `WEBHOOK_SECRET_FILE` | leer | *später:* gesetzt nimmt `POST /_preview/webhook` (HMAC-SHA256, `X-Hub-Signature-256`) `push` und `pull_request` an, holt sofort die Refs und löscht den Stand eines geschlossenen PRs; leer antwortet der Pfad 404 |
| `OVERLAY_DIR` | leer | *später:* nur lesend eingehängter Ordner, dessen Dateien beim Anlegen in jeden Stand kopiert werden (Konfigurationsdateien, die nicht im Repo liegen). Fremder Code im Stand kann sie lesen: nur Test-Zugangsdaten hineinlegen |
| `RUNTIME` | `static` | *später:* `php` startet nginx und PHP-FPM im zweiten Container `web`, falls Frage B in Abschnitt 10 so entschieden wird; die PHP-Version kommt über den Image-Tag |

## 7. Sicherheit

*Wer ein öffentliches Repo betreibt, führt fremden Code aus.* Die README sagt das oben: nur für
eigene oder vertrauenswürdige Repos und nur hinter einer Anmeldung.

| Regel | Umsetzung |
|---|---|
| Ref-Eingabe | Erlaubt sind nur `^pr-[0-9]{1,7}$`, `^[0-9a-f]{7,40}$`, `branch:<name>` und Branch-Namen nach den Regeln von `git check-ref-format` (≤ 100 Zeichen, ohne `..`, `@{`, `//`, Steuerzeichen, Leerzeichen, `~^:?*[\`, führenden Bindestrich, `.lock`-Ende). Danach nur, was es als Remote-Ref gibt. Verzeichnisname ist immer die Commit-ID aus Git, nie die Eingabe. Git nur als Argumentliste mit `--end-of-options`, ohne Shell. |
| Cookie | Nur `^[0-9a-f]{40}$` wird angenommen, sonst gilt `DEFAULT_REF`. |
| Pfade | Kein `..` in der Anfrage; die aufgelöste Datei muss im Stand liegen (kanonischer Pfad), Symlinks aus dem Stand heraus werden nicht ausgeliefert. |
| Fehlerseiten | Feste Texte, nie mit Pfad, Token oder Git-Ausgabe. Eigene Texte für ungültige Eingabe (400), unbekannten Stand (404), fehlende Seite im gewählten Stand (404) und „nicht verfügbar“ (503); jede Seite verlinkt den Rückweg `/?git=-`. |
| Container | Ohne Root (feste UID), `read_only: true`, `cap_drop: [ALL]`, `no-new-privileges`, `tmpfs` für `/tmp`; nur ein Port, nur im Proxy-Netz. |
| Suchmaschinen, Cache | `X-Robots-Tag: noindex, nofollow`, `/robots.txt` mit `Disallow: /`, `Cache-Control: no-store`. |

## 8. Lieferumfang des Grundgerüsts

- `src/` (Rust), Tests in `tests/` (End-to-End gegen ein `file://`-Remote) und als Einheitentests.
- `Dockerfile` (Cross-Build auf der Build-Plattform, Laufzeit Debian slim mit `git`, ohne Root).
- `.github/workflows/ci.yml`: fmt, clippy, test; danach je Architektur ein Image-Bau auf einem
  passenden Runner (amd64, arm64) mit Smoke-Test (`scripts/smoke.sh`), ohne Push. Der Push nach GHCR
  (`:<kurzer sha>`, `:latest`, ein Multi-Arch-Manifest) läuft vorerst lokal nach grünen Smokes
  (`scripts/image-lokal.sh`).
- `compose.example.yaml` mit `example.com` als Platzhalter.

## 9. Reihenfolge danach

(1) Token für private Repos (`GIT_TOKEN_FILE`, Askpass-Helfer, Kanarien-Test). (2) Je nach
Antwort auf Frage B: zweiter Container `web` mit nginx und PHP-FPM. (3) `ALLOWED_REFS`,
Statusseite, Webhook (optional, Punkt 7), `OVERLAY_DIR`. (4) Je nach Antwort auf Frage A:
Zusammenlegung gleicher Dateien über harte Links. (5) Image-Push aus GitHub Actions.

<!--raw-typst #pagebreak()-->

## 10. Entscheidungen

Ein Review mit acht Punkten wurde am 05.12.2026 angenommen. Die Punkte 1 bis 3 und 6 bis 8 gelten
damit wie empfohlen. Bei den Punkten 4 und 5 widerspricht der danach erteilte Bauauftrag („je Stand
ein Worktree“, Grundgerüst als ein Dienst) der Empfehlung des Reviews. Welcher Stand gilt, ist
deshalb **nicht entschieden**, sondern als Frage an den Projektinhaber gestellt (unter der Tabelle).
Gebaut ist bis zur Antwort der Stand des Bauauftrags.

| # | Punkt | Stand | Festlegung |
|---|---|---|---|
| 1 | Name | entschieden | `git-preview`, passt zu `?git=`. |
| 2 | Alter Entwurf für einen Vorschau-Server im Repo einer Anwendung | entschieden | Wird geschlossen; dieses Projekt ersetzt ihn. Betrifft nicht dieses Repo. |
| 3 | Speicher | entschieden | 186 bis 299 MB für 20 Stände (gemessen, Abschnitt 5) werden angenommen; `MAX_DISK_MB` begrenzt. Kein zusätzliches Aufräumen des Klons. |
| 4 | `git worktree` oder Verzeichnisse aus harten Links | **Frage A** | Review-Empfehlung: harte Links. Bauauftrag und gebaut: `git worktree` je Stand. |
| 5 | Ein oder zwei Container | **Frage B** | Review-Empfehlung: zwei Container aus einem Image. Gebaut: ein Dienst, der statische Dateien selbst ausliefert. |
| 6 | `OVERLAY_DIR` | entschieden | Bleibt als Einstellung (Abschnitt 6), noch nicht gebaut. |
| 7 | Geschlossene PRs | entschieden | Anfangs ohne Webhook: Ein geschlossener PR verschwindet nach `CLEANUP_DAYS` ohne Aufruf oder früher über die Grenzen. Der Webhook bleibt als Option. |
| 8 | Anwendungen, die Zugangsdaten eines Live-Systems bräuchten (z. B. Formulare) | entschieden | Sache des Betreibers: Er legt eigene Konfigurationsdateien über `OVERLAY_DIR` ein, nur für eigene Branches. Das Projekt selbst bringt keine Zugangsdaten mit. |

**Frage A (Punkt 4): Wie entsteht ein Stand auf der Platte?**

- *Empfehlung:* Verzeichnisse aus harten Links auf einen gemeinsamen Dateispeicher. Gleiche Dateien
  liegen nur einmal da: 20 Stände brauchen gemessen 186 bis 299 MB statt 751 bis 1.247 MB. Nachteil:
  mehr eigener Code, Dateien in den Ständen müssen schreibgeschützt sein.
- *Andere Möglichkeit:* `git worktree` je Stand, so wie gebaut. Einfach und von Git verwaltet, aber
  jeder Stand belegt seinen vollen Platz; `MAX_DISK_MB` begrenzt das.
- Ein Wechsel betrifft nur die Funktion, die einen Stand anlegt (`Repo::ensure_stand`).

**Frage B (Punkt 5): Ein oder zwei Container?**

- *Empfehlung:* zwei Container aus einem Image, sobald PHP oder ein Token für private Repos dazukommt:
  ein Dienst, der das Token kennt, Refs holt und Stände anlegt, aber nie Code aus dem Repo ausführt,
  und `web` (nginx, PHP-FPM) ohne Token mit nur lesendem Volume. Bis dahin reicht der gebaute eine
  Dienst, weil er weder ein Token kennt noch Code ausführt.
- *Andere Möglichkeit:* dauerhaft ein Container. Einfacher im Betrieb, aber Code aus einem PR könnte
  dann an das Token kommen.

Außerdem offen: Das Image `ghcr.io/magicalwig34653/git-preview` ist derzeit **privat**. Bis es
öffentlich ist, baut man es selbst aus dem `Dockerfile` (README, Abschnitt „Run it“).
