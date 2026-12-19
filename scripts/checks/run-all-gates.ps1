# The local entry point for every gate: static, Rust, frontend. No workflow runs the gates,
# so this is the criterion before a commit lands.
#
#   .\scripts\checks\run-all-gates.ps1                         # everything
#   .\scripts\checks\run-all-gates.ps1 -Package hifishifter-kernel   # Rust gates for one crate
#   .\scripts\checks\run-all-gates.ps1 -Only static,frontend   # a subset
#
# Each tier keeps its own runner (run-static-gates.ps1, run-rust-gates.ps1,
# run-frontend-gates.sh); this script only sequences them, loads the Rust toolchain through
# env.ps1, and reports every failed tier instead of stopping at the first.
[CmdletBinding()]
param(
    [ValidateSet('static', 'rust', 'frontend')][string[]]$Only = @('static', 'rust', 'frontend'),
    # Empty = the whole workspace; a package name runs the Rust gates for that crate only.
    [string]$Package = '',
    # Concurrent Rust test shards; see Get-ShardThrottle in run-rust-gates.ps1.
    [ValidateRange(1, 64)][int]$Throttle = 2
)

$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
Set-Location $root

$failed = New-Object System.Collections.Generic.List[string]
function Invoke-Tier([string]$name, [scriptblock]$body) {
    Write-Host "=== $name gates" -ForegroundColor Cyan
    $global:LASTEXITCODE = 0
    try {
        & $body
        if ($LASTEXITCODE) { $failed.Add("$name (exit $LASTEXITCODE)") }
    }
    catch {
        Write-Host $_.Exception.Message -ForegroundColor Red
        $failed.Add("$name ($($_.Exception.Message.Split("`n")[0]))")
    }
}

if ($Only -contains 'static') {
    Invoke-Tier 'static' { & (Join-Path $PSScriptRoot 'run-static-gates.ps1') }
}
if ($Only -contains 'rust') {
    Invoke-Tier 'rust' {
        . (Join-Path $root 'env.ps1')
        $arguments = @{ Only = 'all'; Throttle = $Throttle }
        if ($Package) { $arguments.Package = $Package }
        & (Join-Path $PSScriptRoot 'run-rust-gates.ps1') @arguments
    }
}
if ($Only -contains 'frontend') {
    Invoke-Tier 'frontend' { bash (Join-Path $PSScriptRoot 'run-frontend-gates.sh') }
}

if ($failed.Count) {
    Write-Host ("Failed gate tiers ({0}):" -f $failed.Count) -ForegroundColor Red
    foreach ($tier in $failed) { Write-Host "  - $tier" -ForegroundColor Red }
    throw "$($failed.Count) gate tier(s) failed"
}
Write-Host 'All gates passed.' -ForegroundColor Green
