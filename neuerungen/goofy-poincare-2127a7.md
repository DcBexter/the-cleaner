## Neu

- **Speicherplatz, gesperrte Ordner:** Steht oben „nicht lesbar“, liest ein Klick darauf das Laufwerk mit Adminrechten neu ein, und die Summe stimmt. Das gilt auch bei den Duplikaten. Erst nach dem Klick fragt das System danach, The Cleaner selbst startet weiter ohne diese Rechte. Bei einem Nein bleibt alles, wie es war. Mit Adminrechten wird dabei nur gelesen: Von Hand Ausgewähltes löscht The Cleaner weiterhin nie damit.

## New

- **Disk space, locked folders:** If it says “not readable” at the top, a click on it reads the drive again with administrator rights, and the sum is right. This also works for the duplicates. The system only asks after that click, The Cleaner itself still starts without these rights. If you say no, everything stays as it was. These rights are only used for reading: what you choose by hand is still never deleted with them.

## Für Entwickler

- `elevate::read`: Der Helfer nimmt dafür einen Pfad an, aber nur auf Laufwerken dieses Computers und ohne Link auf dem Weg. Er nennt Namen und Größen, nie Inhalte. Der Baum kommt binär über dieselbe Verbindung, etwa 65 MB für 1,15 Millionen Einträge.
