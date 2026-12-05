; Inno Setup script for the Windows installer.
;
;   cargo build --release -p dm-gui -p dm-host -p dm-cli
;   iscc /DAppVersion=0.1.0 packaging\windows\supertelechargeur.iss
;
; The installer lands in target\installer. It installs for the current user
; only, so it never asks for administrator rights.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#define Root "..\.."

[Setup]
AppId={{6C0F5E0B-6B0E-4E0B-9C59-5A5E7C1D3A41}
AppName=SuperTéléchargeur
AppVersion={#AppVersion}
AppPublisher=SuperTéléchargeur
DefaultDirName={autopf}\SuperTelechargeur
DefaultGroupName=SuperTéléchargeur
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile={#Root}\LICENSE
SetupIconFile={#Root}\assets\icon.ico
UninstallDisplayIcon={app}\supertelechargeur.exe
OutputDir={#Root}\target\installer
OutputBaseFilename=SuperTelechargeur-{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"

[CustomMessages]
en.Browsers=Connect the browsers (Chrome, Edge, Brave, Firefox)
fr.Browsers=Connecter les navigateurs (Chrome, Edge, Brave, Firefox)
en.Launch=Start SuperTéléchargeur
fr.Launch=Lancer SuperTéléchargeur

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked
Name: "browsers"; Description: "{cm:Browsers}"

[Files]
Source: "{#Root}\target\release\supertelechargeur.exe"; DestDir: "{app}"; Flags: ignoreversion
; The bridge must sit next to the app, which it starts on demand.
Source: "{#Root}\target\release\supertelechargeur-host.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\target\release\dm.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\extension\*"; DestDir: "{app}\extension"; Flags: ignoreversion recursesubdirs
Source: "{#Root}\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{group}\SuperTéléchargeur"; Filename: "{app}\supertelechargeur.exe"
Name: "{autodesktop}\SuperTéléchargeur"; Filename: "{app}\supertelechargeur.exe"; Tasks: desktopicon

[Run]
; Browsers record where the bridge is: register it from its final place.
Filename: "{app}\supertelechargeur-host.exe"; Parameters: "install"; Flags: runhidden; Tasks: browsers
Filename: "{app}\supertelechargeur.exe"; Description: "{cm:Launch}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\supertelechargeur-host.exe"; Parameters: "uninstall"; Flags: runhidden; RunOnceId: "UnregisterBridge"
