# Checks the logging helpers of a4b3_common.ps1 (UTF-8 log, no NativeCommandError, exit codes survive,
# parsers). Runs under Windows PowerShell 5.1 and PowerShell 7:  pwsh -File verify/scripts/a4b3_selftest.ps1
$ErrorActionPreference = "Continue"
. (Join-Path $PSScriptRoot "a4b3_common.ps1")
$failures = 0
function Check([bool]$Condition, [string]$Name) {
    if ($Condition) { Write-Host "ok   $Name" } else { Write-Host "FAIL $Name"; $script:failures++ }
}
$log = Join-Path ([System.IO.Path]::GetTempPath()) ("a4b3-selftest-" + [guid]::NewGuid().ToString("N") + ".txt")
Initialize-Log $log "header"

$onWindows = [System.Environment]::OSVersion.Platform -eq [System.PlatformID]::Win32NT
$ok = if ($onWindows) { Invoke-Logged "echo out line& echo err line 1>&2& exit /b 0" } else { Invoke-Logged "echo out line; echo err line 1>&2; exit 0" }
Check ($ok.ExitCode -eq 0) "exit code 0 is returned"
Check ($ok.Lines -contains "err line") "stderr text arrives as a plain line"
Check (-not ($ok.Lines | Where-Object { $_ -match "NativeCommandError|CategoryInfo" })) "no NativeCommandError text"

$bad = if ($onWindows) { Invoke-Logged "echo failing& exit /b 3" } else { Invoke-Logged "echo failing; exit 3" }
Check ($bad.ExitCode -eq 3) "a failing program's exit code is not hidden (3)"

try { Invoke-Logged 'echo "quoted"' | Out-Null; Check $false "quotes are refused" } catch { Check $true "quotes are refused" }

$bytes = [System.IO.File]::ReadAllBytes($log)
Check (-not ($bytes.Length -ge 2 -and $bytes[0] -eq 0xFF -and $bytes[1] -eq 0xFE)) "the log is not UTF-16"
Check (-not ($bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF)) "the log has no BOM"
Write-Log "Cyrillic and symbols: Привет, мир — ✓"
$text = [System.IO.File]::ReadAllText($log, (New-Object System.Text.UTF8Encoding($false, $true)))
Check ($text.Contains("Привет, мир — ✓")) "non-ASCII text round-trips as strict UTF-8"
Check ($text.Contains("header") -and $text.Contains("failing")) "header and command output are in the log"

$cargo = @(
    "running 330 tests",
    "     Running unittests src\lib.rs (target\debug\deps\elora_core-1.exe)",
    "test result: ok. 330 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.36s",
    "     Running tests\privileged.rs (target\debug\deps\privileged-1.exe)",
    "test result: ok. 0 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.00s")
$totals = @(Get-TestTotals $cargo)
Check ($totals.Count -eq 2 -and $totals[0] -eq 'src\lib.rs: 330 passed; 0 failed; 0 ignored' -and $totals[1] -eq 'tests\privileged.rs: 0 passed; 0 failed; 2 ignored') "test totals are parsed per binary"

$clippy = @('warning: `elora-core` (lib) generated 2 warnings', 'warning: `elora-core` (lib test) generated 3 warnings (1 duplicate)',
            'warning: `elora-core` (example "scan") generated 8 warnings', 'warning: `elora-core` (example "duplicates") generated 5 warnings')
$expected = @{ 'elora-core (lib)' = 2; 'elora-core (lib test)' = 3; 'elora-core (example "scan")' = 8; 'elora-core (example "duplicates")' = 5 }
Check (@(Compare-ClippyTargets (Get-ClippyTargets $clippy) $expected).Count -eq 0) "the baseline compares equal"
Check (@(Compare-ClippyTargets (Get-ClippyTargets ($clippy + 'warning: `elora-core` (test "privileged") generated 2 warnings')) $expected).Count -eq 1) "a new warning target is reported"
Check (@(Compare-ClippyTargets (Get-ClippyTargets $clippy[1..3]) $expected).Count -eq 1) "a missing baseline warning is reported"

Remove-Item $log -Force
if ($failures -gt 0) { Write-Host "$failures check(s) failed"; exit 1 }
Write-Host "all checks passed"
