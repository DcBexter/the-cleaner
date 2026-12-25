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

#include "..\.gemeinsam\installer\basis.iss"

[Setup]
; der PATH, siehe [Code]
ChangesEnvironment=yes

[CustomMessages]
en.PathTask=Start it in any terminal with “the-cleaner” (adds a folder to your PATH)
de.PathTask=Mit „the-cleaner“ in jedem Terminal starten (ergänzt den PATH)
en.DeleteData=Also delete your settings, the history and the backups? Without the backups, earlier changes can no longer be undone.
de.DeleteData=Auch Ihre Einstellungen, den Verlauf und die Sicherungen löschen? Ohne die Sicherungen lassen sich frühere Änderungen nicht mehr zurückholen.
en.AdminData=Backups of changes made with administrator rights stay in %1. Only an administrator can delete that folder.
de.AdminData=Sicherungen von Änderungen mit Adminrechten bleiben in %1. Diesen Ordner kann nur ein Administrator löschen.
en.DataLeft=Some of it could not be deleted. It is still here:
de.DataLeft=Nicht alles ließ sich löschen. Es liegt noch hier:
en.ScheduleLeft=The schedule could not be removed. You can delete the task “The Cleaner” in the Windows Task Scheduler.
de.ScheduleLeft=Der Zeitplan ließ sich nicht entfernen. Sie können die Aufgabe „The Cleaner“ in der Windows-Aufgabenplanung löschen.

[Tasks]
Name: "path"; Description: "{cm:PathTask}"

[Files]
Source: "..\target\release\the-cleaner-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
; beide Namen starten {app}\the-cleaner-cli.exe, siehe src\launcher.rs
Source: "..\target\release\the-cleaner-launcher.exe"; DestDir: "{app}\bin"; DestName: "the-cleaner.exe"; Flags: ignoreversion
Source: "..\target\release\the-cleaner-launcher.exe"; DestDir: "{app}\bin"; DestName: "the-cleaner-cli.exe"; Flags: ignoreversion

[UninstallDelete]
; Reste eines Updates
Type: files; Name: "{app}\the-cleaner-cli.exe.alt"
Type: files; Name: "{app}\the-cleaner-cli.exe.neu"

[Code]
// Damit the-cleaner in jedem Terminal gefunden wird: Der Ordner bin kommt in den PATH der Person und beim Entfernen wieder heraus.
procedure ChangePath(Dir: String; Add: Boolean);
var
  Path: String;
  At: Integer;
begin
  // was sich nicht lesen lässt, darf auch nicht überschrieben werden
  if RegValueExists(HKCU, 'Environment', 'Path') and not RegQueryStringValue(HKCU, 'Environment', 'Path', Path) then
    exit;
  At := Pos(';' + Lowercase(Dir) + ';', ';' + Lowercase(Path) + ';');
  if Add = (At > 0) then
    exit;
  if not Add then begin
    // mit dem Semikolon dahinter, oder mit dem davor, wenn er am Ende steht
    if (At > 1) and (At + Length(Dir) > Length(Path)) then
      At := At - 1;
    Delete(Path, At, Length(Dir) + 1);
  end else if (Path = '') or (Path[Length(Path)] = ';') then
    Path := Path + Dir
  else
    Path := Path + ';' + Dir;
  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Path);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    ChangePath(ExpandConstant('{app}\bin'), WizardIsTaskSelected('path'));
end;

// Der Zeitplan steht nur im System. Eine Aufgabe ohne ihr Programm wäre genau das, was The Cleaner sonst als Verwaistes meldet.
procedure RemoveSchedule;
var
  Code: Integer;
begin
  if not Exec(ExpandConstant('{app}\the-cleaner-cli.exe'), 'schedule off', '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then begin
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

// Einstellungen in %APPDATA%, Verlauf, Sicherungen und nachgeladene Regeln in %LOCALAPPDATA%. Ohne ein Ja bleibt alles.
procedure RemoveData;
var
  Settings, Data, Admin, Question: String;
begin
  Settings := ExpandConstant('{userappdata}\{#Name}');
  Data := ExpandConstant('{localappdata}\{#Name}');
  Admin := ExpandConstant('{commonappdata}\{#Name}');
  if not DirExists(Settings) and not DirExists(Data) then
    exit;
  if not HasParam('/DELETEDATA') then begin
    if UninstallSilent then
      exit;
    Question := CustomMessage('DeleteData');
    if DirExists(Admin) then
      Question := Question + #13#10#13#10 + FmtMessage(CustomMessage('AdminData'), [Admin]);
    if MsgBox(Question, mbConfirmation, MB_YESNO or MB_DEFBUTTON2) <> IDYES then
      exit;
  end;
  // folgt keinen Verknüpfungen, sie selbst kommen weg
  DelTree(Settings, True, True, True);
  DelTree(Data, True, True, True);
  if (DirExists(Settings) or DirExists(Data)) and not UninstallSilent then
    MsgBox(CustomMessage('DataLeft') + #13#10 + Settings + #13#10 + Data, mbInformation, MB_OK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then begin
    RemoveSchedule;
    ChangePath(ExpandConstant('{app}\bin'), False);
  end else if CurUninstallStep = usPostUninstall then
    RemoveData;
end;
