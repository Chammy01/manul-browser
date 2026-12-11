# Offline self-test for tools/installer/build.ps1 (and static checks on
# verify-release.ps1). Local-only: no network, no real keys. Generates
# throwaway keys with `release_sign keygen` in a temp dir and trusts them via
# MANUL_TEST_TRUSTED_KEYS together with build.ps1 -TestMode. A fixture uBO
# directory is used via `release_sign manifest --from-dir`.
# Usage: pwsh tools/installer/test-release-scripts.ps1
# Exit code 0 = all cases passed, 1 = at least one failed.
param(
  [string]$ReleaseSignExe
)
$ErrorActionPreference = 'Stop'
$repo = Resolve-Path "$PSScriptRoot\..\.."
$buildPs1 = Join-Path $PSScriptRoot 'build.ps1'
$verifyPs1 = Join-Path $PSScriptRoot 'verify-release.ps1'
$script:passed = 0
$script:failed = 0
$script:failures = @()

function Run-Case([string]$Name, [scriptblock]$Body) {
  try {
    & $Body
    $script:passed++
    Write-Host "PASS: $Name"
  } catch {
    $script:failed++
    $script:failures += "$Name -- $($_.Exception.Message)"
    Write-Host "FAIL: $Name -- $($_.Exception.Message)"
  }
}

function Assert-True([bool]$Cond, [string]$Msg) { if (-not $Cond) { throw $Msg } }

function Invoke-Exe([string]$ExePath, [string[]]$ArgList) {
  $output = & $ExePath @ArgList 2>&1
  $code = $LASTEXITCODE
  $lines = @($output | ForEach-Object { "$_" })
  return @{ ExitCode = $code; Lines = $lines }
}

function Invoke-Build([string]$CaseRoot, [hashtable]$Extra, [bool]$ExpectSuccess, [string]$What) {
  $outDir = Join-Path $CaseRoot 'out'
  $exe = Join-Path $CaseRoot 'manul.exe'
  New-Item -ItemType Directory -Force $CaseRoot | Out-Null
  if (-not (Test-Path -LiteralPath $exe)) { [IO.File]::WriteAllText($exe, 'test dummy') }
  $argsList = @('-NoProfile', '-File', $buildPs1, '-TestMode', '-ReleaseSignExe', $script:ReleaseExe,
    '-Exe', $exe, '-OutDir', $outDir, '-Version', '9.9.9')
  foreach ($k in $Extra.Keys) {
    $v = $Extra[$k]
    if ($v -is [switch]) { if ($v.IsPresent) { $argsList += $k } }
    elseif ($v -is [bool]) { $argsList += "${k}:`$$($v.ToString().ToLower())" }
    else { $argsList += @($k, [string]$v) }
  }
  $output = & pwsh @argsList 2>&1
  $code = $LASTEXITCODE
  $lines = @($output | ForEach-Object { "$_" })
  foreach ($line in $lines) { Write-Host "  | $line" }
  if ($ExpectSuccess -and $code -ne 0) { throw "$What expected success, got exit $code" }
  if (-not $ExpectSuccess -and $code -eq 0) { throw "$What expected failure, got success" }
  return @{ ExitCode = $code; OutDir = $outDir; Lines = $lines }
}

$tempRoot = Join-Path ([IO.Path]::GetTempPath()) ("manul-release-test-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $tempRoot | Out-Null
try {
  # Build release_sign once, reuse the exe for every case.
  Write-Host 'Building release_sign (release, locked)...'
  Push-Location $repo
  try { & cargo build --release --locked -p manul --example release_sign; if ($LASTEXITCODE -ne 0) { throw "cargo build release_sign failed ($LASTEXITCODE)" } }
  finally { Pop-Location }
  if ($ReleaseSignExe) {
    $script:ReleaseExe = (Resolve-Path -LiteralPath $ReleaseSignExe).Path
  } elseif ($env:CARGO_TARGET_DIR) {
    $script:ReleaseExe = Join-Path $env:CARGO_TARGET_DIR 'release/examples/release_sign.exe'
  } else {
    $script:ReleaseExe = Join-Path $repo 'target/release/examples/release_sign.exe'
  }
  if (-not (Test-Path -LiteralPath $script:ReleaseExe)) {
    $altExe = $script:ReleaseExe -replace 'release[/\\]examples[/\\]release_sign\.exe$', 'release/release_sign.exe'
    if (Test-Path -LiteralPath $altExe) { $script:ReleaseExe = $altExe }
  }
  if (-not (Test-Path -LiteralPath $script:ReleaseExe)) { throw "release_sign exe not found at $($script:ReleaseExe) (pass -ReleaseSignExe or set CARGO_TARGET_DIR)" }
  Write-Host "Using release_sign: $($script:ReleaseExe)"

  # Throwaway keys.
  $goodKey = Join-Path $tempRoot 'good-key.txt'
  $goodGen = Invoke-Exe $script:ReleaseExe @('keygen', $goodKey)
  if ($goodGen.ExitCode -ne 0) { throw "keygen failed: $($goodGen.Lines -join ' ')" }
  $goodPub = (($goodGen.Lines | Where-Object { $_ -match '^public key: ' } | Select-Object -First 1) -replace '^public key: ', '').Trim()
  if (-not $goodPub) { throw 'keygen did not print a public key' }
  $wrongKey = Join-Path $tempRoot 'wrong-key.txt'
  $wrongGen = Invoke-Exe $script:ReleaseExe @('keygen', $wrongKey)
  if ($wrongGen.ExitCode -ne 0) { throw "wrong keygen failed" }
  $wrongPub = (($wrongGen.Lines | Where-Object { $_ -match '^public key: ' } | Select-Object -First 1) -replace '^public key: ', '').Trim()
  $env:MANUL_TEST_TRUSTED_KEYS = $goodPub
  Write-Host "Throwaway trusted public key: $goodPub"
  Write-Host "Throwaway untrusted public key: $wrongPub"

  # Fixture uBO dir from the FILES table in crates/shields/src/library.rs.
  $libraryText = Get-Content -Raw -LiteralPath (Join-Path $repo 'crates/shields/src/library.rs')
  $fixturePaths = @([regex]::Matches($libraryText, '"([^"]+\.js)"') | ForEach-Object { $_.Groups[1].Value } | Select-Object -Unique)
  if ($fixturePaths.Count -lt 1) { throw 'Could not parse FILES paths from library.rs' }
  $fixtureDir = Join-Path $tempRoot 'ubo-fixture'
  foreach ($rel in $fixturePaths) {
    $dest = Join-Path $fixtureDir ($rel -replace '/', '\')
    New-Item -ItemType Directory -Force (Split-Path -Parent $dest) | Out-Null
    [IO.File]::WriteAllText($dest, "// fixture $rel`n")
  }
  $pinCommit = '107ff911f2c091fb38ef9b3d3c7e84e2d0eb18fa'

  # Published (previous) manifest, sequence 1, signed with the good key.
  $prevDir = Join-Path $tempRoot 'prev'
  New-Item -ItemType Directory $prevDir | Out-Null
  $prevGen = Invoke-Exe $script:ReleaseExe @('manifest', '1.77.4', $pinCommit, '1',
    (Join-Path $prevDir 'scriptlets-manifest.json'), (Join-Path $prevDir 'scriptlets-manifest.json.sig'),
    $goodKey, '--from-dir', $fixtureDir)
  if ($prevGen.ExitCode -ne 0) { throw "prev manifest generation failed: $($prevGen.Lines -join ' ')" }

  # Same content signed with the wrong key ("wrong key" published manifest).
  $prevWrongDir = Join-Path $tempRoot 'prev-wrong'
  New-Item -ItemType Directory $prevWrongDir | Out-Null
  $wrongGen2 = Invoke-Exe $script:ReleaseExe @('manifest', '1.77.4', $pinCommit, '1',
    (Join-Path $prevWrongDir 'scriptlets-manifest.json'), (Join-Path $prevWrongDir 'scriptlets-manifest.json.sig'),
    $wrongKey, '--from-dir', $fixtureDir)
  if ($wrongGen2.ExitCode -ne 0) { throw "wrong-key manifest generation failed" }

  $caseNo = 0
  function CaseRoot { $script:caseNo++; return (Join-Path $tempRoot ("case-{0}" -f $script:caseNo)) }

  Run-Case 'Carry reuses identical bytes (hash equal)' {
    $root = CaseRoot
    $r = Invoke-Build $root @{ '-SigningKey' = $goodKey; '-ScriptletsMode' = 'Carry'; '-PreviousManifestDir' = $prevDir } $true 'Carry'
    $a = (Get-FileHash -LiteralPath (Join-Path $prevDir 'scriptlets-manifest.json') -Algorithm SHA256).Hash
    $b = (Get-FileHash -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json') -Algorithm SHA256).Hash
    Assert-True ($a -ceq $b) 'manifest bytes differ'
    $a2 = (Get-FileHash -LiteralPath (Join-Path $prevDir 'scriptlets-manifest.json.sig') -Algorithm SHA256).Hash
    $b2 = (Get-FileHash -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json.sig') -Algorithm SHA256).Hash
    Assert-True ($a2 -ceq $b2) 'sig bytes differ'
    $sums = Get-Content -Raw -LiteralPath (Join-Path $r.OutDir 'SHA256SUMS.txt')
    Assert-True ($sums -notmatch 'scriptlets-manifest') 'manifest must not be listed in SHA256SUMS.txt'
  }

  Run-Case 'Carry fails on sequence mismatch with pin' {
    $root = CaseRoot
    $r = Invoke-Build $root @{ '-SigningKey' = $goodKey; '-ScriptletsMode' = 'Carry'; '-PreviousManifestDir' = $prevDir; '-ScriptletsSequence' = 2 } $false 'Carry mismatch'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json'))) 'manifest left behind'
  }

  Run-Case 'Carry fails on tampered manifest' {
    $root = CaseRoot
    $tampered = Join-Path $root 'tampered'; New-Item -ItemType Directory $tampered | Out-Null
    Copy-Item (Join-Path $prevDir 'scriptlets-manifest.json') $tampered
    Copy-Item (Join-Path $prevDir 'scriptlets-manifest.json.sig') $tampered
    $bytes = [IO.File]::ReadAllBytes((Join-Path $tampered 'scriptlets-manifest.json'))
    $bytes[40] = if ($bytes[40] -eq 65) { 66 } else { 65 }
    [IO.File]::WriteAllBytes((Join-Path $tampered 'scriptlets-manifest.json'), $bytes)
    $r = Invoke-Build (Join-Path $root 'run') @{ '-SigningKey' = $goodKey; '-ScriptletsMode' = 'Carry'; '-PreviousManifestDir' = $tampered } $false 'Carry tampered manifest'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json'))) 'manifest left behind'
  }

  Run-Case 'Carry fails on tampered sig' {
    $root = CaseRoot
    $tampered = Join-Path $root 'tampered'; New-Item -ItemType Directory $tampered | Out-Null
    Copy-Item (Join-Path $prevDir 'scriptlets-manifest.json') $tampered
    Copy-Item (Join-Path $prevDir 'scriptlets-manifest.json.sig') $tampered
    $sigText = Get-Content -Raw -LiteralPath (Join-Path $tampered 'scriptlets-manifest.json.sig')
    $sigText = $sigText -replace 'manul-sig-v1 .', 'manul-sig-v1 A'
    if ($sigText -eq (Get-Content -Raw -LiteralPath (Join-Path $prevDir 'scriptlets-manifest.json.sig'))) { $sigText = $sigText.Replace('A', 'B') }
    [IO.File]::WriteAllText((Join-Path $tampered 'scriptlets-manifest.json.sig'), $sigText)
    $r = Invoke-Build (Join-Path $root 'run') @{ '-SigningKey' = $goodKey; '-ScriptletsMode' = 'Carry'; '-PreviousManifestDir' = $tampered } $false 'Carry tampered sig'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json'))) 'manifest left behind'
  }

  Run-Case 'Carry fails on wrong (untrusted) key' {
    $root = CaseRoot
    $r = Invoke-Build $root @{ '-SigningKey' = $goodKey; '-ScriptletsMode' = 'Carry'; '-PreviousManifestDir' = $prevWrongDir } $false 'Carry wrong key'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json'))) 'manifest left behind'
  }

  Run-Case 'Generate produces a verifiable manifest' {
    $root = CaseRoot
    $r = Invoke-Build $root @{ '-SigningKey' = $goodKey; '-ScriptletsMode' = 'Generate'; '-PreviousManifestDir' = $prevDir; '-ScriptletsSequence' = 2; '-ScriptletsFromDir' = $fixtureDir } $true 'Generate'
    $man = Join-Path $r.OutDir 'scriptlets-manifest.json'
    $sig = Join-Path $r.OutDir 'scriptlets-manifest.json.sig'
    $v = Invoke-Exe $script:ReleaseExe @('manifest-verify', $man, $sig, $goodPub)
    Assert-True ($v.ExitCode -eq 0) "generated manifest does not verify: $($v.Lines -join ' ')"
    $obj = Get-Content -Raw -LiteralPath $man | ConvertFrom-Json
    Assert-True ($obj.sequence -eq 2) "expected sequence 2, got $($obj.sequence)"
  }

  Run-Case 'Generate refuses non-increasing sequence' {
    $root = CaseRoot
    $r = Invoke-Build $root @{ '-SigningKey' = $goodKey; '-ScriptletsMode' = 'Generate'; '-PreviousManifestDir' = $prevDir; '-ScriptletsSequence' = 1; '-ScriptletsFromDir' = $fixtureDir } $false 'Generate non-increasing'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json'))) 'manifest left behind'
  }

  Run-Case 'Generate refuses sequence below the floor (0)' {
    $root = CaseRoot
    # MIN_MANIFEST_SEQUENCE is 1 today; sequence 0 is below the floor (and
    # below the pin minimum), so it must be refused with no manifest output.
    $r = Invoke-Build $root @{ '-SigningKey' = $goodKey; '-ScriptletsMode' = 'Generate'; '-PreviousManifestDir' = $prevDir; '-ScriptletsSequence' = 0; '-ScriptletsFromDir' = $fixtureDir } $false 'Generate below floor'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json'))) 'manifest left behind'
  }

  Run-Case 'Generate refuses an untrusted key' {
    $root = CaseRoot
    $r = Invoke-Build $root @{ '-SigningKey' = $wrongKey; '-ScriptletsMode' = 'Generate'; '-PreviousManifestDir' = $prevDir; '-ScriptletsSequence' = 2; '-ScriptletsFromDir' = $fixtureDir } $false 'Generate untrusted key'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json'))) 'manifest left behind'
  }

  Run-Case 'Failure leaves OutDir with no manifest files and removes the temp stage dir' {
    $root = CaseRoot
    $r = Invoke-Build $root @{ '-SigningKey' = $goodKey; '-ScriptletsMode' = 'Carry'; '-PreviousManifestDir' = $prevWrongDir } $false 'failing Carry'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json'))) 'manifest present after failure'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json.sig'))) 'sig present after failure'
    $leftovers = @(Get-ChildItem -LiteralPath $root -Directory -Filter '.scriptlets-stage-*' -ErrorAction SilentlyContinue)
    Assert-True ($leftovers.Count -eq 0) "stage temp dirs left behind: $($leftovers.FullName -join ', ')"
  }

  Run-Case 'Existing manifest outputs are not overwritten without -Force (and are with -Force)' {
    $root = CaseRoot
    $outDir = Join-Path $root 'out'
    New-Item -ItemType Directory -Force $outDir | Out-Null
    [IO.File]::WriteAllText((Join-Path $outDir 'scriptlets-manifest.json'), 'sentinel-manifest')
    [IO.File]::WriteAllText((Join-Path $outDir 'scriptlets-manifest.json.sig'), 'sentinel-sig')
    $r1 = Invoke-Build $root @{ '-SigningKey' = $goodKey; '-ScriptletsMode' = 'Carry'; '-PreviousManifestDir' = $prevDir } $false 'existing without Force'
    Assert-True ((Get-Content -Raw -LiteralPath (Join-Path $outDir 'scriptlets-manifest.json')) -eq 'sentinel-manifest') 'existing manifest was overwritten without -Force'
    $r2 = Invoke-Build $root @{ '-SigningKey' = $goodKey; '-ScriptletsMode' = 'Carry'; '-PreviousManifestDir' = $prevDir; '-Force' = [switch]$true } $true 'existing with Force'
    $a = (Get-FileHash -LiteralPath (Join-Path $prevDir 'scriptlets-manifest.json') -Algorithm SHA256).Hash
    $b = (Get-FileHash -LiteralPath (Join-Path $outDir 'scriptlets-manifest.json') -Algorithm SHA256).Hash
    Assert-True ($a -ceq $b) 'Force did not replace the manifest with the carried bytes'
  }

  Run-Case '-NoScriptlets is refused when a signature is required' {
    $root = CaseRoot
    $r = Invoke-Build $root @{ '-SigningKey' = $goodKey; '-NoScriptlets' = [switch]$true } $false 'NoScriptlets refused'
    Assert-True (($r.Lines -join "`n") -match 'NoScriptlets') 'error message should mention -NoScriptlets'
  }

  Run-Case 'Skip with -RequireSignature:$false produces no manifest assets' {
    $root = CaseRoot
    $r = Invoke-Build $root @{ '-ScriptletsMode' = 'Skip'; '-RequireSignature' = $false } $true 'Skip unsigned'
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json'))) 'Skip produced a manifest'
  }

  Run-Case 'Pin validation rejects malformed JSON, bad commit, and bad sequence' {
    $root = CaseRoot
    $badPins = @{
      'malformed.json' = '{ not json'
      'bad-commit.json' = '{"ubo_version":"1.77.4","commit":"ABCDEF","sequence":1}'
      'bad-sequence.json' = '{"ubo_version":"1.77.4","commit":"107ff911f2c091fb38ef9b3d3c7e84e2d0eb18fa","sequence":0}'
      'string-sequence.json' = '{"ubo_version":"1.77.4","commit":"107ff911f2c091fb38ef9b3d3c7e84e2d0eb18fa","sequence":"1"}'
      'extra-key.json' = '{"ubo_version":"1.77.4","commit":"107ff911f2c091fb38ef9b3d3c7e84e2d0eb18fa","sequence":1,"extra":true}'
      'missing-key.json' = '{"ubo_version":"1.77.4","sequence":1}'
    }
    foreach ($name in $badPins.Keys) {
      $pinPath = Join-Path $root $name
      New-Item -ItemType Directory -Force $root | Out-Null
      [IO.File]::WriteAllText($pinPath, $badPins[$name])
      $r = Invoke-Build (Join-Path $root ("run-" + [guid]::NewGuid().ToString('N').Substring(0, 8))) @{ '-SigningKey' = $goodKey; '-ScriptletsMode' = 'Carry'; '-PreviousManifestDir' = $prevDir; '-ScriptletsPinFile' = $pinPath } $false "pin $name"
      Assert-True (-not (Test-Path -LiteralPath (Join-Path $r.OutDir 'scriptlets-manifest.json'))) "pin $name left a manifest behind"
    }
  }

  Run-Case 'Scripts never read the signing key (static check)' {
    $forbidden = 'Get-Content|ReadAllBytes|ReadAllText|Import-|Get-FileHash|Copy-Item'
    foreach ($path in @($buildPs1, $verifyPs1)) {
      $lines = [IO.File]::ReadAllLines($path)
      for ($i = 0; $i -lt $lines.Count; $i++) {
        if ($lines[$i] -match '\$SigningKey' -and $lines[$i] -match $forbidden) {
          throw "$path line $($i + 1) applies a key-reading cmdlet to the signing key variable: $($lines[$i])"
        }
      }
    }
    $verifyText = [IO.File]::ReadAllText($verifyPs1)
    Assert-True ($verifyText -notmatch '\$SigningKey') 'verify-release.ps1 must not reference a signing key at all'
  }

  Write-Host ''
  Write-Host "test-release-scripts: $($script:passed) passed, $($script:failed) failed"
  foreach ($f in $script:failures) { Write-Host "  FAILED: $f" }
  if ($script:failed -gt 0) { exit 1 }
} finally {
  Remove-Item Env:\MANUL_TEST_TRUSTED_KEYS -ErrorAction SilentlyContinue
  if (Test-Path -LiteralPath $tempRoot) { Remove-Item -Recurse -Force -LiteralPath $tempRoot -ErrorAction SilentlyContinue }
}
