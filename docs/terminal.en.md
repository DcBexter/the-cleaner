# The Cleaner in the terminal

[Deutsch](terminal.md)

`the-cleaner-cli` without a command opens the view: clean up, programs, background, speed and history, operated with keys. `?` shows them all. It also works over SSH and in tmux, from 80 × 24 characters, and without colours with `NO_COLOR=1`. On Windows `the-cleaner` is enough after the installation.

```
the-cleaner-cli scan                  search for everything and list it, changes nothing
the-cleaner-cli clean                 clean up what is ticked, after a question
the-cleaner-cli clean --only ID       only this finding, traces and touchy ones too
the-cleaner-cli programs remove ID
the-cleaner-cli background off ID
the-cleaner-cli history undo RUN
the-cleaner-cli schedule weekly
the-cleaner-cli rules update
```

IDs with spaces, `*` or `#` need quotes, otherwise the shell takes them apart: `clean --only 'winapp2:7-Zip *#temp'`, in the command prompt of Windows `"…"`. The lists show them ready to copy.

All commands and options are in `the-cleaner-cli --help`, those of one command in `the-cleaner-cli help clean`.

## What happens without a question

Nothing. In the view only the key `y` says yes, and only after the end of the question was on the screen. Ticks on traces and touchy things last until you leave the view. Without `--yes` every command that deletes or removes something asks first. When nobody can answer, as in a script, it ends with 2 and changes nothing. `clean` never takes traces or touchy things, not even with `--yes`. For these every finding has to be named with `--only`.

When something needs administrator rights, the system asks for them. Without a terminal and with `--json` it stays open. On a server `sudo the-cleaner-cli clean --yes` helps then.

`clean --scheduled` is for the schedule: only what is safe, without administrator rights, without output.

When the settings are damaged or cannot be read, nobody knows what you have unticked. Then `clean` and `programs remove` change nothing and end with 1. Repair or delete the file that is named, or say with `--only` what is to go.

Ctrl+C, `kill` or the end of the connection stop cleaning up after the current step. What is gone by then is in the output and in the history. A second Ctrl+C ends it at once.

## Exit code

| Code | Meaning |
|---|---|
| 0 | everything done |
| 1 | not possible or declined |
| 2 | wrong command line, or nobody can answer the question |
| 3 | some of it stayed open, with the reasons |

Messages about errors go to the error output.

## Completion and manual

```
the-cleaner-cli completions bash > ~/.local/share/bash-completion/completions/the-cleaner-cli
the-cleaner-cli completions zsh  > ~/.zfunc/_the_cleaner
the-cleaner-cli completions fish > ~/.config/fish/completions/the-cleaner-cli.fish
the-cleaner-cli completions powershell | Out-String | Invoke-Expression
the-cleaner-cli man > ~/.local/share/man/man1/the-cleaner-cli.1
```

## JSON

With `--json` every command answers with one JSON document on the standard output. The form is fixed: names and meaning do not change, new fields may come. `format` is 1. Texts for people always come in both languages, sizes in bytes, times in seconds since 1970. `null` means unknown or not there. The examples come from `--demo` and are cut, a test compares them with the program.

`the-cleaner-cli scan --json`

```json
{
  "bytes": 174316445696,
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
      "way_back": "bin",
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
- `risk`: `safe` appears again by itself, `costs` has to be loaded or built again, `touchy` may contain something of your own
- `ticked`: `clean` takes it without `--only`
- `new`: The rule is new and nobody has reviewed it yet.
- `running`: This program is running and has to be closed first.
- `way_back`: `history` can be undone with `history undo`, `bin` is in the recycle bin, `none` is for good

`orphans --json` and `clean --dry-run --json` have the same form.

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

`run` is the number for `history undo`. What needed administrator rights has one of its own, `runs` names them all. `background on` and `off`, `history undo` and `history clear` answer like this too.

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

`leftovers` is what was left over. With `--leftovers` it goes in the same call and is then also in `done` or `open`. That works only in this call: afterwards the program is no longer in the list, and nobody can tell what belonged to it.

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

`kind`: `setup`, `msi`, `store`, `package`, `flatpak`, `snap`, `appimage`. `needed` names the reason when a program cannot be removed. When a program does not say how large it is, its folder is measured, which can take some seconds. `bytes` is `null` only when that did not work either.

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

`kind`: `autostart`, `service`, `task`, `process`. `advice`: `keep`, `optional`, `off`, `unknown`. `cpu_seconds` is the processor time since the start, `locked` the reason why it cannot be switched off. `background --advised` names only what starts by itself and can be off (`off` or `optional`).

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

`level`: `good`, `hint`, `slow`. `help` is `null` or one of `{"tab": …}`, `{"settings": "ms-settings:…"}` and `{"finding": …}`, the last one for `clean --only`.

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
          "title": {
            "de": "Temporäre Dateien",
            "en": "Temporary files"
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

`the-cleaner-cli schedule --json`

```json
{
  "every": "monthly",
  "format": 1
}
```

`every`: `weekly`, `monthly` or `null`.

`the-cleaner-cli rules --json`

```json
{
  "checked": null,
  "count": 4068,
  "downloaded": false,
  "format": 1,
  "matching": [
    "Kastanie Foto *"
  ],
  "version": 261121
}
```

`version` is the date of the list, `matching` the names of the rules that fit this computer. `rules update --json` answers with `outcome` (`unchanged`, `updated`, `refused`, `failed`), `new`, `changed` and `text`, `update --json` with `version`, `newest` and `installed`.
