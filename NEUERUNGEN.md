## Neu in 0.5.0

- Aufräumen: Solange die Suche läuft, steht das gut sichtbar über der Liste, mit der Zahl der Funde bisher. Danach meldet sie sich kurz als fertig
- Aufräumen: Kommen bei der Suche neue Funde dazu, bleibt die Zeile unter der Maus an ihrem Platz. Sortiert wird erst, wenn die Maus die Liste verlässt
- Aufräumen: „Sicher“, „Kostet etwas“ und „Heikel“ heben sich in der Liste deutlich von den Funden ab
- Duplikate haben einen eigenen Reiter neben „Speicherplatz“. Mit der Tastatur ist es Strg+3, die Reiter danach rücken um eine Zahl weiter
- **Speicherplatz, gesperrte Ordner:** Steht oben „nicht lesbar“, liest ein Klick darauf das Laufwerk mit Adminrechten neu ein, und die Summe stimmt. Das gilt auch bei den Duplikaten. Erst nach dem Klick fragt das System danach, The Cleaner selbst startet weiter ohne diese Rechte. Bei einem Nein bleibt alles, wie es war. Mit Adminrechten wird dabei nur gelesen: Von Hand Ausgewähltes löscht The Cleaner weiterhin nie damit.
- **Speicherplatz, Einlesen mit Administratorrechten:** Solange das System danach fragt, steht das im Fenster. Für Laufwerke im Netz werden sie nicht mehr angeboten, dort helfen sie nicht.

## New in 0.5.0

- Clean: while the search is still going on, a clear line above the list says so, with the number of findings so far. Afterwards it briefly says that it is done
- Clean: when the search brings new findings, the row under the mouse stays where it is. The list is sorted only once the mouse has left it
- Clean: “Safe”, “Costs something” and “Touchy” now stand out clearly from the findings in the list
- Duplicates have a tab of their own next to “Disk space”. With the keyboard it is Ctrl+3, the tabs after it move on by one number
- **Disk space, locked folders:** If it says “not readable” at the top, a click on it reads the drive again with administrator rights, and the sum is right. This also works for the duplicates. The system only asks after that click, The Cleaner itself still starts without these rights. If you say no, everything stays as it was. These rights are only used for reading: what you choose by hand is still never deleted with them.
- **Disk space, reading with administrator rights:** While the system asks for them, the window says so. They are no longer offered for drives on the network, where they do not help.

## Für Entwickler

- `elevate::read`: Der Helfer nimmt dafür einen Pfad an, aber nur auf Laufwerken dieses Computers und ohne Link auf dem Weg. Er nennt Namen und Größen, nie Inhalte. Der Baum kommt binär über dieselbe Verbindung, etwa 65 MB für 1,15 Millionen Einträge.

## Neu in 0.4.4

- **Setup für alle Benutzer (Windows):** Es fragt nicht mehr nach dem Ordner, das Programm kommt immer in den Programmordner von Windows. Bestehende Installationen bleiben, wo sie sind. Wer nur für das eigene Konto installiert, wählt den Ordner weiter selbst.
- **Updates:** Suchen und Laden enden sofort mit „Abbrechen“ oder Esc. In kleinen Fenstern bleiben alle Knöpfe sichtbar, nur der Text rollt.
- **Alles sortieren:** Bei Ordnern, Dateien, Dateitypen und Duplikaten sortiert jetzt jede Spalte. Im Terminal wechselt die Taste t die Spalte, und ein großes T dreht die Reihenfolge um.
- **Esc bricht ab:** Einlesen, Vergleichen und Löschen enden damit wie mit dem Knopf „Abbrechen“.
- **Duplikate sicherer löschen:** Kurz vor dem Löschen sieht das Programm nach, ob die Datei, die bleiben soll, noch da und unverändert ist. Sonst bleiben auch die anderen.
- **Duplikate suchen:** Das braucht weniger Speicher, und das Fenster stockt nicht mehr, wenn ein Ordner neu eingelesen wurde.
- **Bildschirmleser und Tastatur:** Fenster, Fortschritt und Spaltenköpfe haben einen Namen, Ergebnisse werden angesagt. Ein Rahmen oder eine farbige Linie zeigt, welcher Spaltenkopf oder welche Trennlinie gerade gewählt ist. Auf farbigen Knöpfen ist der Rahmen deutlicher.
- **Schmale Terminals:** Namen von Laufwerken und Ordnern bleiben lesbar, Meldungen enden nicht mehr mitten im Wort.
- **Cloud-Dateien und Verknüpfungen (Windows):** Das Programm erkennt sie jetzt auch dann immer, wenn es mit Administratorrechten ein ganzes Laufwerk einliest.
- **Kein endloses Warten:** Geht im Hintergrund etwas schief, sagt die Ansicht das und bleibt bedienbar.
- **Ungewöhnliche Namen:** Zeilenumbrüche und unsichtbare Zeichen für die Schreibrichtung erscheinen im Fenster als Ersatzzeichen.
- **Pakete installieren (Linux):** Wer die Frage nach dem Passwort schließt, bekommt keine Fehlermeldung mehr.
- **Einstellungen:** Sind sie ein Link auf eine Datei, die gerade fehlt, bleibt der Link beim Speichern erhalten.
- **Bildschirmleser:** Bei Kästchen, Knöpfen und Auswahlpunkten neben einer Beschriftung wird jetzt beides vorgelesen, die Beschriftung und der eigene Text. Ein Knopf, der ein Tastenkürzel zeigt, nennt also auch das Kürzel.

## New in 0.4.4

- **Setup for all users (Windows):** It no longer asks for the folder, the program always goes into the program folder of Windows. Existing installations stay where they are. If you install only for your own account, you still choose the folder.
- **Updates:** Searching and downloading stop at once with “Cancel” or Esc. In small windows all buttons stay visible, only the text scrolls.
- **Sort everything:** For folders, files, file types and duplicates every column can now be sorted. In the terminal the key t changes the column, and a capital T reverses the order.
- **Esc cancels:** It stops reading, comparing and deleting, just like the “Cancel” button.
- **Delete duplicates more safely:** Right before deleting, the program checks that the file you keep is still there and unchanged. If not, the others stay as well.
- **Look for duplicates:** This needs less memory, and the window no longer stalls after a folder was read again.
- **Screen readers and keyboard:** Windows, progress and column titles have a name, results are announced. A frame or a coloured line shows which column title or dividing line is chosen at the moment. On coloured buttons the frame is easier to see.
- **Narrow terminals:** Names of drives and folders stay readable, messages no longer end in the middle of a word.
- **Cloud files and links (Windows):** The program now always recognises them, also when it reads a whole drive with administrator rights.
- **No endless waiting:** If something goes wrong in the background, the view says so and still reacts.
- **Unusual names:** Line breaks and invisible characters for the writing direction appear as a substitute character in the window.
- **Installing packages (Linux):** Closing the question for the password no longer leads to an error message.
- **Settings:** If they are a link to a file that is missing at the moment, the link is kept when saving.
- **Screen readers:** For checkboxes, buttons and options beside a label, both are now read aloud: the label and their own text. So a button that shows a shortcut also says which one it is.

## Für Entwickler

- rust-bausteine v0.5.0.

## Neu in 0.4.3

- **Vorlesen unter Linux:** Fehlerhafte Nachrichten anderer Programme trennen nicht mehr die Verbindung zum Bildschirmvorleser und belegen nicht mehr übermäßig viel Speicher.
- Kleine Verbesserungen im Hintergrund

## New in 0.4.3

- **Screen readers on Linux:** Faulty messages from other programs no longer cut the connection to the screen reader or use up large amounts of memory.
- Small improvements behind the scenes

## Für Entwickler

- rust-bausteine v0.4.19.
- `zbus` 5.19.2 und `zvariant` 5.15.2 gegen RUSTSEC-2026-0740 und RUSTSEC-2026-0741.

## Neu in 0.4.2

- **Vorlesen unter Linux:** Eine ungewöhnliche Nachricht eines anderen Programms trennt nicht mehr die Verbindung zum Bildschirmvorleser.

## New in 0.4.2

- **Screen readers on Linux:** An unusual message from another program no longer cuts the connection to the screen reader.

## Für Entwickler

- `zbus` 5.19.1 gegen RUSTSEC-2026-0724.

## Neu in 0.4.1

- Hintergrund: Nach Empfehlung sortiert stehen gleiche Empfehlungen jetzt zusammen, oben „Besser aus“ und „Kann aus“. Was noch an ist, kommt jeweils zuerst
- Hintergrund: Die Spalte „Speicher“ heißt jetzt „Arbeitsspeicher“, denn den Platz auf dem Laufwerk meint sie nicht

## New in 0.4.1

- Background: sorted by advice, entries with the same advice now stay together, with “Better off” and “Can be off” at the top. What is still on comes first in each group

## Neu in 0.4.0

- Beim Aufräumen zeigt eine eigene Seite mit Fortschrittsbalken, wie weit es ist und woran es gerade arbeitet
- Danach steht groß da, wie viel frei geworden ist, was offen blieb und warum
- Laufen Programme, die beim Aufräumen stören, bietet The Cleaner an, sie zu schließen. Danach geht es von selbst weiter
- Protokolle, Absturzberichte und der Zwischenspeicher der Grafik gehen jetzt auch weg, während das Programm dazu läuft
- Nach Adminrechten wird nur noch einmal gefragt, bis Sie das Programm beenden
- Bleibt etwas offen, steht dabei, was Sie tun können, zum Beispiel Docker starten oder ein Programm schließen
- Docker bleibt offen, solange Images davon gelöscht werden sollen
- Auch „Heikel“ lässt sich mit einem Klick ganz auswählen. Vor dem Löschen kommt weiter eine Frage
- Mehrere Funde eines Programms stehen in einer Zeile, die sich aufklappen lässt
- Ein Rechtsklick auf einen Fund öffnet ein Menü: auswählen, Ordner öffnen, nicht mehr vorschlagen
- Die Listen lassen sich mit einem Klick auf die Spaltenköpfe sortieren
- Im Hintergrund steht jetzt oben und deutlich, wenn Änderungen noch nicht übernommen sind. Wer weggeht oder das Programm schließt, wird gefragt
- Der Tempo-Check nennt auch, was sich ohne Nachteil abschalten lässt, und erklärt, welche bekannten Tricks nichts bringen
- Windows: „Ordner öffnen“ zeigt immer den richtigen Ordner und nicht manchmal „Dokumente“

## New in 0.4.0

- While it cleans up, a page of its own with a progress bar shows how far it is and what it is working on
- Afterwards it says in large letters how much has been freed, what stayed and why
- When running programs are in the way of the cleaning, The Cleaner offers to close them. Then it goes on by itself
- Logs, crash reports and the graphics cache now go even while their program is running
- Administrator rights are asked for only once, until you close the program
- When something stays open, it says what you can do, for example start Docker or close a program
- Docker stays open while images of it are to be deleted
- “Touchy” can be chosen as a whole with one click, too. There is still a question before anything is deleted
- Several findings of one program share a row that can be opened
- A right click on a finding opens a menu: choose, open folder, do not suggest again
- A click on the head of a column sorts the lists
- The background tab now says clearly at the top when changes have not been applied yet. Whoever goes away or closes the program is asked
- The speed check also names what can be switched off without a drawback, and explains which well-known tricks do nothing
- Windows: “Open folder” always shows the right folder and not sometimes “Documents”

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
