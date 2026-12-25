; The installer for one user. installer/package.ps1 gives Version and Stage.
#define Name "Signalmast Terminals"
#define Suite "Nautic Administration Tools"
#define Project "https://github.com/Nautic-Administration-Tools/signalmast-terminals"

[Setup]
; Windows recognizes an update by this. Never change it.
AppId={{8E0B7C52-6C1F-4B0E-9D53-2F6A4C1E7A90}
AppName={#Name}
AppVersion={#Version}
AppVerName={#Name} {#Version}
AppPublisher={#Suite}
AppPublisherURL={#Project}
AppSupportURL={#Project}/issues
AppUpdatesURL={#Project}/releases
VersionInfoVersion={#Numbers}
VersionInfoProductName={#Name}
VersionInfoCompany={#Suite}
VersionInfoCopyright=GNU General Public License, version 3
; Everything stays in the profile of this user, so there is no question for an administrator.
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\{#Name}
DefaultGroupName={#Suite}
DisableProgramGroupPage=yes
DisableDirPage=no
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
InfoBeforeFile=alpha.txt
SetupIconFile=..\assets\signalmast-term.ico
UninstallDisplayIcon={app}\signalmast-term.exe
UninstallDisplayName={#Name}
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Windows closes a running copy. That copy asks first when sessions are open.
CloseApplications=yes
RestartApplications=no
OutputDir={#Output}
OutputBaseFilename=Signalmast-Terminals-Setup

[Tasks]
Name: desktop; Description: "Put a link on the desktop"; Flags: unchecked

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#Name}"; Filename: "{app}\signalmast-term.exe"; WorkingDir: "{app}"
Name: "{userdesktop}\{#Name}"; Filename: "{app}\signalmast-term.exe"; WorkingDir: "{app}"; Tasks: desktop

[Run]
Filename: "{app}\signalmast-term.exe"; Description: "Start {#Name}"; Flags: nowait postinstall skipifsilent

[Code]
const
  Own = 'sessions.json|personal.vault|signalmast.json|harbor.json|appearance.json|state.json|macros.json|known_servers.json|access.json';
var
  Choice: TInputOptionWizardPage;
  Older: TInputDirWizardPage;

{ Files that belong to the user. Setup never replaces or removes them. }
function OwnFile(var Rest: String): String;
var
  I: Integer;
begin
  I := Pos('|', Rest);
  if I = 0 then I := Length(Rest) + 1;
  Result := Copy(Rest, 1, I - 1);
  Delete(Rest, 1, I);
end;

function HasData(Folder: String): Boolean;
var
  Rest: String;
begin
  Result := False;
  Rest := Own;
  while (Rest <> '') and not Result do
    Result := FileExists(AddBackslash(Folder) + OwnFile(Rest));
end;

procedure InitializeWizard;
begin
  Choice := CreateInputOptionPage(wpSelectDir, 'Your sessions',
    'Do you already have a portable copy?',
    'Setup can copy its sessions, settings and vault. The portable copy stays as it is. This also works for a copy with the earlier name, Harbor Terminal.',
    True, False);
  Choice.Add('Start with an empty list');
  Choice.Add('Copy from a portable copy');
  Choice.SelectedValueIndex := 0;
  Older := CreateInputDirPage(Choice.ID, 'Your sessions', 'Where is the portable copy?',
    'Choose the folder with the file sessions.json. Close that copy first.', False, '');
  Older.Add('');
  Older.Values[0] := ExpandConstant('{param:COPYFROM|}');
  if Older.Values[0] <> '' then Choice.SelectedValueIndex := 1;
end;

function ShouldSkipPage(Page: Integer): Boolean;
begin
  Result := ((Page = Choice.ID) or (Page = Older.ID)) and HasData(WizardDirValue)
    or (Page = Older.ID) and (Choice.SelectedValueIndex = 0);
end;

function NextButtonClick(Page: Integer): Boolean;
begin
  Result := True;
  if (Page = Older.ID) and not HasData(Older.Values[0]) then begin
    MsgBox('This folder has no sessions or vault of Signalmast. Choose another folder.', mbError, MB_OK);
    Result := False;
  end;
end;

procedure CopyOwn(From, Target: String);
var
  Rest, Name, Failed: String;
begin
  Rest := Own;
  Failed := '';
  while Rest <> '' do begin
    Name := OwnFile(Rest);
    { True: never replace a file that is there. }
    if FileExists(AddBackslash(From) + Name) and
       not CopyFile(AddBackslash(From) + Name, AddBackslash(Target) + Name, True) then
      Failed := Failed + #13#10 + Name;
  end;
  if Failed <> '' then
    SuppressibleMsgBox('These files could not be copied. The portable copy still has them:' + Failed,
      mbError, MB_OK, IDOK);
end;

procedure CurStepChanged(Step: TSetupStep);
begin
  if (Step = ssPostInstall) and (Choice.SelectedValueIndex = 1) and
     not HasData(ExpandConstant('{app}')) then
    CopyOwn(Older.Values[0], ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if (Step = usPostUninstall) and HasData(ExpandConstant('{app}')) then
    SuppressibleMsgBox('Your sessions, settings and vault are still in this folder:' + #13#10#13#10 +
      ExpandConstant('{app}') + #13#10#13#10 +
      'A new installation finds them there. Delete the folder yourself if you do not need them.',
      mbInformation, MB_OK, IDOK);
end;
