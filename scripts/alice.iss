; ALICE — установщик (Inno Setup 6)
; Собирается после `cargo build --release` и чистки проекта.
; Пользовательская установка, без обязательных прав администратора.

#define AppName "ALICE"
#define AppVersion "0.1.0"
#define AppPublisher "ALICE project"
#define AppExe "alice-ui.exe"

[Setup]
AppId={{A11CE000-0000-4000-8000-000000000001}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={localappdata}\ALICE
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=ALICE-Setup-{#AppVersion}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\{#AppExe}
ArchitecturesInstallIn64BitMode=x64compatible

[Languages]
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

[Tasks]
Name: "desktopicon"; Description: "Создать ярлык на рабочем столе"; GroupDescription: "Ярлыки:"

[Files]
Source: "..\target\release\alice-ui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\alice-cli.exe"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "..\config\alice.example.toml"; DestDir: "{app}\config"; DestName: "alice.toml"; Flags: ignoreversion onlyifdoesntexist
Source: "..\docs\*"; DestDir: "{app}\docs"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist
Source: "..\services\*"; DestDir: "{app}\services"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\Диагностика ALICE"; Filename: "{app}\alice-cli.exe"; Parameters: "--self-check"; WorkingDir: "{app}"
Name: "{group}\Удалить {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "Запустить {#AppName}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}\docs"
Type: filesandordirs; Name: "{app}\services"

[Code]
function InitializeSetup(): Boolean;
begin
  Result := True;
end;
