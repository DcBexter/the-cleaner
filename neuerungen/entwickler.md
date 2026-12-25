## Neu

- Build-Ordner von Projekten werden auf allen festen Laufwerken gefunden, auch in „Dokumente“, für über 45 Werkzeuge von Rust und Node bis Unity. Was zusammengehört, steht als ein Projekt in der Liste. Angehakt ist nur, was der nächste Build von selbst neu anlegt, und erst nach 14 Tagen ohne Änderung am Quelltext. Was Git verfolgt, bleibt immer. Liegt etwas Eigenes in einem Build-Ordner, etwa Spielstände, Skripte oder Schlüssel, ist er nie angehakt, und der Text nennt die Dateien.
- Alte Fassungen von Entwickler-Werkzeugen werden gefunden, zum Beispiel Rust, Node, Python, Java, .NET, Go, Gradle oder Android. Fassungen, die ein Projekt festlegt, bleiben, ebenso die neueste. Lässt sich eine Festlegung nicht verstehen, steht dabei, in welcher Datei.
- Docker und Podman: Build-Zwischenspeicher, unbenutzte Images und Volumes, jedes einzeln. Antwortet Docker nicht, sagt das Programm es.
- Ein verlegter Zwischenspeicher von npm und die Programme, die „npx“ geladen hat
- Windows: Die virtuellen Festplatten von WSL und Docker lassen sich verkleinern, wenn Platz darin frei geworden ist.

## New

- Build folders of projects are found on all fixed drives, also in Documents, for more than 45 tools from Rust and Node to Unity. What belongs together is one project in the list. Only what the next build makes again by itself is ticked, and only after 14 days without a change to the sources. What Git keeps track of always stays. When something of your own lies in a build folder, such as saved games, scripts or keys, it is never ticked, and the text names the files.
- Old versions of developer tools are found, for example Rust, Node, Python, Java, .NET, Go, Gradle or Android. Versions a project names stay, and so does the newest. When nobody can understand what a project names, the list says in which file.
- Docker and Podman: build cache, unused images and volumes, each by itself. When Docker does not answer, the program says so.
- A moved cache of npm, and the programs “npx” has loaded
- Windows: the virtual disks of WSL and Docker can be made smaller when space inside has become free.
