#ifndef MyAppVersion
  #define MyAppVersion "1.6.0"
#endif
#ifndef MyArtifactName
  #define MyArtifactName "kofu-windows-x64-cpu-setup"
#endif
#ifndef MyDistDir
  #define MyDistDir "..\dist\kofu"
#endif

[Setup]
AppId={{8F4C7A2D-5E1B-4B9E-9A3C-1D6F0E8A2B4C}
AppName=Kofu AI
AppVersion={#MyAppVersion}
AppPublisher=Kineyo
DefaultDirName={localappdata}\Programs\Kofu
DefaultGroupName=Kofu AI
AllowNoIcons=yes
PrivilegesRequired=lowest
OutputDir=..
OutputBaseFilename={#MyArtifactName}
Compression=lzma2/normal
SolidCompression=yes
WizardStyle=modern
DisableProgramGroupPage=yes

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#MyDistDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\Kofu AI"; Filename: "{app}\kofu-launcher.exe"; WorkingDir: "{app}"
Name: "{group}\{cm:UninstallProgram,Kofu AI}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Kofu AI"; Filename: "{app}\kofu-launcher.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\kofu-launcher.exe"; Description: "{cm:LaunchProgram,Kofu AI}"; Flags: nowait postinstall skipifsilent
