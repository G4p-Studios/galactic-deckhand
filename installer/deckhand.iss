; Builds Galactic Deckhand's setup program with Inno Setup 6.
;
;   cargo build --release -p deckhand-app
;   iscc installer\deckhand.iss
;
; The setup program is written to target\installer.

#define AppName "Galactic Deckhand"
#define AppExe "deckhand.exe"
#define Repo "https://github.com/G4p-Studios/galactic-deckhand"
; The version shown in Windows comes from the program itself, which gets it
; from Cargo.toml.
#define AppVersion GetStringFileInfo("..\target\release\" + AppExe, "ProductVersion")

[Setup]
; Identifies Deckhand to Windows so a newer setup upgrades the installed copy.
; Never change it.
AppId={{8E67BB1F-FB69-4788-98E3-FE548A2DDD4A}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher=G4p Studios
AppPublisherURL={#Repo}
AppSupportURL={#Repo}/issues
AppUpdatesURL={#Repo}/releases
DefaultDirName={autopf}\{#AppName}
DisableProgramGroupPage=yes
DisableDirPage=auto
; Shows the MIT licence, to be accepted before installing.
LicenseFile=..\LICENSE
OutputDir=..\target\installer
; ship-shape looks for this name on each release, so it carries no version.
OutputBaseFilename=deckhand_setup
UninstallDisplayName={#AppName}
UninstallDisplayIcon={app}\{#AppExe}
Compression=lzma2
SolidCompression=yes
; "dynamic" follows the Windows light or dark mode setting.
WizardStyle=modern dynamic
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Installs for everyone by default, as most Windows programs do, and lets
; someone without administrator rights install it for themselves instead.
PrivilegesRequired=admin
PrivilegesRequiredOverridesAllowed=dialog commandline
; Asks to close a running copy rather than failing to replace it.
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
; The default sound pack. Other packs go beside it and are left alone.
Source: "..\sounds\*"; DestDir: "{app}\sounds"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\THIRD-PARTY-NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
