<!-- en: Cleans up your computer and explains first what can go and why -->
<h1 align="center"><img src="packaging/logo.png" alt="The Cleaner" width="800"></h1>

<p align="center">
<a href="../../releases/latest"><img src="https://img.shields.io/github/v/release/DcBexter/the-cleaner?label=Version" alt="Version"></a>
<a href="../../actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/DcBexter/the-cleaner/ci.yml?branch=main&amp;label=Build" alt="Build"></a>
<a href="../../actions/workflows/github-code-scanning/codeql"><img src="https://img.shields.io/github/actions/workflow/status/DcBexter/the-cleaner/github-code-scanning%2Fcodeql?label=Sicherheit" alt="Sicherheit"></a>
<a href="../../releases"><img src="https://img.shields.io/github/downloads/DcBexter/the-cleaner/total?label=Downloads" alt="Downloads"></a>
<a href="https://ko-fi.com/DcBexter"><img src="https://img.shields.io/badge/Ko--fi-unterst%C3%BCtzen-FF5E5B?logo=kofi&amp;logoColor=white" alt="Ko-fi"></a>
</p>

<p align="center"><b>Räumt den Computer auf und erklärt vorher, was weg kann und warum</b><br>
Für Windows und Linux, auf Deutsch und Englisch, kostenlos und ohne Anmeldung</p>

Für alle, die Platz und Ordnung wollen, ohne etwas kaputt zu machen: The Cleaner sagt zu jedem Fund, was er ist, wie viel Platz er belegt und was nach dem Löschen anders ist. Angehakt ist nur, was sicher weg kann.

## Was es kann

- **Aufräumen:** Zwischenspeicher, Protokolle und Reste, sortiert nach Risiko. Für Windows sind rund 4.000 Regeln schon dabei. In den Einstellungen lassen sich eigene Ordner dazu eintragen, ihr Inhalt kommt in den Papierkorb.
- **Speicherplatz:** Laufwerke und Ordner einlesen und sehen, was sie belegt: nach Größe, als Kachelkarte, die größten Dateien und Duplikate. Was dort gefahrlos weg kann, ist gekennzeichnet.
- **Verwaistes:** Einträge in Registry, Autostart, Diensten und PATH, deren Programm es nicht mehr gibt.
- **Hintergrund:** Was läuft, was es verbraucht und ob man es braucht. Abschalten lässt sich zurücknehmen.
- **Programme:** Entfernen samt Resten, auch mitgelieferte Apps.
- **Für Entwickler:** Alte Build-Ordner, liegen gebliebene Git-Worktrees, Paket-Caches, doppelte Werkzeug-Fassungen und Docker- und WSL-Abbilder, die nach dem Löschen groß bleiben.
- **Tempo-Check:** Nennt, was den Computer wirklich bremst, und was sich ohne Nachteil abschalten lässt. Mit einer Erklärung, was es bringt und was danach fehlt.
- **Protokoll:** Was wurde wann und warum gelöscht? Auf Wunsch abschaltbar.
- **Terminal:** Alles geht auch ohne Fenster, etwa auf einem Server über SSH: [Befehle und JSON](docs/terminal.md).

## Herunterladen

- **Windows 10/11:** [The-Cleaner-Setup.exe](../../releases/latest/download/The-Cleaner-Setup.exe) herunterladen und starten. Das Setup fragt, ob nur für Sie oder für alle Benutzer, nur für alle braucht es Adminrechte. Danach liegt das Programm auf dem Desktop und im Startmenü, und `the-cleaner` geht in jedem Terminal. Warnt Windows vorher: „Weitere Informationen“ → „Trotzdem ausführen“.
- **Windows ohne Installation:** [The-Cleaner.exe](../../releases/latest/download/The-Cleaner.exe) herunterladen und starten, fürs Terminal [the-cleaner-cli.exe](../../releases/latest/download/the-cleaner-cli.exe).
- **Ubuntu ab 22.04, Debian ab 12:** [The-Cleaner-Linux-amd64.deb](../../releases/latest/download/The-Cleaner-Linux-amd64.deb) herunterladen und mit `sudo apt install ./The-Cleaner-Linux-amd64.deb` installieren.
- **Fedora, openSUSE, RHEL ab 9:** [The-Cleaner-Linux-x86_64.rpm](../../releases/latest/download/The-Cleaner-Linux-x86_64.rpm) herunterladen und mit `sudo dnf install ./The-Cleaner-Linux-x86_64.rpm` installieren, in openSUSE mit `sudo zypper install --allow-unsigned-rpm ./The-Cleaner-Linux-x86_64.rpm`.
- **Anderes Linux:** [The-Cleaner-Linux-x86_64.tar.gz](../../releases/latest/download/The-Cleaner-Linux-x86_64.tar.gz) entpacken und `bin/the-cleaner --window` starten.
- **Linux-Server ohne Oberfläche:** dasselbe nur fürs Terminal und ohne Fenster-Bibliotheken, als [.deb](../../releases/latest/download/The-Cleaner-cli-Linux-amd64.deb), [.rpm](../../releases/latest/download/The-Cleaner-cli-Linux-x86_64.rpm) oder [.tar.gz](../../releases/latest/download/The-Cleaner-cli-Linux-x86_64.tar.gz). Der Befehl heißt auch dort `the-cleaner`.

## So geht’s

1. Programm starten. Es sucht sofort und sortiert die Funde nach Risiko.
2. Eine Zeile anklicken und lesen, was dahintersteckt.
3. Auf **Aufräumen** klicken.

## Gut zu wissen

- **Aus einem Linux-Terminal** öffnet `the-cleaner --window` das Fenster, `the-cleaner` allein die Oberfläche fürs Terminal.
- **Updates:** Das Programm meldet neue Versionen und installiert sie auf Klick. Unter **Hilfe → Über The Cleaner** lassen sich auch frühere wählen.
- **Datenschutz:** Beim Start fragt das Programm höchstens alle sechs Stunden bei GitHub nach einer neuen Version und höchstens einmal am Tag nach neuen Regeln. Beides lässt sich in den **Einstellungen** abschalten. Sonst bleibt alles auf dem Computer: keine Nutzungsdaten, keine Werbung.
- **Nur für Sie oder für alle?** Für alle Benutzer liegt The Cleaner in `C:\Program Files`, dort können nur Administratoren etwas ändern. Nur für Sie installiert könnte ein schädliches Programm, das in Ihrem Konto schon läuft, es austauschen, wie jedes andere Programm dort auch.
- **Entfernen:** Unter Windows über **Einstellungen → Apps**, unter Linux über die Paketverwaltung. Der Zeitplan geht mit. Windows fragt, ob auch Einstellungen, Verlauf und Sicherungen weg sollen.
- **Ohne Installation:** Vor dem Löschen der Dateien schaltet `the-cleaner-cli schedule off` einen Zeitplan ab.
- **Ihre Daten** bleiben, bis Sie diese Ordner löschen:

  | | Einstellungen | Verlauf und Sicherungen | Sicherungen von Änderungen mit Adminrechten |
  |---|---|---|---|
  | Windows | `%APPDATA%\The Cleaner` | `%LOCALAPPDATA%\The Cleaner` | `%ProgramData%\The Cleaner` |
  | Linux | `~/.config/the-cleaner` | `~/.local/state/the-cleaner` | `/var/lib/the-cleaner`, unter Debian und Ubuntu löscht ihn auch `apt purge` |

---

[MIT-Lizenz](LICENSE) · [Lizenzen der Bibliotheken](../../releases/latest/download/LIZENZEN.txt) · [Fehler melden](../../issues) · [Sicherheitslücke melden](SECURITY.md) · [Mitentwickeln](CONTRIBUTING.md) · [Weitere Programme](https://dcbexter.github.io)

Die Regeln aus winapp2 stammen aus dem Projekt winapp2 und stehen unter CC BY-SA 4.0 (siehe `rules/winapp2/LICENSE`).
