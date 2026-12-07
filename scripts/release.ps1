# Builds the release exe into dist\RustyRAM.exe (one file, no installer).
# With -Publish also creates GitHub release v<version> (version from Cargo.toml) with the exe;
# installed copies of RustyRAM pick it up as an update (checked against the release digest).
# ASCII only on purpose: Windows PowerShell 5.1 reads BOM-less UTF-8 as ANSI.
# Run:  powershell -ExecutionPolicy Bypass -File scripts\release.ps1 [-Publish]
param([switch]$Publish)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    $version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
    # Installed copies update themselves: never publish a build whose tests fail.
    cargo test
    if ($LASTEXITCODE -ne 0) { throw "tests failed ($LASTEXITCODE)" }
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
    $dist = Join-Path $root 'dist'
    New-Item -ItemType Directory -Force $dist | Out-Null
    $exe = Join-Path $dist 'RustyRAM.exe'
    Copy-Item (Join-Path $root 'target\release\RustyRAM.exe') $exe -Force
    $mb = [math]::Round((Get-Item $exe).Length / 1MB, 1)
    Write-Host "Built: $exe ($mb MB), version $version" -ForegroundColor Green

    if ($Publish) {
        # PowerShell 5.1 with 'Stop' turns gh's stderr ("release not found") into an exception.
        $ErrorActionPreference = 'Continue'
        gh release view "v$version" *> $null
        $exists = $LASTEXITCODE -eq 0
        $ErrorActionPreference = 'Stop'
        if ($exists) { throw "Release v$version already exists: bump version in Cargo.toml" }
        gh release create "v$version" $exe --title "RustyRAM $version" --generate-notes
        if ($LASTEXITCODE -ne 0) { throw "gh release create failed ($LASTEXITCODE)" }
        Write-Host "Published v$version" -ForegroundColor Green
    }
} finally {
    Pop-Location
}
