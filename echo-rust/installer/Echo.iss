; Inno Setup script for the Rust Echo (run by build.ps1).
; Without /DShip: "Echo Rust", a separate app beside the Python Echo, for comparing.
; With /DShip: the real Echo. Same AppId, folder and names, so it installs over the Python version.

#ifdef Ship
  #define AppName "Echo"
  #define Id "{{B6E8F0D2-3C1A-4F7E-9A55-6D2E1C7B4A90}"
  #define Exe "Echo.exe"
  #define Out "Echo-Setup"
  #define Keys "Ctrl+Alt+C"
#else
  #define AppName "Echo Rust"
  #define Id "{{2D0B5C61-94E7-4C0B-8B7E-5A1F6E30C7D2}"
  #define Exe "EchoRust.exe"
  #define Out "Echo-Rust-Setup"
  #define Keys "Ctrl+Alt+R"
#endif
; (only for testing the shipping version on this PC, away from the installed Echo)
#ifdef TestDir
  #undef Id
  #undef AppName
  #undef Exe
  #define AppName "Echo Ship Test"
  #define Exe "EchoShipTest.exe"
  #define Id "{{7C1D9E02-5B3A-4D68-A0F4-93B7C2E81D55}"
#endif
#ifndef AppVersion
  #error Pass /DAppVersion=<version>
#endif
#ifndef SrcDir
  #error Pass /DSrcDir=<folder with Echo.exe>
#endif
#ifndef OutDir
  #define OutDir "..\release"
#endif

[Setup]
AppId={#Id}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppName}
AppPublisherURL=https://github.com/Bogzies/echo
AppSupportURL=https://github.com/Bogzies/echo/issues
AppUpdatesURL=https://github.com/Bogzies/echo/releases
#ifdef TestDir
DefaultDirName={#TestDir}
#else
DefaultDirName={localappdata}\Programs\{#AppName}
#endif
DisableProgramGroupPage=yes
DisableWelcomePage=no
DisableDirPage=auto
PrivilegesRequired=lowest
OutputDir={#OutDir}
OutputBaseFilename={#Out}
SetupIconFile=..\..\installer\echo.ico
UninstallDisplayIcon={app}\{#Exe}
UninstallDisplayName={#AppName}
Compression=lzma2/ultra64
SolidCompression=yes
LZMAUseSeparateProcess=yes
; Look: Echo's dark style. Artwork comes from make_art.py (run it after changing the design).
WizardStyle=modern dark includetitlebar hidebevels
WizardBackColor=#0d0e13
WizardBackImageFile=..\..\installer\art\background.png
WizardImageFile=..\..\installer\art\banner_100.png,..\..\installer\art\banner_125.png,..\..\installer\art\banner_150.png,..\..\installer\art\banner_200.png,..\..\installer\art\banner_250.png
WizardSmallImageFile=..\..\installer\art\icon_100.png,..\..\installer\art\icon_125.png,..\..\installer\art\icon_150.png,..\..\installer\art\icon_200.png,..\..\installer\art\icon_250.png
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 version 2004 or newer (needed to keep Echo's own menus out of recordings)
MinVersion=10.0.19041
CloseApplications=force
RestartApplications=no

[Messages]
WelcomeLabel1=Welcome to {#AppName}
FinishedHeadingLabel=You're all set
WelcomeLabel2=This will install [name] on your computer.%n%nEcho quietly keeps the last 15 minutes of your screen and sound, so you can save a great moment after it happens.%n%nPress {#Keys} at any time to open its menu.
FinishedLabel={#AppName} is installed.%n%nPress {#Keys} at any time to open the menu: take a screenshot, save recent gameplay, or start a recording.%n%nYour videos and screenshots are saved in the folder you picked. Open Settings (the gear) to change anything.

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Shortcuts:"
Name: "autostart"; Description: "Start Echo automatically when I sign in to Windows"; GroupDescription: "Startup:"; Flags: unchecked

[Files]
; the installer's own window (src/installer.rs): Echo itself, unpacked first and under another name, because Echo.exe gets
; closed while installing. It's the same file as below, so the download doesn't grow.
Source: "{#SrcDir}\{#Exe}"; DestName: "EchoSetupWindow.exe"; Flags: dontcopy
Source: "{#SrcDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\..\installer\README.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\installer\ffmpeg-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\NOTICE.md"; DestDir: "{app}"; DestName: "NOTICE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#Exe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#Exe}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "{#AppName}"; ValueData: """{app}\{#Exe}"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\{#Exe}"; Description: "Start {#AppName} now"; Flags: nowait postinstall skipifsilent
; after an update that Echo started itself (silent, /UPDATED=1): start the new Echo
Filename: "{app}\{#Exe}"; Flags: nowait; Check: CameFromEcho

[InstallDelete]
; the Python version's files
Type: filesandordirs; Name: "{app}\_internal"

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM {#Exe} /T"; Flags: runhidden; RunOnceId: "StopEcho"

[UninstallDelete]
; Echo's temporary recording buffer, settings and logs. Saved videos and screenshots are kept.
Type: filesandordirs; Name: "{localappdata}\{#AppName}"

[Code]
const
  WM_SETUP = $8009;  { also in src/win.rs: how far the installing is, of 1000 }
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\';

var
  FolderPage: TInputDirWizardPage;
  Window: Longint;  { Echo's own installer window that started this silent run, or 0 }

function PostMessage(Wnd, Msg, W, L: Longint): Longint; external 'PostMessageW@user32.dll stdcall';

function ShellFolder(Name, Fallback: String): String;
begin
  { The user's real Videos folder (it may have been moved, e.g. to OneDrive) }
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders',
                             Name, Result) then
    Result := AddBackslash(ExpandConstant('{%USERPROFILE}')) + Fallback;
end;

function LastFolder: String;
begin
  { On an update, keep the folder chosen last time }
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Software\{#AppName}', 'VideosFolder', Result) then
    Result := ShellFolder('My Video', 'Videos') + '\{#AppName}';
end;

function Quoted(S: String): String;
begin
  { (a backslash right before the closing quote would hide the quote) }
  if (S <> '') and (S[Length(S)] = '\') then
    S := S + '\';
  Result := ' "' + S + '"';
end;

function YesNo(B: Boolean): String;
begin
  if B then Result := ' 1' else Result := ' 0';
end;

function InitializeSetup: Boolean;
var
  Key, Dir, Tasks, V: String;
  Installed: Boolean;
  Code: Integer;
begin
  Result := True;
  Window := StrToIntDef(ExpandConstant('{param:WINDOW|0}'), 0);
  { Updates run silently: no window. /PLAIN=1 asks for the ordinary wizard. }
  if WizardSilent or (ExpandConstant('{param:PLAIN|0}') = '1') then
    Exit;
  Key := UninstallKey + Copy('{#Id}', 2, 100) + '_is1';
  Installed := RegQueryStringValue(HKEY_CURRENT_USER, Key, 'Inno Setup: App Path', Dir) and DirExists(Dir);
  if not Installed then
#ifdef TestDir
    Dir := '{#TestDir}';
#else
    Dir := ExpandConstant('{localappdata}\Programs\{#AppName}');
#endif
  Tasks := 'desktopicon';
  if Installed then
    RegQueryStringValue(HKEY_CURRENT_USER, Key, 'Inno Setup: Selected Tasks', Tasks);
  try
    ExtractTemporaryFile('EchoSetupWindow.exe');
    if Exec(ExpandConstant('{tmp}\EchoSetupWindow.exe'), '--installer' + Quoted(ExpandConstant('{srcexe}')) + Quoted('{#Exe}') +
            Quoted(Dir) + Quoted(LastFolder) + YesNo(Pos('desktopicon', Tasks) > 0) +
            YesNo(RegQueryStringValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', '{#AppName}', V)) +
            YesNo(Installed), '', SW_SHOW, ewWaitUntilTerminated, Code) then
      { 0: installed, 1: closed by the user. Anything else: go on with the ordinary wizard. }
      Result := (Code <> 0) and (Code <> 1);
  except
    Log('The window could not open: ' + GetExceptionMessage);
  end;
end;

procedure CurInstallProgressChanged(CurProgress, MaxProgress: Integer);
begin
  if (Window <> 0) and (MaxProgress > 0) then
    PostMessage(Window, WM_SETUP, Round(CurProgress * 1000.0 / MaxProgress), 0);
end;

procedure InitializeWizard;
begin
  FolderPage := CreateInputDirPage(wpSelectTasks,
    'Where should Echo save your captures?',
    'Pick one folder for your videos and screenshots.',
    'You can change it any time in Echo''s Settings (the gear in the menu).',
    False, '{#AppName}');
  FolderPage.Add('Videos and screenshots:');
  FolderPage.Values[0] := ExpandConstant('{param:CLIPS|}');
  if FolderPage.Values[0] = '' then
    FolderPage.Values[0] := LastFolder;
end;

function UpdateReadyMemo(Space, NewLine, MemoUserInfoInfo, MemoDirInfo, MemoTypeInfo,
  MemoComponentsInfo, MemoGroupInfo, MemoTasksInfo: String): String;
begin
  Result := '';
  if MemoDirInfo <> '' then
    Result := MemoDirInfo + NewLine + NewLine;
  Result := Result + 'Save videos and screenshots to:' + NewLine +
            Space + FolderPage.Values[0];
  if MemoTasksInfo <> '' then
    Result := Result + NewLine + NewLine + MemoTasksInfo;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    ForceDirectories(FolderPage.Values[0]);
    RegWriteStringValue(HKEY_CURRENT_USER, 'Software\{#AppName}', 'VideosFolder', FolderPage.Values[0]);
    { Screenshots now share the videos folder: the old separate setting is no longer used }
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\{#AppName}', 'ScreenshotsFolder');
    { Switched off in Echo's own window: take away what an earlier install made }
    if (Window <> 0) and not WizardIsTaskSelected('autostart') then
      RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', '{#AppName}');
    if (Window <> 0) and not WizardIsTaskSelected('desktopicon') then
      DeleteFile(ExpandConstant('{autodesktop}\{#AppName}.lnk'));
  end;
end;

function CameFromEcho: Boolean;
begin
  Result := ExpandConstant('{param:UPDATED|0}') = '1';
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  { Close a running copy first, so an update can replace its files. }
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM {#Exe} /T', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  { "Start with Windows" can also be switched on from Echo's tray menu: remove it either way. }
  if CurUninstallStep = usPostUninstall then
  begin
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', '{#AppName}');
    RegDeleteKeyIncludingSubkeys(HKEY_CURRENT_USER, 'Software\{#AppName}');
  end;
end;
