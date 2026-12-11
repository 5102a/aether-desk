param(
    [string]$Tag = "v0.3.0",
    [switch]$SkipBuild,
    [switch]$UploadToRelease
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    $version = $Tag.TrimStart('v')

    if (-not $SkipBuild) {
        Write-Host "Building release binaries (AetherDesk, aether-host, aether-viewer)..."
        cargo build --release -p aether-desk -p aether-host -p aether-viewer
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    }

    $iscc = @(
        "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
        "C:\Program Files\Inno Setup 6\ISCC.exe",
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1

    if (-not $iscc) {
        $cmd = Get-Command iscc.exe -ErrorAction SilentlyContinue
        if ($cmd) { $iscc = $cmd.Source }
    }
    if (-not $iscc) {
        throw "Inno Setup 6 (ISCC.exe) not found. Install via: winget install --id JRSoftware.InnoSetup --silent"
    }

    $binDir = (Resolve-Path "target\release").Path
    $outDir = Join-Path $repoRoot "dist"
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
    $issPath = (Resolve-Path "packaging\windows\aether-desk.iss").Path

    Write-Host "Packaging Windows installer via $iscc ..."
    & $iscc "/DAppVersion=$version" "/DAppTag=$Tag" "/DBinDir=$binDir" "/DOutDir=$outDir" $issPath
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC.exe failed with exit code $LASTEXITCODE"
    }

    $setupExe = Join-Path $outDir "AetherDesk-$Tag-windows-x86_64-setup.exe"
    if (-not (Test-Path $setupExe)) {
        throw "Expected installer not found: $setupExe"
    }

    $item = Get-Item $setupExe
    $hash = (Get-FileHash $setupExe -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host ("Built: {0} ({1:N2} MB)" -f $item.FullName, ($item.Length / 1MB))
    Write-Host ("SHA256: {0}" -f $hash)

    if ($UploadToRelease) {
        Remove-Item Env:GH_TOKEN,Env:GITHUB_TOKEN -ErrorAction SilentlyContinue
        Write-Host "Uploading $($item.Name) to GitHub Release $Tag ..."
        gh release upload $Tag $setupExe --clobber
        if ($LASTEXITCODE -ne 0) {
            throw "gh release upload failed with exit code $LASTEXITCODE"
        }
        Write-Host "Uploaded $($item.Name) to Release $Tag successfully."
    }
}
finally {
    Pop-Location
}
