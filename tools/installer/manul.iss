; Manul per-user installer (Inno Setup 6). Build with tools/installer/build.ps1.
; Registers Manul under Windows Settings > Default apps (HKCU only; never writes UserChoice).
#ifndef AppVersion
  #define AppVersion "0.1.10"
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
ChangesAssociations=yes

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked

[Files]
Source: "{#ExePath}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Manul"; Filename: "{app}\manul.exe"; AppUserModelID: "Manul.Browser"
Name: "{autodesktop}\Manul"; Filename: "{app}\manul.exe"; AppUserModelID: "Manul.Browser"; Tasks: desktopicon

[Registry]
; Default apps registration (per user). The user selects Manul in Settings.
Root: HKCU; Subkey: "Software\Classes\ManulHTML"; ValueType: string; ValueName: ""; ValueData: "Manul HTML Document"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\ManulHTML\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\manul.exe,0"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\ManulHTML\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\manul.exe"" ""%1"""; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\ManulURL"; ValueType: string; ValueName: ""; ValueData: "Manul URL"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\ManulURL"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\ManulURL\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\manul.exe,0"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\ManulURL\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\manul.exe"" ""%1"""; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Manul"; ValueType: string; ValueName: ""; ValueData: "Manul"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Manul\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Manul"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Manul\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Manul, a private and fast web browser"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Manul\Capabilities"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: "{app}\manul.exe,0"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Manul\Capabilities\URLAssociations"; ValueType: string; ValueName: "http"; ValueData: "ManulURL"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Manul\Capabilities\URLAssociations"; ValueType: string; ValueName: "https"; ValueData: "ManulURL"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Manul\Capabilities\FileAssociations"; ValueType: string; ValueName: ".html"; ValueData: "ManulHTML"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Manul\Capabilities\FileAssociations"; ValueType: string; ValueName: ".htm"; ValueData: "ManulHTML"
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Manul\Capabilities\StartMenu"; ValueType: string; ValueName: ""; ValueData: "Manul"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Clients\StartMenuInternet\Manul\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\manul.exe"""; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Manul"; ValueData: "Software\Clients\StartMenuInternet\Manul\Capabilities"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\manul.exe"; Description: "Launch Manul"; Flags: nowait postinstall skipifsilent
Filename: "ms-settings:defaultapps"; Description: "Open Windows Default apps to make Manul your default browser"; Flags: shellexec postinstall skipifsilent unchecked
; In-app update (v0.1.6): Manul has already exited and runs us with /SILENT ... /MANULUPDATE=1.
; Deliberately no skipifsilent/postinstall: it must run in silent mode. Restart Manager cannot
; relaunch Manul here (it closed nothing), so RestartApplications stays no.
Filename: "{app}\manul.exe"; Flags: nowait; Check: IsSelfUpdate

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

function IsSelfUpdate(): Boolean;
begin
  Result := ExpandConstant('{param:MANULUPDATE|0}') = '1';
end;

function InitializeSetup(): Boolean;
begin
  Result := True;
  // Suppressible so /SUPPRESSMSGBOXES (in-app update) takes the default: Yes.
  if not WebView2Installed() then
    if SuppressibleMsgBox('Manul needs the Microsoft Edge WebView2 Runtime, which was not found. It is preinstalled on Windows 11 and available from Microsoft.' + #13#10#13#10 + 'Install Manul anyway?', mbConfirmation, MB_YESNO, IDYES) = IDNO then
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
