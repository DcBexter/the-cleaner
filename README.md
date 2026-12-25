<!-- vorlage:anfang -->
> [!NOTE]
> **Das ist die Vorlage für neue Programme.** Sie baut mit Rust und egui ein Fenster und daraus Installer für Windows und Linux.
>
> 1. Neues Repo anlegen: `gh repo create foto-sortierer --public --clone --template DcBexter/vorlage`
> 2. Im neuen Ordner: `pwsh einrichten.ps1 -Name "Foto Sortierer" -Beschreibung "Sortiert Fotos nach Datum" -BeschreibungEnglisch "Sorts photos by date"`, für eine englische README mit `-Englisch`
> 3. Texte in [eckigen Klammern] ausfüllen, auch in `neuerungen/erste-version.md`, Banner und Symbol in `packaging` austauschen
> 4. Bilder sind freiwillig: Unter „Einblicke“ kommen nur welche, die Lust auf das Programm machen, jedes mit einem Satz zum Nutzen. Eins kann reichen, mehr als vier werden es nie. Programme ohne Fenster brauchen keine, außer die Ausgabe im Terminal macht wirklich etwas her. Lohnt sich keines, den Abschnitt löschen. Das erste erscheint auch in der Programmübersicht. Ganz oben steht ein Bildschirmfoto nur, wenn man das Programm sonst nicht versteht.
> 5. Einmal pro Repo die Sicherheitsprüfung einschalten: `gh api -X PATCH repos/DcBexter/foto-sortierer/code-scanning/default-setup -f state=configured`
> 6. Nach `main` pushen und die erste Version veröffentlichen: `gh workflow run release.yml -f veroeffentlichen=true`. Genauso geht jede weitere, die Nummer ergibt sich aus den Titeln der PRs, siehe [AGENTS.md](AGENTS.md).
>
> Danach steht das Programm innerhalb einer Stunde in der [Programmübersicht](https://dcbexter.github.io). Was dafür nötig ist: [Checkliste](https://github.com/DcBexter/DcBexter.github.io#readme). Für Projekte ohne Rust taugen nur die README und der Ordner `packaging`.
>
> Aussehen, Einstellungen, Updates, Setup und Release kommen aus [rust-bausteine](https://github.com/DcBexter/rust-bausteine#bausteine), für alle Programme gleich, und sind hier schon eingebaut. Was mehrere Programme brauchen, gehört dorthin und nicht in das einzelne Programm.
<!-- vorlage:ende -->

<!-- en: Short description -->
<h1 align="center"><img src="packaging/logo.png" alt="Mein Tool" width="800"></h1>

<p align="center">
<a href="../../releases/latest"><img src="https://img.shields.io/github/v/release/DcBexter/mein-tool?label=Version" alt="Version"></a>
<a href="../../actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/DcBexter/mein-tool/ci.yml?branch=main&amp;label=Build" alt="Build"></a>
<a href="../../actions/workflows/github-code-scanning/codeql"><img src="https://img.shields.io/github/actions/workflow/status/DcBexter/mein-tool/github-code-scanning%2Fcodeql?label=Sicherheit" alt="Sicherheit"></a>
<a href="../../releases"><img src="https://img.shields.io/github/downloads/DcBexter/mein-tool/total?label=Downloads" alt="Downloads"></a>
<a href="https://ko-fi.com/DcBexter"><img src="https://img.shields.io/badge/Ko--fi-unterst%C3%BCtzen-FF5E5B?logo=kofi&amp;logoColor=white" alt="Ko-fi"></a>
</p>

<p align="center"><b>[Ein Satz, was das Programm tut]</b><br>
Für Windows und Linux, kostenlos und ohne Anmeldung</p>

<!-- Ein Bildschirmfoto steht hier oben nur, wenn man das Programm sonst nicht versteht. Alle anderen kommen unten unter „Einblicke“, auch die sind freiwillig. -->

[Ein bis zwei Sätze: Für wen ist das Programm, was macht es besonders?]

## Herunterladen

- **Windows 10/11:** [Mein-Tool-Setup.exe](../../releases/latest/download/Mein-Tool-Setup.exe) herunterladen, starten und auf **Installieren** klicken. Danach liegt das Programm auf dem Desktop und im Startmenü. Warnt Windows vorher: „Weitere Informationen“ → „Trotzdem ausführen“.
- **Windows ohne Installation:** [Mein-Tool.exe](../../releases/latest/download/Mein-Tool.exe) herunterladen und starten.
- **Ubuntu ab 22.04, Debian ab 12:** [Mein-Tool-Linux-amd64.deb](../../releases/latest/download/Mein-Tool-Linux-amd64.deb) herunterladen und mit `sudo apt install ./Mein-Tool-Linux-amd64.deb` installieren.
- **Fedora, openSUSE:** [Mein-Tool-Linux-x86_64.rpm](../../releases/latest/download/Mein-Tool-Linux-x86_64.rpm) herunterladen und mit `sudo dnf install ./Mein-Tool-Linux-x86_64.rpm` installieren, in openSUSE mit `sudo zypper install --allow-unsigned-rpm ./Mein-Tool-Linux-x86_64.rpm`.
- **Anderes Linux:** [Mein-Tool-Linux-x86_64.tar.gz](../../releases/latest/download/Mein-Tool-Linux-x86_64.tar.gz) entpacken und `bin/mein-tool` starten.

## So geht’s

1. [Erster Schritt]
2. [Zweiter Schritt]

## Gut zu wissen

- **Updates:** Das Programm meldet neue Versionen und installiert sie auf Klick. Unter **Hilfe → Über Mein Tool** lassen sich auch frühere wählen.
- **Datenschutz:** Beim Start fragt das Programm höchstens alle sechs Stunden bei GitHub nach einer neuen Version. Das lässt sich unter **Hilfe → Über Mein Tool** abschalten. [Was bleibt auf dem Computer, wann geht das Programm sonst ins Internet?]
- **Entfernen:** Unter Windows über **Einstellungen → Apps**, unter Linux über die Paketverwaltung. Die Einstellungen bleiben in `%APPDATA%\Mein Tool`, unter Linux in `~/.config/mein-tool`.

## Einblicke

<!-- Freiwillig: nur Bilder, die Lust auf das Programm machen, höchstens vier. Sonst den Abschnitt löschen. -->

<table>
<tr>
<td width="50%" align="center"><img src="packaging/bildschirm.png" alt="[Was zu sehen ist, Bild 1]"><br><b>[Funktion 1]</b><br>[Was man davon hat]</td>
<td width="50%" align="center"><img src="packaging/bildschirm.png" alt="[Was zu sehen ist, Bild 2]"><br><b>[Funktion 2]</b><br>[Was man davon hat]</td>
</tr>
</table>

---

[MIT-Lizenz](LICENSE) · [Lizenzen der Bibliotheken](../../releases/latest/download/LIZENZEN.txt) · [Fehler melden](../../issues) · [Sicherheitslücke melden](SECURITY.md) · [Mitentwickeln](CONTRIBUTING.md) · [Weitere Programme](https://dcbexter.github.io)
