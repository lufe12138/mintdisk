; MintDisk Windows Native Installer (Inno Setup 6)
; 本文件必须始终保留 UTF-8 BOM (0xEF 0xBB 0xBF)，确保 Inno Setup 6 在所有区域设置下正确显示中文字符。
; 严格遵循 MintDisk 安全与低资源红线：
;   1. 默认当前用户免管理员安装（最小权限原则，一键静默升级无需 UAC 阻断）；
;   2. 绝不注册任何开机自启、后台服务或计划任务；
;   3. 升级与卸载前自动优雅结束正在托盘运行的 mintdisk.exe，杜绝“文件正在使用”报错；
;   4. 静默升级完成后自动重新打开新版 MintDisk 界面；
;   5. 卸载时自动清理安装目录、快捷方式与用户 PATH 项；是否清除配置/审计日志默认保留并尊重 /PURGEDATA 或交互确认。

#ifndef MyAppVersion
  #define MyAppVersion "0.2.0"
#endif

#ifndef MyBinaryPath
  #define MyBinaryPath "..\target\release\mintdisk.exe"
#endif

#ifndef MyOutputDir
  #define MyOutputDir "..\dist\windows"
#endif

#define MyAppName "MintDisk"
#define MyAppPublisher "MintDisk Contributors"
#define MyAppURL "https://github.com/lufe12138/mintdisk"
#define MyAppExeName "mintdisk.exe"

[Setup]
AppId={{7A4F1D68-92C3-4E5B-8B74-3C9E2A8F5D10}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/issues
AppUpdatesURL={#MyAppURL}/releases
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesEnvironment=yes
SetupIconFile=..\assets\logo\mintdisk.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName}
LicenseFile=..\LICENSE
OutputDir={#MyOutputDir}
OutputBaseFilename=MintDisk-{#MyAppVersion}-windows-x64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
CloseApplicationsFilter=*.exe
RestartApplications=no
DirExistsWarning=auto

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式 (Create a desktop shortcut)"; GroupDescription: "附加任务:"
Name: "addtopath"; Description: "将 mintdisk 命令加入用户 PATH 环境变量 (支持在终端直接运行 CLI)"; GroupDescription: "附加任务:"

[Files]
Source: "{#MyBinaryPath}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Comment: "MintDisk — 轻盈克制的磁盘分析、安全清理与软件卸载工具"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon; Comment: "MintDisk — 轻盈克制的磁盘分析、安全清理与软件卸载工具"

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "立即启动 MintDisk (Launch MintDisk)"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#MyAppExeName}"; Flags: nowait skipifnotsilent; Check: ShouldReopenUiAfterSilentUpdate

[Code]
function HasCommandLineSwitch(const SwitchName: string): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
  begin
    if CompareText(ParamStr(I), SwitchName) = 0 then
    begin
      Result := True;
      Break;
    end;
  end;
end;

function ShouldReopenUiAfterSilentUpdate(): Boolean;
begin
  Result := not HasCommandLineSwitch('/verysilent');
end;

procedure StopRunningMintDisk();
var
  ResultCode: Integer;
begin
  { 升级或卸载前清理仍在系统托盘驻留的旧版 mintdisk.exe，释放文件锁避免覆盖失败 }
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM mintdisk.exe /F', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(250);
end;

function NormalizePathEntry(const Value: string): string;
begin
  Result := Uppercase(RemoveBackslashUnlessRoot(Trim(Value)));
end;

procedure AddDirToUserPath(const DirToAdd: string);
var
  CurrentPath: string;
  Remainder: string;
  Entry: string;
  TargetNorm: string;
  SepPos: Integer;
  AlreadyPresent: Boolean;
  NewPath: string;
begin
  TargetNorm := NormalizePathEntry(DirToAdd);
  if TargetNorm = '' then
    Exit;

  CurrentPath := '';
  RegQueryStringValue(HKCU, 'Environment', 'Path', CurrentPath);

  AlreadyPresent := False;
  Remainder := CurrentPath;
  while Remainder <> '' do
  begin
    SepPos := Pos(';', Remainder);
    if SepPos > 0 then
    begin
      Entry := Copy(Remainder, 1, SepPos - 1);
      Delete(Remainder, 1, SepPos);
    end
    else
    begin
      Entry := Remainder;
      Remainder := '';
    end;

    if NormalizePathEntry(Entry) = TargetNorm then
    begin
      AlreadyPresent := True;
      Break;
    end;
  end;

  if AlreadyPresent then
    Exit;

  NewPath := Trim(CurrentPath);
  if (NewPath <> '') and (NewPath[Length(NewPath)] <> ';') then
    NewPath := NewPath + ';';
  NewPath := NewPath + RemoveBackslashUnlessRoot(Trim(DirToAdd));

  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', NewPath);
end;

procedure RemoveDirFromUserPath(const DirToRemove: string);
var
  CurrentPath: string;
  Remainder: string;
  Entry: string;
  TargetNorm: string;
  SepPos: Integer;
  RebuiltPath: string;
  Changed: Boolean;
begin
  TargetNorm := NormalizePathEntry(DirToRemove);
  if TargetNorm = '' then
    Exit;

  if not RegQueryStringValue(HKCU, 'Environment', 'Path', CurrentPath) then
    Exit;

  RebuiltPath := '';
  Changed := False;
  Remainder := CurrentPath;
  while Remainder <> '' do
  begin
    SepPos := Pos(';', Remainder);
    if SepPos > 0 then
    begin
      Entry := Copy(Remainder, 1, SepPos - 1);
      Delete(Remainder, 1, SepPos);
    end
    else
    begin
      Entry := Remainder;
      Remainder := '';
    end;

    if NormalizePathEntry(Entry) = TargetNorm then
    begin
      Changed := True;
    end
    else if Trim(Entry) <> '' then
    begin
      if RebuiltPath <> '' then
        RebuiltPath := RebuiltPath + ';';
      RebuiltPath := RebuiltPath + Trim(Entry);
    end;
  end;

  if Changed then
    RegWriteExpandStringValue(HKCU, 'Environment', 'Path', RebuiltPath);
end;

function PrepareToInstall(var NeedsRestart: Boolean): string;
begin
  StopRunningMintDisk();
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
  begin
    AddDirToUserPath(ExpandConstant('{app}'));
  end;
end;

function InitializeUninstall(): Boolean;
begin
  StopRunningMintDisk();
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: string;
begin
  if CurUninstallStep = usUninstall then
  begin
    RemoveDirFromUserPath(ExpandConstant('{app}'));
  end
  else if CurUninstallStep = usPostUninstall then
  begin
    DataDir := ExpandConstant('{localappdata}\MintDisk');
    if not DirExists(DataDir) then
      Exit;

    if UninstallSilent then
    begin
      if HasCommandLineSwitch('/purgedata') then
      begin
        DelTree(DataDir, True, True, True);
      end;
    end
    else
    begin
      if MsgBox(
        '是否同时删除 MintDisk 的用户配置、白名单与操作审计日志？' + #13#10 + #13#10 +
        '目录：' + DataDir + #13#10 + #13#10 +
        '建议选择「否」以保留清理审计历史记录。',
        mbConfirmation,
        MB_YESNO or MB_DEFBUTTON2
      ) = IDYES then
      begin
        DelTree(DataDir, True, True, True);
      end;
    end;
  end;
end;
