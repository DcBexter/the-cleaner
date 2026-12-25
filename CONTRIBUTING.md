# Entwickeln

Rust kommt über [rustup](https://rustup.rs), die Version steht in `rust-toolchain.toml`.

```
cargo run            # starten
cargo test           # Tests
cargo fmt
cargo clippy --all-targets -- -D warnings
```

Für Bilder der Oberfläche: `the-cleaner --screenshot bild.png`.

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
