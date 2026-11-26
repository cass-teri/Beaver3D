#ifndef AppVersion
  #error AppVersion must be supplied by build-windows.ps1
#endif
#ifndef StageDir
  #error StageDir must be supplied by build-windows.ps1
#endif
#ifndef OutputPath
  #error OutputPath must be supplied by build-windows.ps1
#endif
#ifndef SetupIcon
  #error SetupIcon must be supplied by build-windows.ps1
#endif

[Setup]
AppId={{409747A9-D4CA-41AF-902A-728DB35388F1}
AppName=Beaver3D
AppVersion={#AppVersion}
AppVerName=Beaver3D {#AppVersion} Preview
AppPublisher=Cassandra Thompson
AppPublisherURL=https://github.com/cass-teri/Beaver3D
AppSupportURL=https://github.com/cass-teri/Beaver3D/issues
DefaultDirName={localappdata}\Programs\Beaver3D
DefaultGroupName=Beaver3D
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
OutputDir={#OutputPath}
OutputBaseFilename=Beaver3D-{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
LicenseFile={#StageDir}\LICENSE
InfoAfterFile={#StageDir}\README.txt
SetupIconFile={#SetupIcon}
UninstallDisplayIcon={app}\Beaver3D.exe
CloseApplications=yes
RestartApplications=no
SetupLogging=yes

[Tasks]
Name: desktopicon; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Beaver3D"; Filename: "{app}\Beaver3D.exe"
Name: "{autodesktop}\Beaver3D"; Filename: "{app}\Beaver3D.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\Beaver3D.exe"; Description: "Launch Beaver3D"; Flags: nowait postinstall skipifsilent unchecked
