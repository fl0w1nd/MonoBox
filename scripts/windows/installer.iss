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
Type: files; Name: "{app}\helper\libcronet.dll"
Type: filesandordirs; Name: "{app}\docs"

[Files]
Source: "{#SourceDir}\monobox.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\helper\*"; DestDir: "{app}\helper"; Flags: ignoreversion recursesubdirs
Source: "{#SourceDir}\docs\*"; DestDir: "{app}\docs"; Flags: ignoreversion recursesubdirs

[UninstallDelete]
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
  { QUIT in crates/app-state/src/single_instance/windows.rs. }
  GuiQuit = $6D6E6271;
  WM_COPYDATA = $004A;
  SMTO_ABORTIFHUNG = $0002;
  SYNCHRONIZE = $00100000;
  ERROR_ACCESS_DENIED = 5;
  SilentWait = 10000;
  HelperFailedExitCode = 100;
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  ApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';
  RunValue = 'monobox';
  VerbKey = 'Software\Classes\*\shell\monobox.taildrop';

type
  { Inno Setup 6 runs as a 32-bit process, so ULONG_PTR and PVOID are 32 bits wide. }
  TCopyDataStruct = record
    dwData: LongWord;
    cbData: LongWord;
    lpData: LongWord;
  end;

function OpenMutex(DesiredAccess: Cardinal; InheritHandle: Integer; Name: String): THandle;
  external 'OpenMutexW@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): Integer;
  external 'CloseHandle@kernel32.dll stdcall';
function GetShellWindow: HWND;
  external 'GetShellWindow@user32.dll stdcall';
function GetWindowThreadProcessId(Wnd: HWND; var ProcessId: Cardinal): Cardinal;
  external 'GetWindowThreadProcessId@user32.dll stdcall';
function SendCopyData(Wnd: HWND; Msg: Cardinal; WParam: Longint; var Data: TCopyDataStruct;
  Flags, Timeout: Cardinal; var Answer: Cardinal): Longint;
  external 'SendMessageTimeoutW@user32.dll stdcall';

{ OpenMutex can fail with access denied for an existing mutex. }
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

function RequestGuiQuit: Boolean;
var
  Wnd: HWND;
  Data: TCopyDataStruct;
  Answer: Cardinal;
begin
  Wnd := FindWindowByClassName('dev.monobox.gui');
  Result := False;
  if Wnd <> 0 then begin
    Data.dwData := GuiQuit;
    Data.cbData := 0;
    Data.lpData := 0;
    Answer := 0;
    Result := (SendCopyData(Wnd, WM_COPYDATA, 0, Data, SMTO_ABORTIFHUNG, 3000, Answer) <> 0) and (Answer = 1);
  end;
  if Result then
    Log('MonoBox accepted the quit request')
  else
    Log('MonoBox did not accept the quit request');
end;

function GuiClosed(Silent: Boolean; RunningMessage: String): Boolean;
var
  Accepted: Boolean;
  Waited: Integer;
begin
  Result := True;
  if not GuiRunning then
    Exit;

  Accepted := RequestGuiQuit;
  Result := False;
  Waited := 0;
  while GuiRunning do begin
    if (Silent or Accepted) and (Waited < SilentWait) then begin
      Sleep(250);
      Waited := Waited + 250;
    end else if Silent then begin
      Log('MonoBox is running');
      Exit;
    end else if MsgBox(FmtMessage(RunningMessage, ['MonoBox']), mbError, MB_OKCANCEL) <> IDOK then
      Exit;
  end;
  Result := True;
end;

var
  HelperFailed: Boolean;

{ Inno Setup calls PrepareToInstall before its in-use file check. }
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

{ Inno Setup calls usUninstall before removing files. }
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
