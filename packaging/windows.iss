#ifndef YcodeVersion
  #define YcodeVersion "0.2.0"
#endif

[Setup]
AppId=Ycode
AppName=Ycode
AppVersion={#YcodeVersion}
AppPublisher=Ycode
AppPublisherURL=https://github.com/vickdini/Ycode
DefaultDirName={localappdata}\Programs\Ycode
DefaultGroupName=Ycode
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
OutputDir=..\dist
OutputBaseFilename=Ycode-Setup-x64
UninstallDisplayIcon={app}\ycode.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Files]
Source: "..\target\x86_64-pc-windows-msvc\release\ycode.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\extension-package\ycode.vsix"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Ycode"; Filename: "{app}\ycode.exe"
Name: "{group}\Ycode Simulator Demo"; Filename: "{app}\ycode.exe"; Parameters: "preview"

[Run]
Filename: "{code:GetCodeCli}"; Parameters: "--install-extension ""{app}\ycode.vsix"""; Description: "Connect Ycode to Visual Studio Code"; Check: CodeInstalled; Flags: shellexec waituntilterminated postinstall skipifsilent
Filename: "{app}\ycode.exe"; Description: "Open Ycode"; Flags: nowait postinstall skipifsilent

[Code]
function GetCodeCli(Param: String): String;
begin
  Result := ExpandConstant('{localappdata}\Programs\Microsoft VS Code\bin\code.cmd');
  if not FileExists(Result) then
    Result := ExpandConstant('{commonpf64}\Microsoft VS Code\bin\code.cmd');
end;

function CodeInstalled: Boolean;
begin
  Result := FileExists(GetCodeCli(''));
end;
