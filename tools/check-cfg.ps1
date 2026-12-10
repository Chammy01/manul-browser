# Verifies that a Windows exe was built with Control Flow Guard (v0.1.9 L6).
# Reads IMAGE_LOAD_CONFIG_DIRECTORY.GuardFlags straight from the PE headers, so it
# needs no Visual Studio tools (dumpbin /headers /loadconfig shows the same flags).
# Usage: pwsh tools/check-cfg.ps1 -Exe E:\cargo-target\release\manul.exe
# Exit code 0 = CFG present, 1 = missing or unreadable.
param([Parameter(Mandatory)][string]$Exe)
$ErrorActionPreference = 'Stop'
$bytes = [IO.File]::ReadAllBytes((Resolve-Path $Exe).Path)
$stream = [IO.MemoryStream]::new($bytes)
$pe = [Reflection.PortableExecutable.PEReader]::new($stream)
$dir = $pe.PEHeaders.PEHeader.LoadConfigTableDirectory
if ($dir.Size -eq 0) { Write-Error 'No load config directory: CFG is absent.'; exit 1 }
$section = $pe.PEHeaders.SectionHeaders | Where-Object {
  $dir.RelativeVirtualAddress -ge $_.VirtualAddress -and
  $dir.RelativeVirtualAddress -lt ($_.VirtualAddress + [Math]::Max($_.VirtualSize, $_.SizeOfRawData))
} | Select-Object -First 1
if (-not $section) { Write-Error 'Load config directory is outside every section.'; exit 1 }
$offset = $dir.RelativeVirtualAddress - $section.VirtualAddress + $section.PointerToRawData
# GuardFlags is at +0x90 in the 64-bit structure; the directory must be at least that big.
$guardOffset = $offset + 0x90
if ($dir.Size -lt 0x94 -and [BitConverter]::ToUInt32($bytes, $offset) -lt 0x94) { Write-Error 'Load config too small for GuardFlags.'; exit 1 }
$flags = [BitConverter]::ToUInt32($bytes, $guardOffset)
$instrumented = ($flags -band 0x100) -ne 0   # IMAGE_GUARD_CF_INSTRUMENTED
$table = ($flags -band 0x400) -ne 0          # IMAGE_GUARD_CF_FUNCTION_TABLE_PRESENT
"{0}: GuardFlags=0x{1:X} CF_INSTRUMENTED={2} CF_FUNCTION_TABLE_PRESENT={3}" -f (Split-Path $Exe -Leaf), $flags, $instrumented, $table
if (-not ($instrumented -and $table)) { Write-Error 'Control Flow Guard is not enabled in this binary.'; exit 1 }
# Wave 1 S6: DependentLoadFlags (u16 at +0x4E in the 64-bit load config) must
# carry LOAD_LIBRARY_SEARCH_SYSTEM32 (0x800), set via /DEPENDENTLOADFLAG:0x800
# in .cargo/config.toml, so load-time imports resolve only from System32.
if ($dir.Size -lt 0x50) { Write-Error 'Load config too small for DependentLoadFlags.'; exit 1 }
$dependentLoadFlags = [BitConverter]::ToUInt16($bytes, $offset + 0x4E)
"{0}: DependentLoadFlags=0x{1:X} SYSTEM32={2}" -f (Split-Path $Exe -Leaf), $dependentLoadFlags, (($dependentLoadFlags -band 0x800) -ne 0)
if (($dependentLoadFlags -band 0x800) -eq 0) { Write-Error 'Dependent load flag 0x800 (System32 only) is missing in this binary.'; exit 1 }
