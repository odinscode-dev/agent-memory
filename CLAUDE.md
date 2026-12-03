# agent-memory

Gedächtnis und Skill-Speicher für Coding-Agenten. Eckdaten, Bausteine und offene Punkte stehen in
`README.md` und `docs/`; Entscheidungen dort nicht neu aufrollen.

## Regeln

- Rust (stable, Edition 2024).
- Leitprinzip: kein Sprachmodell auf dem Server. Verdichten nur auf Befehl, lokal über
  `claude -p`.
- Token, Passwörter und `.env`-Inhalte nie ins Repo.
- Änderungen an DNS/AdGuard, Caddy, Netz oder Firewall auf oc nur mit Odins ausdrücklichem Ja.

## Coding-Richtlinien (Odin, 2026-12-02)

- **Code-Sprache ist Englisch, niemals Deutsch:** Bezeichner, Variablen, Kommentare, Doc-Kommentare,
  Log- und Fehlermeldungen, Testnamen.
- **Keine Verweise auf Tickets oder Entscheidungen im Code:** keine Ticketnummern, keine
  „laut Entscheidung …“, keine Datumsangaben zu Absprachen. Der Code erklärt sich selbst; das Warum
  gehört in Commit-Nachrichten, Tickets und die Projektdoku.
- **Keine Verweise auf fremde Projekte**, weder im Code noch in Doku, Commits oder sonst wo: keine
  Namen anderer Gedächtnis-Systeme oder Vorbilder, kein „Idee aus …“. Werkzeuge, die wir tatsächlich
  anbinden (Graphify, BGE-M3, Postgres), dürfen genannt werden, wo es technisch nötig ist.
- Öffentliche Doku (`README.md`, `docs/`) ist Englisch; `CLAUDE.md` bleibt Deutsch.

## Gedächtnis und Entscheidungen beim Bau

- Bis agent-memory selbst läuft, gilt Claudes eingebautes Gedächtnis (Stand, Vorlieben, Rückmeldungen).
- **Entscheidungen** als kleine Datei `decisions/JJJJ-MM-TT-titel.md` (Deutsch): Entscheidung, Grund,
  ggf. Verworfenes und Offenes. Vor Arbeit an einem Thema die passenden Dateien lesen; dort Festgelegtes
  nicht neu aufrollen. Der Ordner steht in `.gitignore` und gehört nicht in die Git-Historie.

## Prüfen

- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`
- Nach Änderungen an SQL-Abfragen: `cargo sqlx prepare --workspace` und `.sqlx/` einchecken.
- Lokale Datenbank: `docker compose -f compose.dev.yml up -d`; `DATABASE_URL` steht in `.env`.
- Ziel: null Warnungen. Ungenutzte Abhängigkeiten meldet Cargo als Warnung, also nur eintragen, was benutzt wird.
