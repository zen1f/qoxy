#ifndef MyAppVersion
  #error "MyAppVersion must be passed via /DMyAppVersion=..."
#endif
#ifndef MyAppNumericVersion
  #define MyAppNumericVersion MyAppVersion
#endif
#ifndef MyBinaryPath
  #error "MyBinaryPath must be passed via /DMyBinaryPath=..."
#endif

[Setup]
AppId={{8E9E7A2D-3B4C-4F6E-9A1B-7C5D2E8F4A01}
AppName=Qoxy
AppVersion={#MyAppVersion}
VersionInfoVersion={#MyAppNumericVersion}
DefaultDirName={autopf}\Qoxy
DefaultGroupName=Qoxy
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
SetupIconFile=qoxy-app.ico
UninstallDisplayIcon={app}\qoxy-app.ico

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#MyBinaryPath}"; DestDir: "{app}"; DestName: "qoxy-app.exe"; Flags: ignoreversion
Source: "qoxy-app.ico"; DestDir: "{app}"; DestName: "qoxy-app.ico"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Qoxy"; Filename: "{app}\qoxy-app.exe"; IconFilename: "{app}\qoxy-app.ico"
Name: "{autodesktop}\Qoxy"; Filename: "{app}\qoxy-app.exe"; IconFilename: "{app}\qoxy-app.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\qoxy-app.exe"; Description: "{cm:LaunchProgram,Qoxy}"; Flags: nowait postinstall skipifsilent
