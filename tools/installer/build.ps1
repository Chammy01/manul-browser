# Builds ManulSetup-<version>.exe from a release manul.exe. One-shot; prints the SHA-256.
# Usage: pwsh tools/installer/build.ps1 [-Exe E:\cargo-target\release\manul.exe] [-OutDir E:\cargo-target\dist\installer]
param(
  [string]$Exe = 'E:\cargo-target\release\manul.exe',
  [string]$OutDir = 'E:\cargo-target\dist\installer',
  [string]$Version = '0.1.4'
)
$ErrorActionPreference = 'Stop'
$iscc = @("$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe") |
  Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 not found (winget install JRSoftware.InnoSetup).' }
if (-not (Test-Path $Exe)) { throw "manul.exe not found: $Exe" }
New-Item -ItemType Directory -Force $OutDir | Out-Null
& $iscc "/DAppVersion=$Version" "/DExePath=$((Resolve-Path $Exe).Path)" "/DOutDir=$OutDir" "$PSScriptRoot\manul.iss"
if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)" }
$out = Join-Path $OutDir "ManulSetup-$Version.exe"
"{0}  {1}" -f (Get-FileHash $out -Algorithm SHA256).Hash.ToLower(), (Split-Path $out -Leaf)
