; Inno Setup 6 script for the Edgewalker installer.
; Compile from the repository root:
;   iscc /DAppVersion=0.24.1 installer\edgewalker.iss
; Expects target\release\edgewalker.exe to exist. Output: dist\Edgewalker-<version>-setup.exe
;
; Per-user install (no administrator rights): the app keeps its settings in
; %APPDATA%\Edgewalker and its autostart entry under HKCU, so nothing it
; uses needs a machine-wide install.

#ifndef AppVersion
  #error Pass the version: /DAppVersion=x.y.z
#endif

[Setup]
AppId={{6B0C5B0E-6C1B-4E0B-9E57-3C0B8E0F4A21}
AppName=Edgewalker
AppVersion={#AppVersion}
AppVerName=Edgewalker {#AppVersion}
AppPublisher=Alvin Liu
AppPublisherURL=https://www.alvinliu.com
VersionInfoVersion={#AppVersion}
DefaultDirName={autopf}\Edgewalker
DefaultGroupName=Edgewalker
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.19041
LicenseFile=..\LICENSE
SetupIconFile=..\resources\icon.ico
UninstallDisplayIcon={app}\edgewalker.exe
UninstallDisplayName=Edgewalker
OutputDir=..\dist
OutputBaseFilename=Edgewalker-{#AppVersion}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
; The app holds this mutex while it runs (main.rs). Setup and uninstall ask
; the user to quit it first, so the exe can be replaced. The second name is
; the one used up to 0.22, when the program was called Edgewalker.
AppMutex=Edgewalker.Running,Edgewalker.Running
CloseApplications=no

[InstallDelete]
; The program file's name up to 0.22.
Type: files; Name: "{app}\edgewalker.exe"

[Files]
Source: "..\target\release\edgewalker.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\TROUBLESHOOTING.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Edgewalker"; Filename: "{app}\edgewalker.exe"

[Run]
Filename: "{app}\edgewalker.exe"; Description: "Start Edgewalker"; Flags: nowait postinstall skipifsilent

[Registry]
; Created by the app itself (Home > Start with Windows). Setup does not
; create it; uninstall removes it so no entry points at a deleted exe.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Edgewalker"; Flags: dontcreatekey uninsdeletevalue
; The entry's name up to 0.22, still there if the app never ran after the update.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Edgewalker"; Flags: dontcreatekey uninsdeletevalue
