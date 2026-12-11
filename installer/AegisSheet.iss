; AegisSheet Windows Installer Script (Inno Setup 6)
; Compiles cleanly with:
;   ISCC.exe /DAppVersion=2.0.0 /DBuildDir=..\stage /DOutDir=..\dist installer\AegisSheet.iss
; BuildDir holds the Rust exes under their installed names (see the release workflow):
;   aegis-gui.exe -> aegis_gui.exe, aegis.exe -> aegis_cli.exe, aegis-mcp.exe -> aegis_mcp_server.exe
; Optional: pass /DHAVE_KOREAN when Inno Setup's Languages\Korean.isl is installed.

#ifndef AppVersion
  #define AppVersion "2.0.0"
#endif
#ifndef AppLabel
  #define AppLabel "v" + AppVersion
#endif
#ifndef BuildDir
  #define BuildDir "..\stage"
#endif
#ifndef RepoDir
  #define RepoDir ".."
#endif
#ifndef OutDir
  #define OutDir ".."
#endif

#define AppName "AegisSheet"
#define AppPublisher "AegisSheet"
#define AppURL "https://github.com/gitUserKHS/AegisSheet"
#define AppExeName "aegis_gui.exe"
#define AppAssocName "AegisSheet Workbook"
#define AppAssocExt ".aegis"
#define AppAssocKey "AegisSheet.Workbook"

[Setup]
AppId={{8E9B3F24-4A7C-4D1E-9B6F-7C2A1E5D8A91}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppLabel}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}/issues
AppUpdatesURL={#AppURL}/releases
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
LicenseFile={#RepoDir}\LICENSE
; Install per-user by default (no admin UAC prompt required), with optional choice for all users
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesAssociations=yes
SetupIconFile={#RepoDir}\assets\aegis.ico
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
OutputDir={#OutDir}
OutputBaseFilename=AegisSheet-{#AppLabel}-win-x64-setup
CloseApplications=yes
RestartApplications=no

[Languages]
#ifdef HAVE_KOREAN
Name: "korean"; MessagesFile: "compiler:Languages\Korean.isl"
#endif
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
english.AssocAegis=Associate .aegis files with AegisSheet
#ifdef HAVE_KOREAN
korean.AssocAegis=.aegis 파일을 AegisSheet에 연결 (더블클릭으로 열기)
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "assoc_aegis"; Description: "{cm:AssocAegis}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#BuildDir}\aegis_gui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\aegis_cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\aegis_mcp_server.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoDir}\AegisSheet.bat"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoDir}\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\{#AppExeName}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Registry]
; File association for .aegis (HKA automatically targets HKCU for per-user or HKLM for all-users)
Root: HKA; Subkey: "Software\Classes\{#AppAssocExt}"; ValueType: string; ValueName: ""; ValueData: "{#AppAssocKey}"; Flags: uninsdeletevalue; Tasks: assoc_aegis
Root: HKA; Subkey: "Software\Classes\{#AppAssocExt}\OpenWithProgids"; ValueType: string; ValueName: "{#AppAssocKey}"; ValueData: ""; Flags: uninsdeletevalue; Tasks: assoc_aegis
Root: HKA; Subkey: "Software\Classes\{#AppAssocKey}"; ValueType: string; ValueName: ""; ValueData: "{#AppAssocName}"; Flags: uninsdeletekey; Tasks: assoc_aegis
Root: HKA; Subkey: "Software\Classes\{#AppAssocKey}\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExeName}"",0"; Tasks: assoc_aegis
Root: HKA; Subkey: "Software\Classes\{#AppAssocKey}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExeName}"" ""%1"""; Tasks: assoc_aegis
; Register as an optional "Open with" candidate for .xlsx / .csv without hijacking Excel's default
Root: HKA; Subkey: "Software\Classes\Applications\{#AppExeName}"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "{#AppName}"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\{#AppExeName}\SupportedTypes"; ValueType: string; ValueName: ".aegis"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\{#AppExeName}\SupportedTypes"; ValueType: string; ValueName: ".xlsx"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\{#AppExeName}\SupportedTypes"; ValueType: string; ValueName: ".xlsm"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\{#AppExeName}\SupportedTypes"; ValueType: string; ValueName: ".csv"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\{#AppExeName}\SupportedTypes"; ValueType: string; ValueName: ".jsonl"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\{#AppExeName}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExeName}"" ""%1"""
; App Paths so Start/Run "aegis_gui" resolves cleanly
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\{#AppExeName}"; ValueType: string; ValueName: ""; ValueData: "{app}\{#AppExeName}"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\{#AppExeName}"; ValueType: string; ValueName: "Path"; ValueData: "{app}"

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#AppExeName}"; Flags: nowait postinstall; Check: IsAutoUpdate

[Code]
var
  ProfilePage: TInputOptionWizardPage;

function IsAutoUpdate(): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
  begin
    if CompareText(ParamStr(I), '/AUTOUPDATE') = 0 then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

procedure InitializeWizard();
begin
  ProfilePage := CreateInputOptionPage(
    wpSelectTasks,
    '기능 프로필 선택 (Feature Profile)',
    '처음 실행할 때 표시할 내장 기능 패키지를 고르세요.',
    '설치되는 프로그램 파일은 같으며, 설치 후에도 설정 → 기능 패키지에서 언제든 바꿀 수 있습니다.',
    True,
    False
  );
  ProfilePage.Add('전체 (권장) — Core + AI + STEM + 계량경제 + DB(Access) + BI + Stata + MATLAB');
  ProfilePage.Add('기본 — Core만 (가벼운 메뉴와 엑셀 호환 함수)');
  ProfilePage.Add('연구 — Core + STEM + 계량경제 + Stata + MATLAB');
  ProfilePage.Add('사무 — Core + DB + BI');
  ProfilePage.SelectedValueIndex := 0;
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := (PageID = ProfilePage.ID) and IsAutoUpdate();
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  SettingsDir, SettingsFile, PackagesLine, Existing: String;
  AnsiBuf: AnsiString;
begin
  if (CurStep = ssPostInstall) and (not IsAutoUpdate()) then
  begin
    case ProfilePage.SelectedValueIndex of
      1: PackagesLine := 'packages=core';
      2: PackagesLine := 'packages=core,stem,econ,stata,matlab';
      3: PackagesLine := 'packages=core,db,bi';
    else
      PackagesLine := 'packages=core,ai,stem,econ,db,bi,stata,matlab';
    end;
    SettingsDir := ExpandConstant('{localappdata}\AegisSheet');
    SettingsFile := SettingsDir + '\settings.txt';
    ForceDirectories(SettingsDir);
    if FileExists(SettingsFile) then
    begin
      if LoadStringFromFile(SettingsFile, AnsiBuf) then
      begin
        Existing := String(AnsiBuf);
        if Pos('packages=', Existing) = 0 then
          SaveStringToFile(SettingsFile, #10 + PackagesLine + #10, True);
      end;
    end
    else
      SaveStringToFile(SettingsFile, PackagesLine + #10, False);
  end;
end;
