param(
    [switch]$Release,
    [switch]$Install,
    [switch]$SkipRust,
    [string]$Serial = ''
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$androidRoot = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { 'E:\Android\Sdk' }
$jdkRoot = if ($env:JAVA_HOME) { $env:JAVA_HOME } else { 'E:\Android\jdk-17' }
$gradleBat = 'E:\Android\gradle-8.10.2\bin\gradle.bat'

$env:JAVA_HOME = $jdkRoot
$env:ANDROID_HOME = $androidRoot
$env:ANDROID_NDK_HOME = (Get-ChildItem "$androidRoot\ndk" -Directory | Sort-Object Name -Descending | Select-Object -First 1).FullName
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:JAVA_HOME\bin;$androidRoot\platform-tools;$env:PATH"

$jniDir = Join-Path $root 'apps\android\aether-client-sdk\src\main\jniLibs'
$arm64Dir = Join-Path $jniDir 'arm64-v8a'
$arm64So = Join-Path $arm64Dir 'libaether_mobile_ffi.so'

if (-not $SkipRust) {
    Write-Host "==> 1. Cross-compiling Rust aether-mobile-ffi for Android arm64-v8a (16 KB page-aligned)..."
    Push-Location $root
    try {
        New-Item -ItemType Directory -Force -Path $arm64Dir | Out-Null
        $prevRustFlags = $env:RUSTFLAGS
        # Mandatory for Android 15/16/17 16 KB memory page-size devices (LOAD + GNU_RELRO alignment).
        $env:RUSTFLAGS = '-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384'
        try {
            cargo ndk -t arm64-v8a build --profile release-unstripped -p aether-mobile-ffi
            if ($LASTEXITCODE -ne 0) { throw "cargo ndk build failed ($LASTEXITCODE)" }
        } finally {
            $env:RUSTFLAGS = $prevRustFlags
        }
        # Copy ONLY libaether_mobile_ffi.so (avoid packaging unused transitive cdylib artifacts like libiroh.so).
        Remove-Item (Join-Path $arm64Dir '*.so') -Force -ErrorAction SilentlyContinue
        # Clean legacy pre-SDK jniLibs path so migrating developer machines avoid duplicate .so merge conflicts.
        $legacyAppJni = Join-Path $root 'apps\android\app\src\main\jniLibs\arm64-v8a\libaether_mobile_ffi.so'
        if (Test-Path $legacyAppJni) {
            Remove-Item $legacyAppJni -Force -ErrorAction SilentlyContinue
        }
        $builtSo = Join-Path $root 'target\aarch64-linux-android\release-unstripped\libaether_mobile_ffi.so'
        Copy-Item -Force $builtSo $arm64So
        $llvmStrip = Join-Path $env:ANDROID_NDK_HOME 'toolchains\llvm\prebuilt\windows-x86_64\bin\llvm-strip.exe'
        if (Test-Path $llvmStrip) {
            & $llvmStrip --strip-unneeded $arm64So
            if ($LASTEXITCODE -ne 0) { throw "llvm-strip failed ($LASTEXITCODE)" }
        }

        Write-Host "==> 2. Generating UniFFI Kotlin bindings directly from Android .so..."
        cargo run -p aether-uniffi-bindgen --bin uniffi-bindgen -- generate `
            --library $builtSo `
            --language kotlin `
            --out-dir (Join-Path $root 'apps\android\aether-client-sdk\src\main\java')
        if ($LASTEXITCODE -ne 0) { throw "uniffi-bindgen failed ($LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
} elseif (-not (Test-Path $arm64So)) {
    throw "Missing native library at $arm64So. Re-run without -SkipRust."
}

Write-Host "==> 3. Building Android APK via Gradle..."
$androidAppDir = Join-Path $root 'apps\android'
$localProps = Join-Path $androidAppDir 'local.properties'
$escapedSdk = $androidRoot.Replace('\', '\\')
Set-Content -Path $localProps -Value "sdk.dir=$escapedSdk" -Encoding Ascii

Push-Location $androidAppDir
try {
    $task = if ($Release) { 'assembleRelease' } else { 'assembleDebug' }
    if (Test-Path $gradleBat) {
        & $gradleBat $task --no-daemon
    } else {
        & gradle $task --no-daemon
    }
    if ($LASTEXITCODE -ne 0) { throw "Gradle $task failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}

$apkPath = & "$PSScriptRoot/resolve-android-apk.ps1" -Root $root -AndroidRoot $androidRoot -JdkRoot $jdkRoot -Release:$Release -Install:$Install
if (-not $apkPath) { return }
Write-Host "==> APK signature verified: $apkPath"

if ($Install) {
    $adb = "$androidRoot\platform-tools\adb.exe"
    $adbArgs = @()
    if (-not [string]::IsNullOrWhiteSpace($Serial)) {
        $adbArgs += @('-s', $Serial)
    }
    Write-Host "==> Installing APK to connected ADB device..."
    & $adb @adbArgs install -r $apkPath
    if ($LASTEXITCODE -ne 0) { throw "adb install failed ($LASTEXITCODE)" }
    & $adb @adbArgs shell am start -n com.aetherdesk/.MainActivity
}
