; TinyFlow Windows Installer (Inno Setup 6)
#define MyAppName "TinyFlow"
#define MyAppVersion "0.1.0"
#define MyAppPublisher "TinyFlow"
#define MyAppExeName "tinyflow.exe"

[Setup]
AppId={{8F3D9A6B-4C2E-4A71-9E15-2B7F8C3D4E91}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\Programs\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=output
OutputBaseFilename=TinyFlow-Setup-{#MyAppVersion}
SetupIconFile=..\assets\tinyflow.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=force
RestartApplications=no
ArchitecturesInstallIn64BitMode=x64compatible

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "autostart"; Description: "Start {#MyAppName} automatically when Windows logs in (recommended)"; GroupDescription: "Startup options:"
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"; Flags: unchecked

[Files]
Source: "..\target_install\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\config.example.toml"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{group}\{#MyAppName} Manager"; Filename: "{app}\{#MyAppExeName}"; Parameters: "ui"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Parameters: "ui"; Tasks: desktopicon

[Registry]
; Cleanly register or remove HKCU Run entry (also toggleable inside TinyFlow Manager UI!)
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "TinyFlow"; ValueData: """{app}\{#MyAppExeName}"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
; Download default TinyASR models (~39 MiB) on first install if missing
Filename: "{app}\{#MyAppExeName}"; Parameters: "models pull --defaults"; StatusMsg: "Downloading Telegram TinyASR English model (~39 MiB)..."; Flags: runhidden waituntilterminated; Check: NeedsDefaultModels
; Launch TinyFlow Manager immediately after installation finishes
Filename: "{app}\{#MyAppExeName}"; Parameters: "ui"; Description: "Launch {#MyAppName} Manager"; Flags: nowait postinstall skipifsilent

[Code]
function NeedsDefaultModels(): Boolean;
begin
  Result := not FileExists(ExpandConstant('{userappdata}\tinyflow\config\models\en-ru-uk.tzf'));
end;
