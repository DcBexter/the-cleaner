## Neu

- The Cleaner findet jetzt Worktrees von Git, an denen niemand mehr arbeitet, und löscht sie samt Eintrag im Repository, wenn alles darin auch woanders liegt.
- Einträge von Worktrees, deren Ordner es nicht mehr gibt, räumt The Cleaner ebenfalls auf, danach lässt sich der Branch wieder überall auschecken.
- Liegt in einem alten Worktree noch etwas ohne Commit, bleibt er stehen, und The Cleaner nennt den Grund.
- Arbeitskopien von Git in Temp-Ordnern werden nicht mehr mit den temporären Dateien gelöscht.

## New

- The Cleaner now finds Git worktrees nobody works on any more, and deletes them together with their entry in the repository if everything in them is somewhere else as well.
- It also cleans up entries of worktrees whose folders are gone, so the branch can be checked out anywhere again.
- If an old worktree still holds something without a commit, it stays, and The Cleaner says why.
- Working copies of Git in temp folders are no longer deleted along with the temporary files.
