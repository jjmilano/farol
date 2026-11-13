; Instalador de Farol (Inno Setup 6.3+).
; Compilar con:  iscc installer\farol.iss
; Requiere haber corrido antes: cargo build --release

#define AppName "Farol"
#define AppVersion "0.1.0"
#define AppPublisher "José Milano"
#define AppExe "farol-ui.exe"

[Setup]
AppId={{8E2C4B5A-6D31-4E7B-9A1C-0FA201B0C001}}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={localappdata}\Farol
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=Farol-{#AppVersion}-setup
SetupIconFile=..\assets\farol.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\{#AppExe}

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"

[Tasks]
Name: "autostart"; Description: "Arrancar Farol con Windows (bandeja)"; GroupDescription: "Opciones:"
Name: "desktopicon"; Description: "Crear acceso en el escritorio"; GroupDescription: "Opciones:"; Flags: unchecked

[Files]
Source: "..\target\release\farol.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\farol-ui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\farol.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion isreadme

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"; IconFilename: "{app}\farol.ico"
Name: "{group}\Desinstalar {#AppName}"; Filename: "{uninstallexe}"
Name: "{userdesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; IconFilename: "{app}\farol.ico"; Tasks: desktopicon
Name: "{userstartup}\{#AppName} (bandeja)"; Filename: "{app}\{#AppExe}"; IconFilename: "{app}\farol.ico"; Tasks: autostart

[Run]
Filename: "{app}\{#AppExe}"; Description: "Abrir {#AppName}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}"
