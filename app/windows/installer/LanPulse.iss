; LanPulse Windows 安装包（Inno Setup 6）
; CI 用法：ISCC.exe /DMyAppVersion=0.1.0 installer\LanPulse.iss
#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif
#define MyAppName "LanPulse"
#define MyAppPublisher "LanPulse"
#define MyAppExeName "lanpulse_app.exe"

[Setup]
AppId={{8E4A1A4C-9E8D-4E6C-9B8A-5B6C7D8E9F01}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\Programs\LanPulse
DefaultGroupName=LanPulse
DisableProgramGroupPage=yes
OutputDir=..\..\..\dist\windows
OutputBaseFilename=LanPulse-Setup-x64
SetupIconFile=..\runner\resources\app_icon.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
PrivilegesRequired=lowest
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64
CloseApplications=yes
RestartApplications=no
UsePreviousAppDir=yes
UsePreviousGroup=yes

[Languages]
; Inno Setup 的英文就是 Default.isl；Languages 目录里没有 English.isl（只有其他语言翻译）。
; 不声明其他语言时，安装向导使用 Default.isl 的英文界面。
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加任务:"; Flags: unchecked
Name: "autostart"; Description: "开机自动启动 LanPulse"; GroupDescription: "附加任务:"; Flags: unchecked

[Files]
Source: "..\..\build\windows\x64\runner\Release\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\classic_send.reg"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\LanPulse"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\LanPulse"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "LanPulse"; ValueData: """{app}\{#MyAppExeName}"" --autostart"; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "启动 LanPulse"; Flags: nowait postinstall skipifsilent
