# Entwickeln

Rust kommt über [rustup](https://rustup.rs), die Version steht in `rust-toolchain.toml`.

```
cargo run            # starten
cargo test           # Tests
cargo fmt
cargo clippy --all-targets -- -D warnings
```

Für Bilder der Oberfläche: `the-cleaner --screenshot bild.png`.

## Aufbau

- `src/main.rs`: das Fenster. `src/cli.rs` mit `src/cli/`: die Befehle von `the-cleaner-cli`, `src/tui/`: die Ansicht mit den Tasten, beide für Server und Skripte. `src/launcher.rs`: damit `the-cleaner` im Terminal dorthin führt.
- `crates/core`: die ganze Arbeit ohne Oberfläche. `finding.rs` ist der Vertrag zwischen Quellen und Aufräumen, `scan.rs` ruft alle Quellen auf, `context.rs` fragt das System je einmal, `run.rs` startet Programme, `journal.rs` führt Protokoll und Sicherungen.
- Ein Ordner je Bereich (`rules`, `browsers`, `system`, `orphans`, `dev`, `background`, `programs`), jeder liefert eine Quelle `find`.
- **Ein Weg zum Löschen:** nur `crates/core/src/sweep/` ändert Dateien und Registry, nur `run.rs` startet Programme, nur `journal.rs` schreibt Protokoll. `crates/core/tests/guard.rs` prüft das im Quelltext und schlägt an, wenn anderswo etwa `remove_file` oder `Command::new` steht.
- Tests mit Adminrechten laufen nur auf den Wegwerf-Runnern von GitHub (`CLEANER_SYSTEM_TESTS=1`, Job `system` in der CI, unter Linux auch mit `sudo`). Auf dem eigenen Rechner nie.

## Terminal

- `the-cleaner-cli --demo` zeigt Beispieldaten und ändert nie etwas. Damit ansehen und ausprobieren, nicht am eigenen Rechner.
- Befehle, Optionen, Vervollständigung und Handbuchseite kommen aus einer Tabelle in `src/cli/args.rs`.
- Die Form von `--json` ist fest. Sie steht in [docs/terminal.md](docs/terminal.md), ein Test vergleicht jedes Beispiel dort mit der Ausgabe.
- Bilder der Ansicht liegen als Text in `tests/pictures`. Soll sie anders aussehen: `CLEANER_PICTURES=new cargo test --bin the-cleaner-cli pictures`, dann den Unterschied in Git ansehen.

## Gemeinsame Bausteine

Vieles kommt aus [rust-bausteine](https://github.com/DcBexter/rust-bausteine) und ist in allen Programmen gleich:

- **`look`:** [Farben, Schriften, Abstände und Knöpfe](https://github.com/DcBexter/rust-bausteine/tree/main/crates/egui-look). Ein Test meldet Farben und Abstände, die nicht von dort kommen.
- **`settings`:** [Einstellungen sicher laden und speichern](https://github.com/DcBexter/rust-bausteine/tree/main/crates/app-settings)
- **`update`:** [Updates, Zurückrollen und Über-Fenster](https://github.com/DcBexter/rust-bausteine/tree/main/crates/egui-app-update)
- **`window`:** [Fenster öffnen, auch ohne Grafiktreiber, mit passender Titelleiste](https://github.com/DcBexter/rust-bausteine/tree/main/crates/egui-window)

Fehler darin werden dort behoben. Neue Versionen bringt Renovate als PR hierher.

## Prüfungen

- **CI** (`.github/workflows/ci.yml`): Clippy und Tests auf Windows und Linux, das Format nur unter Linux, bei jedem PR und Push auf `main`.
- **Gemeinsamer Ablauf**: Die Schritte von CI und Release stehen in [rust-bausteine](https://github.com/DcBexter/rust-bausteine/tree/main/ablauf), auch der gemeinsame Teil des Setups. Hier steht nur, was The Cleaner eigen ist, der Rest wird dort geändert.
- **Renovate** sammelt Updates einmal im Monat. Sicherheitsupdates und neue Versionen der gemeinsamen Teile kommen sofort.

## Release

Änderungen sammeln sich auf `main`. Ein Release entsteht nur auf Zuruf, dabei vergibt der Ablauf die Nummer und den Tag:

```
gh workflow run release.yml -f veroeffentlichen=true
```

Was in einen PR gehört, steht in [AGENTS.md](AGENTS.md) und gilt für alle, nicht nur für Agenten. Nach dem Release wandern die Texte aus `neuerungen` nach `NEUERUNGEN.md`.

`release.yml` testet, baut, installiert und entfernt jedes Paket und veröffentlicht. Ohne `veroeffentlichen` macht der Workflow dasselbe zur Probe: `gh workflow run release.yml --ref <Branch>`.
