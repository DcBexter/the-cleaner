# PATH, Terminalprogramm, Helfer, Zeitplan, eigene Daten und Schutz vor fremden Bibliotheken.
# Ruft rust-pakete.yml aus DcBexter/rust-bausteine nach dem Installieren und nach dem Entfernen auf.
# Nur auf den Runnern von GitHub: Es installiert, entfernt und löscht auch Einstellungen und Verlauf.
param([ValidateSet('installiert', 'entfernt')] $step, $dir)
$ErrorActionPreference = 'Stop'
if (!$env:GITHUB_ACTIONS) { throw 'Nur auf den Runnern von GitHub' }
$file = "$env:RUNNER_TEMP\path-ohne-the-cleaner.txt"
$bin = "$dir\bin"
$data = "$env:APPDATA\The Cleaner", "$env:LOCALAPPDATA\The Cleaner"
$marks = $data | ForEach-Object { "$_\probe\bleibt.txt" }

# ohne aufgelöste Variablen, so wie es in der Registry steht
function Get-UserPath { (Get-Item 'HKCU:\Environment').GetValue('Path', '', 'DoNotExpandEnvironmentNames') }

# $1 Programm, dann Argumente. Es darf nicht hängen und muss ablehnen.
function Assert-Refused($exe, $arguments) {
  $refused = Start-Process $exe $arguments -PassThru -NoNewWindow
  $null = $refused.Handle # sonst bleibt ExitCode leer
  if (!$refused.WaitForExit(30000)) { $refused.Kill(); throw "Hängt: $arguments" }
  if (!$refused.ExitCode) { throw "Nicht abgelehnt: $arguments" }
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
  # Noch einmal ohne den PATH, und diesmal gehen die eigenen Daten mit.
  $setup = Start-Process "dist\The-Cleaner-Setup.exe" '/VERYSILENT /SUPPRESSMSGBOXES /CURRENTUSER /TASKS=""' -Wait -PassThru
  if ($setup.ExitCode) { throw "Setup: $($setup.ExitCode)" }
  if ((Get-UserPath) -split ';' -contains $bin) { throw "Trotzdem im PATH: $(Get-UserPath)" }
  Start-Process "$dir\unins000.exe" '/VERYSILENT /SUPPRESSMSGBOXES /DELETEDATA' -Wait
  # sich selbst löscht das Deinstallationsprogramm erst nach seinem Ende
  for ($i = 0; $i -lt 20 -and (Test-Path $dir); $i++) { Start-Sleep 1 }
  if ($left = $data + $dir | Where-Object { Test-Path $_ }) { throw "Nicht entfernt: $left" }
  Assert-Gone
  exit
}

$path = Get-UserPath
$rest = @($path -split ';' | Where-Object { $_ -and $_ -ne $bin }) -join ';'
# auch nach dem Installieren über eine frühere Version nur einmal
if (@($path -split ';' -eq $bin).Count -ne 1 -or $path -split ';' -contains $dir) { throw "PATH: $path" }
Set-Content $file $rest -NoNewline
$cli = "$dir\the-cleaner-cli.exe"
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
if (Test-Path "$env:ProgramData\The Cleaner") { throw 'Der Helfer hat etwas angelegt' }

# Der Zeitplan geht beim Entfernen mit.
if ((& $cli --help) -match 'schedule') {
  & $cli schedule weekly
  if ($LASTEXITCODE -or !(Get-ScheduledTask 'The Cleaner*' -ErrorAction Ignore)) { throw "Kein Zeitplan: $LASTEXITCODE" }
} else {
  Write-Host '::warning::Diese Fassung kennt den Befehl schedule noch nicht, sein Entfernen ist nicht geprüft'
}

# Bibliotheken neben dem Programm darf es nicht laden: Im Ordner für Downloads könnte jeder eine ablegen.
$foreign = 'dxgi', 'glu32', 'opengl32', 'umpdc' | ForEach-Object { Copy-Item "$env:SystemRoot\System32\$_.dll" $dir -PassThru }
$app = Start-Process "$dir\The-Cleaner.exe" -PassThru
$null = $app.Handle
for ($i = 0; $i -lt 60 -and !$app.HasExited -and !$app.MainWindowTitle; $i++) { Start-Sleep 1; $app.Refresh() }
if ($app.HasExited -or !$app.MainWindowTitle) { throw "Kein Fenster, Exit: $($app.ExitCode)" }
Start-Sleep 5
$app.Refresh()
$own = $app.Modules.FileName -like "$dir\*.dll"
if ($own) { throw "Aus dem Programmordner geladen: $own" }
$null = $app.CloseMainWindow()
if (!$app.WaitForExit(30000)) { $app.Kill(); throw 'Fenster schließt nicht' }
Remove-Item $foreign

# daran sieht der Schritt nach dem Entfernen, dass nichts ungefragt verschwindet
$marks | ForEach-Object { $null = New-Item $_ -Force -Value 'bleibt' }
