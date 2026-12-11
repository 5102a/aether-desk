param(
    [Parameter(Mandatory = $false)]
    [string]$HostEndpointId,

    [Parameter(Mandatory = $false)]
    [string]$RelayUrl = $(if ($env:AETHER_RELAY_URL) { $env:AETHER_RELAY_URL } else { "" }),

    [Parameter(Mandatory = $false)]
    [string]$RelayToken = $(if ($env:AETHER_RELAY_TOKEN) { $env:AETHER_RELAY_TOKEN } else { "" }),

    [switch]$PrintId
)

$ErrorActionPreference = "Stop"
$exe = Join-Path $PSScriptRoot "aether-viewer.exe"
if (-not (Test-Path $exe)) {
    $exe = Join-Path (Split-Path $PSScriptRoot -Parent) "aether-viewer.exe"
}
if (-not (Test-Path $exe)) {
    throw "aether-viewer.exe not found next to this script."
}

$keyDir = Join-Path $env:USERPROFILE ".config\aether-desk"
$keyFile = Join-Path $keyDir "viewer.key"

if ($PrintId -or -not $HostEndpointId) {
    $id = (& $exe --key-file $keyFile --print-id).Trim()
    Write-Output "Viewer EndpointId: $id"
    if (-not $HostEndpointId) {
        Write-Output "Pass -HostEndpointId <HOST_ID> [-RelayUrl <URL>] [-RelayToken <TOKEN>] to launch GUI session."
    }
    exit 0
}

$argsList = @(
    "--key-file", $keyFile,
    "--connect", $HostEndpointId,
    "--gui"
)
if (-not [string]::IsNullOrWhiteSpace($RelayUrl)) {
    $argsList += @("--relay-url", $RelayUrl)
}
if (-not [string]::IsNullOrWhiteSpace($RelayToken)) {
    $argsList += @("--relay-token", $RelayToken)
}

& $exe @argsList
