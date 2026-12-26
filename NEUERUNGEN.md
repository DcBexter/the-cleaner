## Neu in 0.3.0

- **Gesperrte Ordner in Linux:** Verrät ein Ordner nur die Namen seiner Dateien, gilt er selbst als nicht lesbar. Bisher zählte jede Datei darin als eigener Ordner.
- **Duplikate gezielter suchen:** Die Suche lässt sich auf den gewählten Ordner beschränken, und die Funde lassen sich nach jeder Spalte sortieren.
- **Duplikate schneller markieren:** Im Fenster gibt es dafür ein Menü: alle bis auf die neueste oder die älteste, oder alle in einem bestimmten Ordner. Von jeder Datei bleibt eine übrig. Darüber steht, wie viele Dateien zu viel sind.
- **Gesperrte Ordner:** Die Ansicht sagt, wie viele Ordner sich nicht lesen ließen.
- **Löschfrage im Terminal:** Ein Ja zählt erst, wenn die ganze Frage zu sehen war. Ist das Terminal dafür zu klein, steht das da.
- **Netzlaufwerke:** Antwortet eines nicht, bleibt das Programm beim Einlesen trotzdem bedienbar.
- Wird beim Löschen inzwischen bekannt, dass von weiteren Duplikaten keines übrig bliebe, kommt die Frage noch einmal.

## New in 0.3.0

- **Locked folders on Linux:** If a folder only tells the names of its files, the folder itself counts as not readable. So far every file in it counted as a folder of its own.
- **Look for duplicates where it matters:** The search can be limited to the chosen folder, and what it finds can be sorted by every column.
- **Mark duplicates faster:** The window has a menu for it: all but the newest or the oldest, or all in a certain folder. One of each file stays. Above the list you see how many files are superfluous.
- **Locked folders:** The view says how many folders could not be read.
- **Question before deleting in the terminal:** A yes only counts once the whole question was on the screen. If the terminal is too small for that, it says so.
- **Network drives:** If one does not answer, the program still reacts while reading it.
- If it turns out in the meantime that none would be left of further duplicates, the question comes once more.

## Für Entwickler

- rust-bausteine v0.4.17.

## Neu in 0.2.0

- Ein ganzer Ordner liegt nach dem Löschen als ein Eintrag im Papierkorb, mit seinen leeren Ordnern und Verknüpfungen. So stellen Sie ihn mit einem Klick wieder her
- Dateien, die direkt auf einem Laufwerk liegen, können im Reiter Speicherplatz jetzt auch in den Papierkorb
- Kommen während der Suche viele Funde dazu, bleibt die Liste bei der gewählten Zeile, und die Tastatur bedient sie weiter
- Alte Worktrees mit Tausenden erzeugten Dateien neben den eingecheckten sind jetzt in Sekunden gelöscht statt in fast einer Minute.
- Liegt irgendwo in einem Build-Ordner eines alten Worktrees ein Dokument von Ihnen, zum Beispiel aus Word oder Excel, nennt The Cleaner es jetzt vor dem Löschen beim Namen.
- Eigene Ordner lassen sich in den Einstellungen eintragen, auf Wunsch erst ab einem Alter. Ihr Inhalt kommt beim Aufräumen in den Papierkorb, auch im Zeitplan
- Der Verlauf sagt zu jedem Eintrag, warum er gelöscht wurde
- Neu bei den Spuren: Namen zuletzt geöffneter Dateien, Verlauf von „Ausführen“, zuletzt verbundene Netzlaufwerke und oft gestartete Programme
- Die Suche wartet nicht mehr auf Docker, seine Funde kommen nach. Antwortet es nicht rechtzeitig, steht das in der Liste
- Ein Ordner im Temp-Ordner geht nur noch als Ganzes oder gar nicht
- Linux: Die Suche bleibt schnell, wenn snapd abgeschaltet ist, und ein maskiertes Laufwerk schaltet die Suche nach Verwaistem nicht mehr ab
- Das Fenster öffnet sich auch auf kleinen Bildschirmen ganz über der Taskleiste
- Windows: Vor dem Leeren der Sprunglisten fragt das Programm nach, denn dort Angeheftetes kommt nicht wieder. Angeheftete Ordner im Explorer bleiben
- Terminal: Der Verlauf nennt auch, was im Papierkorb liegt, und nach dem Zurückholen stimmen Hintergrund und Funde sofort
- Terminal: Haken, die nur unserem Vorschlag entsprechen, gelten nicht mehr dauerhaft als eigene Wahl
- Kleine Verbesserungen im Hintergrund

## New in 0.2.0

- A whole folder is now one entry in the recycle bin after deleting, with its empty folders and links. So one click brings it back
- Files that lie right on a drive can now go into the recycle bin too, in the disk space tab
- When many findings come in during the search, the list stays with the chosen row, and the keyboard keeps working on it
- Old worktrees with thousands of generated files beside the committed ones are now deleted in seconds instead of almost a minute.
- If a document of yours, for example from Word or Excel, lies anywhere in a build folder of an old worktree, The Cleaner now names it before deleting.
- Folders of your own can be entered in the settings, if you like only from a certain age on. What is in them goes into the recycle bin when cleaning, on schedule too
- The history says for every entry why it was deleted
- New among the traces: names of recently opened files, the history of “Run”, recently connected network drives and often started programs
- The search no longer waits for Docker, its findings come later. When it does not answer in time, the list says so
- A folder in the temp folder now goes as a whole or not at all
- Linux: the search stays quick when snapd is switched off, and a masked drive no longer switches off the search for orphans
- On small screens too the window opens completely above the taskbar
- Windows: the program asks before it empties the jump lists, because what is pinned there does not come back. Folders pinned in Explorer stay
- Terminal: the history also says what is in the recycle bin, and after undoing, background and findings are right at once
- Terminal: ticks that only match our suggestion no longer count as your own choice for good
- Small improvements behind the scenes

## Neu in 0.1.0

- Erste Version von The Cleaner für Windows und Linux, als Fenster und fürs Terminal.
- **Aufräumen:** findet Zwischenspeicher, temporäre Dateien, Protokolle und Reste, sortiert nach Risiko. Zu jedem Fund steht vorher, was er ist und was danach anders ist. Angehakt ist nur, was sicher weg kann.
- **Regeln:** Für Windows ist die ganze winapp2-Liste schon dabei. Sie lässt sich von selbst oder auf Knopfdruck aktualisieren. Neue Einträge sind markiert und nie angehakt.
- **Browser:** räumt die Spuren von rund 70 Browsern auf, in allen Profilen. Passwörter, Lesezeichen und Erweiterungen bleiben immer. Seiten auf Ihrer Liste behalten auch ihre Cookies.
- **Speicherplatz:** zeigt, was Laufwerke und Ordner belegt, als Liste, nach Dateitypen und als Kachelkarte, dazu die größten Dateien und Duplikate.
- **Große Posten des Systems:** Reste von Windows-Updates, die vorherige Windows-Fassung und der Ruhezustand, unter Linux alte Kernel, der Paket-Cache und das Systemprotokoll.
- **Verwaistes:** Dienste, Aufgaben, Autostart, Verknüpfungen, PATH, Einträge in der Registry und Installationsdateien, deren Programm es nicht mehr gibt.
- **Programme:** entfernt sie samt Resten, auch mitgelieferte Apps.
- **Hintergrund:** Autostart, Dienste, Aufgaben und laufende Programme mit Verbrauch und Empfehlung. Abschalten lässt sich zurücknehmen.
- **Tempo-Check:** nennt nur, was den Computer nachweislich bremst.
- **Für Entwickler:** alte Build-Ordner von über 45 Werkzeugen, fertige Git-Worktrees, alte Fassungen von Werkzeugen, Docker, Podman und die virtuellen Festplatten von WSL.
- **Verlauf:** Was wurde wann gelöscht? Änderungen am System lassen sich von dort zurückholen. Auf Wunsch abschaltbar.
- **Zeitplan:** räumt auf Wunsch regelmäßig auf.
- **Terminal:** alles geht auch ohne Fenster, mit Befehlen für Skripte und Ausgabe als JSON.
- Läuft unter Windows 10 und 11, Ubuntu ab 22.04, Debian ab 12, Fedora, openSUSE und unter RHEL, AlmaLinux und Rocky Linux ab 9.

## New in 0.1.0

- First version of The Cleaner for Windows and Linux, with a window and for the terminal.
- **Clean up:** finds caches, temporary files, logs and leftovers, sorted by risk. Every finding says beforehand what it is and what will be different afterwards. Only what is safe to remove is ticked.
- **Rules:** on Windows, the whole winapp2 list is included and updates by itself or at the push of a button. New entries are marked and never ticked.
- **Browsers:** cleans up the traces of about 70 browsers, in all profiles. Passwords, bookmarks and extensions always stay. Sites on your list keep their cookies, too.
- **Disk space:** shows what takes up space on drives and in folders, as a list, by file type and as a treemap, along with the largest files and duplicates.
- **Large system items:** leftovers of Windows updates, the previous version of Windows and hibernation; on Linux old kernels, the package cache and the system log.
- **Orphaned entries:** services, tasks, autostart, shortcuts, PATH, registry entries and installer files whose program is gone.
- **Programs:** removes them along with their leftovers, preinstalled apps too.
- **Background:** autostart, services, tasks and running programs with what they use and a recommendation. Switching something off can be undone.
- **Speed check:** names only what demonstrably slows down the computer.
- **For developers:** old build folders of more than 45 tools, finished Git worktrees, old versions of tools, Docker, Podman and the virtual disks of WSL.
- **History:** what was deleted, and when? Changes to the system can be undone from there. Can be switched off.
- **Schedule:** cleans up regularly if you want it to.
- **Terminal:** everything works without a window as well, with commands for scripts and output as JSON.
- Runs on Windows 10 and 11, Ubuntu 22.04 or later, Debian 12 or later, Fedora, openSUSE and on RHEL, AlmaLinux and Rocky Linux 9 or later.
