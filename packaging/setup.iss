; Built by packaging/build.ps1, which passes Version.
#define Nsis "Software\Microsoft\Windows\CurrentVersion\Uninstall\429619ad-9c6d-587b-b5fa-2ab9b0c907ca"
#define Custom "Software\Microsoft\Windows\CurrentVersion\Uninstall\FreqEnforcer"
; the doubled brace is what 1.x registered
#define Inno "Software\Microsoft\Windows\CurrentVersion\Uninstall\{B9F8B447-4B6E-4C0A-9C6E-82A5BBF5F7C0}}_is1"

[Setup]
AppId={{6E3C2B0F-52C4-4E0B-9B57-3D1A6C0E8F33}
AppName=FreqEnforcer
AppVersion={#Version}
AppPublisher=Krasen
AppPublisherURL=https://github.com/composition-cassidy/FreqEnforcer
DefaultDirName={autopf}\FreqEnforcer
DisableProgramGroupPage=yes
DisableDirPage=no
PrivilegesRequiredOverridesAllowed=dialog commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\FreqEnforcer.exe
UninstallDisplayName=FreqEnforcer
VersionInfoVersion={#Version}
OutputDir=..\release
OutputBaseFilename=FreqEnforcer-{#Version}-Setup

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"

; what 2.0 left behind, because it had no working uninstaller
[InstallDelete]
Type: filesandordirs; Name: "{app}\resources"
Type: filesandordirs; Name: "{app}\locales"
Type: files; Name: "{app}\*.pak"
Type: files; Name: "{app}\LICENSE.electron.txt"
Type: files; Name: "{app}\LICENSES.chromium.html"
Type: files; Name: "{app}\d3dcompiler_47.dll"
Type: files; Name: "{app}\dxcompiler.dll"
Type: files; Name: "{app}\dxil.dll"
Type: files; Name: "{app}\ffmpeg.dll"
Type: files; Name: "{app}\icudtl.dat"
Type: files; Name: "{app}\libEGL.dll"
Type: files; Name: "{app}\libGLESv2.dll"
Type: files; Name: "{app}\snapshot_blob.bin"
Type: files; Name: "{app}\v8_context_snapshot.bin"
Type: files; Name: "{app}\vk_swiftshader.dll"
Type: files; Name: "{app}\vk_swiftshader_icd.json"
Type: files; Name: "{app}\vulkan-1.dll"

[Files]
Source: "..\target\release\freqenforcer.exe"; DestDir: "{app}"; DestName: "FreqEnforcer.exe"; Flags: ignoreversion
Source: "..\release\LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\FreqEnforcer"; Filename: "{app}\FreqEnforcer.exe"
Name: "{autodesktop}\FreqEnforcer"; Filename: "{app}\FreqEnforcer.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\FreqEnforcer.exe"; Description: "{cm:LaunchProgram,FreqEnforcer}"; Flags: nowait postinstall skipifsilent

[Code]
// Runs the uninstaller of an older version and waits for it. False if it is still there afterwards.
function RemoveOld(Root: Integer; Key, Args: String; Nsis: Boolean): Boolean;
var
  Exe, Dir: String;
  Code: Integer;
begin
  Result := True;
  if not RegQueryStringValue(Root, Key, 'UninstallString', Exe) then
    Exit;
  Delete(Exe, 1, 1);
  Exe := Copy(Exe, 1, Pos('"', Exe) - 1);
  if FileExists(Exe) then
  begin
    Dir := ExtractFileDir(Exe);
    // _?= makes an NSIS uninstaller wait instead of carrying on from a copy; it must come last, without quotes
    if Nsis then
      Args := Args + ' _?=' + Dir;
    Result := Exec(Exe, Args, Dir, SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
    if Result and Nsis then
    begin
      DeleteFile(Exe);
      RemoveDir(Dir);
    end;
  end
  else
    RegDeleteKeyIncludingSubkeys(Root, Key);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Done: Boolean;
  Dir: String;
begin
  Done := RemoveOld(HKCU64, '{#Nsis}', '/currentuser /S', True);
  if IsAdminInstallMode then
    Done := Done and RemoveOld(HKLM64, '{#Nsis}', '/allusers /S', True)
      and RemoveOld(HKLM64, '{#Inno}', '/VERYSILENT /NORESTART', False)
      and RemoveOld(HKLM32, '{#Inno}', '/VERYSILENT /NORESTART', False);
  // 2.0 registered "FreqEnforcer.exe --uninstall", which the new exe does not answer to
  if RegQueryStringValue(HKCU64, '{#Custom}', 'InstallLocation', Dir)
    and (CompareText(RemoveBackslash(Dir), RemoveBackslash(WizardDirValue)) = 0) then
    RegDeleteKeyIncludingSubkeys(HKCU64, '{#Custom}');
  if not Done then
    Result := 'The older FreqEnforcer could not be removed. Close it, uninstall it in Windows Settings, then run this setup again.';
end;
