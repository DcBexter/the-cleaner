# The Cleaner im Terminal

[English](terminal.en.md)

`the-cleaner-cli` ohne Befehl öffnet die Ansicht: Aufräumen, Speicherplatz, Programme, Hintergrund, Tempo und Verlauf, bedient mit Tasten. `?` zeigt sie. Das geht auch über SSH und in tmux, ab 80 × 24 Zeichen, und mit `NO_COLOR=1` ohne Farben. Unter Windows genügt nach der Installation `the-cleaner`.

```
the-cleaner-cli scan                    alles suchen und auflisten, ändert nichts
the-cleaner-cli clean                   aufräumen, was angehakt ist, nach einer Rückfrage
the-cleaner-cli clean --only KENNUNG    nur diesen Fund, auch Spuren und Heikles
the-cleaner-cli space D: -n 5           die fünf größten Ordner und Dateien auf D:
the-cleaner-cli programs remove KENNUNG
the-cleaner-cli background off KENNUNG
the-cleaner-cli history undo LAUF
the-cleaner-cli schedule weekly
the-cleaner-cli rules update
```

Kennungen mit Leerzeichen, `*` oder `#` gehören in Anführungszeichen, sonst nimmt die Shell sie auseinander: `clean --only 'winapp2:7-Zip *#temp'`, in der Eingabeaufforderung von Windows `"…"`. Die Listen zeigen sie schon so, dass man sie kopieren kann.

Alle Befehle und Optionen stehen in `the-cleaner-cli --help`, die zu einem Befehl in `the-cleaner-cli help clean`.

## Was ohne Rückfrage geschieht

Nichts. In der Ansicht sagt nur die Taste `y` ja, und erst, wenn die Frage bis zum Ende zu sehen war. Haken bei Spuren und Heiklem gelten dort nur bis zum Beenden. Ohne `--yes` fragt jeder Befehl nach, der etwas löscht oder entfernt. Kann niemand antworten, etwa in einem Skript, endet er mit 2 und ändert nichts. `clean` nimmt nie Spuren oder Heikles mit, auch nicht mit `--yes`. Dafür muss jeder Fund einzeln mit `--only` genannt sein.

Braucht etwas Adminrechte, fragt das System danach. Ohne Terminal und mit `--json` bleibt es offen. Auf einem Server hilft dann `sudo the-cleaner-cli clean --yes`.

`clean --scheduled` ist für den Zeitplan: nur Sicheres, ohne Adminrechte, ohne Ausgabe.

Sind die Einstellungen beschädigt oder nicht lesbar, ist nicht bekannt, was Sie abgewählt haben. Dann ändern `clean` und `programs remove` nichts und enden mit 1. Reparieren oder löschen Sie die genannte Datei, oder nennen Sie mit `--only`, was weg soll.

Strg+C, `kill` oder das Ende der Verbindung brechen das Aufräumen nach dem laufenden Schritt ab. Was bis dahin weg ist, steht in der Ausgabe und im Verlauf. Ein zweites Strg+C beendet sofort.

## Speicherplatz

`space` ohne Ordner listet die Laufwerke, mit Ordner das Größte darin. `--files` nimmt die größten Dateien aus allen Ordnern darunter, `--duplicates` Dateien ab 1 MB mit gleichem Inhalt. `-n` sagt, wie viele Zeilen es werden, sonst 20. Der Befehl liest nur.

Löschen geht in der Ansicht: `Entf` in den Papierkorb, `Umschalt+Entf` endgültig, beides nach einer Rückfrage. Nicht wählen lassen sich ganze Laufwerke, das System, installierte Programme, das Profil und die eigenen Bibliotheken selbst, dazu alles mit Kennwörtern, Schlüsseln oder Dateien einer Cloud. Der Grund steht dabei. In `[ ]` vor einem Ordner steht, was darin gefahrlos weg kann, `m` führt zum Fund und `o` vom Fund zum Ordner.

## Rückgabewert

| Wert | Bedeutung |
|---|---|
| 0 | alles erledigt |
| 1 | nicht möglich oder abgelehnt |
| 2 | Befehl falsch geschrieben, oder niemand kann die Rückfrage beantworten |
| 3 | einiges blieb offen, die Gründe stehen dabei |

Meldungen über Fehler kommen auf der Fehlerausgabe.

## Vervollständigung und Handbuch

```
the-cleaner-cli completions bash > ~/.local/share/bash-completion/completions/the-cleaner-cli
the-cleaner-cli completions zsh  > ~/.zfunc/_the_cleaner
the-cleaner-cli completions fish > ~/.config/fish/completions/the-cleaner-cli.fish
the-cleaner-cli completions powershell | Out-String | Invoke-Expression
the-cleaner-cli man > ~/.local/share/man/man1/the-cleaner-cli.1
```

## JSON

Mit `--json` antwortet jeder Befehl mit einem JSON-Dokument auf der Standardausgabe. Die Form ist fest: Namen und Bedeutung ändern sich nicht, neue Felder können dazukommen. `format` ist 1. Texte für Menschen kommen immer in beiden Sprachen, Größen in Byte, Zeiten in Sekunden seit 1970. `null` heißt unbekannt oder nicht vorhanden. Die Beispiele stammen von `--demo` und sind gekürzt, ein Test vergleicht sie mit dem Programm.

`the-cleaner-cli scan --json`

```json
{
  "bytes": 174535581696,
  "findings": [
    {
      "admin": false,
      "after": {
        "de": "Der nächste Bau dauert einmal länger.",
        "en": "The next build takes longer once."
      },
      "area": "developer",
      "bytes": 6963200000,
      "count": 12650,
      "examples": [
        {
          "bytes": 3481600000,
          "name": "C:\\Users\\Alex\\Projekte\\wetterstation\\target\\data_1"
        }
      ],
      "id": "project:rust:wetterstation",
      "new": false,
      "risk": "safe",
      "running": null,
      "source": "https://github.com/DcBexter/the-cleaner",
      "ticked": true,
      "title": {
        "de": "wetterstation (Rust)",
        "en": "wetterstation (Rust)"
      },
      "way_back": "none",
      "what": {
        "de": "Ergebnisse vom Bauen, seit Wochen unberührt",
        "en": "Build results, untouched for weeks"
      }
    }
  ],
  "format": 1
}
```

- `area`: `programs`, `system`, `developer`, `traces`, `orphans`
- `risk`: `safe` entsteht von selbst neu, `costs` muss neu geladen oder gebaut werden, `touchy` kann Eigenes enthalten
- `ticked`: `clean` nimmt es ohne `--only` mit
- `new`: Die Regel ist neu und noch nicht geprüft.
- `running`: Dieses Programm läuft und muss vorher geschlossen werden.
- `way_back`: `history` lässt sich mit `history undo` zurückholen, `bin` liegt im Papierkorb (bei einem Worktree das, was es nur dort gab), `none` ist endgültig

`orphans --json` und `clean --dry-run --json` haben dieselbe Form.

`the-cleaner-cli clean --yes --json`

```json
{
  "bytes": 26550743040,
  "done": [
    {
      "bytes": 6963200000,
      "count": 12650,
      "id": "project:rust:wetterstation"
    }
  ],
  "format": 1,
  "open": [
    {
      "id": "own:system-temp",
      "why": {
        "de": "Braucht Adminrechte",
        "en": "Needs administrator rights"
      }
    }
  ],
  "run": 1796119200000,
  "runs": [
    1796119200000
  ]
}
```

`run` ist die Nummer für `history undo`. Was Adminrechte brauchte, hat eine eigene, `runs` nennt alle. So antworten auch `background on` und `off`, `history undo` und `history clear`.

`the-cleaner-cli programs remove program:setup:7-Zip --yes --json`

```json
{
  "bytes": 6291456,
  "done": [
    {
      "bytes": 6291456,
      "count": 0,
      "id": "program:setup:7-Zip"
    }
  ],
  "format": 1,
  "leftovers": [
    {
      "admin": false,
      "after": {
        "de": "Seine Einstellungen sind weg.",
        "en": "Its settings are gone."
      },
      "area": "programs",
      "bytes": 3145728,
      "count": 41,
      "examples": [
        {
          "bytes": 3145728,
          "name": "C:\\Users\\Alex\\Programs\\7-Zip"
        }
      ],
      "id": "leftover:program:setup:7-Zip",
      "new": false,
      "risk": "touchy",
      "running": null,
      "source": null,
      "ticked": false,
      "title": {
        "de": "7-Zip",
        "en": "7-Zip"
      },
      "way_back": "bin",
      "what": {
        "de": "Ordner, den nur dieses Programm benutzt hat",
        "en": "A folder only this program used"
      }
    }
  ],
  "open": [],
  "run": 1796119200000,
  "runs": [
    1796119200000
  ]
}
```

`leftovers` sind die gefundenen Reste. Mit `--leftovers` kommen sie gleich mit weg und stehen dann auch unter `done` oder `open`. Das geht nur in diesem Aufruf: Danach steht das Programm nicht mehr in der Liste, und niemand kann seine Reste noch zuordnen.

`the-cleaner-cli space C:\Users\Alex\Downloads --json`

```json
{
  "bytes": 11386486784,
  "entries": [
    {
      "bytes": 6186598400,
      "files": 0,
      "kind": "file",
      "modified": 1784023200,
      "path": "C:\\Users\\Alex\\Downloads\\ubuntu-26.04-desktop-amd64.iso"
    }
  ],
  "files": 6,
  "folders": 0,
  "format": 1,
  "more": {
    "bytes": 0,
    "count": 0
  },
  "path": "C:\\Users\\Alex\\Downloads"
}
```

`kind`: `folder`, `file`, `link`. `bytes` ist der belegte Platz, `more` zählt, was über `-n` hinausgeht. `modified` ist `null`, wenn die Zeit unbekannt ist. `--files` hat dieselbe Form.

`the-cleaner-cli space C:\Users\Alex\Downloads --duplicates --json`

```json
{
  "bytes": 11386486784,
  "files": 6,
  "folders": 0,
  "format": 1,
  "groups": [
    {
      "bytes": 2202009600,
      "paths": [
        "C:\\Users\\Alex\\Downloads\\Fotos von Oma.zip"
      ],
      "spare": 2202009600
    }
  ],
  "more": {
    "bytes": 0,
    "count": 0
  },
  "path": "C:\\Users\\Alex\\Downloads"
}
```

`bytes` einer Gruppe ist die Größe einer Datei, `spare` das, was frei wird, wenn eine davon bleibt. `space --json` ohne Ordner antwortet mit `drives`: `path`, `label`, `system`, `total`, `free` und `local`.

`the-cleaner-cli programs --json`

```json
{
  "format": 1,
  "programs": [
    {
      "admin": false,
      "bytes": 88290099200,
      "folder": "C:\\Users\\Alex\\Programs\\Sternenflotte Rückkehr zum Rand der bekannten Galaxis Sammlerausgabe",
      "id": "program:setup:Sternenflotte: Rückkehr zum Rand der bekannten Galaxis, Sammlerausgabe",
      "installed": 1787824800,
      "kind": "setup",
      "needed": null,
      "preinstalled": false,
      "publisher": "Kometenstudio",
      "title": "Sternenflotte: Rückkehr zum Rand der bekannten Galaxis, Sammlerausgabe",
      "version": "1.9"
    }
  ]
}
```

`kind`: `setup`, `msi`, `store`, `package`, `flatpak`, `snap`, `appimage`. `needed` nennt den Grund, wenn sich ein Programm nicht entfernen lässt. Nennt ein Programm seine Größe nicht, wird sein Ordner gemessen, das kann einige Sekunden dauern. `bytes` ist nur dann `null`, wenn auch das nicht ging.

`the-cleaner-cli background --json`

```json
{
  "background": [
    {
      "admin": false,
      "advice": "unknown",
      "cpu_seconds": 9120,
      "id": "background:demo:process:Chrome",
      "kind": "process",
      "locked": null,
      "memory": 3292528640,
      "on": false,
      "path": "C:\\Users\\Alex\\Programs\\Chrome.exe",
      "publisher": "Google",
      "running": true,
      "source": null,
      "title": {
        "de": "Chrome",
        "en": "Chrome"
      },
      "what": null,
      "why": null
    }
  ],
  "format": 1
}
```

`kind`: `autostart`, `service`, `task`, `process`. `advice`: `keep`, `optional`, `off`, `unknown`. `cpu_seconds` ist die Rechenzeit seit dem Start, `locked` der Grund, warum es sich nicht abschalten lässt. `background --advised` nennt nur, was von selbst startet und aus kann (`off` oder `optional`).

`the-cleaner-cli speed --json`

```json
{
  "cards": [
    {
      "help": {
        "tab": "clean"
      },
      "id": "speed:disk-full",
      "level": "slow",
      "measured": {
        "de": "11 von 476 GB frei",
        "en": "11 of 476 GB free"
      },
      "title": {
        "de": "Das Laufwerk ist fast voll",
        "en": "The drive is almost full"
      },
      "what": {
        "de": "Unter zehn Prozent freiem Platz werden Updates und Programme langsamer.",
        "en": "With less than ten percent free, updates and programs get slower."
      }
    }
  ],
  "format": 1
}
```

`level`: `good`, `choice` (nichts Falsches, lässt sich aber abschalten), `hint`, `slow`. `help` ist `null` oder eines von `{"tab": …}`, `{"settings": "ms-settings:…"}` und `{"finding": …}`, letzteres für `clean --only`.

`the-cleaner-cli history --json`

```json
{
  "format": 1,
  "runs": [
    {
      "admin": false,
      "bytes": 8560652288,
      "count": 66010,
      "entries": [
        {
          "bytes": 3481600000,
          "count": 9871,
          "id": "own:temp",
          "open": null,
          "path": "C:\\Users\\Alex\\AppData\\Local\\Temp\\data_1",
          "source": "https://github.com/DcBexter/the-cleaner",
          "title": {
            "de": "Temporäre Dateien",
            "en": "Temporary files"
          },
          "what": {
            "de": "Reste von Installationen und Updates",
            "en": "Leftovers of installations and updates"
          }
        }
      ],
      "run": 1796119200000,
      "time": 1796119200,
      "undoable": 7,
      "undone": false
    }
  ]
}
```

`what` und `source` sagen, warum es weg ist: der Satz des Fundes und die Regel oder Adresse dahinter. `source` fehlt bei Spuren, beides bei Einträgen älterer Versionen.

`the-cleaner-cli schedule --json`

```json
{
  "every": "monthly",
  "format": 1
}
```

`every`: `weekly`, `monthly` oder `null`.

`the-cleaner-cli rules --json`

```json
{
  "checked": null,
  "count": 4068,
  "downloaded": false,
  "format": 1,
  "matching": [
    "7-Zip *"
  ],
  "version": 261121
}
```

`version` ist das Datum der Liste, `matching` sind die Namen der Regeln, die zu diesem Computer passen. `rules update --json` antwortet mit `outcome` (`unchanged`, `updated`, `refused`, `failed`), `new`, `changed` und `text`, `update --json` mit `version`, `newest` und `installed`.
