#requires -Version 7.4
<#
Macht aus der Vorlage ein eigenes Projekt: setzt Namen, Beschreibung und Kennung überall ein und löscht sich danach.
  pwsh einrichten.ps1 -Name "Foto Sortierer" -Beschreibung "Sortiert Fotos nach Datum" -BeschreibungEnglisch "Sorts photos by date"
-Repo      Name des Repos auf GitHub, wenn er vom Programmnamen abweicht (sonst: foto-sortierer)
-Englisch  nimmt die englische README
#>
param(
    [Parameter(Mandatory)][ValidatePattern('^\p{L}([\p{L}0-9 -]*[\p{L}0-9])?$', ErrorMessage = "'{0}' geht nicht: Der Name beginnt mit einem Buchstaben, danach sind Buchstaben, Ziffern, Leerzeichen und Bindestriche erlaubt, am Ende nur Buchstaben und Ziffern")][string]$Name,
    [Parameter(Mandatory)][ValidatePattern('^[^"`$\\\r\n]+$', ErrorMessage = 'Die Beschreibung steht in einer Zeile, ohne " ` $ und \')][string]$Beschreibung,
    [ValidatePattern('^[^"`$\\\r\n]+$', ErrorMessage = 'Die Beschreibung steht in einer Zeile, ohne " ` $ und \')][string]$BeschreibungEnglisch = $Beschreibung,
    [ValidatePattern('^[A-Za-z0-9._-]*$', ErrorMessage = "'{0}' geht nicht: Hier steht nur der Name des Repos, ohne DcBexter/ und ohne Leerzeichen. Erlaubt sind A-Z, a-z, 0-9, Punkt, Unterstrich und Bindestrich")][string]$Repo,
    [switch]$Englisch
)
$ErrorActionPreference = 'Stop'
# git oder cargo schlägt fehl: dann bricht das Skript ab, statt sich selbst zu löschen (erst ab PowerShell 7.4)
$PSNativeCommandUseErrorActionPreference = $true
Set-Location $PSScriptRoot

$datei = $Name.Replace('ä', 'ae').Replace('ö', 'oe').Replace('ü', 'ue').Replace('Ä', 'Ae').Replace('Ö', 'Oe').Replace('Ü', 'Ue').Replace('ß', 'ss').Replace(' ', '-')
$id = $datei.ToLowerInvariant()
if ($id -notmatch '^[a-z][a-z0-9-]*$') { throw "Aus '$Name' lässt sich kein Programmname bilden, erlaubt sind Buchstaben, Ziffern und Leerzeichen" }
if (!$Repo) { $Repo = $id }
# release.yml hält so etwas für einen übrigen Platzhalter, und das Ersetzen unten träfe den neuen Namen noch einmal
if ($id, $Repo, $Beschreibung, $BeschreibungEnglisch -match 'mein[- ]?tool') { throw "'Mein Tool' ist der Platzhalter der Vorlage und darf in Name, Repo und Beschreibung nicht vorkommen" }

# Fehlt etwas, bricht das Skript hier ab, bevor es etwas ändert. show-prefix ist nur im obersten Ordner eines Repos leer.
try { $unterordner = git rev-parse --show-prefix } catch [Management.Automation.NativeCommandExitException] { $unterordner = '?' }
if ($unterordner) { throw "$PWD ist kein eigenes git-Repo" }
$dateien = git ls-files --cached --others --exclude-standard | Where-Object { (Test-Path $_) -and $_ -notmatch '\.(png|ico)$|^einrichten\.ps1$' }
$null = cargo fmt --version
# trap gilt im ganzen Skript, $ersetzen gibt es erst kurz vor der ersten Änderung
trap {
    if ($ersetzen) {
        Write-Host "Abgebrochen. Zurücksetzen in ${PWD}, dann noch einmal starten:
  Remove-Item packaging/$id.desktop -ErrorAction Ignore
  git restore ."
    }
    break
}

# Paare statt Hashtable: die unterscheidet nicht zwischen mein-tool und Mein-Tool
$ersetzen = @(
    @('DcBexter/mein-tool', "DcBexter/$Repo"),
    @('#define Repo "mein-tool"', "#define Repo `"$Repo`""),
    @('Mein-Tool', $datei),
    @('Mein Tool', $Name),
    @('mein-tool', $id),
    @('00000000-0000-0000-0000-000000000000', ([guid]::NewGuid().ToString().ToUpper())),
    @('Short description', $BeschreibungEnglisch),
    @('Kurze Beschreibung', $Beschreibung),
    @('[Ein Satz, was das Programm tut]', $Beschreibung),
    @('[One sentence on what the program does]', $BeschreibungEnglisch)
)
# release.yml sucht selbst nach übrigen Platzhaltern und veröffentlicht erst, wenn keine mehr da sind
foreach ($pfad in $dateien) {
    $alt = [IO.File]::ReadAllText("$PWD/$pfad")
    $neu = $alt -replace '(?s)<!-- vorlage:anfang -->.*?<!-- vorlage:ende -->\s*', ''
    foreach ($paar in $ersetzen) { $neu = $neu.Replace($paar[0], $paar[1]) }
    # Inno Setup erkennt Umlaute im Namen sicher nur mit BOM
    if ($neu -cne $alt) { [IO.File]::WriteAllText("$PWD/$pfad", $neu, [Text.UTF8Encoding]::new($pfad -like '*.iss')) }
}
if ($Englisch) { Move-Item README.en.md README.md -Force } else { Remove-Item README.en.md }
Rename-Item packaging/mein-tool.desktop "$id.desktop"
Remove-Item .github/workflows/vorlage.yml -ErrorAction Ignore
# die Einträge in Cargo.lock sind nach Namen sortiert
cargo update --workspace --quiet
# je nach Länge des Namens bricht rustfmt Zeilen anders um
cargo fmt
Remove-Item $PSCommandPath

Write-Host "Fertig: $Name ($id), Repo DcBexter/$Repo
Noch offen:
- README und neuerungen/erste-version.md: Texte in [eckigen Klammern]
- packaging/logo.png und icon.png, icon.ico, icon.svg austauschen
- Bilder unten in der README sind freiwillig: nur solche, die Lust auf das Programm machen, sonst den Abschnitt löschen
- Beschreibung (About) auf GitHub eintragen
- Sicherheitsprüfung einschalten: gh api -X PATCH repos/DcBexter/$Repo/code-scanning/default-setup -f state=configured
- nach main pushen und die erste Version veröffentlichen: gh workflow run release.yml -f veroeffentlichen=true"
