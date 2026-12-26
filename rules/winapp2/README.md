# winapp2 in The Cleaner

Dieser Ordner enthält die Regeln aus **winapp2.ini** und unsere Einstufung dazu.
This folder holds the rules from **winapp2.ini** and our classification of them.

## Herkunft / Origin

- Projekt: winapp2 (https://github.com/MoscaDotTo/Winapp2)
- Datei: `winapp2.ini`, unverändert, Fassung Non-CCleaner
- Commit: `f967330a5cf0e701954fb51726e85722d0d36487`
- Stand: `261121` (Versionszeile im Dateikopf: `; Version: 261121`)
- Einträge: 4.068 Abschnitte (laut Dateikopf)
- Lizenz: CC BY-SA 4.0, Datei `LICENSE` in diesem Ordner, unverändert

## Lizenz der Bearbeitung / License of our changes

`classes.toml` und `overrides.toml` sind eine Bearbeitung von winapp2. Sie stehen
unter derselben Lizenz, CC BY-SA 4.0 (Namensnennung, Weitergabe unter gleichen
Bedingungen). Die Namensnennung ist: winapp2 project, Commit oben.

`classes.toml` and `overrides.toml` are an adaptation of winapp2. They are licensed
under the same license, CC BY-SA 4.0 (attribution, share alike). Attribution:
winapp2 project, commit above.

Die Regeln aus BleachBit oder CCleaner wurden nicht übernommen.
No rules from BleachBit or CCleaner were copied.

## Dateien / Files

| Datei | Inhalt |
|---|---|
| `winapp2.ini` | Regeln, unverändert |
| `LICENSE` | CC BY-SA 4.0 |
| `classes.toml` | Klassen: jeder FileKey und RegKey bekommt Bereich, Risiko und Erklärung |
| `overrides.toml` | Auslassungen (Browser, Mail, Zugangsdaten, Systemposten), geprüfte Abschnitte |

## Wie die Klassen wirken / How the classes work

Jeder Schlüssel wird in Teile zerlegt. Ein FileKey mit mehreren Mustern (`*.log;*.txt`)
ergibt je Muster einen Teil. Ein Teil wird gegen `pfad|muster` verglichen, in
Kleinschreibung und mit `/`. Die erste passende Klasse gewinnt. `not` schließt aus.
Aus `localcache` wird dabei `localdata`: So heißt der Datenordner jeder Store-App.
Ganz unten steht "Sonstiges": heikel, nicht angehakt.

Each key is split into parts. A FileKey with several patterns (`*.log;*.txt`) gives
one part per pattern. A part is matched against `path|pattern` in lower case with `/`.
The first class that matches wins. `not` excludes. `localcache` is read as `localdata`,
because every Store app keeps its data in a folder of that name. The last class "Sonstiges"
(unclear, touchy, not ticked) catches the rest.

Leitsatz / guiding rule: Was nach Zwischenspeicher, Protokoll oder Temp klingt, aber
Daten enthält (Spielstände, Sitzungen, Verläufe, Lizenzen, Datenbanken, Autosave,
Sicherungen), ist nie "safe". Verläufe, zuletzt geöffnet und Cookies sind "traces".

## Stand der Einstufung / Status

Gemessen am Stand 261121 mit `python tools/check_rules.py --classes` über 21.361 Teile:

- Klassen: Anteil "Sonstiges" 2,7 % aller Teile (579 von 21.361).
- Nie angeboten werden Teile der Klassen `security` (Sperrlisten, Zertifikate, HSTS),
  `credentials` (Anmeldungen, Schlüssel, Tokens), `database-logs` (Schreibprotokolle von
  Datenbanken wie `edb.jrs`) und `registry-files` (Dateien wie
  `settings.dat.LOG1`: Sie heißen nach Protokoll, enthalten aber Einstellungen).
- Auslassungen: Namen in `skip` und Muster in `skip_like`, siehe `overrides.toml`. Für Browser mit
  eigenem Modul entscheidet `src/browsers/list.rs` je Stelle, was dort bleibt.
- Geprüft: 3.619 Abschnitte haben einen Fingerabdruck. Ändert sich ein Abschnitt, passt er
  nicht mehr, und der Abschnitt gilt wieder als ungeprüft.
- Bei 702 davon nennt `touchy` die Nummern der Schlüssel, die Eigenes enthalten können.
  Nur diese sind heikel, der Rest folgt seiner Klasse.

Classification status (winapp2 261121, 21,361 parts): "Sonstiges" is 2.7 % of all parts.
Parts of the classes `security`, `credentials`, `database-logs` and `registry-files` are
never offered. 3,619 sections carry a fingerprint, 702 of them name the numbers of touchy keys. When a section changes, it no longer fits, and the
section counts as not reviewed.

## Neue Fassung einbauen / Updating the list

1. `winapp2.ini` ersetzen, oben Commit, Stand und Anzahl anpassen, dazu `BUILT_IN_CHANGE`
   in `crates/core/src/rules/store.rs`.
2. `python tools/check_rules.py --classes`: Anteil "Sonstiges" ansehen, Klassen ergänzen.
3. Geänderte Abschnitte ansehen und mit `python tools/check_rules.py --stamp "Name *"`
   den neuen Fingerabdruck eintragen.
4. `python tools/check_rules.py --digest` in den Test in `rules/winapp2.rs` übernehmen.
