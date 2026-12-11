param(
    [switch]$SkipBuild,
    [switch]$SkipLaunch,
    [switch]$InstallSystemService,
    [string]$InstallDir = "$env:LOCALAPPDATA\Programs\AetherDesk"
)

$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"

    if (-not $SkipBuild) {
        Write-Host "==> Building Windows release binaries (AetherDesk, aether-host, aether-viewer)..."
        cargo build --release -p aether-desk -p aether-host -p aether-viewer
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    }

    Write-Host "==> Stopping running AetherDeskService / AetherDesk instances (zero-UAC when service DACL is configured)..."
    $guiWasRunning = [bool](Get-Process -Name "AetherDesk" -ErrorAction SilentlyContinue)
    $hasSystemSvc = $false
    $serviceStopDenied = $false
    $svc = Get-Service -Name "AetherDeskService" -ErrorAction SilentlyContinue
    if ($svc) {
        $hasSystemSvc = $true
        if ($svc.Status -ne "Stopped") {
            try {
                Stop-Service -Name "AetherDeskService" -Force -ErrorAction Stop
                $deadline = (Get-Date).AddSeconds(10)
                while ((Get-Date) -lt $deadline) {
                    $svc.Refresh()
                    if ($svc.Status -eq "Stopped") { break }
                    Start-Sleep -Milliseconds 150
                }
            } catch {
                $serviceStopDenied = $true
                Write-Warning "Zero-UAC Stop-Service failed ($($_.Exception.Message)). Will stage binaries via rename and refresh service permissions if -InstallSystemService is set."
            }
        }
    }

    # Stop user-mode GUI (and user-mode aether-host if SYSTEM service is not managing it).
    Get-Process -Name "AetherDesk" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    if (-not $hasSystemSvc) {
        Get-Process -Name "aether-host" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    }
    for ($w = 0; $w -lt 25; $w++) {
        $stillGui = Get-Process -Name "AetherDesk" -ErrorAction SilentlyContinue
        $stillHost = if ($hasSystemSvc -and $serviceStopDenied) { $null } else { Get-Process -Name "aether-host" -ErrorAction SilentlyContinue }
        if (-not $stillGui -and -not $stillHost) { break }
        Start-Sleep -Milliseconds 200
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    # Clean up any leftover .old files from earlier atomic renames.
    Get-ChildItem -Path $InstallDir -Filter "*.old" -ErrorAction SilentlyContinue | Remove-Item -Force -ErrorAction SilentlyContinue

    $exe = Join-Path $InstallDir "AetherDesk.exe"
    try {
        foreach ($bin in @("AetherDesk.exe", "aether-host.exe", "aether-viewer.exe")) {
            $src = Join-Path "target\release" $bin
            if (Test-Path $src) {
                $dst = Join-Path $InstallDir $bin
                $copied = $false
                for ($i = 0; $i -lt 8; $i++) {
                    try {
                        Copy-Item -Force $src $dst -ErrorAction Stop
                        $copied = $true
                        break
                    } catch {
                        # Windows allows renaming a locked running executable inside a user-owned
                        # directory so the brand-new binary can be placed at the canonical path
                        # cleanly without UAC.
                        if (Test-Path $dst) {
                            $old = "$dst.old"
                            Remove-Item -Force $old -ErrorAction SilentlyContinue
                            try {
                                Move-Item -Force $dst $old -ErrorAction Stop
                                Copy-Item -Force $src $dst -ErrorAction Stop
                                $copied = $true
                                break
                            } catch {
                                Start-Sleep -Milliseconds 300
                            }
                        } else {
                            Start-Sleep -Milliseconds 300
                        }
                    }
                }
                if (-not $copied) {
                    throw "Failed to update $dst after retries."
                }
            }
        }
        Write-Host "==> Updated binaries in $InstallDir"

        # Refresh Windows Shell / Explorer icon cache so taskbar, Start Menu, and desktop shortcuts
        # immediately pick up any updated embedded icon inside AetherDesk.exe.
        try {
            Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class AetherShellNotify {
    [DllImport("shell32.dll")]
    public static extern void SHChangeNotify(int eventId, uint flags, IntPtr item1, IntPtr item2);
}
"@ -ErrorAction SilentlyContinue
            [AetherShellNotify]::SHChangeNotify(0x08000000, 0x0000, [IntPtr]::Zero, [IntPtr]::Zero)
            Start-Process -FilePath "ie4uinit.exe" -ArgumentList "-show" -WindowStyle Hidden -ErrorAction SilentlyContinue
            Write-Host "==> Refreshed Windows Shell icon cache."
        } catch {
            Write-Verbose "Icon cache refresh skipped: $($_.Exception.Message)"
        }

        # Configure Windows Defender Firewall rules when running elevated (when AetherDeskService
        # is installed, install-service already configures these once so normal updates stay zero-UAC).
        $isAdmin = ([Security.Principal.WindowsPrincipal] [Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
            [Security.Principal.WindowsBuiltInRole]::Administrator
        )
        if ($isAdmin) {
            foreach ($bin in @("AetherDesk.exe", "aether-host.exe")) {
                $exePath = Join-Path $InstallDir $bin
                if (Test-Path $exePath) {
                    $ruleName = "AetherDesk ($bin)"
                    Get-NetFirewallRule -DisplayName $ruleName -ErrorAction SilentlyContinue | Remove-NetFirewallRule -ErrorAction SilentlyContinue
                    New-NetFirewallRule -DisplayName $ruleName -Direction Inbound -Program $exePath -Action Allow -Profile Any -Protocol UDP | Out-Null
                    New-NetFirewallRule -DisplayName "$ruleName TCP" -Direction Inbound -Program $exePath -Action Allow -Profile Any -Protocol TCP | Out-Null
                }
            }
            Write-Host "==> Configured Windows Defender Firewall rules for P2P traversal."
        }
    }
    finally {
        $hostBin = Join-Path $InstallDir "aether-host.exe"
        if ($InstallSystemService -and (Test-Path $hostBin)) {
            Write-Host "==> Ensuring AetherDeskService (SYSTEM lock/UAC service; skips UAC when already configured)..."
            & $hostBin install-service --config-dir "$env:APPDATA\AetherDesk"
            if (-not $SkipLaunch -and $guiWasRunning -and (Test-Path $exe)) {
                Write-Host "==> Launching AetherDesk GUI: $exe"
                Start-Process -FilePath $exe
            }
        } elseif (-not $SkipLaunch) {
            if ($hasSystemSvc) {
                Write-Host "==> Starting AetherDeskService (zero-UAC)..."
                Start-Service -Name "AetherDeskService" -ErrorAction Stop
                $svc = Get-Service -Name "AetherDeskService"
                $deadline = (Get-Date).AddSeconds(6)
                while ((Get-Date) -lt $deadline) {
                    $svc.Refresh()
                    if ($svc.Status -eq "Running") { break }
                    Start-Sleep -Milliseconds 150
                }
                Write-Host "==> AetherDeskService status: $($svc.Status)"
            }
            if (($guiWasRunning -or -not $hasSystemSvc) -and (Test-Path $exe)) {
                Write-Host "==> Launching AetherDesk GUI: $exe"
                Start-Process -FilePath $exe
            }
        }
    }
    Write-Host "Done."
}
finally {
    Pop-Location
}
