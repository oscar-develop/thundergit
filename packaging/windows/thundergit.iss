; ThunderGit installer, for Inno Setup 6.3 or later.
;
; Installs per user, without administrator rights (in %LOCALAPPDATA%\Programs).
; If the user chooses so in the first dialog, it can also be installed for everyone.
;
; Built by package.ps1, which passes:
;   /DAppVersion=1.0.0  /DArch=x64|arm64  /DSourceExe=<path to the exe>  /DOutputDir=<folder>

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef Arch
  #define Arch "x64"
#endif
#ifndef SourceExe
  #define SourceExe "..\..\target\release\thundergit.exe"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif

[Setup]
; Never change: it identifies the installation for upgrades and uninstalls.
AppId={{448DD956-B840-4FBD-8A88-ACA63207BABF}
AppName=ThunderGit
AppVersion={#AppVersion}
AppVerName=ThunderGit {#AppVersion}
AppPublisher=Thundercode
AppPublisherURL=https://thundercode.es/thundergit
AppSupportURL=https://github.com/oscar-develop/thundergit/issues
AppUpdatesURL=https://thundercode.es/thundergit
DefaultDirName={autopf}\ThunderGit
DefaultGroupName=ThunderGit
DisableProgramGroupPage=yes
DisableWelcomePage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
#if Arch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename=ThunderGit-Setup-{#Arch}
SetupIconFile=..\..\assets\brand\icon.ico
UninstallDisplayIcon={app}\thundergit.exe
UninstallDisplayName=ThunderGit
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; If ThunderGit is open during an upgrade, it offers to close it.
CloseApplications=yes
RestartApplications=no
VersionInfoVersion={#AppVersion}
VersionInfoCompany=Thundercode
VersionInfoDescription=ThunderGit Setup
VersionInfoProductName=ThunderGit
VersionInfoCopyright=Copyright (c) 2026 Thundercode

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "catalan"; MessagesFile: "compiler:Languages\Catalan.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "thundergit.exe"; Flags: ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\ThunderGit"; Filename: "{app}\thundergit.exe"
Name: "{autodesktop}\ThunderGit"; Filename: "{app}\thundergit.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\thundergit.exe"; Description: "{cm:LaunchProgram,ThunderGit}"; Flags: nowait postinstall skipifsilent
; After an update started from ThunderGit itself (silent, with /RELAUNCH=1), it opens again.
Filename: "{app}\thundergit.exe"; Flags: nowait; Check: ShouldRelaunch

[Code]
function ShouldRelaunch: Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:RELAUNCH|0}') = '1');
end;
