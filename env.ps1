# Dot-source before any Rust command: . .\env.ps1, then call cargo (never a global install).
# The toolchain lives in .rust\ or in HIFISHIFTER_RUST_DIR, a toolchain shared with other checkouts.
# Machine-specific settings go in env.local.ps1 (gitignored), dot-sourced first.
$RootPath = $PSScriptRoot
if (Test-Path "$RootPath\env.local.ps1") { . "$RootPath\env.local.ps1" }
$RustRoot = if ($env:HIFISHIFTER_RUST_DIR) { $env:HIFISHIFTER_RUST_DIR } else { "$RootPath\.rust" }
if (-not (Test-Path "$RustRoot\.cargo\bin\cargo.exe")) {
    throw "no Rust toolchain in ${RustRoot}: install one there or set HIFISHIFTER_RUST_DIR in env.local.ps1"
}

$env:RUSTUP_HOME = "$RustRoot\.rustup"
$env:CARGO_HOME = "$RustRoot\.cargo"

# rust-toolchain.toml pins an exact version. Select the installed toolchain whose rustc is that
# version, so rustup never downloads one; a shared toolchain may be installed under another name.
$Channel = (Select-String -Path "$RootPath\rust-toolchain.toml" -Pattern '^channel\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
$Toolchain = $null
foreach ($Dir in Get-ChildItem "$env:RUSTUP_HOME\toolchains" -Directory) {
    $Rustc = Join-Path $Dir.FullName "bin\rustc.exe"
    if ((Test-Path $Rustc) -and ((& $Rustc --version) -match "^rustc $([regex]::Escape($Channel)) ")) {
        $Toolchain = $Dir.Name
        break
    }
}
if (-not $Toolchain) {
    throw "no toolchain for Rust $Channel (rust-toolchain.toml) in $env:RUSTUP_HOME\toolchains"
}
$env:RUSTUP_TOOLCHAIN = $Toolchain

$BinPath = "$RustRoot\.cargo\bin"
if ($env:PATH -notlike "*$BinPath*") {
    $env:PATH = "$BinPath;" + $env:PATH
}

$SccacheExe = "$BinPath\sccache.exe"
if (Test-Path $SccacheExe) {
    $env:RUSTC_WRAPPER = $SccacheExe
    $env:SCCACHE_DIR = "$RustRoot\.sccache"
} else {
    $env:RUSTC_WRAPPER = ""
}

Write-Host "Local Rust environment loaded." -ForegroundColor Green
Write-Host "RUSTUP_HOME:       $env:RUSTUP_HOME"
Write-Host "CARGO_HOME:        $env:CARGO_HOME"
Write-Host "RUSTUP_TOOLCHAIN:  $env:RUSTUP_TOOLCHAIN"
Write-Host "RUSTC_WRAPPER:     $(if ($env:RUSTC_WRAPPER) { $env:RUSTC_WRAPPER } else { 'none' })"
