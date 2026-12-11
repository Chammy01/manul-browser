# Builds ManulSetup-<version>.exe from a release manul.exe, optionally the portable zip, and
# writes SHA256SUMS.txt for every artifact in the exact format the in-app updater requires
# ("<64 lowercase hex> *<name>", LF line endings, no BOM; see crates/app/src/update.rs).
# Also stages scriptlets-manifest.json + .sig (see -ScriptletsMode below); the manifest
# files are NEVER listed in SHA256SUMS.txt (they have their own signature/domain).
# Usage: pwsh tools/installer/build.ps1 [-Exe E:\cargo-target\release\manul.exe] [-OutDir E:\cargo-target\dist\installer] [-Zip]
#   [-SigningKey <path>] [-RequireSignature:$true] [-ScriptletsMode Carry|Generate|Skip]
#   [-PreviousManifestDir <dir>] [-NoScriptlets] [-ScriptletsUbo v] [-ScriptletsCommit sha]
#   [-ScriptletsSequence n] [-Force] [-AllowFirstManifest] [-ScriptletsFromDir <dir>]
#   [-ScriptletsPinFile <file>] [-ReleaseSignExe <exe>] [-TestMode]
# -TestMode is an offline test hook only: it skips Inno Setup/CFG, creates a dummy
# installer artifact if needed, and (only then) honors MANUL_TEST_TRUSTED_KEYS.
param(
  [string]$Exe = 'E:\cargo-target\release\manul.exe',
  [string]$OutDir = 'E:\cargo-target\dist\installer',
  [string]$Version = '0.2.2',
  # Also build manul-v<version>-win-x64.zip (manul.exe, LICENSE, README.txt at the root).
  [switch]$Zip,
  # Path to the offline release private key (base64 seed file from `release_sign keygen`).
  [string]$SigningKey,
  # Fail when no -SigningKey is given (an unsigned release is rejected by 0.1.9+ updaters).
  # Pass -RequireSignature:$false only for local test builds.
  [bool]$RequireSignature = $true,
  # Carry: reuse the currently published manifest bytes. Generate: sign a new
  # manifest at the pin sequence. Skip: produce no manifest assets.
  [ValidateSet('Carry', 'Generate', 'Skip')][string]$ScriptletsMode = 'Carry',
  # Offline source directory holding scriptlets-manifest.json (+ .sig) for
  # Carry (and as the published reference for Generate).
  [string]$PreviousManifestDir,
  # Alias of -ScriptletsMode Skip. Refused when -RequireSignature is true.
  [switch]$NoScriptlets,
  # One-off overrides of tools/installer/scriptlets-pin.json. Printed as
  # WARNING lines and never written back to the pin file.
  [string]$ScriptletsUbo,
  [string]$ScriptletsCommit,
  [int]$ScriptletsSequence = 0,
  # Allow replacing existing scriptlets-manifest.json/.sig in -OutDir.
  [switch]$Force,
  # Generate only: allow sequence 1 when no published manifest is reachable.
  [switch]$AllowFirstManifest,
  # Generate only: read uBO files from this local directory (release_sign
  # --from-dir) instead of downloading them. Intended for fixtures/tests.
  [string]$ScriptletsFromDir,
  [string]$ScriptletsPinFile,
  # Path to a prebuilt release_sign exe. Falls back to $env:MANUL_RELEASE_SIGN_EXE,
  # then to `cargo run --locked --release -p manul --example release_sign`.
  [string]$ReleaseSignExe,
  # Offline test hook (see header). Honors MANUL_TEST_TRUSTED_KEYS loudly.
  [switch]$TestMode
)
$ErrorActionPreference = 'Stop'
$repo = Resolve-Path "$PSScriptRoot\..\.."
$ManifestName = 'scriptlets-manifest.json'
$ManifestSigName = 'scriptlets-manifest.json.sig'
$ManifestUrl = 'https://github.com/Chammy01/manul-browser/releases/latest/download/scriptlets-manifest.json'
$ManifestSigUrl = 'https://github.com/Chammy01/manul-browser/releases/latest/download/scriptlets-manifest.json.sig'
$MaxManifestBytes = 64 * 1024
$MaxSigBytes = 256
$stageDir = $null
$createdManifestFiles = @()

function Get-TrustedPublicKeys {
  if ($TestMode -and $env:MANUL_TEST_TRUSTED_KEYS) {
    Write-Warning 'TEST MODE: trusting keys from MANUL_TEST_TRUSTED_KEYS instead of crates/app/src/update_keys.rs (throwaway test keys only; never use for a real release).'
    return @($env:MANUL_TEST_TRUSTED_KEYS -split ',' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
  }
  if ($TestMode) { Write-Warning 'TEST MODE: MANUL_TEST_TRUSTED_KEYS is not set; falling back to keys parsed from crates/app/src/update_keys.rs.' }
  $text = Get-Content -Raw -LiteralPath (Join-Path $repo 'crates/app/src/update_keys.rs')
  $keys = @()
  foreach ($m in [regex]::Matches($text, 'pub const (?:CURRENT|NEXT): &str = "([^"]*)";')) {
    if ($m.Groups[1].Value) { $keys += $m.Groups[1].Value }
  }
  return $keys
}

function Get-MinManifestSequence {
  $text = Get-Content -Raw -LiteralPath (Join-Path $repo 'crates/shields/src/library/manifest.rs')
  $m = [regex]::Match($text, 'MIN_MANIFEST_SEQUENCE\s*:\s*u64\s*=\s*(\d+)\s*;')
  if (-not $m.Success) { throw 'Cannot parse MIN_MANIFEST_SEQUENCE from crates/shields/src/library/manifest.rs.' }
  return [long]$m.Groups[1].Value
}

function Assert-ValidUboVersion([string]$Value, [string]$What) {
  if (-not $Value -or $Value.Length -gt 32 -or $Value -notmatch '^[A-Za-z0-9._-]+$') {
    throw "$What is not a valid uBO version string: '$Value'"
  }
}

function Assert-ValidCommit([string]$Value, [string]$What) {
  if ($Value -notmatch '^[0-9a-f]{40}$') { throw "$What must be 40 lowercase hex characters: '$Value'" }
}

function Read-ScriptletsPin([string]$Path) {
  if (-not (Test-Path -LiteralPath $Path)) { throw "Scriptlets pin file not found: $Path" }
  $raw = Get-Content -Raw -LiteralPath $Path
  try { $obj = $raw | ConvertFrom-Json -ErrorAction Stop }
  catch { throw "Scriptlets pin file $Path is not valid JSON: $($_.Exception.Message)" }
  if ($null -eq $obj -or $obj -is [string] -or $obj -is [array]) { throw "Scriptlets pin file $Path must be a JSON object with exactly ubo_version, commit, sequence." }
  $names = @($obj.PSObject.Properties.Name | Sort-Object)
  if (($names -join ',') -ne 'commit,sequence,ubo_version') {
    throw "Scriptlets pin file $Path must contain exactly ubo_version, commit, sequence (got: $($names -join ', '))."
  }
  if ($obj.ubo_version -isnot [string]) { throw 'Pin ubo_version must be a string.' }
  Assert-ValidUboVersion $obj.ubo_version 'Pin ubo_version'
  if ($obj.commit -isnot [string]) { throw 'Pin commit must be a string.' }
  Assert-ValidCommit $obj.commit 'Pin commit'
  if ($obj.sequence -is [string] -or $obj.sequence -is [bool] -or "$($obj.sequence)" -notmatch '^\d+$') {
    throw "Pin sequence must be an integer >= 1: '$($obj.sequence)'"
  }
  $seq = [long]$obj.sequence
  if ($seq -lt 1) { throw "Pin sequence must be an integer >= 1: $seq" }
  return @{ UboVersion = [string]$obj.ubo_version; Commit = [string]$obj.commit; Sequence = $seq }
}

function Invoke-ReleaseSign([string[]]$ArgList) {
  $exePath = $null
  if ($ReleaseSignExe) { $exePath = $ReleaseSignExe }
  elseif ($env:MANUL_RELEASE_SIGN_EXE) { $exePath = $env:MANUL_RELEASE_SIGN_EXE }
  if ($exePath) {
    if (-not (Test-Path -LiteralPath $exePath)) { throw "release_sign exe not found: $exePath" }
    $output = & $exePath @ArgList 2>&1
  } else {
    Push-Location $repo
    try { $output = & cargo run --quiet --locked --release -p manul --example release_sign -- @ArgList 2>&1 }
    finally { Pop-Location }
  }
  $code = $LASTEXITCODE
  $lines = @($output | ForEach-Object { "$_" })
  return @{ ExitCode = $code; Lines = $lines }
}

function Invoke-ReleaseSignChecked([string[]]$ArgList, [string]$What) {
  $r = Invoke-ReleaseSign $ArgList
  foreach ($line in $r.Lines) { Write-Host $line }
  if ($r.ExitCode -ne 0) { throw "release_sign $What failed ($($r.ExitCode))" }
  return $r
}

function Assert-ManifestSizes([string]$ManifestPath, [string]$SigPath) {
  $mLen = (Get-Item -LiteralPath $ManifestPath).Length
  if ($mLen -gt $MaxManifestBytes) { throw "Scriptlet manifest $ManifestPath is $mLen bytes, over the $MaxManifestBytes byte cap." }
  $sLen = (Get-Item -LiteralPath $SigPath).Length
  if ($sLen -gt $MaxSigBytes) { throw "Scriptlet manifest signature $SigPath is $sLen bytes, over the $MaxSigBytes byte cap." }
}

function Get-ManifestSequence([string]$ManifestPath) {
  try { $o = Get-Content -Raw -LiteralPath $ManifestPath | ConvertFrom-Json -ErrorAction Stop }
  catch { throw "Cannot parse manifest $ManifestPath as JSON: $($_.Exception.Message)" }
  if ($null -eq $o.sequence -or "$($o.sequence)" -notmatch '^\d+$') { throw "Manifest $ManifestPath has no integer sequence." }
  return [long]$o.sequence
}

function Get-PublishedManifest([string]$DestManifest, [string]$DestSig, [string[]]$Trusted) {
  # Fetch (or copy from -PreviousManifestDir) the published manifest into
  # $DestManifest/$DestSig, verify it, and return its sequence.
  if ($PreviousManifestDir) {
    $srcMan = Join-Path $PreviousManifestDir $ManifestName
    $srcSig = Join-Path $PreviousManifestDir $ManifestSigName
    if (-not (Test-Path -LiteralPath $srcMan)) { throw "Previous manifest not found: $srcMan" }
    if (-not (Test-Path -LiteralPath $srcSig)) { throw "Previous manifest signature not found: $srcSig" }
    Copy-Item -LiteralPath $srcMan -Destination $DestManifest
    Copy-Item -LiteralPath $srcSig -Destination $DestSig
  } else {
    Invoke-WebRequest -Uri $ManifestUrl -OutFile $DestManifest
    Invoke-WebRequest -Uri $ManifestSigUrl -OutFile $DestSig
  }
  Assert-ManifestSizes $DestManifest $DestSig
  $null = Invoke-ReleaseSignChecked (@('manifest-verify', $DestManifest, $DestSig) + $Trusted) 'manifest-verify (published)'
  return Get-ManifestSequence $DestManifest
}

try {
  if ($NoScriptlets) {
    if ($PSBoundParameters.ContainsKey('ScriptletsMode') -and $ScriptletsMode -ne 'Skip') {
      throw "-NoScriptlets conflicts with -ScriptletsMode $ScriptletsMode (use Skip or omit -NoScriptlets)."
    }
    $ScriptletsMode = 'Skip'
  }
  if ($ScriptletsMode -eq 'Skip' -and $RequireSignature) {
    throw '-NoScriptlets / -ScriptletsMode Skip refused with -RequireSignature: a signed release must attach scriptlets-manifest.json + .sig (omit it, or pass -RequireSignature:$false only for a local test build).'
  }

  $iscc = $null
  if (-not $TestMode) {
    $iscc = @("$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe") |
      Where-Object { Test-Path $_ } | Select-Object -First 1
    if (-not $iscc) { throw 'Inno Setup 6 not found (winget install JRSoftware.InnoSetup).' }
  } else {
    Write-Warning 'TEST MODE: skipping the Inno Setup presence check and installer build.'
  }
  if (-not (Test-Path $Exe)) {
    if ($TestMode) {
      $exeParent = Split-Path -Parent $Exe
      if ($exeParent) { New-Item -ItemType Directory -Force $exeParent | Out-Null }
      [IO.File]::WriteAllText($Exe, 'test dummy manul.exe (TestMode only)')
      Write-Warning "TEST MODE: created dummy exe at $Exe."
    } else {
      throw "manul.exe not found: $Exe"
    }
  }
  if ($RequireSignature -and -not $SigningKey) { throw 'No -SigningKey given: 0.1.9+ updaters reject unsigned releases (use -RequireSignature:$false for a local test build).' }
  if ($SigningKey -and -not (Test-Path $SigningKey)) { throw "Signing key file not found: $SigningKey" }

  # --- Scriptlets pin + effective values -----------------------------------
  $pinFile = $ScriptletsPinFile
  if (-not $pinFile) { $pinFile = Join-Path $PSScriptRoot 'scriptlets-pin.json' }
  $pinUbo = $null; $pinCommit = $null; $pinSequence = 0
  $trusted = @()
  if ($ScriptletsMode -ne 'Skip') {
    $pin = Read-ScriptletsPin $pinFile
    $pinUbo = $pin.UboVersion; $pinCommit = $pin.Commit; $pinSequence = $pin.Sequence
    if ($PSBoundParameters.ContainsKey('ScriptletsUbo')) {
      Assert-ValidUboVersion $ScriptletsUbo '-ScriptletsUbo override'
      Write-Warning "SCRIPTLETS OVERRIDE: -ScriptletsUbo '$ScriptletsUbo' overrides the pin file ($pinFile); the pin file is NOT updated."
      $pinUbo = $ScriptletsUbo
    }
    if ($PSBoundParameters.ContainsKey('ScriptletsCommit')) {
      Assert-ValidCommit $ScriptletsCommit '-ScriptletsCommit override'
      Write-Warning "SCRIPTLETS OVERRIDE: -ScriptletsCommit '$ScriptletsCommit' overrides the pin file ($pinFile); the pin file is NOT updated."
      $pinCommit = $ScriptletsCommit
    }
    if ($PSBoundParameters.ContainsKey('ScriptletsSequence')) {
      if ($ScriptletsSequence -lt 1) { throw "-ScriptletsSequence override must be >= 1: $ScriptletsSequence" }
      Write-Warning "SCRIPTLETS OVERRIDE: -ScriptletsSequence $ScriptletsSequence overrides the pin file ($pinFile); the pin file is NOT updated."
      $pinSequence = [long]$ScriptletsSequence
    }
    if ($PreviousManifestDir -and -not (Test-Path -LiteralPath $PreviousManifestDir)) { throw "Previous manifest directory not found: $PreviousManifestDir" }
    if ($ScriptletsFromDir -and -not (Test-Path -LiteralPath $ScriptletsFromDir)) { throw "ScriptletsFromDir not found: $ScriptletsFromDir" }
    $trusted = @(Get-TrustedPublicKeys)
    if ($trusted.Count -eq 0) { throw 'No trusted public keys found in crates/app/src/update_keys.rs (refusing to proceed).' }
    Write-Host "Scriptlets: mode=$ScriptletsMode ubo=$pinUbo commit=$pinCommit sequence=$pinSequence trustedKeys=$($trusted.Count)"
    if ((Test-Path -LiteralPath $OutDir) -and -not $Force) {
      $existingMan = Join-Path $OutDir $ManifestName
      $existingSig = Join-Path $OutDir $ManifestSigName
      if ((Test-Path -LiteralPath $existingMan) -or (Test-Path -LiteralPath $existingSig)) {
        throw "Refusing to overwrite existing scriptlet manifest files in $OutDir (pass -Force to replace them)."
      }
    }
  }

  # --- Stage scriptlet outputs beside OutDir (rollback-safe) ----------------
  if ($ScriptletsMode -ne 'Skip') {
    $outFull = [IO.Path]::GetFullPath($OutDir)
    $outParent = Split-Path -Parent $outFull
    if (-not $outParent) { $outParent = (Get-Location).Path }
    New-Item -ItemType Directory -Force $outParent | Out-Null
    $stageDir = Join-Path $outParent (".scriptlets-stage-" + [guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory $stageDir | Out-Null
    $stageManifest = Join-Path $stageDir $ManifestName
    $stageSig = Join-Path $stageDir $ManifestSigName

    if ($ScriptletsMode -eq 'Carry') {
      $srcManifest = Join-Path $stageDir 'published-scriptlets-manifest.json'
      $srcSig = Join-Path $stageDir 'published-scriptlets-manifest.json.sig'
      $pubSequence = Get-PublishedManifest $srcManifest $srcSig $trusted
      if ($pubSequence -ne $pinSequence) {
        throw "Published scriptlet manifest sequence $pubSequence does not match pin sequence ${pinSequence}: bump the pin and use -ScriptletsMode Generate, or fix the pin."
      }
      Copy-Item -LiteralPath $srcManifest -Destination $stageManifest
      Copy-Item -LiteralPath $srcSig -Destination $stageSig
      $inManHash = (Get-FileHash -LiteralPath $srcManifest -Algorithm SHA256).Hash
      $outManHash = (Get-FileHash -LiteralPath $stageManifest -Algorithm SHA256).Hash
      $inSigHash = (Get-FileHash -LiteralPath $srcSig -Algorithm SHA256).Hash
      $outSigHash = (Get-FileHash -LiteralPath $stageSig -Algorithm SHA256).Hash
      if ($inManHash -ne $outManHash -or $inSigHash -ne $outSigHash) { throw 'Carried scriptlet manifest bytes differ from the source bytes (hash mismatch).' }
      Write-Host "Scriptlets Carry: copied published manifest (sequence $pubSequence) byte-for-byte."
    } elseif ($ScriptletsMode -eq 'Generate') {
      if (-not $SigningKey) { throw 'ScriptletsMode Generate requires -SigningKey (a path to the release key file).' }
      $keyPathResolved = (Resolve-Path $SigningKey).Path
      $pubResult = Invoke-ReleaseSign @('pubkey', $keyPathResolved)
      foreach ($line in $pubResult.Lines) { Write-Host $line }
      if ($pubResult.ExitCode -ne 0) { throw "release_sign pubkey failed ($($pubResult.ExitCode))" }
      $derivedPub = @($pubResult.Lines | ForEach-Object { $_.Trim() } | Where-Object { $_ }) | Select-Object -Last 1
      if (-not $derivedPub -or $trusted -notcontains $derivedPub) {
        throw "Signing key public key '$derivedPub' is not trusted: it must match CURRENT/NEXT in crates/app/src/update_keys.rs."
      }
      $minSequence = Get-MinManifestSequence
      if ($pinSequence -lt $minSequence) { throw "Pin sequence $pinSequence is below MIN_MANIFEST_SEQUENCE $minSequence (crates/shields/src/library/manifest.rs)." }
      $publishedSequence = $null
      $pubManifest = Join-Path $stageDir 'published-scriptlets-manifest.json'
      $pubSig = Join-Path $stageDir 'published-scriptlets-manifest.json.sig'
      try {
        $publishedSequence = Get-PublishedManifest $pubManifest $pubSig $trusted
      } catch {
        if ($AllowFirstManifest -and $pinSequence -eq 1) {
          Write-Warning "No published scriptlet manifest reachable ($($_.Exception.Message)); -AllowFirstManifest with sequence 1: proceeding as the first manifest."
          $publishedSequence = $null
        } else {
          throw "Generate mode could not obtain/verify the published scriptlet manifest: $($_.Exception.Message) (pass -PreviousManifestDir for an offline copy, or -AllowFirstManifest with sequence 1 for the first manifest)."
        }
      }
      if ($null -ne $publishedSequence -and $pinSequence -le $publishedSequence) {
        throw "Generate mode requires a pin sequence strictly greater than the published sequence $publishedSequence (pin is ${pinSequence}): bump the pin sequence."
      }
      $manifestArgs = @('manifest', $pinUbo, $pinCommit, "$pinSequence", $stageManifest, $stageSig, $keyPathResolved)
      if ($ScriptletsFromDir) { $manifestArgs += @('--from-dir', (Resolve-Path -LiteralPath $ScriptletsFromDir).Path) }
      $null = Invoke-ReleaseSignChecked $manifestArgs 'manifest (generate)'
      if (-not (Test-Path -LiteralPath $stageManifest)) { throw 'Generated scriptlets-manifest.json was not written.' }
      if (-not (Test-Path -LiteralPath $stageSig)) { throw 'Generated scriptlets-manifest.json.sig was not written.' }
      Assert-ManifestSizes $stageManifest $stageSig
      $null = Invoke-ReleaseSignChecked (@('manifest-verify', $stageManifest, $stageSig) + $trusted) 'manifest-verify (generated)'
      $genSequence = Get-ManifestSequence $stageManifest
      if ($genSequence -ne $pinSequence) { throw "Generated manifest sequence $genSequence does not match pin sequence $pinSequence." }
      Write-Host "Scriptlets Generate: signed new manifest (uBO $pinUbo, sequence $pinSequence)."
    }
  } else {
    Write-Host 'Scriptlets Skip/NoScriptlets: this release will have no scriptlets-manifest.json / .sig assets.'
  }

  # v0.1.9 L6: refuse to package a binary built without Control Flow Guard.
  if ($TestMode) {
    Write-Warning 'TEST MODE: skipping the Control Flow Guard check.'
  } else {
    & pwsh -NoProfile -File "$PSScriptRoot\..\check-cfg.ps1" -Exe $Exe
    if ($LASTEXITCODE -ne 0) { throw "Control Flow Guard check failed for $Exe (see .cargo/config.toml)" }
  }
  New-Item -ItemType Directory -Force $OutDir | Out-Null
  $OutDir = (Resolve-Path $OutDir).Path
  if ($TestMode) {
    $dummyInstaller = Join-Path $OutDir "ManulSetup-$Version.exe"
    if (-not (Test-Path -LiteralPath $dummyInstaller)) { [IO.File]::WriteAllText($dummyInstaller, 'test dummy installer (TestMode only)') }
    Write-Warning 'TEST MODE: skipping the Inno Setup build; using a dummy installer artifact.'
  } else {
    & $iscc "/DAppVersion=$Version" "/DExePath=$((Resolve-Path $Exe).Path)" "/DOutDir=$OutDir" "$PSScriptRoot\manul.iss"
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)" }
  }
  $artifacts = @(Join-Path $OutDir "ManulSetup-$Version.exe")

  if ($Zip) {
    $stage = Join-Path $OutDir 'zip-stage'
    Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
    New-Item -ItemType Directory $stage | Out-Null
    Copy-Item $Exe (Join-Path $stage 'manul.exe')
    Copy-Item (Join-Path $repo 'LICENSE') $stage
    Copy-Item (Join-Path $PSScriptRoot 'README.txt') $stage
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
  $sumsPath = Join-Path $OutDir 'SHA256SUMS.txt'
  $sigPath = "$sumsPath.sig"
  Remove-Item -Force $sigPath -ErrorAction SilentlyContinue
  if ($SigningKey) {
    $env:MANUL_SIGNING_KEY_FILE = (Resolve-Path $SigningKey).Path
    try {
      $null = Invoke-ReleaseSignChecked @('sign', $sumsPath, $sigPath) 'sign (SHA256SUMS.txt)'
    } finally {
      Remove-Item Env:\MANUL_SIGNING_KEY_FILE -ErrorAction SilentlyContinue
    }
    if (-not (Test-Path $sigPath)) { throw 'SHA256SUMS.txt.sig was not written' }
    Write-Host "Signed: $sigPath (verify the DOWNLOADED assets with release_sign verify before announcing)"
  }

  # --- Publish staged manifest files (sig second) ---------------------------
  if ($ScriptletsMode -ne 'Skip') {
    $destManifest = Join-Path $OutDir $ManifestName
    $destSig = Join-Path $OutDir $ManifestSigName
    if (-not $Force -and ((Test-Path -LiteralPath $destManifest) -or (Test-Path -LiteralPath $destSig))) {
      throw "Refusing to overwrite existing scriptlet manifest files in $OutDir (pass -Force to replace them)."
    }
    if ($Force -or -not (Test-Path -LiteralPath $destManifest)) { $createdManifestFiles += $destManifest }
    if ($Force) { Move-Item -LiteralPath $stageManifest -Destination $destManifest -Force }
    else { Move-Item -LiteralPath $stageManifest -Destination $destManifest }
    if ($Force -or -not (Test-Path -LiteralPath $destSig)) { $createdManifestFiles += $destSig }
    if ($Force) { Move-Item -LiteralPath $stageSig -Destination $destSig -Force }
    else { Move-Item -LiteralPath $stageSig -Destination $destSig }
    if (-not (Test-Path -LiteralPath $destManifest)) { throw 'scriptlets-manifest.json was not moved into OutDir' }
    if (-not (Test-Path -LiteralPath $destSig)) { throw 'scriptlets-manifest.json.sig was not moved into OutDir' }
    Write-Host "Scriptlets: attached $destManifest and $destSig (not listed in SHA256SUMS.txt)."
  }
  $sums
} catch {
  foreach ($created in $createdManifestFiles) {
    if ($created -and (Test-Path -LiteralPath $created)) { Remove-Item -Force -LiteralPath $created -ErrorAction SilentlyContinue }
  }
  if ($stageDir -and (Test-Path -LiteralPath $stageDir)) { Remove-Item -Recurse -Force -LiteralPath $stageDir -ErrorAction SilentlyContinue }
  throw
} finally {
  if ($stageDir -and (Test-Path -LiteralPath $stageDir)) { Remove-Item -Recurse -Force -LiteralPath $stageDir -ErrorAction SilentlyContinue }
}
