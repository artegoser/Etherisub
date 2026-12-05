[Setup]
AppId=io.github.artegoser.Etherisub
AppName=Etherisub
AppVersion={#AppVersion}
AppPublisher=Etherisub
AppPublisherURL=https://github.com/artegoser/Etherisub
DefaultDirName={autopf}\Etherisub
PrivilegesRequired=lowest
ArchitecturesAllowed={#TargetOs}
ArchitecturesInstallIn64BitMode={#TargetOs}
SetupIconFile=..\assets\etherisub.ico
UninstallDisplayIcon={app}\etherisub.exe
WizardStyle=modern
Compression=lzma2
SolidCompression=yes

[Files]
Source: "{#BundleDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\Etherisub"; Filename: "{app}\etherisub.exe"

[Run]
Filename: "{app}\etherisub.exe"; Description: "Open Etherisub"; Flags: nowait postinstall skipifsilent
