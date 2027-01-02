# git-preview: jeder Git-Stand live im Browser

Ein generischer Vorschau-Server für statische und PHP-Repos, zum Selbst-Hosten.
Fassung 10, Stand 02.01.2027. Umsetzung in **Rust**. Lizenz AGPL-3.0-or-later. Was davon gebaut ist, steht in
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
| `?git=feat%2Fmenu` | Branch, URL-kodiert; folgt neuen Pushes | `refs/heads/feat/menu` muss existieren |
| `?git=branch:abc1234` | Branch, dessen Name wie ein Commit aussieht | wie Branch |
| `?git=-` | Cookie löschen | – |
| ohne Parameter, ohne Cookie | `DEFAULT_REF` (z. B. `main`), aktueller Stand | – |

Parametername (`REF_PARAM`, Vorgabe `git`) und Cookie-Name (`COOKIE_NAME`) sind einstellbar. Der
Parameter funktioniert auf jeder Unterseite (`/contact.php?git=feat%2Fmenu`); Pfad und übrige
Parameter bleiben bei der Umleitung erhalten, das `#fragment` behält der Browser. *Cookie:*
`Secure; HttpOnly; SameSite=Lax; Path=/`, 24 Stunden. Bei einem Branch ist der Wert `branch:<name>`
(prozentkodiert): Die Vorschau folgt dem Branch, auch nach einem Force-Push; der neue Stand erscheint
beim nächsten Laden, spätestens `FETCH_INTERVAL_SECS` nach dem Push. Ist der Branch gelöscht oder
umbenannt, sagt das eine Seite (404) und löscht das Cookie. Bei Commit und PR ist der Wert die 40-stellige Commit-ID
(fester Stand); nach einem neuen Push in einen PR erneut `?git=pr-<n>` aufrufen. `?git=` holt vorher
frisch (außer beim schon bekannten Commit); ist das Repo dabei nicht erreichbar, sagt das eine Seite
(503) statt eines alten Stands. Ein Commit-Link geht auch nach umgeschriebenem oder
gelöschtem Zweig weiter auf, solange der Stand noch da ist; ist er aufgeräumt und nicht mehr baubar,
sagt das dieselbe Seite (404), statt still `DEFAULT_REF` zu zeigen; der nächste Aufruf liefert den
Standard-Stand.
Der Pfad-Präfix `/_preview/` ist reserviert (Gesundheit, später Status und Webhook).

## 3. Technik (Rust)

Ein Programm `git-preview`, geschrieben in Rust (Edition 2024) mit **tokio** (asynchrone Laufzeit)
und **axum** (HTTP), aufgebaut wie die übrigen Rust-Dienste des Betreibers (z. B. ein
Newsletter-Dienst): ein statisches Binary, ein schlankes Image ohne Root.

| Baustein | Aufgabe |
|---|---|
| `config` | Liest alle Einstellungen aus der Umgebung, prüft Pflichtwerte und Zahlen beim Start. |
| `refs` | Prüft die Eingabe von `?git=` rein syntaktisch (Abschnitt 7) und ordnet sie einer Art zu: PR, Commit, Branch, Löschen. Keine Ein- oder Ausgabe, voll durch Einheitentests abgedeckt. |
| `repo` | Spricht mit Git, nur als Argumentliste über `tokio::process::Command`, nie über eine Shell, mit `GIT_TERMINAL_PROMPT=0`. Legt das bare, blobless Repo an, holt Refs (höchstens alle `FETCH_INTERVAL_SECS`, für `?git=` frisch), löst eine Eingabe gegen die lokalen Kopien der Remote-Refs zu einer Commit-ID auf, legt Stände an und entfernt sie. Alle schreibenden Git-Schritte laufen nacheinander hinter einer Sperre. |
| `state` | Merkt sich je Stand Anlage und letzten Aufruf in `/data/state.json` und entscheidet beim Aufräumen, welche Stände gehen (reine Funktion mit Zeit als Argument, dadurch ohne Warten testbar). |
| `server` | axum-Router: `?git=` → Auflösen → Stand anlegen → `302` mit Cookie; sonst Auslieferung der Datei aus dem Stand im Cookie, ohne Cookie aus `DEFAULT_REF`. Feste, neutrale Fehlerseiten (400, 404, 503), nie mit Pfad, Token oder Git-Ausgabe. |

**Ablauf.** (1) Browser ruft `/?git=pr-12`. (2) `repo` holt die Refs (gedrosselt), (3) löst
`refs/pull/12/head` zur Commit-ID auf, (4) legt den Stand `/data/stands/<sha>/` an, falls er fehlt,
(5) `state` merkt den Aufruf, das Aufräumen läuft. (6) Antwort `302` auf dieselbe Adresse ohne
`git=`, mit `Set-Cookie`. (7) Jeder weitere Aufruf liest das Cookie, prüft es (Commit-ID oder
`branch:<name>`, ein Branch wird zur aktuellen Commit-ID aufgelöst) und liefert die Datei aus `/data/stands/<sha>/<DOCROOT_SUBDIR>/<pfad>`.

**Auslieferung.** Statische Dateien liefert der Rust-Dienst selbst aus, mit MIME-Typ nach
Dateiendung, `index.php`/`index.html` für Verzeichnisse, ohne Symlinks zu folgen, die aus dem Stand
führen. Für PHP-Repos läuft aus demselben Image ein zweiter Container `web` (nur PHP-FPM, Stände nur
lesend, kein Token, internes Netz); der Dienst reicht `*.php` per FastCGI dorthin weiter und führt
selbst nie Code aus dem Repo aus. Dateien mit PHP-Endung werden nie als Quelltext ausgeliefert.

**Abhängigkeiten.** `axum`, `tokio`, `serde`/`serde_json`, `mime_guess`, `form_urlencoded`,
`tracing`. Für Tests `reqwest` und `tempfile`. Git selbst ist im Image enthalten (`git` aus Debian
trixie), weil blobless Klone die Git-Logik brauchen; eine Git-Bibliothek in Rust
(gix, git2) bildet das Promisor-Nachladen nicht vollständig ab.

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
ein Verzeichnis `stands/<sha>/` aus harten Links auf einen gemeinsamen, nur lesbaren Dateispeicher
`stands/.store/`: Eine Datei, die in mehreren Ständen gleich ist, liegt einmal da und verschwindet,
wenn kein Stand sie mehr nutzt. (3) Grenzen per ENV: `MAX_REFS`, `CLEANUP_DAYS`, `MAX_DISK_MB`; der Stand von
`DEFAULT_REF` bleibt immer.

*Messung (Beispielrepo mit großen Bildern, 295 Commits, 63 MB je Stand, 20 Stände):* als Worktrees (frühere Fassung) 1.247 MB (dicht) bzw. 751 MB
(gestreut) an Dateien, mit harten Links 186 bis 299 MB samt Klon. `MAX_DISK_MB` begrenzt in jedem
Fall; Vorgabe 2048 MB.

*Aufräumen.* Nach jedem neu angelegten Stand und stündlich entfernt der Dienst einen Stand, wenn er
seit `CLEANUP_DAYS` Tagen nicht aufgerufen wurde, wenn mehr als `MAX_REFS` Stände da sind (der am
längsten nicht aufgerufene zuerst) und wenn `MAX_DISK_MB` für `/data` überschritten ist (gleiche
Reihenfolge, bis die Grenze wieder eingehalten wird). Passt ein neuer Stand nicht unter
`MAX_DISK_MB`, wird er wieder entfernt und abgelehnt (neutrale Seite, 503).

*Klon neu holen.* Der Klon behält die Dateiinhalte jedes je gebauten Stands, auch eines abgelehnten.
Reicht das Entfernen der anderen Stände nicht, verwirft der Dienst deshalb den Klon und holt ihn neu
(nur Historie; die Dateien der Stände liegen im Dateispeicher). Die alte Kopie verschwindet erst, wenn
die neue vollständig ist, sonst bleibt sie. Endloses Neuholen gibt es nicht: Ein abgelehnter Commit
wird ohne erneutes Herunterladen abgelehnt, und ist auch die frische Kopie samt Standard-Stand zu groß,
baut der Dienst keine neuen Stände mehr, bis sich `DEFAULT_REF` bewegt oder er neu startet
(Meldung im Log: `MAX_DISK_MB` ist zu klein). Geschlossene PRs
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
| `FETCH_INTERVAL_SECS` | `30` | Refs ohne `?git=` höchstens so oft vom Remote holen; `?git=` holt frisch (höchstens alle 2 s) |
| `GIT_TOKEN_FILE` | leer | Datei mit einem nur lesenden Token für private Repos; Git fragt es über `GIT_ASKPASS` ab (Helfer ist das Programm selbst), nie in URL, Konfiguration oder Log; nur https |
| `ALLOWED_REFS` | leer | *später:* Regex gegen den Ref-Namen (z. B. `^(main\|feat/.*\|pr-[0-9]+)$`); ein Commit nur, wenn ein erlaubter Ref ihn enthält |
| `WEBHOOK_SECRET` / `WEBHOOK_SECRET_FILE` | leer | *später:* gesetzt nimmt `POST /_preview/webhook` (HMAC-SHA256, `X-Hub-Signature-256`) `push` und `pull_request` an, holt sofort die Refs und löscht den Stand eines geschlossenen PRs; leer antwortet der Pfad 404 |
| `OVERLAY_DIR` | leer | *später:* nur lesend eingehängter Ordner, dessen Dateien beim Anlegen in jeden Stand kopiert werden (Konfigurationsdateien, die nicht im Repo liegen). Fremder Code im Stand kann sie lesen: nur Test-Zugangsdaten hineinlegen |
| `PHP_FPM` | leer | `host:port` des Containers `web`; leer nur statische Dateien |
| `PHP_HIDE_COOKIES` | leer | weitere Cookie-Namensanfänge (mit Komma), die PHP nie bekommt |
| `PHP_HIDE_HEADERS` | leer | weitere Anfänge von Kopfzeilen-Namen (mit Komma), die PHP nie bekommt |

## 7. Sicherheit

*Wer ein öffentliches Repo betreibt, führt fremden Code aus.* Die README sagt das oben: nur für
eigene oder vertrauenswürdige Repos und nur hinter einer Anmeldung.

| Regel | Umsetzung |
|---|---|
| Ref-Eingabe | Erlaubt sind nur `^pr-[0-9]{1,7}$`, `^[0-9a-f]{7,40}$`, `branch:<name>` und Branch-Namen nach den Regeln von `git check-ref-format` (≤ 100 Zeichen, ohne `..`, `@{`, `//`, Steuerzeichen, Leerzeichen, `~^:?*[\`, führenden Bindestrich, `.lock`-Ende). Danach nur, was es als Remote-Ref gibt. Verzeichnisname ist immer die Commit-ID aus Git, nie die Eingabe. Git nur als Argumentliste mit `--end-of-options`, ohne Shell. |
| Cookie | Nur `^[0-9a-f]{40}$` oder `branch:<name>` mit einem nach obigen Regeln gültigen Namen wird angenommen, sonst gilt `DEFAULT_REF`. Ein Branch wird nur gegen die Remote-Refs aufgelöst. |
| Pfade | Kein `..` in der Anfrage; die aufgelöste Datei muss im Stand liegen (kanonischer Pfad), Symlinks aus dem Stand heraus werden nicht ausgeliefert. |
| Fehlerseiten | Feste Texte, nie mit Pfad, Token oder Git-Ausgabe. Eigene Texte für ungültige Eingabe (400), unbekannten Stand (404), verschwundenen Branch oder Stand aus dem Cookie (404, Cookie wird gelöscht), nicht erreichbares Repo bei `?git=` (503), fehlende Seite im gewählten Stand (404) und „nicht verfügbar“ (503); jede Seite verlinkt den Rückweg `/?git=-`. |
| Container | Ohne Root (feste UID), `read_only: true`, `cap_drop: [ALL]`, `no-new-privileges`, `tmpfs` für `/tmp`; nur ein Port, nur im Proxy-Netz. |
| Token und PHP | Zwei Container: nur `git-preview` bekommt das Token. `web` führt PHP aus, ohne Token, ohne Klon, Stände nur lesend, eigene UID, internes Netz. Der Smoke-Test sucht je Architektur aus PHP heraus nach dem Token. |
| Was Code aus `web` erreicht | Netz `internal` und `gateway_mode_ipv4: isolated` (Docker 28+): kein Internet, kein Docker-Host. `git-preview` antwortet der Adresse von `PHP_FPM` nichts (403), sonst ließe sich ohne Anmeldung jeder Stand wählen. PHP bekommt weder das eigene Cookie noch die Sitzungs-Cookies oder Anmelde-Kopfzeilen üblicher Anmelde-Proxys (`PHP_HIDE_COOKIES`, `PHP_HIDE_HEADERS` ergänzen). Jedes weitere Netz an `web` öffnet jedem Zweig alles darin. |
| Suchmaschinen, Cache | `X-Robots-Tag: noindex, nofollow`, `/robots.txt` mit `Disallow: /`, `Cache-Control: no-store`. |

## 8. Lieferumfang

- `src/` (Rust), Tests in `tests/` (End-to-End gegen ein `file://`-Remote) und als Einheitentests.
- `Dockerfile` (Cross-Build auf der Build-Plattform, Laufzeit Debian slim mit `git` und PHP-FPM, ohne Root).
- `.github/workflows/ci.yml`: fmt, clippy, test; danach je Architektur ein Image-Bau auf einem
  passenden Runner (amd64, arm64) mit Smoke-Test (`scripts/smoke.sh`), ohne Push. Der Push nach GHCR
  (`:<kurzer sha>`, `:latest`, ein Multi-Arch-Manifest) läuft vorerst lokal nach grünen Smokes
  (`scripts/image-local.sh`).
- `compose.example.yaml` (zwei Container) mit `example.com` als Platzhalter.

## 9. Reihenfolge danach

Erledigt: Token für private Repos, der zweite Container `web` mit PHP und Stände aus harten Links.
Offen: (1) `ALLOWED_REFS`, Statusseite, Webhook (optional,
Punkt 7), `OVERLAY_DIR`. (2) Image-Push aus GitHub Actions.

<!--raw-typst #pagebreak()-->

## 10. Entscheidungen

Ein Review mit acht Punkten wurde am 05.12.2026 angenommen. Die Punkte 4 und 5 widersprachen dem
danach erteilten Bauauftrag und wurden dem Projektinhaber als Fragen gestellt; beide sind seit dem
06.12.2026 wie empfohlen entschieden.

| # | Punkt | Stand | Festlegung |
|---|---|---|---|
| 1 | Name | entschieden | `git-preview`, passt zu `?git=`. |
| 2 | Alter Entwurf für einen Vorschau-Server im Repo einer Anwendung | entschieden | Wird geschlossen; dieses Projekt ersetzt ihn. Betrifft nicht dieses Repo. |
| 3 | Speicher | entschieden | 186 bis 299 MB für 20 Stände (gemessen, Abschnitt 5) werden angenommen; `MAX_DISK_MB` begrenzt. Ist der Klon allein zu groß, wird er verworfen und neu geholt (entschieden 31.12., Abschnitt 5). |
| 4 | `git worktree` oder Verzeichnisse aus harten Links | entschieden 06.12., umgesetzt | Harte Links auf einen gemeinsamen Dateispeicher (Abschnitt 5). |
| 5 | Ein oder zwei Container | entschieden 06.12., umgesetzt | Zwei Container aus einem Image, sobald PHP oder ein Token dazukommt: `git-preview` mit Token, `web` mit PHP ohne Token. |
| 6 | `OVERLAY_DIR` | entschieden | Bleibt als Einstellung (Abschnitt 6), noch nicht gebaut. |
| 7 | Geschlossene PRs | entschieden | Anfangs ohne Webhook: Ein geschlossener PR verschwindet nach `CLEANUP_DAYS` ohne Aufruf oder früher über die Grenzen. Der Webhook bleibt als Option. |
| 8 | Anwendungen, die Zugangsdaten eines Live-Systems bräuchten (z. B. Formulare) | entschieden | Sache des Betreibers: Er legt eigene Konfigurationsdateien über `OVERLAY_DIR` ein, nur für eigene Branches. Das Projekt selbst bringt keine Zugangsdaten mit. |

Zu Punkt 5 verworfen:

- *Andere Möglichkeit:* dauerhaft ein Container. Einfacher im Betrieb, aber Code aus einem PR könnte
  dann an das Token kommen.

Entschieden (Projektinhaber, 7.12.): Das Image `ghcr.io/magicalwig34653/git-preview` ist öffentlich wie das
Repo, zum Ziehen braucht es kein Login (README, Abschnitt „Run it“).
