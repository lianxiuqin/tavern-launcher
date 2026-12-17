; Tavern Launcher Windows 11 x64 Installer Script (Inno Setup 6 · S14)
; Satisfies Decisions #09 & #24:
; - Custom install directory (supports Chinese & spaces)
; - Independent optional Desktop shortcut & Start Menu shortcut
; - In-place upgrade preserving user data, pairing keys, environments, and fixed Node 24.24.0
; - Uninstall backup reminder without deleting user environment data directories

#ifndef AppVersion
  #define AppVersion "0.1.0-dev.1"
#endif
#ifndef OutName
  #define OutName "setup"
#endif
#ifndef OutDir
  #define OutDir "..\dist\installer"
#endif
#define AppName "Tavern Launcher"
#define AppPublisher "Tavern Launcher Contributors"
#define AppExeName "tavern-launcher.exe"

[Setup]
; Stable upgrade identity (finalize before first public release in S15)
AppId={{8E3C6B42-4D9F-4C5E-9A21-7D2B1F8E3A01}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={localappdata}\Programs\Tavern Launcher
DefaultGroupName={#AppName}
DisableDirPage=no
DisableProgramGroupPage=no
UsePreviousAppDir=yes
UsePreviousTasks=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutDir}
OutputBaseFilename={#OutName}
SetupIconFile=..\assets\icon\tavern-icon.ico
UninstallDisplayIcon={app}\{#AppExeName}
Compression=lzma2/normal
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "chinesesimp"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "快捷方式选项（可分别勾选）："; Flags: unchecked
Name: "startmenuicon"; Description: "创建开始菜单快捷方式"; GroupDescription: "快捷方式选项（可分别勾选）："

[Files]
Source: "{#DistDir}\windows-x64\tavern-launcher.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#DistDir}\windows-x64\tavern-daemon.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#DistDir}\windows-x64\tavern-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#DistDir}\windows-x64\tavern_core.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#NodeDir}\node.exe"; DestDir: "{app}\runtime"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\docs\USER_GUIDE_ZH_CN.md"; DestDir: "{app}"; DestName: "user-guide-zh-CN.md"; Flags: ignoreversion

[Icons]
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: startmenuicon
Name: "{group}\卸载 {#AppName}"; Filename: "{uninstallexe}"; Tasks: startmenuicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "启动 {#AppName}"; Flags: nowait postinstall skipifsilent

[Code]
function InitializeUninstall(): Boolean;
begin
  if UninstallSilent() then
  begin
    Result := True;
    exit;
  end;
  Result := MsgBox(
    '卸载 Tavern Launcher 前，请确认您已备份所有重要的酒馆角色、聊天记录与扩展数据。' + #13#10 +
    '卸载程序仅移除启动器本体与内置运行时，您的自定义环境数据目录将被保留。' + #13#10#13#10 +
    '确认继续卸载吗？',
    mbConfirmation, MB_YESNO) = IDYES;
end;
