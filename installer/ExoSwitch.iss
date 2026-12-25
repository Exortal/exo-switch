; Installer for Exo Switch, also used by the in-app updater.
; Build: iscc /DAppVersion={#AppVersion}
; Installs for the current user only, so it never asks for administrator rights.

#ifndef AppVersion
  #error Pass the version: iscc /DAppVersion={#AppVersion}
#endif

[Setup]
; Never change AppId: updates find the installed copy by it.
AppId={{7D1C0B8E-3C5B-4C0F-9E57-6A6B1F0E51A4}
AppName=Exo Switch
AppVersion={#AppVersion}
AppVerName=Exo Switch {#AppVersion}
AppPublisher=Exo Switch
VersionInfoVersion={#AppVersion}
DefaultDirName={localappdata}\ExoSwitch
UsePreviousAppDir=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
DisableProgramGroupPage=yes
DisableDirPage=auto
SourceDir=..
OutputDir=dist
OutputBaseFilename=ExoSwitch-Setup-v{#AppVersion}
SetupIconFile=assets\icon.ico
UninstallDisplayIcon={app}\exo-switch.exe
UninstallDisplayName=Exo Switch
LicenseFile=LICENSE
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
; Exo Switch is closed and started again below. Windows' own restart manager
; does not reliably close tray apps during a silent update.
CloseApplications=no
RestartApplications=no

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[InstallDelete]
; Tells the open window that an update is running; done once we get here.
Type: files; Name: "{app}\exo-switch.exe.new"
Type: files; Name: "{app}\exo-switch.updating"

[Files]
Source: "target\release\exo-switch.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "src-tauri\target\release\exo-switch-ui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "assets\icon.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "CHANGELOG.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Exo Switch"; Filename: "{app}\exo-switch.exe"; WorkingDir: "{app}"; IconFilename: "{app}\icon.ico"
Name: "{userdesktop}\Exo Switch"; Filename: "{app}\exo-switch.exe"; WorkingDir: "{app}"; IconFilename: "{app}\icon.ico"; Tasks: desktopicon

[Registry]
; "Start with Windows" is written by the app; remove it on uninstall.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "ExoSwitch"; Flags: uninsdeletevalue dontcreatekey

[Run]
; Runs after silent updates too, so the proxy comes straight back.
Filename: "{app}\exo-switch.exe"; WorkingDir: "{app}"; Description: "{cm:LaunchProgram,Exo Switch}"; Flags: nowait postinstall

[Code]
procedure CloseExo;
var
  Code, Attempt: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM exo-switch-ui.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM exo-switch.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  for Attempt := 1 to 14 do
  begin
    Sleep(250);
    Exec(ExpandConstant('{sys}\cmd.exe'), '/C tasklist /FI "IMAGENAME eq exo-switch.exe" /NH | find /I "exo-switch.exe" >NUL', '', SW_HIDE, ewWaitUntilTerminated, Code);
    if Code <> 0 then
    begin
      Exec(ExpandConstant('{sys}\cmd.exe'), '/C tasklist /FI "IMAGENAME eq exo-switch-ui.exe" /NH | find /I "exo-switch-ui.exe" >NUL', '', SW_HIDE, ewWaitUntilTerminated, Code);
      if Code <> 0 then
        Break;
    end;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  CloseExo;
  Result := '';
end;

function InitializeUninstall: Boolean;
begin
  Result := UninstallSilent or (MsgBox('Tools that are wired to Exo Switch, such as Codex, stop working once it is gone. '
    + 'Restore their own settings first under Wiring & Engine.' + #13#10#13#10 + 'Uninstall now?', mbConfirmation, MB_YESNO) = IDYES);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    CloseExo;
end;
