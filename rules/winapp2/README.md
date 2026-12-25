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
Ganz unten steht "Sonstiges": heikel, nicht angehakt.

Each key is split into parts. A FileKey with several patterns (`*.log;*.txt`) gives
one part per pattern. A part is matched against `path|pattern` in lower case with `/`.
The first class that matches wins. `not` excludes. The last class "Sonstiges"
(unclear, touchy, not ticked) catches the rest.

Leitsatz / guiding rule: Was nach Zwischenspeicher, Protokoll oder Temp klingt, aber
Daten enthält (Spielstände, Sitzungen, Verläufe, Lizenzen, Datenbanken, Autosave,
Sicherungen), ist nie "safe". Verläufe, zuletzt geöffnet und Cookies sind "traces".

## Stand der Einstufung / Status

Gemessen am Stand 261121 mit `python tools/check_rules.py --classes` über 21.361 Teile:

- Klassen: Anteil "Sonstiges" rund 8,0 % aller Teile (1.711 von 21.361, vorher 12,1 %).
  Ziel war unter 3 %. Das ist noch nicht erreicht. Der Rest sind meist Einzelfälle
  einzelner Programme und Registerwerte mit Einstellungen.
  Nachgeschärft: Verlauf ist eine eigene Klasse (touchy), Zählerwerte nur noch in
  der Registry, Crash-Muster ohne "dumpimage", Wiedergabe-Dateien, RoboForm, Spielstände
  im Ordner Games und Projektordner in Caches sind nicht mehr "safe".
- Auslassungen: 35 Muster in `skip`, siehe `overrides.toml`.
- Geprüft (jeder Schlüssel angesehen): 1 Abschnitt (7-Zip). Ziel waren 200. Offen.
  Acht frühere Prüfungen sind zurückgenommen, weil nicht jeder Schlüssel belegt war
  (Office enthält OneNote-Offlinenotizen, Adobe Dokumente zum Hochladen).

Classification status (winapp2 261121, 21,361 parts): "Sonstiges" is about 12.1 % of all
parts. The target was below 3 %, not yet reached. Reviewed sections: 1 of the 200 targeted.

## Offen / Open

- Restliche Einstufung der Einzelfälle, damit "Sonstiges" unter 3 % fällt.
- Weitere 191 Abschnitte prüfen, jeden Schlüssel ansehen, dann `reviewed = true`.
- Die Commit-Angabe oben stammt aus der Aufgabe und ist nicht gegen GitHub geprüft.
