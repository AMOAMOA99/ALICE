; ALICE — установщик (Inno Setup 6)
; Собирается после `cargo build --release` и чистки проекта.
; Пользовательская установка, без обязательных прав администратора.

#define AppName "ALICE"
#define AppVersion "0.2.0"
#define AppPublisher "ALICE project"
#define AppExe "alice-ui.exe"

[Setup]
AppId={{A11CE000-0000-4000-8000-000000000001}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={localappdata}\Programs\ALICE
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
Name: "desktopicon"; Description: "Создать ярлык на рабочем столе"; GroupDescription: "Значки:"
Name: "aimodels"; Description: "Скачать компоненты ИИ (модель, распознавание и синтез речи, OCR) — около 4 ГБ"; GroupDescription: "Компоненты ИИ:"

[Files]
Source: "..\target\release\alice-ui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\alice-cli.exe"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "..\config\alice.example.toml"; DestDir: "{app}\config"; DestName: "alice.toml"; Flags: ignoreversion onlyifdoesntexist
Source: "..\docs\*"; DestDir: "{app}\docs"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist
Source: "..\services\*"; DestDir: "{app}\services"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist
Source: "..\scripts\fetch_runtime.ps1"; DestDir: "{app}\scripts"; Flags: ignoreversion
Source: "..\scripts\fetch_model.ps1"; DestDir: "{app}\scripts"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\Загрузить компоненты ИИ"; Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\scripts\fetch_runtime.ps1"""; WorkingDir: "{app}"; Comment: "Скачать модель, распознавание и синтез речи";
Name: "{group}\Диагностика ALICE"; Filename: "{app}\alice-cli.exe"; Parameters: "--self-check"; WorkingDir: "{app}"
Name: "{group}\Удалить {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\scripts\fetch_runtime.ps1"""; StatusMsg: "Загрузка компонентов ИИ (около 4 ГБ)…"; Flags: waituntilterminated runhidden; Tasks: aimodels
Filename: "{app}\{#AppExe}"; Description: "Запустить {#AppName}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}\docs"
Type: filesandordirs; Name: "{app}\services"

[Code]
// Приложение ставится в Programs\ALICE, а модели и runtime живут в
// %LOCALAPPDATA%\ALICE\runtime. Раньше всё лежало в одном каталоге, и
// обновление задевало данные. Здесь мы ничего не удаляем: старые модели
// остаются на месте и подхватываются автоматически.

function RuntimeDir(): String;
begin
  Result := ExpandConstant('{localappdata}\ALICE\runtime');
end;

function ModelsReady(): Boolean;
var
  Server: String;
  Models: String;
begin
  Server := RuntimeDir() + '\cpu\llama-server.exe';
  Models := RuntimeDir() + '\models';
  Result := FileExists(Server) and DirExists(Models);
end;

function InitializeSetup(): Boolean;
begin
  Result := True;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    if not ModelsReady() then
      MsgBox('Компоненты ИИ ещё не установлены.' + #13#10 +
             'Запустите «ALICE — загрузить компоненты ИИ» из меню «Пуск» ' +
             'или отметьте этот пункт при установке.', mbInformation, MB_OK);
  end;
end;
