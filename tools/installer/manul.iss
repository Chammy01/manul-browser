; Manul per-user installer (Inno Setup 6). Build with tools/installer/build.ps1.
; Default-browser registration is intentionally absent until the app handles
; command-line URLs and single-instance forwarding.
#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef ExePath
  #error ExePath not defined. Use build.ps1.
#endif
#ifndef OutDir
  #define OutDir "."
#endif

[Setup]
AppId={{6F0B3C52-8D1E-4B7A-9C64-2E5A1D7F9B30}
AppName=Manul
AppVersion={#AppVersion}
AppPublisher=Sam Richard Jomento
AppPublisherURL=https://github.com/Chammy01/manul-browser
DefaultDirName={autopf}\Manul
DefaultGroupName=Manul
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\manul.exe
UninstallDisplayName=Manul
SetupIconFile=..\..\assets\manul.ico
LicenseFile=..\..\LICENSE
OutputDir={#OutDir}
OutputBaseFilename=ManulSetup-{#AppVersion}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked

[Files]
Source: "{#ExePath}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Manul"; Filename: "{app}\manul.exe"; AppUserModelID: "Manul.Browser"
Name: "{autodesktop}\Manul"; Filename: "{app}\manul.exe"; AppUserModelID: "Manul.Browser"; Tasks: desktopicon

[Run]
Filename: "{app}\manul.exe"; Description: "Launch Manul"; Flags: nowait postinstall skipifsilent

[Code]
var
  RemoveData: Boolean;

function WebView2Installed(): Boolean;
var
  V: String;
begin
  Result :=
    (RegQueryStringValue(HKLM, 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', V) and (V <> '') and (V <> '0.0.0.0')) or
    (RegQueryStringValue(HKCU, 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', V) and (V <> '') and (V <> '0.0.0.0'));
end;

function InitializeSetup(): Boolean;
begin
  Result := True;
  if not WebView2Installed() then
    if MsgBox('Manul needs the Microsoft Edge WebView2 Runtime, which was not found. It is preinstalled on Windows 11 and available from Microsoft.' + #13#10#13#10 + 'Install Manul anyway?', mbConfirmation, MB_YESNO) = IDNO then
      Result := False;
end;

function InitializeUninstall(): Boolean;
begin
  Result := True;
  RemoveData := False;
  if not UninstallSilent() then
    RemoveData := MsgBox('Also delete your Manul profile (history, bookmarks, passwords, session)?' + #13#10#13#10 + 'Choose No to keep it for a future install.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usPostUninstall) and RemoveData then
    DelTree(ExpandConstant('{localappdata}\Manul'), True, True, True);
end;
