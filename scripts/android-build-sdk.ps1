param(
    [switch]$SkipRust,
    [switch]$PublishLocal = $true
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$androidRoot = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { 'E:\Android\Sdk' }
$jdkRoot = if ($env:JAVA_HOME) { $env:JAVA_HOME } else { 'E:\Android\jdk-17' }
$gradleBat = 'E:\Android\gradle-8.10.2\bin\gradle.bat'

$env:JAVA_HOME = $jdkRoot
$env:ANDROID_HOME = $androidRoot
if (Test-Path "$androidRoot\ndk") {
    $ndkDir = Get-ChildItem "$androidRoot\ndk" -Directory | Sort-Object Name -Descending | Select-Object -First 1
    if ($ndkDir) { $env:ANDROID_NDK_HOME = $ndkDir.FullName }
}
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:JAVA_HOME\bin;$androidRoot\platform-tools;$env:PATH"

$sdkModuleDir = Join-Path $root 'apps\android\aether-client-sdk'
$arm64So = Join-Path $sdkModuleDir 'src\main\jniLibs\arm64-v8a\libaether_mobile_ffi.so'

if (-not $SkipRust) {
    Write-Host "==> 1. Cross-compiling Rust aether-mobile-ffi for Android arm64-v8a (16 KB page-aligned)..."
    Push-Location $root
    try {
        $arm64Dir = Split-Path -Parent $arm64So
        New-Item -ItemType Directory -Force -Path $arm64Dir | Out-Null
        $prevRustFlags = $env:RUSTFLAGS
        $env:RUSTFLAGS = '-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384'
        try {
            cargo ndk -t arm64-v8a build --profile release-unstripped -p aether-mobile-ffi
            if ($LASTEXITCODE -ne 0) { throw "cargo ndk build failed ($LASTEXITCODE)" }
        } finally {
            $env:RUSTFLAGS = $prevRustFlags
        }
        $builtSo = Join-Path $root 'target\aarch64-linux-android\release-unstripped\libaether_mobile_ffi.so'
        Remove-Item (Join-Path $arm64Dir '*.so') -Force -ErrorAction SilentlyContinue
        Copy-Item -Force $builtSo $arm64So
        $llvmStrip = Join-Path $env:ANDROID_NDK_HOME 'toolchains\llvm\prebuilt\windows-x86_64\bin\llvm-strip.exe'
        if (Test-Path $llvmStrip) {
            & $llvmStrip --strip-unneeded $arm64So
            if ($LASTEXITCODE -ne 0) { throw "llvm-strip failed ($LASTEXITCODE)" }
        }

        Write-Host "==> 2. Regenerating UniFFI Kotlin bindings directly from Android .so (no host core rebuild)..."
        cargo run -p aether-uniffi-bindgen --bin uniffi-bindgen -- generate `
            --library $builtSo `
            --language kotlin `
            --out-dir (Join-Path $sdkModuleDir 'src\main\java')
        if ($LASTEXITCODE -ne 0) { throw "uniffi-bindgen failed ($LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
} elseif (-not (Test-Path $arm64So)) {
    throw "Missing native library at $arm64So. Re-run without -SkipRust."
}

$androidRootDir = Join-Path $root 'apps\android'
$localProps = Join-Path $androidRootDir 'local.properties'
Set-Content -Path $localProps -Value ("sdk.dir=" + $androidRoot.Replace('\', '\\')) -Encoding Ascii

Write-Host "==> 3. Running :aether-client-sdk unit tests and assembling release AAR..."
$tasks = @(':aether-client-sdk:testDebugUnitTest', ':aether-client-sdk:assembleRelease')
if ($PublishLocal) {
    $tasks += ':aether-client-sdk:publishToMavenLocal'
}

Push-Location $androidRootDir
try {
    if (Test-Path $gradleBat) {
        & $gradleBat @tasks --no-daemon
    } else {
        & gradle @tasks --no-daemon
    }
    if ($LASTEXITCODE -ne 0) { throw "Gradle SDK build failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}

$aarPath = Join-Path $sdkModuleDir 'build\outputs\aar\aether-client-sdk-release.aar'
Write-Host "==> SDK AAR ready: $aarPath"
if ($PublishLocal) {
    Write-Host "==> Published to MavenLocal: com.aetherdesk:aether-client-sdk:0.9.0"
}
