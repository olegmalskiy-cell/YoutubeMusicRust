<#
.SYNOPSIS
    Builds and packages a production Windows x64 release of YouTube Music Desktop (`ytm-desktop.exe`):
    - Runs strict Clippy (`-D warnings`) & workspace tests (unless -SkipChecks)
    - Compiles LTO-optimized Rust + Tauri v2 release binary (`target/release/ytm-desktop.exe`)
    - Produces portable ZIP (`dist/ytm-desktop-1.0.0-windows-x64-portable.zip`)
    - Produces MSIX package (`dist/ytm-desktop-1.0.0-windows-x64.msix`) when Windows SDK `makeappx.exe` is available
    - Produces MSI installer (`dist/ytm-desktop-1.0.0-windows-x64.msi`) when WiX Toolset (`wix`) is installed
#>
param(
    [switch]$SkipChecks
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
Push-Location $RepoRoot

try {
    if (-not $SkipChecks) {
        Write-Host "==> Running strict Clippy & workspace tests..." -ForegroundColor Cyan
        cargo clippy --workspace --all-targets -- -D warnings
        if ($LASTEXITCODE -ne 0) { throw "Clippy failed" }
        cargo test --workspace
        if ($LASTEXITCODE -ne 0) { throw "Tests failed" }
    }

    Write-Host "==> Building release binary (ytm-desktop.exe)..." -ForegroundColor Cyan
    cargo build --release --bin ytm-desktop
    if ($LASTEXITCODE -ne 0) { throw "Release build failed" }

    $ExePath = Join-Path $RepoRoot "target\release\ytm-desktop.exe"
    $ExeSizeMb = [Math]::Round((Get-Item $ExePath).Length / 1MB, 2)
    Write-Host "    Built $ExePath ($ExeSizeMb MB)" -ForegroundColor Green

    $DistDir = Join-Path $RepoRoot "dist"
    New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

    # 0. Standalone release executable directly in dist/ (persists cleanly even after `cargo clean`)
    $DistExePath = Join-Path $DistDir "ytm-desktop.exe"
    Copy-Item $ExePath $DistExePath -Force
    Write-Host "==> Copied standalone executable: $DistExePath ($ExeSizeMb MB)" -ForegroundColor Green

    # 1. Portable ZIP bundle
    $StagePortable = Join-Path $DistDir "stage-portable"
    if (Test-Path $StagePortable) { Remove-Item $StagePortable -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $StagePortable | Out-Null
    Copy-Item $ExePath (Join-Path $StagePortable "ytm-desktop.exe")
    if (Test-Path (Join-Path $RepoRoot "README.md")) {
        Copy-Item (Join-Path $RepoRoot "README.md") (Join-Path $StagePortable "README.md")
    }
    $ZipPath = Join-Path $DistDir "ytm-desktop-1.0.0-windows-x64-portable.zip"
    if (Test-Path $ZipPath) { Remove-Item $ZipPath -Force }
    Compress-Archive -Path "$StagePortable\*" -DestinationPath $ZipPath -CompressionLevel Optimal
    Remove-Item $StagePortable -Recurse -Force
    Write-Host "==> Created portable ZIP: $ZipPath" -ForegroundColor Green

    # 2. MSIX package via Windows SDK makeappx.exe
    $MakeAppx = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin\*\x64\makeappx.exe" -ErrorAction SilentlyContinue |
        Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
    if ($MakeAppx) {
        $StageMsix = Join-Path $DistDir "stage-msix"
        if (Test-Path $StageMsix) { Remove-Item $StageMsix -Recurse -Force }
        New-Item -ItemType Directory -Force -Path (Join-Path $StageMsix "Assets") | Out-Null
        Copy-Item $ExePath (Join-Path $StageMsix "ytm-desktop.exe")
        Copy-Item (Join-Path $RepoRoot "packaging\windows\AppxManifest.xml") (Join-Path $StageMsix "AppxManifest.xml")
        Copy-Item (Join-Path $RepoRoot "assets\icons\*.png") (Join-Path $StageMsix "Assets\")

        $MsixPath = Join-Path $DistDir "ytm-desktop-1.0.0-windows-x64.msix"
        if (Test-Path $MsixPath) { Remove-Item $MsixPath -Force }
        & $MakeAppx pack /o /d $StageMsix /p $MsixPath | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "makeappx failed" }
        Remove-Item $StageMsix -Recurse -Force
        Write-Host "==> Created MSIX package: $MsixPath" -ForegroundColor Green
    }

    # 3. MSI installer via WiX v4/v5 (when installed)
    $Wix = Get-Command wix -ErrorAction SilentlyContinue
    if ($Wix) {
        $MsiPath = Join-Path $DistDir "ytm-desktop-1.0.0-windows-x64.msi"
        & $Wix.Source build (Join-Path $RepoRoot "packaging\windows\ytm-desktop.wxs") -o $MsiPath
        if ($LASTEXITCODE -ne 0) { throw "WiX build failed" }
        Write-Host "==> Created MSI installer: $MsiPath" -ForegroundColor Green
    } else {
        Write-Host "==> WiX Toolset not found in PATH; skipped .msi (template ready at packaging\windows\ytm-desktop.wxs)" -ForegroundColor Yellow
    }
}
finally {
    Pop-Location
}
