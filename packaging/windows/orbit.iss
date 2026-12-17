; The Windows installer (Inno Setup 6). Made by packaging/package.sh:
;   ISCC /DVersion=0.1.1 /DSource=<unpacked download> /DOut=<folder> /DName=<file name> orbit.iss
; It installs for the current person only, so it never asks for an administrator.

[Setup]
AppId={{6E0B7C52-3B1D-4B57-9C0E-0B1F6D0A7A11}
AppName=Orbit
AppVersion={#Version}
AppPublisher=Orbit contributors
AppPublisherURL=https://github.com/Muhammad-Sharif-Ullah/orbit-mobile
DefaultDirName={autopf}\Orbit
DefaultGroupName=Orbit
DisableProgramGroupPage=yes
DisableWelcomePage=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
LicenseFile={#Source}\LICENSE
SetupIconFile=..\..\apps\desktop\assets\orbit.ico
UninstallDisplayIcon={app}\orbit-desktop.exe
UninstallDisplayName=Orbit
WizardStyle=modern
WizardImageFile=side-1.bmp,side-2.bmp
WizardSmallImageFile=small-1.bmp,small-2.bmp
Compression=lzma2/max
SolidCompression=yes
ChangesEnvironment=yes
OutputDir={#Out}
OutputBaseFilename={#Name}

[Tasks]
Name: desktopicon; Description: "Put an Orbit icon on the desktop"
Name: path; Description: "Let the terminal find the orbit command"

[Files]
Source: "{#Source}\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Icons]
Name: "{autoprograms}\Orbit"; Filename: "{app}\orbit-desktop.exe"
Name: "{autodesktop}\Orbit"; Filename: "{app}\orbit-desktop.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\orbit-desktop.exe"; Description: "Open Orbit"; Flags: nowait postinstall skipifsilent

[Code]
const Env = 'Environment';

{ The person's PATH without Orbit's folder. }
function PathWithoutOrbit: String;
var
  Path: String;
begin
  if not RegQueryStringValue(HKCU, Env, 'Path', Path) then Path := '';
  Path := ';' + Path + ';';
  StringChangeEx(Path, ';' + ExpandConstant('{app}') + ';', ';', True);
  while (Length(Path) > 0) and (Path[1] = ';') do Delete(Path, 1, 1);
  while (Length(Path) > 0) and (Path[Length(Path)] = ';') do Delete(Path, Length(Path), 1);
  Result := Path;
end;

procedure CurStepChanged(Step: TSetupStep);
var
  Path: String;
begin
  if (Step = ssPostInstall) and WizardIsTaskSelected('path') then begin
    Path := PathWithoutOrbit;
    if Path <> '' then Path := Path + ';';
    RegWriteExpandStringValue(HKCU, Env, 'Path', Path + ExpandConstant('{app}'));
  end;
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Old, Path: String;
begin
  if Step = usUninstall then begin
    Path := PathWithoutOrbit;
    if RegQueryStringValue(HKCU, Env, 'Path', Old)
      and (Pos(';' + Uppercase(ExpandConstant('{app}')) + ';', ';' + Uppercase(Old) + ';') > 0) then
      RegWriteExpandStringValue(HKCU, Env, 'Path', Path);
  end;
end;
