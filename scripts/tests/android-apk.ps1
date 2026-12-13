# Offline negative cases. Requires JAVA_HOME and Android SDK Build Tools 35.0.0.
$ErrorActionPreference = 'Stop'
$fixture = Join-Path ([IO.Path]::GetTempPath()) ("aether-apk-" + [guid]::NewGuid())
$dir = Join-Path $fixture 'apps/android/app/build/outputs/apk/release'
$resolve = Join-Path $PSScriptRoot '../resolve-android-apk.ps1'
$options = @{ Root = $fixture; AndroidRoot = $env:ANDROID_HOME; JdkRoot = $env:JAVA_HOME; Release = $true }

if (-not (Test-Path -LiteralPath (Join-Path $env:ANDROID_HOME 'build-tools/35.0.0/lib/apksigner.jar'))) {
    throw 'Android SDK Build Tools 35.0.0 required'
}

function Assert-InstallBlocked([string]$expected) {
    try {
        & $resolve @options -Install
    } catch {
        if ($_.Exception.Message -like $expected) { return }
        throw
    }
    throw "Unexpected install candidate. Expected $expected"
}

New-Item -ItemType Directory -Path $dir | Out-Null
try {
    # Both names exist. Selecting by file existence would pick a stale APK.
    Set-Content (Join-Path $dir 'app-release.apk') 'invalid'
    Set-Content (Join-Path $dir 'app-release-unsigned.apk') 'unsigned'
    $metadata = Join-Path $dir 'output-metadata.json'
    Set-Content $metadata '{"elements":[{"outputFile":"app-release-unsigned.apk"}]}'
    if (& $resolve @options) { throw 'Unsigned output reported as installable' }
    Assert-InstallBlocked 'Cannot install an unsigned*'
    Set-Content $metadata '{"elements":[]}'
    Assert-InstallBlocked 'Expected exactly one*'
    Set-Content $metadata '{"elements":[{"outputFile":"app-release.apk"}]}'
    Assert-InstallBlocked 'APK signature verification failed*'
    Write-Host 'PASS Android APK selection and verification failures'
} finally {
    Remove-Item -LiteralPath $fixture -Recurse -Force
}
