; DS Note RS Coexisting Windows Installer (Inno Setup 6)
; Installs per-user to %LOCALAPPDATA%\DSNoteRS\ds-note-rs.exe (no UAC/admin required).
; Coexists cleanly alongside Synology NoteStation (%LOCALAPPDATA%\NoteStation)
; and never touches %LOCALAPPDATA%\NoteStation or .note_data.
; Preserves user note data under %LOCALAPPDATA%\ds-note-rs on uninstall.

#ifndef MyAppVersion
  #define MyAppVersion "0.3.1"
#endif
#ifndef SourceExe
  #define SourceExe "..\target\x86_64-pc-windows-msvc\release\ds-note-rs.exe"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif
#ifndef IconFile
  #define IconFile "..\crates\ds-app\assets\icon.ico"
#endif

#define MyAppName "DS Note RS"
#define MyAppInternalName "DSNoteRS"
#define MyAppExeName "ds-note-rs.exe"

[Setup]
AppId={{8C3A5E42-9F14-4D7B-A261-3E7D9B4C1F50}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher=ds-note-rs
DefaultDirName={localappdata}\{#MyAppInternalName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName}
OutputDir={#OutputDir}
OutputBaseFilename=ds-note-rs-{#MyAppVersion}-windows-x64-setup
CloseApplications=no
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut for {#MyAppName}"; GroupDescription: "Additional shortcuts:"

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#IconFile}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\icon.ico"
Name: "{group}\Uninstall {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{userdesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\icon.ico"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\{#MyAppInternalName}\InstallState\{#MyAppInternalName}"; ValueType: string; ValueName: "InstallLocation"; ValueData: "{app}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\{#MyAppInternalName}\InstallState\{#MyAppInternalName}"; ValueType: string; ValueName: "DisplayVersion"; ValueData: "{#MyAppVersion}"; Flags: uninsdeletekey

[Run]
; Refresh Windows Shell icon cache so desktop and Start Menu icons appear immediately.
Filename: "{sys}\ie4uinit.exe"; Parameters: "-show"; Flags: runhidden nowait skipifdoesntexist
; Launch DS Note RS UI after interactive install.
Filename: "{app}\{#MyAppExeName}"; Description: "Launch {#MyAppName}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM {#MyAppExeName}"; Flags: runhidden waituntilterminated; RunOnceId: "KillDSNoteRS"

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  Result := '';
  { Stop only an existing ds-note-rs.exe process before upgrading files. Never touch NoteStation. }
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM {#MyAppExeName}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(300);
end;
