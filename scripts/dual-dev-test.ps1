<#
.SYNOPSIS
    One-command dual-machine build, sync, deploy, and automated E2E desktop+tunnel verification
    between this Windows PC and a remote macOS Host.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\dual-dev-test.ps1 -Target "My Mac" -RemoteRepo "/path/to/aether-desk"
    powershell -ExecutionPolicy Bypass -File scripts\dual-dev-test.ps1 -Target "My Mac" -SkipBuild -ExpectAudio -TestDisplaySwitch -TestReconnect
#>
param(
    [string]$Target = $env:AETHERDESK_TEST_TARGET,
    [string]$RemoteRepo = $env:AETHERDESK_MAC_REPO,
    [string]$ViewerExe = "$env:LOCALAPPDATA\Programs\AetherDesk\aether-viewer.exe",
    [switch]$SkipWindowsBuild,
    [switch]$SkipMacDeploy,
    [switch]$SkipBuild,
    [int]$ProbeDuration = 4,
    [switch]$TestPointer,
    [switch]$TestClipboard,
    [switch]$TestDisplaySwitch,
    [switch]$TestAudio,
    [switch]$TestReconnect,
    [switch]$TestExtendedFeatures
)

$ErrorActionPreference = 'Stop'
if ([string]::IsNullOrWhiteSpace($Target)) {
    throw "Set -Target or AETHERDESK_TEST_TARGET to the paired Mac target."
}
if (-not $SkipBuild -and -not $SkipMacDeploy -and [string]::IsNullOrWhiteSpace($RemoteRepo)) {
    throw "Set -RemoteRepo or AETHERDESK_MAC_REPO to the absolute path of the Mac checkout."
}
$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

    if (-not $SkipBuild -and -not $SkipWindowsBuild) {
        Write-Host "==> [1/4] Building and installing Windows release binaries (-SkipLaunch)..."
        & powershell -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "windows-update-app.ps1") -SkipLaunch
        if ($LASTEXITCODE -ne 0) { throw "Windows build/install failed" }
    }

    if (-not (Test-Path $ViewerExe)) {
        $ViewerExe = Join-Path $repoRoot "target\release\aether-viewer.exe"
    }
    if (-not (Test-Path $ViewerExe)) {
        throw "aether-viewer.exe not found at $ViewerExe"
    }

    if (-not $SkipBuild -and -not $SkipMacDeploy) {
        Write-Host "==> [2/4] Pulling, building, signing, and restarting remote macOS Host ($Target)..."
        $quotedRemoteRepo = "'" + $RemoteRepo.Replace("'", "'\''") + "'"
        $stageScript = @"
set -euo pipefail
export TMPDIR=/tmp
export TEMP=/tmp
export TMP=/tmp
export PATH="`$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:`$PATH"
cd -- $quotedRemoteRepo
git pull --ff-only origin main
cargo build --release -p aether-desk -p aether-host -p aether-viewer
mkdir -p /tmp/aether-update-stage
cp target/release/AetherDesk target/release/aether-host target/release/aether-viewer /tmp/aether-update-stage/
chmod +x /tmp/aether-update-stage/AetherDesk /tmp/aether-update-stage/aether-host /tmp/aether-update-stage/aether-viewer
python3 - <<'PY'
import json, pathlib
p = pathlib.Path.home() / "Library/Application Support/AetherDesk/app-config.json"
if p.exists():
    data = json.loads(p.read_text(encoding="utf-8"))
    data["auto_start_host"] = True
    p.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
PY
cat > /tmp/aether-swap.sh <<'SWAP'
#!/usr/bin/env bash
set -euo pipefail
unset TMPDIR TEMP TMP
exec > /tmp/aether-self-update.log 2>&1
sleep 1
pkill -x AetherDesk || true
for i in 1 2 3 4 5; do
  pgrep -x AetherDesk >/dev/null 2>&1 || break
  sleep 0.5
done
cp /tmp/aether-update-stage/AetherDesk /Applications/AetherDesk.app/Contents/MacOS/AetherDesk
cp /tmp/aether-update-stage/aether-host /Applications/AetherDesk.app/Contents/MacOS/aether-host
cp /tmp/aether-update-stage/aether-viewer /Applications/AetherDesk.app/Contents/MacOS/aether-viewer
chmod +x /Applications/AetherDesk.app/Contents/MacOS/AetherDesk \
         /Applications/AetherDesk.app/Contents/MacOS/aether-host \
         /Applications/AetherDesk.app/Contents/MacOS/aether-viewer
if security find-identity -v -p codesigning 2>/dev/null | grep -q "AetherDesk Local Signing"; then
  codesign --force --deep --sign "AetherDesk Local Signing" /Applications/AetherDesk.app
else
  codesign --force --deep --sign - /Applications/AetherDesk.app
fi
xattr -dr com.apple.quarantine /Applications/AetherDesk.app 2>/dev/null || true
open -a /Applications/AetherDesk.app
rm -rf /tmp/aether-update-stage
SWAP
chmod +x /tmp/aether-swap.sh
nohup /tmp/aether-swap.sh </dev/null >/dev/null 2>&1 &
echo "MAC_SWAP_DISPATCHED"
"@
        $stageScriptUnix = $stageScript -replace "`r`n", "`n"
        $b64 = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($stageScriptUnix))
        & $ViewerExe exec $Target -- "bash -lc 'echo $b64 | base64 -d | bash'"
        if ($LASTEXITCODE -ne 0) { throw "Remote macOS build/swap failed" }

        Write-Host "==> Waiting for $Target to come back online..."
        $online = $false
        $prevPref = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            for ($i = 0; $i -lt 15; $i++) {
                Start-Sleep -Seconds 2
                & $ViewerExe info $Target --json 2>$null | Out-Null
                if ($LASTEXITCODE -eq 0) {
                    $online = $true
                    break
                }
            }
        }
        finally {
            $ErrorActionPreference = $prevPref
        }
        if (-not $online) { throw "Timed out waiting for $Target to reconnect after restart" }
    }

    Write-Host "==> [3/4] Checking tunnel info & dual-end build versions..."
    & $ViewerExe info $Target --json
    if ($LASTEXITCODE -ne 0) { throw "aether-viewer info failed" }
    & $ViewerExe version $Target --json

    Write-Host "==> [4/4] Running automated headless desktop E2E probe against $Target..."
    $probeArgs = @("probe", $Target, "--duration", "$ProbeDuration", "--expect-direct", "--expect-cursor", "--json")
    if ($TestPointer) { $probeArgs += "--test-pointer" }
    if ($TestDisplaySwitch) { $probeArgs += "--test-display-switch" }
    if ($TestAudio) { $probeArgs += "--test-audio" }
    if ($TestReconnect) { $probeArgs += "--test-reconnect" }

    $clipMarker = $null
    if ($TestClipboard) {
        $clipMarker = "aether-e2e-clip-$(Get-Random -Minimum 10000 -Maximum 99999)"
        $probeArgs += @("--test-clipboard", $clipMarker)
    }

    & $ViewerExe @probeArgs
    $probeCode = $LASTEXITCODE

    if ($clipMarker) {
        Write-Host "==> Verifying remote clipboard received '$clipMarker'..."
        $remoteClip = (& $ViewerExe exec $Target --no-mux --timeout 15 -- "pbpaste" 2>$null | Out-String).Trim()
        Write-Host "Remote clipboard: '$remoteClip'"
        if ($remoteClip -ne $clipMarker) {
            throw "Clipboard verification failed: expected '$clipMarker', got '$remoteClip'"
        }
    }

    if ($probeCode -ne 0) {
        throw "Desktop E2E probe FAILED (exit code $probeCode)"
    }

    if ($TestExtendedFeatures) {
        Write-Host "==> [5/5] Verifying P1-P3 & Privacy Screen features live against $Target..."
        & $ViewerExe ping $Target --no-mux --json
        if ($LASTEXITCODE -ne 0) { throw "ping failed" }

        $fsTestDir = "/tmp/aether-e2e-fs-$(Get-Random -Minimum 10000 -Maximum 99999)"
        $fsTestDir2 = "${fsTestDir}-renamed"
        & $ViewerExe mkdir $Target $fsTestDir --no-mux
        if ($LASTEXITCODE -ne 0) { throw "mkdir failed" }
        & $ViewerExe ls $Target /tmp --no-mux | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "ls failed" }
        & $ViewerExe mv $Target $fsTestDir $fsTestDir2 --no-mux
        if ($LASTEXITCODE -ne 0) { throw "mv failed" }
        & $ViewerExe rm $Target $fsTestDir2 -r --no-mux
        if ($LASTEXITCODE -ne 0) { throw "rm failed" }

        try {
            & $ViewerExe privacy $Target on --mode text --title "AetherDesk E2E Verification" --subtitle "Auto-closing in 1s" --no-mux --json
            if ($LASTEXITCODE -ne 0) { throw "privacy on failed" }
            Start-Sleep -Milliseconds 300
            $pongJson = (& $ViewerExe ping $Target --no-mux --json | Out-String)
            Write-Host "Privacy-active ping: $pongJson"
        }
        finally {
            & $ViewerExe privacy $Target off --no-mux --json | Out-Null
        }

        & $ViewerExe audit $Target --limit 8 --no-mux --json
        if ($LASTEXITCODE -ne 0) { throw "audit query failed" }

        & $ViewerExe pair-uri --json
        if ($LASTEXITCODE -ne 0) { throw "pair-uri failed" }
        & $ViewerExe service status --json
        if ($LASTEXITCODE -ne 0) { throw "service status failed" }
    }

    Write-Host "==> ALL DUAL-END E2E CHECKS PASSED!"
}
finally {
    Pop-Location
}
