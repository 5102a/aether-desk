param(
    [switch]$Release,
    [switch]$SkipTests
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$profile = if ($Release) { 'release' } else { 'debug' }

Push-Location $root
try {
    Write-Host "==> 1. Building Windows native SDK libraries (aether-mobile-ffi + aether-c-abi, $profile)..."
    $cargoArgs = @('build', '--locked', '-p', 'aether-mobile-ffi', '-p', 'aether-c-abi')
    if ($Release) { $cargoArgs += '--release' }
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }

    $targetDir = Join-Path $root "target\$profile"
    $ffiDll = Join-Path $targetDir 'aether_mobile_ffi.dll'
    $cAbiDll = Join-Path $targetDir 'aether_c_abi.dll'
    if (-not (Test-Path $ffiDll)) { throw "Missing $ffiDll" }
    if (-not (Test-Path $cAbiDll)) { throw "Missing $cAbiDll" }

    Write-Host "==> 2. Generating UniFFI Python bindings..."
    $pyFfiDir = Join-Path $root 'sdk\python\aether-client\src\aether_client\_ffi'
    New-Item -ItemType Directory -Force -Path $pyFfiDir | Out-Null
    & cargo run --locked -p aether-uniffi-bindgen --bin uniffi-bindgen -- generate `
        --library $ffiDll `
        --language python `
        --out-dir $pyFfiDir
    if ($LASTEXITCODE -ne 0) { throw "uniffi-bindgen python failed ($LASTEXITCODE)" }
    Copy-Item -Force $ffiDll (Join-Path $pyFfiDir 'aether_mobile_ffi.dll')
    Set-Content -Path (Join-Path $pyFfiDir '__init__.py') -Value '' -Encoding Ascii

    Write-Host "==> 3. Staging Windows SDK distribution bundle..."
    $distDir = Join-Path $root 'dist\sdk\windows-x86_64'
    New-Item -ItemType Directory -Force -Path (Join-Path $distDir 'bin'), (Join-Path $distDir 'lib'), (Join-Path $distDir 'include') | Out-Null
    Copy-Item -Force $cAbiDll (Join-Path $distDir 'bin\aether_c_abi.dll')
    Copy-Item -Force $ffiDll (Join-Path $distDir 'bin\aether_mobile_ffi.dll')
    $cAbiLib = Join-Path $targetDir 'aether_c_abi.dll.lib'
    if (Test-Path $cAbiLib) {
        Copy-Item -Force $cAbiLib (Join-Path $distDir 'lib\aether_c_abi.dll.lib')
    }
    Copy-Item -Force (Join-Path $root 'sdk\c\include\aether_client.h') (Join-Path $distDir 'include\aether_client.h')

    if (-not $SkipTests) {
        Write-Host "==> 4. Running Rust C-ABI tests and Python + ctypes live smoke verification..."
        & cargo test --locked -p aether-c-abi
        if ($LASTEXITCODE -ne 0) { throw "cargo test -p aether-c-abi failed ($LASTEXITCODE)" }

        $env:AETHER_C_ABI_LIB = $cAbiDll
        & python -m unittest discover -s (Join-Path $root 'sdk\python\aether-client\tests') -v
        if ($LASTEXITCODE -ne 0) { throw "Python SDK verification tests failed ($LASTEXITCODE)" }
    }

    Write-Host "==> Windows Desktop SDK ready: $distDir"
} finally {
    Pop-Location
}
