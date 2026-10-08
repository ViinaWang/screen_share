# Builds the viewer bundle and the release binaries, then collects them in .\dist\
#   powershell -ExecutionPolicy Bypass -File scripts\build.ps1
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    # 1. Viewer (embedded into the Rust binaries at compile time — must be built first).
    pnpm -C frontend install --frozen-lockfile
    if ($LASTEXITCODE) { throw 'pnpm install failed' }
    pnpm -C frontend build
    if ($LASTEXITCODE) { throw 'viewer build failed' }

    # 2. Desktop client + standalone signaling server (+ headless CLI used for tests).
    cargo build --release -p ss-app -p ss-signal
    if ($LASTEXITCODE) { throw 'cargo build failed' }
    cargo build --release -p ss-core --example share
    if ($LASTEXITCODE) { throw 'cargo build (share example) failed' }

    New-Item -ItemType Directory -Force dist | Out-Null
    Copy-Item target\release\screen-share.exe, target\release\screen-share-signal.exe dist\
    Copy-Item target\release\examples\share.exe dist\screen-share-cli.exe
    Write-Host "Built:" -ForegroundColor Green
    Get-ChildItem dist | Format-Table Name, Length
} finally {
    Pop-Location
}
