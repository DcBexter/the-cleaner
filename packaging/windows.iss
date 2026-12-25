; ISCC /DVersion=0.1.0 packaging\windows.iss
; Der gemeinsame Teil liegt in https://github.com/DcBexter/rust-bausteine, hier steht nur, was The Cleaner eigen ist.
; Auf dem eigenen Rechner vorher: git clone https://github.com/DcBexter/rust-bausteine .gemeinsam
; Entfernen ohne Fragen: unins000.exe /VERYSILENT, dabei bleiben die eigenen Daten. Mit /DELETEDATA kommen auch sie weg.
#define Id "35A63E64-7B99-450B-849E-D5AFC8457095"
#define Name "The Cleaner"
; wie im Release: Unter diesem Namen sucht das Terminalprogramm beim Update das Fenster neben sich
#define Exe "The-Cleaner.exe"
#define Programm "the-cleaner"
#define Repo "the-cleaner"
; darin liegt the-cleaner fürs Terminal, siehe src\launcher.rs
#define Pfad "bin"

#include "..\.gemeinsam\installer\basis.iss"

[CustomMessages]
en.DeleteData=Also delete your settings, the history and the backups? Without the backups, earlier changes can no longer be undone.
de.DeleteData=Auch Ihre Einstellungen, den Verlauf und die Sicherungen löschen? Ohne die Sicherungen lassen sich frühere Änderungen nicht mehr zurückholen.
en.DeleteAdminData=Backups of changes made with administrator rights are in %1, for all accounts of this computer. Delete them too?
de.DeleteAdminData=Sicherungen von Änderungen mit Adminrechten liegen in %1, für alle Konten dieses Computers. Auch löschen?
en.AsksForAdmin=Windows then asks for administrator rights.
de.AsksForAdmin=Windows fragt dann nach Adminrechten.
en.DataLeft=Some of it could not be deleted. It is still here:
de.DataLeft=Nicht alles ließ sich löschen. Es liegt noch hier:
en.ScheduleLeft=The schedule could not be removed. In the Windows Task Scheduler, delete the task whose name starts with “The Cleaner”.
de.ScheduleLeft=Der Zeitplan ließ sich nicht entfernen. Löschen Sie in der Windows-Aufgabenplanung die Aufgabe, deren Name mit „The Cleaner“ beginnt.

[Files]
Source: "..\target\release\the-cleaner-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
; beide Namen starten {app}\the-cleaner-cli.exe, siehe src\launcher.rs
Source: "..\target\release\the-cleaner-launcher.exe"; DestDir: "{app}\bin"; DestName: "the-cleaner.exe"; Flags: ignoreversion
Source: "..\target\release\the-cleaner-launcher.exe"; DestDir: "{app}\bin"; DestName: "the-cleaner-cli.exe"; Flags: ignoreversion

[UninstallDelete]
; Rest eines Updates ohne Setup
Type: files; Name: "{app}\the-cleaner-cli.exe.neu"

[Code]
// Der Zeitplan steht nur im System. Eine Aufgabe ohne ihr Programm wäre genau das, was The Cleaner sonst als Verwaistes meldet.
// Jedes Konto hat seine eigene. War das Programm für alle da, gehen auch die der anderen, siehe crates\core\src\schedule\windows.rs.
procedure RemoveSchedule;
var
  Code: Integer;
  FileName, Params, App: String;
begin
  FileName := ExpandConstant('{app}\the-cleaner-cli.exe');
  Params := 'schedule off';
  if IsAdminInstallMode then begin
    App := ExpandConstant('{app}\');
    StringChangeEx(App, '''', '''''', True);
    FileName := ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe');
    Params := '-NoProfile -NonInteractive -Command "Get-ScheduledTask ''The Cleaner S-1-*'' -ErrorAction Ignore | ' +
      'Where-Object { [string]$_.Actions.Execute -match [regex]::Escape(''' + App + ''') } | Unregister-ScheduledTask -Confirm:$false"';
  end;
  if not Exec(FileName, Params, '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then begin
    Log(Format('schedule off: %d', [Code]));
    if not UninstallSilent then
      MsgBox(CustomMessage('ScheduleLeft'), mbInformation, MB_OK);
  end;
end;

function HasParam(Name: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    Result := Result or (CompareText(ParamStr(I), Name) = 0);
end;

// Ohne ein Ja bleibt alles.
function Wanted(Question: String): Boolean;
begin
  Result := HasParam('/DELETEDATA') or (not UninstallSilent and (MsgBox(Question, mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES));
end;

// Diesen Ordner legt der Helfer an, nur Administratoren schreiben hinein. Gehört er jemand anderem, bleibt er: Der könnte beim
// Löschen etwas anderes unterschieben. Verknüpfungen folgt Delete nicht.
procedure DeleteAdminData(Dir: String);
var
  Code: Integer;
begin
  // ohne Fragen auch keine von Windows
  if UninstallSilent and not IsAdmin then
    exit;
  if not ShellExec('runas', ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'), '-NoProfile -NonInteractive -Command "$d = ''' + Dir + '''; ' +
    '$o = [IO.Directory]::GetAccessControl($d).GetOwner([Security.Principal.SecurityIdentifier]).Value; ' +
    'if (!([IO.File]::GetAttributes($d) -band 1024) -and $o -in ''S-1-5-18'', ''S-1-5-32-544'') { [IO.Directory]::Delete($d, $true) }"',
    '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Log(Format('%s: %d', [Dir, Code]));
end;

// Einstellungen in %APPDATA%, Verlauf, Sicherungen und nachgeladene Regeln in %LOCALAPPDATA%
procedure RemoveData;
var
  Settings, Data, Admin, Question, Left: String;
begin
  Settings := ExpandConstant('{userappdata}\{#Name}');
  Data := ExpandConstant('{localappdata}\{#Name}');
  Admin := ExpandConstant('{commonappdata}\{#Name}');
  if (DirExists(Settings) or DirExists(Data)) and Wanted(CustomMessage('DeleteData')) then begin
    // folgt keinen Verknüpfungen, sie selbst kommen weg
    DelTree(Settings, True, True, True);
    DelTree(Data, True, True, True);
    if DirExists(Settings) then
      Left := Left + #13#10 + Settings;
    if DirExists(Data) then
      Left := Left + #13#10 + Data;
  end;
  Question := FmtMessage(CustomMessage('DeleteAdminData'), [Admin]);
  if not IsAdmin then
    Question := Question + ' ' + CustomMessage('AsksForAdmin');
  if DirExists(Admin) and Wanted(Question) then begin
    DeleteAdminData(Admin);
    if DirExists(Admin) then
      Left := Left + #13#10 + Admin;
  end;
  if (Left <> '') and not UninstallSilent then
    MsgBox(CustomMessage('DataLeft') + Left, mbInformation, MB_OK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    RemoveSchedule
  else if CurUninstallStep = usPostUninstall then
    RemoveData;
end;
