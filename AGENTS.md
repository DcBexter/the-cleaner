# Regeln für jeden PR

- **Titel des PRs:** vorn die Art der Änderung. `feat:`, `fix:` und `perf:` zählen für die nächste Version. `docs:`, `chore:`, `refactor:`, `test:`, `build:` und `ci:` nicht. Muss sich jemand umstellen, kommt ein `!` dazu: `feat!:`.
- **Neuerungen:** Zählt der PR für die nächste Version, gehört `neuerungen/<Name des Branches>.md` dazu, mit den Überschriften `## Neu` und `## New` und je einer Liste. Dort steht nur, was jemand beim Benutzen merkt. Ist nichts zu merken, genügt `## Für Entwickler`.
- **Nie von Hand:** die Version in `Cargo.toml` (bleibt `0.0.0`), `NEUERUNGEN.md` und Tags. Das macht der Ablauf.
- **Release nur auf Zuruf:** Änderungen sammeln sich auf `main`. Erst wenn der Mensch ausdrücklich ein Release verlangt: `gh workflow run release.yml -f veroeffentlichen=true`. Ein Ja zum Mergen ist kein Ja zum Release.

CI prüft das. Alles Weitere steht in [CONTRIBUTING.md](CONTRIBUTING.md).
