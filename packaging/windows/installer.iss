; Windows installer for Burnish ChipFlash (Inno Setup).
; Build with: ISCC /DAppVersion=0.5.0 packaging\windows\installer.iss

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{6C0B0D6E-6B7B-4E56-9B1D-5E0C7C2B7A51}
AppName=Burnish ChipFlash
AppVersion={#AppVersion}
AppPublisher=jboneng
AppPublisherURL=https://github.com/jboneng/Burnish_ChipFlash
AppSupportURL=https://github.com/jboneng/Burnish_ChipFlash/issues
DefaultDirName={autopf}\Burnish ChipFlash
DefaultGroupName=Burnish ChipFlash
DisableProgramGroupPage=yes
LicenseFile=..\..\LICENSE
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64
OutputDir=..\..\dist
OutputBaseFilename=BurnishChipFlash-{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayName=Burnish ChipFlash

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\..\target\release\burnish-chipflash.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; DestName: "README.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Burnish ChipFlash"; Filename: "{app}\burnish-chipflash.exe"
Name: "{autodesktop}\Burnish ChipFlash"; Filename: "{app}\burnish-chipflash.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\burnish-chipflash.exe"; Description: "{cm:LaunchProgram,Burnish ChipFlash}"; Flags: nowait postinstall skipifsilent
