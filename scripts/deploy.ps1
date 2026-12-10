# Dev loop: build release, put it into dist\RustyRAM.exe and start it through Explorer.
# The new copy closes the running one, asks UAC and installs itself into Program Files\RustyRAM
# (shortcuts, Apps entry) and restarts from there - nothing to do by hand.
# Explorer, not Start-Process: from Claude Desktop (MSIX) a direct start would write AppData
# into the package sandbox; Explorer starts it as a normal user process.
# ASCII only on purpose: Windows PowerShell 5.1 reads BOM-less UTF-8 as ANSI.
# Run:  powershell -ExecutionPolicy Bypass -File scripts\deploy.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
    $dist = Join-Path $root 'dist'
    New-Item -ItemType Directory -Force $dist | Out-Null
    $exe = Join-Path $dist 'RustyRAM.exe'
    $old = "$exe.old"
    Remove-Item $old -Force -ErrorAction SilentlyContinue
    # a running exe cannot be overwritten, but can be renamed
    if (Test-Path $exe) { Rename-Item $exe 'RustyRAM.exe.old' }
    Copy-Item (Join-Path $root 'target\release\RustyRAM.exe') $exe -Force
    explorer.exe $exe
    Write-Host "Started $exe" -ForegroundColor Green
} finally {
    Pop-Location
}
