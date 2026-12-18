#ifndef PackageVersion
  #error PackageVersion is required
#endif
#ifndef StageDir
  #error StageDir is required
#endif
[Setup]
AppId={{1AAEDBA2-C6F2-4A21-8C2B-253487E3ADB8}
AppName=TuckDesk
AppVersion={#PackageVersion}
AppPublisher=TuckDesk
AppPublisherURL=https://github.com/daha1216/TuckDesk
DefaultDirName={localappdata}\Programs\TuckDesk
DefaultGroupName=TuckDesk
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputBaseFilename=TuckDesk-Setup-{#PackageVersion}-x64
Compression=lzma2/fast
SolidCompression=yes
WizardStyle=modern
SetupIconFile=..\crates\tuckpane-app\assets\TuckDesk.ico
UninstallDisplayIcon={app}\TuckDesk.exe
ChangesAssociations=yes
CloseApplications=no
RestartApplications=no
VersionInfoVersion=0.2.0.10
VersionInfoProductName=TuckDesk
VersionInfoProductTextVersion={#PackageVersion}
[Files]
Source: "{#StageDir}\TuckDesk.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\TuckDesk.txt"; DestDir: "{app}"; Flags: ignoreversion
[Icons]
Name: "{group}\TuckDesk"; Filename: "{app}\TuckDesk.exe"
Name: "{group}\TuckDesk Preview"; Filename: "{app}\TuckDesk.exe"; Parameters: "--sandbox-demo"
[Registry]
Root: HKCU; Subkey: "Software\Classes\TuckDesk.Note"; ValueType: string; ValueData: "TuckDesk Note"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\TuckDesk.Note\DefaultIcon"; ValueType: string; ValueData: "{app}\TuckDesk.exe,0"
Root: HKCU; Subkey: "Software\Classes\TuckDesk.Note\shell\open\command"; ValueType: string; ValueData: """{app}\TuckDesk.exe"" ""%1"""
Root: HKCU; Subkey: "Software\Classes\.tucknote\OpenWithProgids"; ValueType: none; ValueName: "TuckDesk.Note"; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\TuckDesk.Todo"; ValueType: string; ValueData: "TuckDesk To-do"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\TuckDesk.Todo\DefaultIcon"; ValueType: string; ValueData: "{app}\TuckDesk.exe,0"
Root: HKCU; Subkey: "Software\Classes\TuckDesk.Todo\shell\open\command"; ValueType: string; ValueData: """{app}\TuckDesk.exe"" ""%1"""
Root: HKCU; Subkey: "Software\Classes\.tucktodo\OpenWithProgids"; ValueType: none; ValueName: "TuckDesk.Todo"; Flags: uninsdeletevalue
[Run]
Filename: "{app}\TuckDesk.exe"; Description: "Launch TuckDesk"; Flags: postinstall nowait skipifsilent unchecked

[Code]
procedure RemoveOurVerb(const Key, Expected: String);
var
  Owner, Command: String;
begin
  if RegQueryStringValue(HKCU, Key, 'OwnerExecutable', Owner)
     and (CompareText(Owner, Expected) = 0) then
  begin
    if RegQueryStringValue(HKCU, Key + '\command', '', Command)
       and (Pos('"' + Lowercase(Expected) + '" ', Lowercase(Command)) <> 1) then
      Exit;
    RegDeleteKeyIncludingSubkeys(HKCU, Key);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Exe, Value, RunKey: String;
begin
  if CurUninstallStep <> usUninstall then Exit;
  Exe := ExpandConstant('{app}\TuckDesk.exe');
  RemoveOurVerb('Software\Classes\Directory\shell\TuckPane.CreateOrganizerHere', Exe);
  RemoveOurVerb('Software\Classes\DesktopBackground\Shell\TuckPane.CreateOrganizer', Exe);
  RemoveOurVerb('Software\Classes\*\shell\TuckPane.Collect', Exe);
  RunKey := 'Software\Microsoft\Windows\CurrentVersion\Run';
  if RegQueryStringValue(HKCU, RunKey, 'TuckPane', Value)
     and (CompareText(Value, '"' + Exe + '" --startup') = 0) then
    RegDeleteValue(HKCU, RunKey, 'TuckPane');
end;
