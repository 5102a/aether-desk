<#
.SYNOPSIS
    Bump workspace version in Cargo.toml, verify Cargo.lock, commit, tag vX.Y.Z, and optionally
    push to origin to trigger the GitHub Actions Release workflow (building Windows/macOS installers,
    portable .tar.gz archives, SHA256SUMS.txt, and latest.json).

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\cut-release.ps1 -Version 0.4.0 -Push
#>
param(
    [Parameter(Mandatory = $true)]
    [string]$Version,
    [switch]$Push
)

$ErrorActionPreference = 'Stop'
if ($Version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') {
    throw "Invalid semver '$Version' (expected e.g. 0.4.0)"
}
$tag = "v$Version"
$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
    $dirty = git status --porcelain
    if ($dirty) {
        throw "Working tree is not clean. Commit or stash changes before cutting a release."
    }

    $cargoPath = Join-Path $repoRoot "Cargo.toml"
    $raw = Get-Content -Raw -Encoding UTF8 $cargoPath
    $updated = [regex]::Replace($raw, '(?m)^version\s*=\s*"[^"]+"', "version = `"$Version`"", 1)
    if ($updated -eq $raw) {
        Write-Host "Cargo.toml already at version $Version"
    } else {
        [IO.File]::WriteAllText($cargoPath, $updated, [Text.UTF8Encoding]::new($false))
        Write-Host "==> Updated Cargo.toml workspace version to $Version"
    }

    Write-Host "==> Verifying workspace compilation and updating Cargo.lock..."
    cargo check --workspace
    if ($LASTEXITCODE -ne 0) { throw "cargo check failed" }

    git add Cargo.toml Cargo.lock
    git diff --cached --quiet
    if ($LASTEXITCODE -ne 0) {
        git commit -m "release: $tag"
    }
    git tag -a $tag -m "AetherDesk $tag"
    Write-Host "==> Created annotated tag $tag"

    if ($Push) {
        git push origin main
        git push origin $tag
        Write-Host "==> Pushed main and $tag; GitHub Actions Release workflow will build installers + latest.json."
    } else {
        Write-Host "Dry local release ready. Push with: git push origin main; git push origin $tag"
    }
}
finally {
    Pop-Location
}
