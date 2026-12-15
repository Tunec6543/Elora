<#
A4b-3 Windows verification: setup, run, cleanup and proof of cleanup in one script. Elevated PowerShell only.

  .\verify\scripts\a4b3_windows_setup.ps1 [-Root C:\EloraA4b3] [-StagingLetter S] [-SourceLetter T] [-SkipFullSuite]

Steps, in order (the log is verify\a4b3_windows_run.txt, UTF-8; the exit code is non-zero on any failure):
  0. Versions, then the FULL suite: cargo test --workspace --locked (ELORA_REQUIRE_PRIVILEGED=1, so a Windows-only
     scenario that cannot run FAILS instead of skipping), cargo fmt --check, cargo clippy --workspace
     --all-targets --locked compared with the Windows baseline (lib 2, lib test 3, example scan 8, example
     duplicates 5, nothing else). Exact totals per test binary are written to the log as TOTAL lines.
  1. Two disposable fixed VHDX disks with NTFS: 32 MB staging (S:) and 128 MB source (T:).
  2. The Windows-only scan tests again, by name (symlinks, junctions, deny-ACL directories).
  3. The real disk-full test on the staging VHD: logs the OS error that ended the filler (112 or 39), the bytes
     written, the free space at every stage, SQLite's own error on the full volume.
  4. The detach test, twice (guard mount, guard unchecked): the test detaches the source VHD with diskpart in the
     middle of a scan, logs the skipped-path reasons with raw OS codes, probes the detached volume, checks that
     registry.refresh takes the volume offline, re-attaches it and checks the offline -> online transition.
  5. Cleanup in a finally block (also when a test fails or the script is interrupted): both VHDX are detached and
     deleted; then the script PROVES it: no .vhdx under -Root, no S:/T:, no VHD of ours in `list vdisk`; -Root is
     removed. A cleanup that cannot be proven is a failure.
Run it from the repository, with cargo on PATH. It refuses drive letters that are in use. -SkipFullSuite skips
step 0 (do not use it for the closing run).
#>
param(
    [string]$Root = "C:\EloraA4b3",
    [string]$StagingLetter = "S",
    [string]$SourceLetter = "T",
    [int]$TriggerRead = 100,
    [switch]$SkipFullSuite
)

$ErrorActionPreference = "Continue"   # cargo's progress text must not abort the script; exit codes are checked
. (Join-Path $PSScriptRoot "a4b3_common.ps1")
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$Log = Join-Path $RepoRoot "verify\a4b3_windows_run.txt"
$script:Failed = $false

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Error "Run from an elevated PowerShell (VHD attach and detach need administrator rights)."
    exit 2
}
foreach ($letter in @($StagingLetter, $SourceLetter)) {
    if (Test-Path "${letter}:\") { Write-Error "Drive letter ${letter}: is in use."; exit 2 }
}

Initialize-Log $Log "A4b-3 Windows run $(Get-Date -Format s)"
$StagingVhd = Join-Path $Root "staging.vhdx"
$SourceVhd = Join-Path $Root "source.vhdx"
$DetachFile = Join-Path $Root "detach.txt"
$AttachFile = Join-Path $Root "attach.txt"

function Fail([string]$Message) { $script:Failed = $true; Write-Log "FAILURE: $Message" }

# diskpart speaks the console's OEM code page: decode it as such, log it as UTF-8.
function Invoke-DiskpartScript([string]$Text) {
    New-Item -ItemType Directory -Force -Path $Root | Out-Null
    $file = Join-Path $Root ("dp-" + [guid]::NewGuid().ToString("N") + ".txt")
    [System.IO.File]::WriteAllText($file, $Text + "`r`n", [System.Text.Encoding]::ASCII)
    try {
        $oem = [System.Text.Encoding]::GetEncoding([int](Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\Nls\CodePage').OEMCP)
        Set-ConsoleEncoding $oem
    } catch { }
    $lines = New-Object System.Collections.Generic.List[string]
    & diskpart /s $file 2>&1 | ForEach-Object { $t = "$_"; $lines.Add($t); Write-Log $t }
    $code = $LASTEXITCODE
    Set-ConsoleEncoding (New-Object System.Text.UTF8Encoding($false))
    Remove-Item $file -Force -ErrorAction SilentlyContinue
    return [pscustomobject]@{ ExitCode = $code; Lines = $lines.ToArray() }
}

function New-Disk([string]$Path, [int]$Megabytes, [string]$Letter, [string]$Label) {
    $r = Invoke-DiskpartScript "create vdisk file=`"$Path`" maximum=$Megabytes type=fixed`r`nselect vdisk file=`"$Path`"`r`nattach vdisk`r`ncreate partition primary`r`nformat fs=ntfs quick label=$Label`r`nassign letter=$Letter"
    if ($r.ExitCode -ne 0) { throw "diskpart failed to create $Path (exit $($r.ExitCode))" }
}

# Runs cargo with the given environment; logs the RESULT line; returns the captured lines.
function Invoke-Cargo([string]$Name, [string]$CargoArgs, [hashtable]$Environment) {
    Write-Log "=== $Name ==="
    foreach ($key in $Environment.Keys) { Set-Item -Path "Env:$key" -Value $Environment[$key] }
    Push-Location $RepoRoot
    $r = Invoke-Logged "cargo $CargoArgs"
    Pop-Location
    foreach ($key in $Environment.Keys) { Remove-Item -Path "Env:$key" -ErrorAction SilentlyContinue }
    if ($r.ExitCode -ne 0) { $script:Failed = $true; Write-Log "RESULT ${Name}: FAILED (exit $($r.ExitCode))" }
    else { Write-Log "RESULT ${Name}: passed" }
    return $r
}

# Detaches and deletes our VHDX files, retrying; then proves nothing is left. Returns the problems found.
function Remove-DisposableDisks {
    $problems = New-Object System.Collections.Generic.List[string]
    foreach ($vhd in @($SourceVhd, $StagingVhd)) {
        for ($try = 1; $try -le 5 -and (Test-Path $vhd); $try++) {
            Invoke-DiskpartScript "select vdisk file=`"$vhd`"`r`ndetach vdisk" | Out-Null
            Remove-Item $vhd -Force -ErrorAction SilentlyContinue
            if (Test-Path $vhd) { Start-Sleep -Seconds 2 }
        }
        if (Test-Path $vhd) { $problems.Add("$vhd could not be deleted") }
    }
    Remove-Item $DetachFile, $AttachFile -Force -ErrorAction SilentlyContinue
    $left = @()
    if (Test-Path $Root) { $left = @(Get-ChildItem -Path $Root -Recurse -Force -Filter *.vhdx -ErrorAction SilentlyContinue) }
    foreach ($file in $left) { $problems.Add("left under ${Root}: $($file.FullName)") }
    foreach ($letter in @($StagingLetter, $SourceLetter)) {
        if (Test-Path "${letter}:\") { $problems.Add("drive ${letter}: is still present") }
    }
    $listing = Invoke-DiskpartScript "list vdisk"
    foreach ($vhd in @($SourceVhd, $StagingVhd)) {
        if ($listing.Lines | Where-Object { $_ -like "*$([System.IO.Path]::GetFileName($vhd))*" }) { $problems.Add("$vhd is still attached (list vdisk)") }
    }
    if (Test-Path $Root) {
        Get-ChildItem -Path $Root -Force -ErrorAction SilentlyContinue | Where-Object { $_.Name -like "dp-*.txt" } | Remove-Item -Force -ErrorAction SilentlyContinue
        if (@(Get-ChildItem -Path $Root -Force -ErrorAction SilentlyContinue).Count -eq 0) { Remove-Item $Root -Force -ErrorAction SilentlyContinue }
        if (Test-Path $Root) { $problems.Add("$Root still exists: $((Get-ChildItem -Path $Root -Force | ForEach-Object Name) -join ', ')") }
    }
    return $problems
}

try {
    # Disks left by an earlier, interrupted run of this script are ours (fixed names): remove them first.
    if ((Test-Path $StagingVhd) -or (Test-Path $SourceVhd)) {
        Write-Log "Stale disposable VHDX from an earlier run found; removing them first."
        $stale = @(Remove-DisposableDisks)
        if ($stale.Count -gt 0) { throw "stale disposable VHDX could not be removed: $($stale -join '; ')" }
    }

    Write-Log ("OS: " + [System.Environment]::OSVersion.VersionString)
    Push-Location $RepoRoot
    (Invoke-Logged "rustc --version").Lines | Out-Null
    (Invoke-Logged "cargo --version").Lines | Out-Null
    Pop-Location

    # 0. The full suite on this machine.
    if (-not $SkipFullSuite) {
        $suite = Invoke-Cargo "full-suite" "test --workspace --locked" @{ ELORA_REQUIRE_PRIVILEGED = "1" }
        foreach ($total in Get-TestTotals $suite.Lines) { Write-Log "TOTAL $total" }
        if (@(Get-TestTotals $suite.Lines | Where-Object { $_ -notmatch ' 0 failed' }).Count -gt 0) { Fail "a test binary reported failures" }

        $fmt = Invoke-Cargo "fmt-check" "fmt --check" @{}
        $clippy = Invoke-Cargo "clippy" "clippy --workspace --all-targets --locked" @{}
        $found = Get-ClippyTargets $clippy.Lines
        foreach ($key in ($found.Keys | Sort-Object)) { Write-Log "CLIPPY $key generated $($found[$key]) warnings" }
        $baseline = @{ 'elora-core (lib)' = 2; 'elora-core (lib test)' = 3; 'elora-core (example "scan")' = 8; 'elora-core (example "duplicates")' = 5 }
        $diff = @(Compare-ClippyTargets $found $baseline)
        if ($clippy.Lines | Where-Object { $_ -match '^error' }) { Fail "clippy reported errors" }
        if ($diff.Count -eq 0) { Write-Log "CLIPPY matches the Windows baseline (lib 2, lib test 3, examples 13, nothing else)" }
        else { foreach ($d in $diff) { Fail "clippy differs from the Windows baseline: $d" } }
    }

    # 1. The disposable disks.
    New-Disk $StagingVhd 32 $StagingLetter "ELORA_STAGE"
    New-Disk $SourceVhd 128 $SourceLetter "ELORA_SRC"
    Get-Volume -DriveLetter $StagingLetter, $SourceLetter | Format-Table | Out-String | ForEach-Object { Write-Log $_ }
    [System.IO.File]::WriteAllText($DetachFile, "select vdisk file=`"$SourceVhd`"`r`ndetach vdisk`r`n", [System.Text.Encoding]::ASCII)
    [System.IO.File]::WriteAllText($AttachFile, "select vdisk file=`"$SourceVhd`"`r`nattach vdisk`r`nselect partition 1`r`nassign letter=$SourceLetter noerr`r`n", [System.Text.Encoding]::ASCII)

    # 2. Windows-only scan tests, by name.
    Invoke-Cargo "windows-scan-tests" "test -p elora-core --locked --lib -- windows_symbolic_links windows_junctions windows_unreadable --nocapture --test-threads=1" @{ ELORA_REQUIRE_PRIVILEGED = "1" } | Out-Null

    # 3. A really full staging disk.
    $ignored = "test -p elora-core --locked --test privileged -- --ignored --nocapture --test-threads=1"
    Invoke-Cargo "enospc" "$ignored a_really_full_staging_filesystem" @{
        ELORA_A4B3_PRIVILEGED = "1"
        ELORA_A4B3_STAGING_DIR = "${StagingLetter}:\"
    } | Out-Null

    # 4. Detach the source VHD in the middle of a scan.
    foreach ($guard in @("mount", "unchecked")) {
        Invoke-Cargo "detach-vhd-$guard" "$ignored detaching_the_source_device" @{
            ELORA_A4B3_PRIVILEGED = "1"
            ELORA_A4B3_SOURCE_MOUNT = "${SourceLetter}:\"
            ELORA_A4B3_DETACH_CMD = "diskpart /s $DetachFile"
            ELORA_A4B3_REATTACH_CMD = "diskpart /s $AttachFile"
            ELORA_A4B3_MODE = "vhd-detach"
            ELORA_A4B3_GUARD = $guard
            ELORA_A4B3_TRIGGER_READ = "$TriggerRead"
        } | Out-Null
    }
}
catch {
    Fail "script error: $_"
}
finally {
    $problems = @(Remove-DisposableDisks)
    if ($problems.Count -eq 0) { Write-Log "CLEANUP verified: no VHDX, no $StagingLetter`: / $SourceLetter`:, nothing attached, $Root removed" }
    else { foreach ($p in $problems) { Fail "cleanup: $p" } }
}

Write-Host ""
Write-Host "---- results ----"
foreach ($line in [System.IO.File]::ReadAllLines($Log, (New-Object System.Text.UTF8Encoding($false)))) {
    if ($line -match '^(RESULT |TOTAL |CLIPPY |CLEANUP |FAILURE|A4B3-RESULT)') { Write-Host $line }
}
Write-Host "log: $Log"
if ($script:Failed) { exit 1 } else { exit 0 }
