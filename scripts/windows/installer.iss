; The Windows installer of MonoBox, compiled by package.ps1:
;
;   ISCC.exe /DSourceDir=<layout> /DArch=<x86_64|aarch64> /DOutputDir=<dir> installer.iss
;
; <layout> is bundle.sh's directory: monobox.exe, and helper\ with the helper and the core. The
; version comes from monobox.exe's version resource (crates/winres).
;
; Command line, besides Inno Setup's own: /LAUNCH starts MonoBox after a silent install, as the
; user who started Setup: a caller that starts Setup elevated gets an elevated MonoBox.
;
; Exit codes, besides Inno Setup's own: 100 when the files are installed but installing or
; updating the helper failed. A running MonoBox stops Setup with 7, after an error message unless
; /SUPPRESSMSGBOXES.

#ifndef SourceDir
  #error SourceDir is not defined
#endif
#ifndef OutputDir
  #error OutputDir is not defined
#endif
#ifndef Arch
  #error Arch is not defined
#endif
#if Arch == "x86_64"
  #define Architectures "x64os"
#elif Arch == "aarch64"
  #define Architectures "arm64"
#else
  #error Arch must be x86_64 or aarch64
#endif

#define AppExe SourceDir + "\monobox.exe"
#define AppVersion GetStringFileInfo(AppExe, "ProductVersion")
#define FileVersion GetVersionNumbersString(AppExe)

[Setup]
; Stays the same across versions and architectures: an install replaces the one before it.
AppId={{EBF70D41-4551-440D-A382-2EE55D061EE2}
AppName=MonoBox
AppVersion={#AppVersion}
AppVerName=MonoBox {#AppVersion}
AppPublisher=MonoBox
VersionInfoVersion={#FileVersion}
VersionInfoTextVersion={#AppVersion}
VersionInfoProductTextVersion={#AppVersion}
DefaultDirName={autopf}\monobox
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed={#Architectures}
ArchitecturesInstallIn64BitMode={#Architectures}
MinVersion=10.0
OutputDir={#OutputDir}
OutputBaseFilename=MonoBox-{#AppVersion}-windows-{#Arch}-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ShowLanguageDialog=auto
UninstallDisplayIcon={app}\monobox.exe
UninstallDisplayName=MonoBox

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "chinesesimplified"; MessagesFile: "ChineseSimplified.isl"

[CustomMessages]
english.HelperInstalling=Installing MonoBox Helper...
english.HelperFailed=monobox-helper.exe %1 failed. %2
english.PurgeData=Delete the profiles, settings, state and logs of MonoBox?
chinesesimplified.HelperInstalling=正在安装 MonoBox Helper…
chinesesimplified.HelperFailed=monobox-helper.exe %1 失败。%2
chinesesimplified.PurgeData=删除 MonoBox 的配置、设置、状态与日志？

[InstallDelete]
; Shipped only with some versions; upgrade copies whatever the helper directory holds.
Type: files; Name: "{app}\helper\libcronet.dll"

[Files]
Source: "{#SourceDir}\monobox.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\helper\*"; DestDir: "{app}\helper"; Flags: ignoreversion recursesubdirs

[UninstallDelete]
; Also when the helper's install created it before this installer did.
Type: dirifempty; Name: "{app}"

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Icons]
Name: "{autoprograms}\MonoBox"; Filename: "{app}\monobox.exe"
Name: "{autodesktop}\MonoBox"; Filename: "{app}\monobox.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\monobox.exe"; Description: "{cm:LaunchProgram,MonoBox}"; Flags: nowait postinstall runasoriginaluser; Check: Launch

[Code]
const
  GuiMutex = 'Local\dev.monobox.gui';
  SYNCHRONIZE = $00100000;
  ERROR_ACCESS_DENIED = 5;
  SilentWait = 10000;
  HelperFailedExitCode = 100;
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  ApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';
  RunValue = 'monobox';
  VerbKey = 'Software\Classes\*\shell\monobox.taildrop';

function OpenMutex(DesiredAccess: Cardinal; InheritHandle: Integer; Name: String): THandle;
  external 'OpenMutexW@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): Integer;
  external 'CloseHandle@kernel32.dll stdcall';
function GetShellWindow: HWND;
  external 'GetShellWindow@user32.dll stdcall';
function GetWindowThreadProcessId(Wnd: HWND; var ProcessId: Cardinal): Cardinal;
  external 'GetWindowThreadProcessId@user32.dll stdcall';

{ The GUI holds the mutex while it runs. One that another account created may deny access, which
  still means it runs. }
function GuiRunning: Boolean;
var
  Handle: THandle;
begin
  Handle := OpenMutex(SYNCHRONIZE, 0, GuiMutex);
  if Handle <> 0 then begin
    CloseHandle(Handle);
    Result := True;
  end else
    Result := DLLGetLastError = ERROR_ACCESS_DENIED;
end;

{ The GUI quits on its own: its exit stops the core and restores the system proxy, which closing
  it from outside would skip. A silent run waits for a GUI that is quitting, as the updater's. }
function GuiClosed(Silent: Boolean; RunningMessage: String): Boolean;
var
  Waited: Integer;
begin
  Result := False;
  Waited := 0;
  while GuiRunning do begin
    if Silent then begin
      if Waited >= SilentWait then begin
        Log('MonoBox is running');
        Exit;
      end;
      Sleep(250);
      Waited := Waited + 250;
    end else if MsgBox(FmtMessage(RunningMessage, ['MonoBox']), mbError, MB_OKCANCEL) <> IDOK then
      Exit;
  end;
  Result := True;
end;

var
  HelperFailed: Boolean;

{ Right before the files are replaced, so a MonoBox started while the wizard was open counts. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if GuiClosed(WizardSilent, SetupMessage(msgSetupAppRunningError)) then
    Result := ''
  else
    Result := FmtMessage(SetupMessage(msgSetupAppRunningError), ['MonoBox']);
end;

function Helper(Parameters: String): Boolean;
var
  ResultCode: Integer;
begin
  Result := Exec(ExpandConstant('{app}\helper\monobox-helper.exe'), Parameters, '', SW_HIDE, ewWaitUntilTerminated, ResultCode) and (ResultCode = 0);
  if not Result then
    Log(Format('monobox-helper.exe %s: exit code %d', [Parameters, ResultCode]));
end;

procedure HelperFailedMessage(Parameters: String);
begin
  MsgBox(FmtMessage(CustomMessage('HelperFailed'), [Parameters, ExpandConstant('{commonappdata}\monobox\logs\install.log')]), mbError, MB_OK);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ShellWindow: HWND;
  DesktopPid: Cardinal;
  Parameters: String;
begin
  if CurStep <> ssPostInstall then
    Exit;
  WizardForm.StatusLabel.Caption := CustomMessage('HelperInstalling');
  Parameters := 'upgrade';
  ShellWindow := GetShellWindow;
  DesktopPid := 0;
  if ShellWindow <> 0 then
    if GetWindowThreadProcessId(ShellWindow, DesktopPid) <> 0 then
      if DesktopPid <> 0 then
        Parameters := Parameters + ' --client-pid ' + IntToStr(DesktopPid);
  Log('monobox-helper.exe ' + Parameters);
  HelperFailed := not Helper(Parameters);
  if HelperFailed and not WizardSilent then
    HelperFailedMessage(Parameters);
end;

function GetCustomSetupExitCode: Integer;
begin
  if HelperFailed then
    Result := HelperFailedExitCode
  else
    Result := 0;
end;

function CommandLineHas(Switch: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), Switch) = 0 then
      Result := True;
end;

function Launch: Boolean;
begin
  Result := not WizardSilent or CommandLineHas('/LAUNCH');
end;

{ The login item and the Explorer verb the GUI wrote for this program, in the uninstalling
  account's registry. }
procedure RemoveUserRegistration;
var
  Exe, Value: String;
begin
  Exe := '"' + ExpandConstant('{app}\monobox.exe') + '"';
  if RegQueryStringValue(HKCU, RunKey, RunValue, Value) and (CompareText(Value, Exe + ' --at-login') = 0) then begin
    RegDeleteValue(HKCU, RunKey, RunValue);
    RegDeleteValue(HKCU, ApprovedKey, RunValue);
  end;
  if RegQueryStringValue(HKCU, VerbKey + '\command', '', Value) and (Pos(Lowercase(Exe + ' '), Lowercase(Value)) = 1) then
    RegDeleteKeyIncludingSubkeys(HKCU, VerbKey);
end;

{ usUninstall follows the last prompt and precedes the removal of the files; Abort stops the
  uninstall there. A failed helper uninstall keeps the files, so the uninstall can run again. }
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Purge: Boolean;
  Parameters: String;
begin
  if CurUninstallStep <> usUninstall then
    Exit;
  Purge := not UninstallSilent and
    (MsgBox(CustomMessage('PurgeData'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES);
  if not GuiClosed(UninstallSilent, SetupMessage(msgUninstallAppRunningError)) then
    Abort;
  Parameters := 'uninstall';
  if Purge then
    Parameters := Parameters + ' --purge';
  if not Helper(Parameters) then begin
    if not UninstallSilent then
      HelperFailedMessage(Parameters);
    Abort;
  end;
  RemoveUserRegistration;
  if Purge then begin
    DelTree(ExpandConstant('{userappdata}\monobox'), True, True, True);
    DelTree(ExpandConstant('{localappdata}\monobox'), True, True, True);
  end;
end;
