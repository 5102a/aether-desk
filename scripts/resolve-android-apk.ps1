# Resolve only this build's APK. This helper never invokes ADB.
param(
    [Parameter(Mandatory)][string]$Root,
    [Parameter(Mandatory)][string]$AndroidRoot,
    [Parameter(Mandatory)][string]$JdkRoot,
    [switch]$Release,
    [switch]$Install
)
$ErrorActionPreference = 'Stop'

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
& "$jdkRoot\bin\java.exe" -jar $signer verify $apkPath | Out-Host
if ($LASTEXITCODE -ne 0) { throw 'APK signature verification failed. Installation stopped.' }
return $apkPath
