# Downloads a published GitHub release with `gh release download` and verifies it:
# every SHA256SUMS.txt entry hashes correctly, SHA256SUMS.txt.sig verifies against
# the trusted keys in crates/app/src/update_keys.rs, and scriptlets-manifest.json
# (+ .sig) must be present and verify (unless -AllowNoManifest). Each download
# attempt uses a FRESH empty temp directory (up to 3 attempts; a truncated
# download has happened before, so files are never reused/patched in place).
# When -Tag is the latest release, the live releases/latest/download manifest is
# also byte-compared with the release manifest.
# Usage: pwsh tools/installer/verify-release.ps1 -Tag v0.2.1 [-DistDir E:\cargo-target\dist\installer] [-Repo Chammy01/manul-browser] [-AllowNoManifest] [-ReleaseSignExe <exe>] [-TestMode]
# -TestMode is an offline test hook only: it honors MANUL_TEST_TRUSTED_KEYS loudly.
param(
  [Parameter(Mandatory)][string]$Tag,
  [string]$DistDir,
  [string]$Repo = 'Chammy01/manul-browser',
  [switch]$AllowNoManifest,
  [string]$ReleaseSignExe,
  [switch]$TestMode
)
$ErrorActionPreference = 'Stop'
$repoRoot = Resolve-Path "$PSScriptRoot\..\.."
$ManifestName = 'scriptlets-manifest.json'
$ManifestSigName = 'scriptlets-manifest.json.sig'
$LiveManifestUrl = 'https://github.com/Chammy01/manul-browser/releases/latest/download/scriptlets-manifest.json'
$failures = [System.Collections.ArrayList]@()
$tempRoot = Join-Path ([IO.Path]::GetTempPath()) ("manul-verify-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $tempRoot | Out-Null

function Add-Failure([string]$Message) {
  Write-Host "FAIL: $Message"
  [void]$failures.Add($Message)
}

function Get-TrustedPublicKeys {
  if ($TestMode -and $env:MANUL_TEST_TRUSTED_KEYS) {
    Write-Warning 'TEST MODE: trusting keys from MANUL_TEST_TRUSTED_KEYS instead of crates/app/src/update_keys.rs (throwaway test keys only; never use for a real release).'
    return @($env:MANUL_TEST_TRUSTED_KEYS -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
  }
  if ($TestMode) { Write-Warning 'TEST MODE: MANUL_TEST_TRUSTED_KEYS is not set; falling back to keys parsed from crates/app/src/update_keys.rs.' }
  $text = Get-Content -Raw -LiteralPath (Join-Path $repoRoot 'crates/app/src/update_keys.rs')
  $keys = @()
  foreach ($m in [regex]::Matches($text, 'pub const (?:CURRENT|NEXT): &str = "([^"]*)";')) {
    if ($m.Groups[1].Value) { $keys += $m.Groups[1].Value }
  }
  return $keys
}

function Invoke-ReleaseSign([string[]]$ArgList) {
  $exePath = $null
  if ($ReleaseSignExe) { $exePath = $ReleaseSignExe }
  elseif ($env:MANUL_RELEASE_SIGN_EXE) { $exePath = $env:MANUL_RELEASE_SIGN_EXE }
  if ($exePath) {
    if (-not (Test-Path -LiteralPath $exePath)) { throw "release_sign exe not found: $exePath" }
    $output = & $exePath @ArgList 2>&1
  } else {
    Push-Location $repoRoot
    try { $output = & cargo run --quiet --locked --release -p manul --example release_sign -- @ArgList 2>&1 }
    finally { Pop-Location }
  }
  $code = $LASTEXITCODE
  $lines = @($output | ForEach-Object { "$_" })
  return @{ ExitCode = $code; Lines = $lines }
}

function Invoke-ReleaseSignChecked([string[]]$ArgList, [string]$What, [string]$Dir) {
  $r = Invoke-ReleaseSign $ArgList
  foreach ($line in $r.Lines) { Write-Host $line }
  if ($r.ExitCode -ne 0) { Add-Failure "release_sign $What failed for ${Dir}: $($r.Lines -join ' ')" }
  return $r.ExitCode -eq 0
}

function Get-LatestTag {
  try {
    $output = & gh release view --repo $Repo --json tagName 2>&1
    if ($LASTEXITCODE -ne 0) { return $null }
    $obj = (($output | ForEach-Object { "$_" }) -join "`n") | ConvertFrom-Json
    if ($obj.tagName) { return [string]$obj.tagName }
    return $null
  } catch { return $null }
}

function Test-ReleaseDir([string]$Dir, [string[]]$Trusted, [bool]$IsLatest) {
  $sumsPath = Join-Path $Dir 'SHA256SUMS.txt'
  $sumsSigPath = "$sumsPath.sig"
  $manPath = Join-Path $Dir $ManifestName
  $manSigPath = Join-Path $Dir $ManifestSigName

  if (-not (Test-Path -LiteralPath $sumsPath)) {
    Add-Failure "SHA256SUMS.txt missing in $Dir"
  } else {
    $sumsText = Get-Content -Raw -LiteralPath $sumsPath
    $entries = @($sumsText -split "`n" | ForEach-Object { $_.TrimEnd("`r") } | Where-Object { $_ })
    if ($entries.Count -eq 0) { Add-Failure 'SHA256SUMS.txt is empty' }
    foreach ($line in $entries) {
      if ($line -notmatch '^([0-9a-f]{64}) \*(.+)$') { Add-Failure "Malformed SHA256SUMS.txt line: $line"; continue }
      $expected = $Matches[1]; $name = $Matches[2]
      $filePath = Join-Path $Dir $name
      if (-not (Test-Path -LiteralPath $filePath)) { Add-Failure "File listed in SHA256SUMS.txt is missing: $name"; continue }
      $actual = (Get-FileHash -LiteralPath $filePath -Algorithm SHA256).Hash.ToLower()
      if ($actual -ne $expected) { Add-Failure "Hash mismatch for $name (expected $expected, got $actual)" }
      else { Write-Host "OK hash: $name" }
    }
    if (-not (Test-Path -LiteralPath $sumsSigPath)) {
      Add-Failure 'SHA256SUMS.txt.sig missing'
    } else {
      [void](Invoke-ReleaseSignChecked (@('verify', $sumsPath, $sumsSigPath) + $Trusted) 'verify (SHA256SUMS.txt)' $Dir)
    }
  }

  $hasManifest = (Test-Path -LiteralPath $manPath) -and (Test-Path -LiteralPath $manSigPath)
  if (-not $hasManifest) {
    if ($AllowNoManifest) {
      Write-Warning "No scriptlet manifest assets in $Dir (-AllowNoManifest given)."
    } else {
      Add-Failure "Scriptlet manifest assets missing in $Dir (expected $ManifestName + $ManifestSigName; every release must attach them, or pass -AllowNoManifest)"
    }
  } else {
    [void](Invoke-ReleaseSignChecked (@('manifest-verify', $manPath, $manSigPath) + $Trusted) 'manifest-verify' $Dir)
  }

  if ($DistDir) {
    if (-not (Test-Path -LiteralPath $DistDir)) {
      Add-Failure "DistDir not found: $DistDir"
    } else {
      $releaseFiles = @{};
      Get-ChildItem -LiteralPath $Dir -File | ForEach-Object { $releaseFiles[$_.Name] = $_.FullName }
      foreach ($distFile in (Get-ChildItem -LiteralPath $DistDir -File)) {
        if ($releaseFiles.ContainsKey($distFile.Name)) {
          $a = (Get-FileHash -LiteralPath $releaseFiles[$distFile.Name] -Algorithm SHA256).Hash
          $b = (Get-FileHash -LiteralPath $distFile.FullName -Algorithm SHA256).Hash
          if ($a -ne $b) { Add-Failure "DistDir byte mismatch for $($distFile.Name)" }
          else { Write-Host "OK dist compare: $($distFile.Name)" }
        }
      }
    }
  }

  if ($IsLatest) {
    if ($hasManifest) {
      $livePath = Join-Path $tempRoot ("live-manifest-" + [guid]::NewGuid().ToString('N') + '.json')
      try {
        Invoke-WebRequest -Uri $LiveManifestUrl -OutFile $livePath
        $liveHash = (Get-FileHash -LiteralPath $livePath -Algorithm SHA256).Hash
        $relHash = (Get-FileHash -LiteralPath $manPath -Algorithm SHA256).Hash
        if ($liveHash -ne $relHash) { Add-Failure "Live releases/latest/download/$ManifestName differs from the $Tag manifest" }
        else { Write-Host "OK live manifest byte-compare ($Tag is the latest release)" }
      } catch {
        Add-Failure "Could not download live manifest from $LiveManifestUrl : $($_.Exception.Message)"
      }
    } elseif (-not $AllowNoManifest) {
      # Already recorded as a failure above.
    } else {
      Write-Warning "Tag $Tag is the latest release but carries no manifest (-AllowNoManifest); skipping the live byte-compare."
    }
  } else {
    Write-Host "Tag $Tag is not the latest release; skipping the live releases/latest/download byte-compare."
  }
}

try {
  $trusted = @(Get-TrustedPublicKeys)
  if ($trusted.Count -eq 0) { throw 'No trusted public keys found in crates/app/src/update_keys.rs (refusing to proceed).' }
  if ($DistDir -and -not (Test-Path -LiteralPath $DistDir)) { throw "DistDir not found: $DistDir" }
  $latestTag = Get-LatestTag
  $isLatest = ($null -ne $latestTag -and $latestTag -eq $Tag)
  if ($null -eq $latestTag) { Write-Warning 'Could not determine the latest release tag via gh; skipping the live byte-compare.' }

  $passed = $false
  $passedDir = $null
  for ($attempt = 1; $attempt -le 3 -and -not $passed; $attempt++) {
    $attemptDir = Join-Path $tempRoot ("attempt-$attempt-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory $attemptDir | Out-Null
    Write-Host "Attempt $attempt`: gh release download $Tag --repo $Repo -> $attemptDir"
    $ghOutput = & gh release download $Tag --repo $Repo --dir $attemptDir 2>&1
    $ghCode = $LASTEXITCODE
    foreach ($line in @($ghOutput | ForEach-Object { "$_" })) { Write-Host $line }
    if ($ghCode -ne 0) {
      Add-Failure "gh release download failed on attempt $attempt (exit $ghCode)"
    } else {
      $before = $failures.Count
      Test-ReleaseDir $attemptDir $trusted $isLatest
      if ($failures.Count -eq $before) { $passed = $true; $passedDir = $attemptDir }
    }
    if (-not $passed -and $attempt -lt 3) {
      Write-Host "Attempt $attempt did not verify; discarding it and retrying in a fresh directory."
      Remove-Item -Recurse -Force -LiteralPath $attemptDir -ErrorAction SilentlyContinue
    }
  }

  if (-not $passed) {
    Write-Host ''
    Write-Host "FAIL: release $Tag did not verify ($Repo):"
    foreach ($f in $failures) { Write-Host "  - $f" }
    exit 1
  }
  Write-Host ''
  Write-Host "PASS: release $Tag verified (assets in $passedDir; temp downloads are removed on exit)."
  exit 0
} finally {
  if (Test-Path -LiteralPath $tempRoot) { Remove-Item -Recurse -Force -LiteralPath $tempRoot -ErrorAction SilentlyContinue }
}
