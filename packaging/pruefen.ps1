# PATH, Terminalprogramm, Helfer, Zeitplan, eigene Daten und Schutz vor fremden Bibliotheken.
# Ruft rust-pakete.yml aus DcBexter/rust-bausteine nach dem Installieren und nach dem Entfernen auf.
# Nur auf den Runnern von GitHub: Es installiert, entfernt und löscht auch Einstellungen und Verlauf.
param([ValidateSet('installiert', 'entfernt')] $step, $dir)
$ErrorActionPreference = 'Stop'
if (!$env:GITHUB_ACTIONS) { throw 'Nur auf den Runnern von GitHub' }
$file = "$env:RUNNER_TEMP\path-ohne-the-cleaner.txt"
$bin = "$dir\bin"
$data = "$env:APPDATA\The Cleaner", "$env:LOCALAPPDATA\The Cleaner"
$admin = "$env:ProgramData\The Cleaner"
$marks = $data + $admin | ForEach-Object { "$_\probe\bleibt.txt" }
$cli = "$dir\the-cleaner-cli.exe"

# ohne aufgelöste Variablen, so wie es in der Registry steht
function Get-UserPath($key = 'HKCU:\Environment') { (Get-Item $key).GetValue('Path', '', 'DoNotExpandEnvironmentNames') }
function Get-MachinePath { Get-UserPath 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment' }

# $1 Programm, dann Argumente. Es darf nicht hängen und muss ablehnen.
function Assert-Refused($exe, $arguments) {
  $refused = Start-Process $exe $arguments -PassThru -NoNewWindow
  $null = $refused.Handle # sonst bleibt ExitCode leer
  if (!$refused.WaitForExit(30000)) { $refused.Kill(); throw "Hängt: $arguments" }
  if (!$refused.ExitCode) { throw "Nicht abgelehnt: $arguments" }
}

# was das Terminalprogramm und das Fenster laden
function Get-Libraries {
  foreach ($exe in $cli, "$dir\The-Cleaner.exe") {
    $app = Start-Process $exe -PassThru
    $null = $app.Handle # sonst bleibt ExitCode leer
    $window = $exe -ne $cli
    for ($i = 0; $window -and $i -lt 60 -and !$app.HasExited -and !$app.MainWindowTitle; $i++) { Start-Sleep 1; $app.Refresh() }
    Start-Sleep 5
    $app.Refresh()
    if ($app.HasExited -or ($window -and !$app.MainWindowTitle)) { throw "Läuft nicht: $exe, Exit: $($app.ExitCode)" }
    $app.Modules.FileName
    if (!$window) { $app.Kill(); $app.WaitForExit(); continue }
    $null = $app.CloseMainWindow()
    if (!$app.WaitForExit(30000)) { $app.Kill(); throw 'Fenster schließt nicht' }
  }
}

function Invoke-Setup($file, $more, $for = '/CURRENTUSER') {
  $setup = Start-Process $file "/VERYSILENT /SUPPRESSMSGBOXES $for $more" -Wait -PassThru
  if ($setup.ExitCode) { throw "${file}: $($setup.ExitCode)" }
}

# samt den eigenen Daten
function Remove-All {
  Start-Process "$dir\unins000.exe" '/VERYSILENT /SUPPRESSMSGBOXES /DELETEDATA' -Wait
  # sich selbst löscht das Deinstallationsprogramm erst nach seinem Ende
  for ($i = 0; $i -lt 20 -and (Test-Path $dir); $i++) { Start-Sleep 1 }
  if ($left = $data + $dir | Where-Object { Test-Path $_ }) { throw "Nicht entfernt: $left" }
  Assert-Gone
}

# $1 Nummer von Windows für den neuen Besitzer
function Set-Owner($sid) {
  icacls $admin /setowner "*$sid" /q
  if ($LASTEXITCODE) { throw "icacls: $LASTEXITCODE" }
}

function Add-Schedule {
  if ((& $cli --help) -match 'schedule') {
    & $cli schedule weekly
    if ($LASTEXITCODE -or !(Get-ScheduledTask 'The Cleaner*' -ErrorAction Ignore)) { throw "Kein Zeitplan: $LASTEXITCODE" }
    return
  }
  Write-Host '::warning::Diese Fassung kennt den Befehl schedule noch nicht, sein Entfernen ist nicht geprüft'
}

function Assert-Gone {
  if ((Get-UserPath).TrimEnd(';') -ne "$(Get-Content $file -Raw)") { throw "PATH danach: $(Get-UserPath)" }
  if ($tasks = Get-ScheduledTask 'The Cleaner*' -ErrorAction Ignore) { throw "Zeitplan noch da: $($tasks.TaskName)" }
  if (Test-Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{35A63E64-7B99-450B-849E-D5AFC8457095}_is1') {
    throw 'Steht noch unter Apps'
  }
}

if ($step -eq 'entfernt') {
  Assert-Gone
  # Ohne Antwort bleiben Einstellungen und Verlauf.
  if ($gone = $marks | Where-Object { !(Test-Path $_) }) { throw "Ungefragt gelöscht: $gone" }

  # Über eine frühere Version: dasselbe Setup mit kleinerer Nummer und anderen Programmen. So geht es auch vor dem ersten Release.
  & "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" /Q /DVersion=0.0.1 "/O$env:RUNNER_TEMP" /Ffrueher packaging\windows.iss
  if ($LASTEXITCODE) { throw "ISCC: $LASTEXITCODE" }
  Invoke-Setup "$env:RUNNER_TEMP\frueher.exe"
  Add-Schedule
  $tasks = (Get-ScheduledTask 'The Cleaner*' -ErrorAction Ignore).TaskName
  $programs = Get-ChildItem $dir -Recurse -Include the-cleaner*.exe, The-Cleaner.exe
  if ($programs.Count -ne 4) { throw "Programme: $programs" }
  $want = $programs | Get-FileHash
  $programs | Set-Content -Value 'eine frühere Version'
  Invoke-Setup 'dist\The-Cleaner-Setup.exe'
  if (Compare-Object $want ($programs | Get-FileHash) -Property Path, Hash) { throw 'Noch die früheren Programme' }
  $entries = @(Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*' | Where-Object InstallLocation -eq "$dir\")
  if ($entries.Count -ne 1 -or $entries[0].DisplayVersion -ne $env:VERSION) { throw "Unter Apps: $($entries.DisplayVersion)" }
  if (@((Get-UserPath) -split ';' -eq $bin).Count -ne 1) { throw "PATH: $(Get-UserPath)" }
  if ("$tasks" -ne "$((Get-ScheduledTask 'The Cleaner*' -ErrorAction Ignore).TaskName)") { throw 'Der Zeitplan ist weg' }
  if ($gone = $marks | Where-Object { !(Test-Path $_) }) { throw "Beim Aktualisieren gelöscht: $gone" }
  # Den Ordner für Adminrechte hat hier jemand anderes angelegt, dann bleibt er.
  Set-Owner S-1-5-32-545
  Remove-All
  if (!(Test-Path $marks[-1])) { throw 'Einen fremden Ordner gelöscht' }

  # Noch einmal ohne den PATH, und diesmal gehört der Ordner den Administratoren wie im Alltag.
  Invoke-Setup 'dist\The-Cleaner-Setup.exe' '/TASKS=""'
  if ((Get-UserPath) -split ';' -contains $bin) { throw "Trotzdem im PATH: $(Get-UserPath)" }
  Set-Owner S-1-5-32-544
  Remove-All
  if (Test-Path $admin) { throw "Nicht entfernt: $admin" }

  # Für alle: der PATH des Computers, ein Update, während das Programm läuft, und die Zeitpläne aller Konten gehen mit.
  # Der einer anderen Installation bleibt.
  $dir = "$env:ProgramFiles\The Cleaner"
  $cli = "$dir\the-cleaner-cli.exe"
  $before = Get-MachinePath
  Invoke-Setup "$env:RUNNER_TEMP\frueher.exe" '' '/ALLUSERS'
  $running = Start-Process $cli -PassThru
  Start-Sleep 3
  Invoke-Setup 'dist\The-Cleaner-Setup.exe' '/UPDATE=1' '/ALLUSERS'
  if ($running.HasExited) { throw 'Das Update hat das laufende Programm beendet' }
  $running.Kill()
  $running.WaitForExit()
  $entry = Get-ItemProperty 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{35A63E64-7B99-450B-849E-D5AFC8457095}_is1'
  if ($entry.DisplayVersion -ne $env:VERSION) { throw "Unter Apps: $($entry.DisplayVersion)" }
  if (@((Get-MachinePath) -split ';' -eq "$dir\bin").Count -ne 1) { throw "PATH: $(Get-MachinePath)" }
  Add-Schedule
  $other = 'The Cleaner S-1-5-21-0-0-0-1002'
  $null = Register-ScheduledTask 'The Cleaner S-1-5-21-0-0-0-1001' -Action (New-ScheduledTaskAction "$dir\The-Cleaner.exe")
  $null = Register-ScheduledTask $other -Action (New-ScheduledTaskAction 'C:\Anderswo\The-Cleaner.exe')
  Start-Process "$dir\unins000.exe" '/VERYSILENT /SUPPRESSMSGBOXES /DELETEDATA' -Wait
  for ($i = 0; $i -lt 20 -and (Test-Path $dir); $i++) { Start-Sleep 1 }
  if ($left = $data + $admin + $dir | Where-Object { Test-Path $_ }) { throw "Nicht entfernt: $left" }
  if ((Get-MachinePath) -ne $before) { throw "PATH danach: $(Get-MachinePath)" }
  $tasks = (Get-ScheduledTask 'The Cleaner*').TaskName
  if ("$tasks" -ne $other) { throw "Zeitpläne danach: $tasks" }
  Unregister-ScheduledTask $other -Confirm:$false
  exit
}

$path = Get-UserPath
$rest = @($path -split ';' | Where-Object { $_ -and $_ -ne $bin }) -join ';'
# auch nach dem Installieren über eine frühere Version nur einmal
if (@($path -split ';' -eq $bin).Count -ne 1 -or $path -split ';' -contains $dir) { throw "PATH: $path" }
Set-Content $file $rest -NoNewline
$want = & $cli --version
if ($LASTEXITCODE -or $want -notlike "*$env:VERSION*") { throw "the-cleaner-cli: $LASTEXITCODE $want" }
# beide Befehle aus dem PATH starten das Terminalprogramm und geben Argumente und Ergebnis weiter
$before = $env:Path
$env:Path = "$path;$before"
foreach ($name in 'the-cleaner', 'the-cleaner-cli') {
  if ((Get-Command $name).Source -notlike "$bin\*") { throw "$name kommt aus $((Get-Command $name).Source)" }
  & $name --gibt-es-nicht 2>$null
  if ($LASTEXITCODE -ne 2) { throw "$name mit falscher Option: $LASTEXITCODE" }
  $got = & $name --version
  if ($LASTEXITCODE -or $got -ne $want) { throw "${name}: $LASTEXITCODE $got" }
}
$env:Path = $before

# Hier läuft alles mit Adminrechten. Trotzdem tut der Helfer nichts, wenn ihn nicht The Cleaner selbst ruft.
Assert-Refused $cli 'helper'
Assert-Refused $cli "helper $('0' * 32) $PID"
if (Test-Path $admin) { throw 'Der Helfer hat etwas angelegt' }

# Der Zeitplan geht beim Entfernen mit.
Add-Schedule

# Bibliotheken neben den Programmen dürfen sie nicht laden: Im Ordner für Downloads könnte jeder eine ablegen. Deshalb
# liegt beim zweiten Start alles daneben, was beim ersten aus Windows kam.
$used = Get-Libraries | Where-Object { (Split-Path $_) -eq "$env:SystemRoot\System32" } | Sort-Object -Unique
if ($used.Count -lt 30) { throw "Zu wenige Bibliotheken gesehen: $used" }
$foreign = $used | Copy-Item -Destination $dir -PassThru
if ($own = (Get-Libraries) -like "$dir\*.dll") { throw "Aus dem Programmordner geladen: $own" }
Remove-Item $foreign

# daran sieht der Schritt nach dem Entfernen, dass nichts ungefragt verschwindet
$marks | ForEach-Object { $null = New-Item $_ -Force -Value 'bleibt' }
