; SCC Broadcast Engine RS installer (Inno Setup 6): the Rust app.
;
; Installs beside the Python SCC Broadcast Engine, never over it: its own
; folder (C:\SCC Broadcast Engine RS by default; the folder can be changed on
; the "Select Destination Location" page and is remembered when Setup runs
; again), its own entry in Apps & features, its own shortcuts. On its first
; start the app copies the Python app's data in (C:\SCC Broadcast Engine\data
; by default, after a dated backup of its own data folder; the Python app's
; folder is only read: see crates/sccbe/src/migrate.rs).
;
; Like the Python app's installer (owenbparker/SCCBroadcastEngine,
; installer/SCC-Broadcast-Engine.iss): no admin rights needed for C:\, a
; desktop shortcut, and run again over an install (an update) it replaces the
; app's files and keeps the data folder (every part's settings, graphics and
; HUDs). Unlike it, this Setup carries the app (the release's files) instead
; of downloading "the latest release" while it runs, so a Nightly build's
; installer installs that build, and it works offline.
;
; Build (the release workflow does this, .github/workflows/release-windows.yml):
;   ISCC.exe /DAppVersion=3.0.1 /DSourceDir=..\dist\SCCBroadcastEngine installer\SCC-Broadcast-Engine-RS.iss

#ifndef AppVersion
  #define AppVersion "3.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\dist\SCCBroadcastEngine"
#endif
#define AppName "SCC Broadcast Engine RS"
#define Repo "owenbparker/SCCBroadcast-ReWritten"
#define ExeName "SCCBroadcastEngine.exe"

[Setup]
; (not the Python app's AppId: the two are separate installs)
AppId={{207110F8-B1E6-4FB4-BF73-4D46FC420238}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=St. Clair Saints
AppPublisherURL=https://github.com/{#Repo}
DefaultDirName=C:\SCC Broadcast Engine RS
; The folder can be changed (and is remembered when Setup runs again).
DisableDirPage=no
DisableProgramGroupPage=yes
UsePreviousAppDir=yes
; C:\ lets any user create a folder, and the app updates itself in place,
; so no administrator prompt is needed. A folder that needs one (Program
; Files) can be picked: Setup then asks for administrator rights.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\dist
OutputBaseFilename=SCC-Broadcast-Engine-RS-Setup
SetupIconFile=..\packaging\icon.ico
UninstallDisplayIcon={app}\{#ExeName}
UninstallDisplayName={#AppName}
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Shortcuts:"

[InstallDelete]
; The previous version's resources (pages, pictures): replaced as a whole, so
; nothing removed from the app lingers. Never the data folder.
Type: filesandordirs; Name: "{app}\_internal"
Type: filesandordirs; Name: "{app}\_update"

[Files]
; The release's files: SCCBroadcastEngine.exe, ffmpeg.exe, _internal\ (the
; workflow checks there's no data\ folder in it).
Source: "{#SourceDir}\*"; DestDir: "{app}"; Excludes: "\data,\_update,\_previous,\smoke-test.txt"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#ExeName}"; WorkingDir: "{app}"; Tasks: desktopicon
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#ExeName}"; WorkingDir: "{app}"

[Run]
Filename: "{app}\{#ExeName}"; WorkingDir: "{app}"; Description: "Launch {#AppName}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; What the app made beside itself (updates, the kept previous version, the
; update channel choice). The data folder is asked about separately.
Type: filesandordirs; Name: "{app}\_internal"
Type: filesandordirs; Name: "{app}\_update"
Type: filesandordirs; Name: "{app}\_previous"
Type: files; Name: "{app}\smoke-test.txt"
Type: files; Name: "{app}\test-channel.txt"

[Messages]
ReadyLabel2a=Setup will install SCC Broadcast Engine RS. An SCC Broadcast Engine (the Python app) on this PC is left as it is; its data is copied in when this one first starts.

[Code]
{ Runs a program without a window; returns its exit code, or -1 if it couldn't start. }
function RunHidden(const Exe, Params: String): Integer;
var
  Code: Integer;
begin
  if Exec(Exe, Params, '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Result := Code
  else
    Result := -1;
end;

{ Closes this install's app (only the one in this folder: the Python app's
  exe has the same name and keeps running). }
procedure CloseTheApp(const Dir: String);
begin
  RunHidden('powershell.exe', '-NoProfile -ExecutionPolicy Bypass -Command "Get-Process -Name SCCBroadcastEngine -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path.StartsWith('''
    + Dir + '\'', [System.StringComparison]::OrdinalIgnoreCase) } | Stop-Process -Force"');
  Sleep(800);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  CloseTheApp(ExpandConstant('{app}'));
end;

function InitializeUninstall: Boolean;
begin
  CloseTheApp(ExpandConstant('{app}'));
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usPostUninstall) and DirExists(ExpandConstant('{app}')) then
    if SuppressibleMsgBox('Also delete your data (graphics, HUDs, logos and every setting)? It''s in the data folder.',
        mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
    begin
      { Only the app's own data folder: the install folder may have been
        one with other things in it. }
      DelTree(ExpandConstant('{app}\data'), True, True, True);
      RemoveDir(ExpandConstant('{app}'));
    end;
end;
