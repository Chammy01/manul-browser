# Builds ManulSetup-<version>.exe from a release manul.exe, optionally the portable zip, and
# writes SHA256SUMS.txt for every artifact in the exact format the in-app updater requires
# ("<64 lowercase hex> *<name>", LF line endings, no BOM; see crates/app/src/update.rs).
# Usage: pwsh tools/installer/build.ps1 [-Exe E:\cargo-target\release\manul.exe] [-OutDir E:\cargo-target\dist\installer] [-Zip]
param(
  [string]$Exe = 'E:\cargo-target\release\manul.exe',
  [string]$OutDir = 'E:\cargo-target\dist\installer',
  [string]$Version = '0.1.8',
  # Also build manul-v<version>-win-x64.zip (manul.exe, LICENSE, README.txt at the root).
  [switch]$Zip
)
$ErrorActionPreference = 'Stop'
$repo = Resolve-Path "$PSScriptRoot\..\.."
$iscc = @("$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe") |
  Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 not found (winget install JRSoftware.InnoSetup).' }
if (-not (Test-Path $Exe)) { throw "manul.exe not found: $Exe" }
# v0.1.9 L6: refuse to package a binary built without Control Flow Guard.
& pwsh -NoProfile -File "$PSScriptRoot\..\check-cfg.ps1" -Exe $Exe
if ($LASTEXITCODE -ne 0) { throw "Control Flow Guard check failed for $Exe (see .cargo/config.toml)" }
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
& $iscc "/DAppVersion=$Version" "/DExePath=$((Resolve-Path $Exe).Path)" "/DOutDir=$OutDir" "$PSScriptRoot\manul.iss"
if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)" }
$artifacts = @(Join-Path $OutDir "ManulSetup-$Version.exe")

if ($Zip) {
  $stage = Join-Path $OutDir 'zip-stage'
  Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
  New-Item -ItemType Directory $stage | Out-Null
  Copy-Item $Exe (Join-Path $stage 'manul.exe')
  Copy-Item (Join-Path $repo 'LICENSE') $stage
  Copy-Item (Join-Path $repo 'README.txt') $stage
  $zipPath = Join-Path $OutDir "manul-v$Version-win-x64.zip"
  Remove-Item -Force $zipPath -ErrorAction SilentlyContinue
  Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zipPath -CompressionLevel Optimal
  Remove-Item -Recurse -Force $stage
  $artifacts += $zipPath
}

$lines = foreach ($file in $artifacts) {
  "{0} *{1}" -f (Get-FileHash $file -Algorithm SHA256).Hash.ToLower(), (Split-Path $file -Leaf)
}
$sums = ($lines -join "`n") + "`n"
[IO.File]::WriteAllText((Join-Path $OutDir 'SHA256SUMS.txt'), $sums, [Text.UTF8Encoding]::new($false))
$sums
