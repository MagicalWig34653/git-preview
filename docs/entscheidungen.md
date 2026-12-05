# Entscheidungen (kurze ADRs)

| Datum | Entscheidung | Grund |
|---|---|---|
| 2026-12-05 | Eigenes, öffentliches Projekt `git-preview` (Repo MagicalWig34653/git-preview); Konfiguration nur über ENV, keine Bezüge auf Firmen, Domains oder Repos | Vorgabe des Projektinhabers 05.12., Review angenommen |
| 2026-12-05 | Rust statt Go: axum + tokio, Aufbau wie die übrigen Rust-Dienste | Vorgabe des Projektinhabers 05.12.: „in Rust statt Go“ |
| 2026-12-05 | Kein Banner; Auswahl per `?git=` mit Cookie (Wert = 40-stellige Commit-ID) | Vorschau soll wie die echte Seite aussehen; Link zeigt festen Stand |
| 2026-12-05 | Git als Programm (Argumentliste, keine Shell) statt gix/git2 | Blobless-Nachladen und Worktrees vollständig nur im Git-Programm |
| 2026-12-05 | Je Stand ein `git worktree` unter `stands/<sha>`, Anlage gekapselt in `repo::Repo::ensure_stand` | Auftrag „Worktree je Stand“; das Review empfahl harte Links (Konzept Abschnitt 10, Punkt 4). **Offen**, Umstellung betrifft nur diese Funktion |
| 2026-12-05 | Grundgerüst liefert Dateien selbst aus (statisch); zweiter Container nginx/PHP-FPM folgt | Kleinster lauffähiger Schritt; Trennung Token/fremder Code (Punkt 5) bleibt möglich, Rückfrage offen |
| 2026-12-05 | `MAX_DISK_MB` misst den ganzen Arbeitsordner (Klon und Stände); ein neuer Stand, der nicht mehr passt, wird wieder entfernt und mit 503 abgelehnt | Konzept Abschnitt 5 |
| 2026-12-05 | CI baut das Image je Architektur auf einem nativen Runner und fährt den Smoke, pusht aber nicht; der GHCR-Push (`:<kurzer sha>`, `:latest`) läuft lokal nach grünen Tests und beiden Smokes | Push-Regel des Betreibers (Image-Push vom Mac nach grünen Smokes), keine Zugangsdaten in der CI nötig |
| 2026-12-05 | Konzept-PDF aus `docs/konzept.md` per Typst (`docs/konzept.typ`, Paket cmarker); PDF liegt im Repo | Eine Quelle für Repo und PDF, keine zweite Fassung zum Pflegen |
