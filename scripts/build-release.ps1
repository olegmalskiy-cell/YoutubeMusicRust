# One-Command Local Cryptographically Signed Release Packager (Releases-Only Workflow)
# - ZERO source code is ever pushed or uploaded to GitHub.
# - Signs Windows NSIS installer + Ubuntu AppImage locally with %USERPROFILE%\.tauri\ytm-desktop.key.
# - Uses space-free filenames (GitHub Releases replaces spaces with '.' which would break latest.json URLs!).
# - Generates verified Tauri v2 release\v<VERSION>\latest.json ready for drag-and-drop upload.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File .\scripts\build-release.ps1
#   powershell -ExecutionPolicy Bypass -File .\scripts\build-release.ps1 -Notes "Bug fixes and improvements"
#   powershell -ExecutionPolicy Bypass -File .\scripts\build-release.ps1 -SkipWsl
param(
    [string]$Notes = "Stability, audio transition engine, and UI polish release.",
    [switch]$SkipWsl,
    [switch]$SkipAndroid,
    [switch]$SkipChecks
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

$TauriConfPath = Join-Path $RepoRoot "src-tauri\tauri.conf.json"
if (-not (Test-Path $TauriConfPath)) {
    throw "Cannot find $TauriConfPath"
}
$TauriConf = Get-Content -Raw -Path $TauriConfPath | ConvertFrom-Json
$Version = [string]$TauriConf.version
if ([string]::IsNullOrWhiteSpace($Version)) {
    throw "Could not read app version from $TauriConfPath"
}

$KeyPath = Join-Path $env:USERPROFILE ".tauri\ytm-desktop.key"
if (-not (Test-Path $KeyPath)) {
    throw "Private signing key not found at '$KeyPath'. Generate one outside the repo via: npx @tauri-apps/cli signer generate -w `"$KeyPath`""
}

# Load Ed25519 private signing key strictly in memory (never copied into workspace!)
# Note: PowerShell `$env:VAR = ""` unsets VAR in Win32; we keep `$SigningPassword` explicitly
# and pass `--ci` (Windows) + explicit `TAURI_SIGNING_PRIVATE_KEY_PASSWORD=...` (WSL `env`)
# so both platforms sign 100% non-interactively with empty or custom passwords!
$PrivateKey = (Get-Content -Raw -Path $KeyPath).Trim()
$env:TAURI_SIGNING_PRIVATE_KEY = $PrivateKey
$SigningPassword = if ([string]::IsNullOrEmpty($env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD)) {
    ""
} else {
    $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD
}

$RepoSlug = "olegmalskiy-cell/YoutubeMusicRust"
$Tag = "v$Version"
$OutDir = Join-Path $RepoRoot "release\$Tag"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $RepoRoot "dist") | Out-Null

Write-Host "=================================================================="
Write-Host " YouTube Music Desktop - Local Signed Release Packager ($Tag)"
Write-Host " Signing Key : $KeyPath (outside repository)"
Write-Host " Output Dir  : $OutDir"
Write-Host "=================================================================="

if (-not $SkipChecks) {
    Write-Host "`n==> [1/5] Running Windows strict Clippy & workspace tests..."
    cargo clippy --manifest-path "src-tauri\Cargo.toml" --workspace --all-targets -- -D warnings
    if ($LASTEXITCODE -ne 0) { throw "Windows cargo clippy failed (exit $LASTEXITCODE)" }

    cargo test --manifest-path "src-tauri\Cargo.toml" --workspace
    if ($LASTEXITCODE -ne 0) { throw "Windows cargo test failed (exit $LASTEXITCODE)" }
}

Write-Host "`n==> [2/5] Building cryptographically signed Windows NSIS installer..."
npx.cmd --yes @tauri-apps/cli build --ci --bundles nsis
if ($LASTEXITCODE -ne 0) { throw "Windows Tauri NSIS build failed (exit $LASTEXITCODE)" }

# Refresh standalone dist\ytm-desktop.exe
Stop-Process -Name "ytm-desktop" -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 350
$WinExeSrc = Join-Path $RepoRoot "target\release\ytm-desktop.exe"
Copy-Item -Force $WinExeSrc (Join-Path $RepoRoot "dist\ytm-desktop.exe")

# Locate exact-version signed NSIS installer + .sig
$NsisDir = Join-Path $RepoRoot "target\release\bundle\nsis"
$WinInstallerSrc = Get-ChildItem -Path $NsisDir -Filter "*_${Version}_x64-setup.exe" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $WinInstallerSrc) {
    $WinInstallerSrc = Get-ChildItem -Path $NsisDir -Filter "*_x64-setup.exe" | Sort-Object LastWriteTime -Descending | Select-Object -First 1
}
if (-not $WinInstallerSrc) {
    throw "Signed Windows NSIS installer not found in $NsisDir"
}
$WinSigSrc = "$($WinInstallerSrc.FullName).sig"
if (-not (Test-Path $WinSigSrc)) {
    throw "Updater signature file missing at $WinSigSrc (verify createUpdaterArtifacts=true and signing key)"
}

# CRITICAL: Space-free filenames so GitHub Releases NEVER rewrites spaces to '.' and 404s latest.json!
$WinInstallerName = "YouTube-Music_${Version}_x64-setup.exe"
$WinSigName = "${WinInstallerName}.sig"
$WinInstallerDst = Join-Path $OutDir $WinInstallerName
$WinSigDst = Join-Path $OutDir $WinSigName
Copy-Item -Force $WinInstallerSrc.FullName $WinInstallerDst
Copy-Item -Force $WinSigSrc $WinSigDst
# Also keep top-level release\ installer up to date for local convenience
Copy-Item -Force $WinInstallerSrc.FullName (Join-Path $RepoRoot "release\$($WinInstallerSrc.Name)")

Write-Host "    Packaged Windows: $WinInstallerName + $WinSigName"

# Optionally build signed Ubuntu .AppImage (+ .sig) & .deb via local WSL Ubuntu
$LinuxAppImageName = "YouTube-Music_${Version}_amd64.AppImage"
$LinuxAppImageSigName = "${LinuxAppImageName}.sig"
$LinuxDebName = "YouTube-Music_${Version}_amd64.deb"
$LinuxDebSigName = "${LinuxDebName}.sig"
$LinuxSigDst = Join-Path $OutDir $LinuxAppImageSigName
$LinuxDebSigDst = Join-Path $OutDir $LinuxDebSigName

if (-not $SkipWsl) {
    $WslCmd = Get-Command "wsl.exe" -ErrorAction SilentlyContinue
    if ($WslCmd) {
        Write-Host "`n==> [3/5] Building cryptographically signed Linux Ubuntu (.deb + .AppImage + .sig) via WSL..."
        $PrevWslEnv = $env:WSLENV
        if ([string]::IsNullOrEmpty($PrevWslEnv)) {
            $env:WSLENV = "TAURI_SIGNING_PRIVATE_KEY:TAURI_SIGNING_PRIVATE_KEY_PASSWORD"
        } else {
            $env:WSLENV = "${PrevWslEnv}:TAURI_SIGNING_PRIVATE_KEY:TAURI_SIGNING_PRIVATE_KEY_PASSWORD"
        }
        try {
            $WslDrive = $RepoRoot.Substring(0, 1).ToLowerInvariant()
            $WslTail = $RepoRoot.Substring(2).Replace("\", "/")
            $WslOut = "/mnt/$WslDrive$WslTail/release/$Tag"
            $WslArgs = @(
                "-d", "Ubuntu",
                "--cd", $RepoRoot,
                "--",
                "env",
                "CARGO_TARGET_DIR=/tmp/ytm-linux-target",
                "TAURI_SIGNING_PRIVATE_KEY_PASSWORD=$SigningPassword",
                "bash", "./scripts/build-ubuntu.sh", "--skip-deps", "--out-dir", $WslOut
            )
            if ($SkipChecks) {
                $WslArgs += "--skip-checks"
            }
            & wsl.exe @WslArgs
            if ($LASTEXITCODE -ne 0) {
                Write-Warning "WSL Ubuntu build exited with code $LASTEXITCODE. Windows release artifacts remain valid."
            }
        } finally {
            $env:WSLENV = $PrevWslEnv
        }
    } else {
        Write-Host "`n==> [3/5] Skipping WSL Ubuntu build (wsl.exe not found)."
    }
} else {
    Write-Host "`n==> [3/5] Skipping WSL Ubuntu build (-SkipWsl specified)."
}

# Build BOTH cryptographically signed Android TV release APKs (Universal + slim 32-bit armv7)
$AndroidUniName = "YouTube-Music_${Version}_android-tv-universal.apk"
$AndroidArmName = "YouTube-Music_${Version}_android-tv-armv7.apk"
$AndroidUniDst = Join-Path $OutDir $AndroidUniName
$AndroidArmDst = Join-Path $OutDir $AndroidArmName

if (-not $SkipAndroid) {
    $AndroidPropsPath = Join-Path $env:USERPROFILE ".tauri\ytm-android-tv.properties"
    if (-not (Test-Path $AndroidPropsPath)) {
        throw "Android release keystore properties not found at '$AndroidPropsPath'. Generate persistent keystore in %USERPROFILE%\.tauri\ first."
    }

    if ([string]::IsNullOrWhiteSpace($env:ANDROID_HOME)) {
        $SdkCandidate = Join-Path $env:LOCALAPPDATA "Android\Sdk"
        if (Test-Path $SdkCandidate) { $env:ANDROID_HOME = $SdkCandidate }
    }
    if ([string]::IsNullOrWhiteSpace($env:NDK_HOME) -and -not [string]::IsNullOrWhiteSpace($env:ANDROID_HOME)) {
        $NdkDir = Join-Path $env:ANDROID_HOME "ndk"
        if (Test-Path $NdkDir) {
            $LatestNdk = Get-ChildItem -Path $NdkDir -Directory | Sort-Object Name -Descending | Select-Object -First 1
            if ($LatestNdk) { $env:NDK_HOME = $LatestNdk.FullName }
        }
    }

    Write-Host "`n==> [4/5] Building signed Android TV APKs (Universal + slim armv7)..."
    Write-Host "    ANDROID_HOME : $env:ANDROID_HOME"
    Write-Host "    NDK_HOME     : $env:NDK_HOME"

    # Configure NDK sysroot + Clang builtin headers for bindgen (rquickjs-sys) across all Android ABIs
    $NdkPrebuilt = Join-Path $env:NDK_HOME "toolchains\llvm\prebuilt\windows-x86_64"
    $NdkSysroot = (Join-Path $NdkPrebuilt "sysroot").Replace('\', '/')
    $ClangIncDir = Get-ChildItem -Path (Join-Path $NdkPrebuilt "lib\clang") -Directory -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending |
        Select-Object -First 1
    if ($ClangIncDir) {
        $ClangInc = (Join-Path $ClangIncDir.FullName "include").Replace('\', '/')
        $env:BINDGEN_EXTRA_CLANG_ARGS_aarch64_linux_android = "--sysroot=$NdkSysroot -isystem $ClangInc -isystem $NdkSysroot/usr/include -isystem $NdkSysroot/usr/include/aarch64-linux-android"
        $env:BINDGEN_EXTRA_CLANG_ARGS_armv7_linux_androideabi = "--sysroot=$NdkSysroot -isystem $ClangInc -isystem $NdkSysroot/usr/include -isystem $NdkSysroot/usr/include/arm-linux-androideabi"
        $env:BINDGEN_EXTRA_CLANG_ARGS_x86_64_linux_android = "--sysroot=$NdkSysroot -isystem $ClangInc -isystem $NdkSysroot/usr/include -isystem $NdkSysroot/usr/include/x86_64-linux-android"
    }

    $DistTvDir = Join-Path $RepoRoot "dist\tv"
    New-Item -ItemType Directory -Force -Path $DistTvDir | Out-Null
    $ApkOutRoot = Join-Path $RepoRoot "src-tauri\gen\android\app\build\outputs\apk"

    # 4a. Universal APK (aarch64 + armv7 + x86_64)
    npx.cmd --yes @tauri-apps/cli android build --apk --ci --target aarch64 --target armv7 --target x86_64
    if ($LASTEXITCODE -ne 0) { throw "Android TV universal APK build failed (exit $LASTEXITCODE)" }

    $UniApkSrc = Join-Path $ApkOutRoot "universal\release\app-universal-release.apk"
    if (-not (Test-Path $UniApkSrc)) {
        throw "Signed universal APK not found at '$UniApkSrc' (verify signingConfigs.release in build.gradle.kts)"
    }
    Copy-Item -Force $UniApkSrc $AndroidUniDst
    Copy-Item -Force $UniApkSrc (Join-Path $DistTvDir $AndroidUniName)

    # 4b. Slim 32-bit armv7 APK (armeabi-v7a only for 1.5 GB RAM TVs)
    $JniLibsDir = Join-Path $RepoRoot "src-tauri\gen\android\app\src\main\jniLibs"
    foreach ($dropAbi in @("arm64-v8a", "x86_64", "x86")) {
        $dropPath = Join-Path $JniLibsDir $dropAbi
        if (Test-Path $dropPath) { Remove-Item -Recurse -Force $dropPath }
    }
    npx.cmd --yes @tauri-apps/cli android build --apk --ci --target armv7
    if ($LASTEXITCODE -ne 0) { throw "Android TV armv7 APK build failed (exit $LASTEXITCODE)" }

    $ArmApkSrc = Join-Path $ApkOutRoot "universal\release\app-universal-release.apk"
    if (-not (Test-Path $ArmApkSrc)) {
        $ArmApkSrc = Join-Path $ApkOutRoot "arm\release\app-arm-release.apk"
    }
    if (-not (Test-Path $ArmApkSrc)) {
        throw "Signed armv7 APK not found under '$ApkOutRoot'"
    }
    $ArmLenMb = [math]::Round((Get-Item $ArmApkSrc).Length / 1MB, 2)
    if ($ArmLenMb -gt 24) {
        throw "Slim armv7 APK unexpectedly large ($ArmLenMb MB) — verify non-armv7 jniLibs were stripped!"
    }
    Copy-Item -Force $ArmApkSrc $AndroidArmDst
    Copy-Item -Force $ArmApkSrc (Join-Path $DistTvDir $AndroidArmName)

    # Verify signatures via Android SDK apksigner if present
    $ApkSigner = $null
    if (-not [string]::IsNullOrWhiteSpace($env:ANDROID_HOME)) {
        $BtDir = Join-Path $env:ANDROID_HOME "build-tools"
        if (Test-Path $BtDir) {
            $ApkSigner = Get-ChildItem -Path $BtDir -Recurse -Filter "apksigner.bat" |
                Sort-Object FullName -Descending |
                Select-Object -First 1 -ExpandProperty FullName
        }
    }
    if ($ApkSigner) {
        foreach ($apkFile in @($AndroidUniDst, $AndroidArmDst)) {
            & $ApkSigner verify --print-certs $apkFile
            if ($LASTEXITCODE -ne 0) { throw "apksigner verification failed for $apkFile" }
        }
    }
    Write-Host "    Packaged Android TV: $AndroidUniName + $AndroidArmName"
} else {
    Write-Host "`n==> [4/5] Skipping Android TV APK builds (-SkipAndroid specified)."
}

Write-Host "`n==> [5/5] Generating verified multi-platform latest.json..."
$WinSigContent = (Get-Content -Raw -Path $WinSigDst).Trim()
$PubDate = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")

$Platforms = [ordered]@{
    "windows-x86_64" = [ordered]@{
        signature = $WinSigContent
        url       = "https://github.com/$RepoSlug/releases/download/$Tag/$WinInstallerName"
    }
}

if (Test-Path $LinuxSigDst) {
    $LinuxSigContent = (Get-Content -Raw -Path $LinuxSigDst).Trim()
    $Platforms["linux-x86_64"] = [ordered]@{
        signature = $LinuxSigContent
        url       = "https://github.com/$RepoSlug/releases/download/$Tag/$LinuxAppImageName"
    }
}

if (Test-Path $LinuxDebSigDst) {
    $LinuxDebSigContent = (Get-Content -Raw -Path $LinuxDebSigDst).Trim()
    $Platforms["linux-x86_64-deb"] = [ordered]@{
        signature = $LinuxDebSigContent
        url       = "https://github.com/$RepoSlug/releases/download/$Tag/$LinuxDebName"
    }
}

if (Test-Path $AndroidUniDst) {
    $UniSha256 = (Get-FileHash -Path $AndroidUniDst -Algorithm SHA256).Hash.ToLowerInvariant()
    $Platforms["android-tv-universal"] = [ordered]@{
        signature = ""
        url       = "https://github.com/$RepoSlug/releases/download/$Tag/$AndroidUniName"
        sha256    = $UniSha256
    }
}

if (Test-Path $AndroidArmDst) {
    $ArmSha256 = (Get-FileHash -Path $AndroidArmDst -Algorithm SHA256).Hash.ToLowerInvariant()
    $Platforms["android-tv-armv7"] = [ordered]@{
        signature = ""
        url       = "https://github.com/$RepoSlug/releases/download/$Tag/$AndroidArmName"
        sha256    = $ArmSha256
    }
}

$LatestObj = [ordered]@{
    version   = $Version
    notes     = $Notes
    pub_date  = $PubDate
    platforms = $Platforms
}

$LatestJsonPath = Join-Path $OutDir "latest.json"
$LatestJson = $LatestObj | ConvertTo-Json -Depth 6
# Write strictly UTF-8 WITHOUT BOM for Tauri v2 JSON parser compatibility!
[System.IO.File]::WriteAllText($LatestJsonPath, $LatestJson + "`n", [System.Text.UTF8Encoding]::new($false))

Write-Host "`n=================================================================="
Write-Host " RELEASE PACKAGE READY (ZERO SOURCE CODE UPLOADED)"
Write-Host "=================================================================="
Get-ChildItem -Path $OutDir | Sort-Object Name | Select-Object Name, Length, LastWriteTime | Format-Table -AutoSize

Write-Host "Next steps to publish $Tag on GitHub Releases (Releases-Only):"
Write-Host "  1. Open: https://github.com/$RepoSlug/releases/new"
Write-Host "  2. Tag version  : $Tag"
Write-Host "  3. Release title: YouTube Music Desktop $Tag"
Write-Host "  4. Drag & drop ALL files from:"
Write-Host "       $OutDir"
Write-Host "     (including latest.json, signed installer(s), .sig files, and .deb if present)"
Write-Host "  5. Click 'Publish release' (do NOT push source code to git)."
Write-Host "=================================================================="
