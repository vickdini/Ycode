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
; Adding Flutter to the user PATH tells running programs about the change.
ChangesEnvironment=yes

[Files]
Source: "..\target\x86_64-pc-windows-msvc\release\ycode.exe"; DestDir: "{app}"; Flags: ignoreversion
; Microsoft's WebView2 loader, which web views load at run time
; (tools/webview2-loader.py copies it into dist).
Source: "..\dist\WebView2Loader.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\extension-package\ycode.vsix"; DestDir: "{app}"; Flags: ignoreversion
; GPL-3.0 and the notices of the code ycode.exe contains.
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\dist\THIRD-PARTY-LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion
; The launcher shells `ycode flutter run` builds apps from.
Source: "..\flutter-shells\flutter-shell-*.zip"; DestDir: "{app}\flutter-shells"; Flags: ignoreversion

[Tasks]
Name: "installgit"; Description: "Install Git with winget (Flutter needs it)"; Check: NeedsGit
Name: "installflutter"; Description: "Download and install Flutter (about 1 GB) and add it to your PATH"; Check: NeedsFlutter

[Icons]
Name: "{group}\Ycode"; Filename: "{app}\ycode.exe"
Name: "{group}\Ycode Simulator Demo"; Filename: "{app}\ycode.exe"; Parameters: "preview"

[Run]
; Git first: Flutter's tool runs it, though the download below doesn't.
Filename: "{code:GetWinget}"; Parameters: "install --id Git.Git -e --silent --accept-source-agreements --accept-package-agreements"; StatusMsg: "Installing Git with winget…"; Tasks: installgit; Check: WingetInstalled; Flags: waituntilterminated
; A console window shows the download and extraction progress.
Filename: "{app}\ycode.exe"; Parameters: "flutter install"; StatusMsg: "Downloading and installing Flutter. This takes a few minutes…"; Tasks: installflutter; AfterInstall: FlutterInstallFinished; Flags: waituntilterminated
; Adds the "ycode" Flutter custom device (`flutter run -d ycode`, and the device
; picker in VS Code) for hot reload and debugging. `flutter install` above does
; this too; this also covers a Flutter installed before or after Ycode. It only
; writes Flutter's settings, so it is safe to rerun.
Filename: "{app}\ycode.exe"; Parameters: "flutter setup-device"; StatusMsg: "Adding Ycode to Flutter's devices…"; Flags: runhidden waituntilterminated
Filename: "{code:GetCodeCli}"; Parameters: "--install-extension ""{app}\ycode.vsix"""; Description: "Connect Ycode to Visual Studio Code"; Check: CodeInstalled; Flags: shellexec waituntilterminated postinstall skipifsilent
Filename: "{code:GetCodeCli}"; Parameters: "--install-extension Dart-Code.flutter"; Description: "Install the Flutter and Dart extensions for Visual Studio Code"; Check: CodeInstalled; Flags: shellexec waituntilterminated postinstall skipifsilent
Filename: "{app}\ycode.exe"; Description: "Open Ycode"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; Removes the "ycode" Flutter device, which would point at the removed ycode.exe.
Filename: "{app}\ycode.exe"; Parameters: "flutter setup-device --remove"; RunOnceId: "RemoveFlutterDevice"; Flags: runhidden waituntilterminated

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

{ winget is an app execution alias in the user's WindowsApps folder. }
function GetWinget(Param: String): String;
begin
  Result := ExpandConstant('{localappdata}\Microsoft\WindowsApps\winget.exe');
end;

function WingetInstalled: Boolean;
begin
  Result := FileExists(GetWinget(''));
end;

function GitFound: Boolean;
begin
  Result := (FileSearch('git.exe', GetEnv('PATH')) <> '')
    or FileExists(ExpandConstant('{commonpf64}\Git\cmd\git.exe'))
    or FileExists(ExpandConstant('{localappdata}\Programs\Git\cmd\git.exe'));
end;

function NeedsGit: Boolean;
begin
  Result := not GitFound;
end;

{ The folder `ycode flutter install` uses. }
function YcodeFlutterBin: String;
begin
  Result := ExpandConstant('{localappdata}\Ycode\flutter\bin');
end;

{ Flutter on PATH, in FLUTTER_ROOT, from an earlier Ycode install, or in a
  folder Flutter's install guide suggests. }
function FlutterFound: Boolean;
var
  Root: String;
begin
  Root := GetEnv('FLUTTER_ROOT');
  Result := (FileSearch('flutter.bat', GetEnv('PATH')) <> '')
    or ((Root <> '') and FileExists(Root + '\bin\flutter.bat'))
    or FileExists(YcodeFlutterBin + '\flutter.bat')
    or FileExists(ExpandConstant('{sd}\src\flutter\bin\flutter.bat'))
    or FileExists(ExpandConstant('{sd}\flutter\bin\flutter.bat'))
    or FileExists(ExpandConstant('{%USERPROFILE}\flutter\bin\flutter.bat'))
    or FileExists(ExpandConstant('{%USERPROFILE}\dev\flutter\bin\flutter.bat'))
    or FileExists(ExpandConstant('{%USERPROFILE}\fvm\default\bin\flutter.bat'));
end;

function NeedsFlutter: Boolean;
begin
  Result := not FlutterFound;
end;

{ Adds Ycode's Flutter to the user PATH once, after `ycode flutter install`
  succeeded, so VS Code's Flutter extension and new terminals find it. }
procedure AddFlutterToPath;
var
  Path, Bin: String;
begin
  Bin := YcodeFlutterBin;
  if not FileExists(Bin + '\flutter.bat') then
    exit;
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Path) then
    Path := '';
  if Pos(';' + Uppercase(Bin) + ';', ';' + Uppercase(Path) + ';') > 0 then
    exit;
  if (Path <> '') and (Copy(Path, Length(Path), 1) <> ';') then
    Path := Path + ';';
  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Path + Bin);
end;

{ Runs right after `ycode flutter install`, whatever its result. }
procedure FlutterInstallFinished;
begin
  if FileExists(YcodeFlutterBin + '\flutter.bat') then
    AddFlutterToPath
  else
    SuppressibleMsgBox('Flutter could not be installed. Run "ycode flutter install" in a terminal to see why and to try again.',
      mbError, MB_OK, IDOK);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('installgit') and not WingetInstalled then
    SuppressibleMsgBox('Flutter needs Git, and winget, which would install it, is not available.' + #13#10 +
      'Install Git from https://git-scm.com/download/win, then open a new terminal.', mbInformation, MB_OK, IDOK);
end;
