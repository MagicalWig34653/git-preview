# Entscheidungen (kurze ADRs)

| Datum | Entscheidung | Grund |
|---|---|---|
| 2026-12-05 | Eigenes, öffentliches Projekt `git-preview` (Repo MagicalWig34653/git-preview); Konfiguration nur über ENV, keine Bezüge auf Firmen, Domains oder Repos | Vorgabe des Projektinhabers 05.12., Review angenommen |
| 2026-12-05 | Rust statt Go: axum + tokio, Aufbau wie die übrigen Rust-Dienste | Vorgabe des Projektinhabers 05.12.: „in Rust statt Go“ |
| 2026-12-05 | Kein Banner; Auswahl per `?git=` mit Cookie (Wert = 40-stellige Commit-ID) | Vorschau soll wie die echte Seite aussehen; Link zeigt festen Stand |
| 2026-12-05 | Git als Programm (Argumentliste, keine Shell) statt gix/git2 | Blobless-Nachladen und Worktrees vollständig nur im Git-Programm |
| 2026-12-05 | Je Stand ein `git worktree` unter `stands/<sha>`, Anlage gekapselt in `repo::Repo::ensure_stand` | Stand des Bauauftrags. Abgelöst durch die Zeile vom 06.12. zu Frage A, aber noch so gebaut |
| 2026-12-05 | Statische Dateien liefert der Dienst selbst aus | Kleinster lauffähiger Schritt; gilt auch mit PHP weiter (Zeile 07.12.) |
| 2026-12-05 | `MAX_DISK_MB` misst den ganzen Arbeitsordner (Klon und Stände); ein neuer Stand, der nicht mehr passt, wird wieder entfernt und mit 503 abgelehnt | Konzept Abschnitt 5 |
| 2026-12-05 | CI baut das Image je Architektur auf einem nativen Runner und fährt den Smoke, pusht aber nicht; der GHCR-Push (`:<kurzer sha>`, `:latest`) läuft lokal nach grünen Tests und beiden Smokes | Push-Regel des Betreibers (Image-Push vom Mac nach grünen Smokes), keine Zugangsdaten in der CI nötig |
| 2026-12-05 | Konzept-PDF aus `docs/konzept.md` per Typst (`docs/konzept.typ`, Paket cmarker); PDF liegt im Repo | Eine Quelle für Repo und PDF, keine zweite Fassung zum Pflegen |
| 2026-12-06 | Frage A: Stände werden Verzeichnisse aus harten Links auf einen gemeinsamen Dateispeicher (in `Repo::ensure_stand`). **Noch nicht umgesetzt**, eigener Auftrag; bis dahin Worktrees | Entscheidung des Projektinhabers: 20 Stände 186–299 MB statt 751–1.247 MB |
| 2026-12-06 | Frage B: zwei Container aus einem Image, sobald PHP oder ein Token für private Repos dazukommt (mit diesem Stand der Fall) | Entscheidung des Projektinhabers: Code aus dem Repo darf nie an das Token kommen |
| 2026-12-07 | Token nur als Datei (`GIT_TOKEN_FILE`), kein `GIT_TOKEN`; Git fragt ihn über `GIT_ASKPASS` ab, Helfer ist das Programm selbst. Nur für die Herkunft von `REPO_URL`, nur https (oder Loopback), ohne Credential-Helfer und ohne Umleitungen; `REPO_URL` mit Zugangsdaten wird beim Start abgelehnt | Eine Umgebungsvariable stünde in `docker inspect`; so landet das Token weder in Konfiguration, Volume noch Log |
| 2026-12-07 | `web` ist nur PHP-FPM, ohne nginx: `git-preview` bleibt der einzige Webserver und reicht `*.php` per FastCGI weiter (`PHP_FPM=host:port`, eigener kleiner Client) | Cookie-Auswahl, Pfadprüfung und statische Auslieferung gibt es schon; nginx wäre eine zweite Lösung dafür. Ersetzt die Skizze „nginx und PHP-FPM“ und die Einstellung `RUNTIME` im Konzept |
| 2026-12-07 | `web` bekommt nur das Volume `stands` (nur lesend), eine eigene UID und ein internes Netz ohne Internet | Token und Klon sind dort nicht vorhanden; PHP-Code aus dem Repo kann nichts nach außen senden. Wer das braucht, hängt `web` bewusst in ein weiteres Netz |
| 2026-12-07 | Dateien mit PHP-Endung (`.php`, `.phtml`, `.phar`, `.php5` …) werden nie als Quelltext ausgeliefert (auch ohne `PHP_FPM`); `Authorization: Basic` wird nicht an PHP weitergegeben | Privates Repo; die Anmeldung des Reverse-Proxys soll nicht im Code eines Zweigs ankommen |
| 2026-12-07 | PHP aus Debian trixie (8.4) im selben Image, Laufzeit-Basis dafür von bookworm auf trixie | Eine Quelle für Sicherheitsupdates; PHP 8.2 aus bookworm läuft Ende 2026 aus |
