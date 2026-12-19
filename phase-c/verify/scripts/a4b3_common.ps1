# Helpers shared by the A4b-3 PowerShell scripts. Dot-source it; it runs under Windows PowerShell 5.1 and
# PowerShell 7.
#
# Why this exists:
# - The log is written only through .NET as UTF-8 (no BOM). `Tee-Object` and `Add-Content` use different
#   encodings in Windows PowerShell 5.1 and produced a file that mixed UTF-16 and ANSI.
# - Native programs are started through the shell with stderr merged INSIDE the shell (`2>&1`), so
#   PowerShell sees plain text lines. Windows PowerShell 5.1 turns stderr lines into error records
#   (`NativeCommandError`) when it merges them itself; cargo prints all its progress on stderr.
#   A real failure is not hidden: the exit code of the native program is returned and checked by callers.

$script:Utf8 = New-Object System.Text.UTF8Encoding($false)
$script:LogPath = $null

function Initialize-Log([string]$Path, [string]$Header) {
    $script:LogPath = $Path
    [System.IO.File]::WriteAllText($Path, $Header + "`r`n", $script:Utf8)
    Set-ConsoleEncoding $script:Utf8
    $global:OutputEncoding = $script:Utf8
}

function Set-ConsoleEncoding([System.Text.Encoding]$Encoding) {
    try { [Console]::OutputEncoding = $Encoding } catch { }   # no console (CI, redirected): keep going
}

function Write-Log([string]$Text) {
    [System.IO.File]::AppendAllText($script:LogPath, $Text + "`r`n", $script:Utf8)
    Write-Host $Text
}

# Runs `$CommandLine` through the platform shell (cmd /c on Windows, sh -c elsewhere), grouped so that the
# stderr of every part is merged inside the shell, writes every line to the log and the console, and returns the exit code and the lines.
# `$CommandLine` must not contain quotes: Windows PowerShell 5.1 escapes them in a way cmd.exe rejects.
# Pass data through environment variables.
function Invoke-Logged([string]$CommandLine) {
    if ($CommandLine.Contains('"')) { throw "Invoke-Logged: the command line must not contain quotes: $CommandLine" }
    $lines = New-Object System.Collections.Generic.List[string]
    $onWindows = [System.Environment]::OSVersion.Platform -eq [System.PlatformID]::Win32NT
    if ($onWindows) {
        & cmd /c "($CommandLine) 2>&1" | ForEach-Object { $t = "$_"; $lines.Add($t); Write-Log $t }
    } else {
        & sh -c "( $CommandLine ) 2>&1" | ForEach-Object { $t = "$_"; $lines.Add($t); Write-Log $t }
    }
    return [pscustomobject]@{ ExitCode = $LASTEXITCODE; Lines = $lines.ToArray() }
}

# One `test result:` line per test binary: "<binary>: <passed> passed; <failed> failed; <ignored> ignored".
function Get-TestTotals([string[]]$Lines) {
    $binary = "?"
    foreach ($l in $Lines) {
        if ($l -cmatch '^\s*Running (?:unittests )?(\S+)') { $binary = $Matches[1] }
        elseif ($l -cmatch '^\s*Doc-tests (\S+)') { $binary = "doc-tests " + $Matches[1] }
        elseif ($l -match '^test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored') {
            "${binary}: $($Matches[1]) passed; $($Matches[2]) failed; $($Matches[3]) ignored"
        }
    }
}

# Clippy summary lines -> hashtable "target" => number of warnings ("generated N warnings").
function Get-ClippyTargets([string[]]$Lines) {
    $found = @{}
    foreach ($l in $Lines) {
        if ($l -match 'warning: `([^`]+)` \((.+?)\) generated (\d+) warnings?') {
            $found["$($Matches[1]) ($($Matches[2]))"] = [int]$Matches[3]
        }
    }
    return $found
}

# Compares clippy targets with an expected table; returns the differences (empty when equal).
function Compare-ClippyTargets([hashtable]$Found, [hashtable]$Expected) {
    foreach ($key in $Expected.Keys) {
        $have = if ($Found.ContainsKey($key)) { $Found[$key] } else { 0 }
        if ($have -ne $Expected[$key]) { "${key}: expected $($Expected[$key]) warnings, found $have" }
    }
    foreach ($key in $Found.Keys) {
        if (-not $Expected.ContainsKey($key) -and $Found[$key] -ne 0) { "${key}: not in the baseline, found $($Found[$key]) warnings" }
    }
}
