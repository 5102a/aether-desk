; AetherDesk Windows Installer Script (Inno Setup 6)
; Invoked via:
;   ISCC.exe /DAppVersion=0.2.0 /DAppTag=v0.2.0 /DBinDir=..\..\target\x86_64-pc-windows-msvc\release /DOutDir=..\..\dist packaging\windows\aether-desk.iss

#ifndef AppVersion
  #define AppVersion "0.5.0"
#endif
#ifndef AppTag
  #define AppTag "v0.5.0"
#endif
#ifndef BinDir
  #define BinDir "..\..\target\x86_64-pc-windows-msvc\release"
#endif
#ifndef OutDir
  #define OutDir "..\..\dist"
#endif

[Setup]
AppId={{7E8B7A6E-49C2-44C1-B9A1-A37E2D5E0001}
AppName=AetherDesk
AppVersion={#AppVersion}
AppVerName=AetherDesk {#AppTag}
AppPublisher=AetherDesk
AppPublisherURL=https://github.com/5102a/aether-desk
DefaultDirName={autopf}\AetherDesk
DefaultGroupName=AetherDesk
AllowNoIcons=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutDir}
OutputBaseFilename=AetherDesk-{#AppTag}-windows-x86_64-setup
SetupIconFile=..\..\assets\icon\aether-desk.ico
UninstallDisplayIcon={app}\AetherDesk.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
DisableProgramGroupPage=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Additional shortcuts:"

[Files]
Source: "{#BinDir}\AetherDesk.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\aether-host.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\aether-viewer.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.zh-CN.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\docs\SPEC.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\THIRD_PARTY_NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\AetherDesk"; Filename: "{app}\AetherDesk.exe"
Name: "{autodesktop}\AetherDesk"; Filename: "{app}\AetherDesk.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\AetherDesk.exe"; Description: "Launch AetherDesk"; Flags: nowait postinstall skipifsilent
