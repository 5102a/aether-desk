param(
    [switch]$Release,
    [switch]$Install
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

Write-Host "==> 1. Cross-compiling Rust aether-mobile-ffi for Android arm64-v8a (16 KB page-aligned)..."
Push-Location $root
try {
    $jniDir = Join-Path $root 'apps\android\app\src\main\jniLibs'
    $arm64Dir = Join-Path $jniDir 'arm64-v8a'
    New-Item -ItemType Directory -Force -Path $arm64Dir | Out-Null
    $prevRustFlags = $env:RUSTFLAGS
    # Mandatory for Android 15/16/17 16 KB memory page-size devices (LOAD + GNU_RELRO alignment).
    $env:RUSTFLAGS = '-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384'
    try {
        cargo ndk -t arm64-v8a build --release -p aether-mobile-ffi
        if ($LASTEXITCODE -ne 0) { throw "cargo ndk build failed ($LASTEXITCODE)" }
    } finally {
        $env:RUSTFLAGS = $prevRustFlags
    }
    # Copy ONLY libaether_mobile_ffi.so (avoid packaging unused transitive cdylib artifacts like libiroh.so).
    Remove-Item (Join-Path $arm64Dir '*.so') -Force -ErrorAction SilentlyContinue
    Copy-Item -Force (Join-Path $root 'target\aarch64-linux-android\release\libaether_mobile_ffi.so') (Join-Path $arm64Dir 'libaether_mobile_ffi.so')

    Write-Host "==> 2. Generating UniFFI Kotlin bindings..."
    cargo build -p aether-mobile-ffi
    if ($LASTEXITCODE -ne 0) { throw "host build for uniffi metadata failed ($LASTEXITCODE)" }
    $metaLib = Join-Path $root 'target\debug\aether_mobile_ffi.dll'
    cargo run -p aether-mobile-ffi --bin uniffi-bindgen -- generate `
        --library $metaLib `
        --language kotlin `
        --config (Join-Path $root 'crates\aether-mobile-ffi\uniffi.toml') `
        --out-dir (Join-Path $root 'apps\android\app\src\main\java')
    if ($LASTEXITCODE -ne 0) { throw "uniffi-bindgen failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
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

$apkRel = if ($Release) {
    # An earlier signed build may still be present beside this build's unsigned output.
    $releaseDir = 'apps\android\app\build\outputs\apk\release'
    $metadata = Get-Content -Raw -LiteralPath (Join-Path $root "$releaseDir\output-metadata.json") | ConvertFrom-Json
    $outputs = @($metadata.elements)
    if ($outputs.Count -ne 1 -or $outputs[0].outputFile -cnotin @('app-release.apk', 'app-release-unsigned.apk')) {
        throw 'Expected exactly one recognized release APK in Gradle output metadata.'
    }
    Join-Path $releaseDir $outputs[0].outputFile
} else {
    'apps\android\app\build\outputs\apk\debug\app-debug.apk'
}
$apkPath = Join-Path $root $apkRel
if (-not (Test-Path -LiteralPath $apkPath -PathType Leaf)) {
    throw "Missing Gradle output: $apkPath"
}
if ($Release -and $outputs[0].outputFile -eq 'app-release-unsigned.apk') {
    if ($Install) { throw 'Cannot install an unsigned release APK. Keep the existing installation.' }
    Write-Warning "Unsigned build for inspection only. Do not install or distribute: $apkPath"
    return
}

$signer = Join-Path $androidRoot 'build-tools\35.0.0\lib\apksigner.jar'
& "$jdkRoot\bin\java.exe" -jar $signer verify $apkPath
if ($LASTEXITCODE -ne 0) { throw 'APK signature verification failed. Installation stopped.' }
Write-Host "==> APK signature verified: $apkPath"

if ($Install) {
    Write-Host "==> Installing APK to connected ADB device..."
    & "$androidRoot\platform-tools\adb.exe" install -r $apkPath
    if ($LASTEXITCODE -ne 0) { throw "adb install failed ($LASTEXITCODE)" }
    & "$androidRoot\platform-tools\adb.exe" shell am start -n com.aetherdesk/.MainActivity
}
