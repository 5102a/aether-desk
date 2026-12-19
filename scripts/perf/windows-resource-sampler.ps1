param(
    [Parameter(Mandatory = $true)][string]$Pids,
    [int]$IntervalMs = 500,
    [int]$MaxSamples = 0
)

$ErrorActionPreference = "SilentlyContinue"
$pidList = @($Pids.Split(",") | ForEach-Object { [int]$_.Trim() } | Where-Object { $_ -gt 0 })
if ($pidList.Count -eq 0) {
    exit 2
}

$logical = [Environment]::ProcessorCount
if ($logical -lt 1) { $logical = 1 }
$previous = @{}
$sampleIndex = 0

while ($true) {
    $now = [DateTime]::UtcNow
    $samples = @()
    $anyAlive = $false
    foreach ($procId in $pidList) {
        $proc = Get-Process -Id $procId -ErrorAction SilentlyContinue
        if ($null -eq $proc) { continue }
        $anyAlive = $true
        $cpuSeconds = [double]$proc.CPU
        $workingSet = [double]$proc.WorkingSet64
        $cpuPercent = $null
        if ($previous.ContainsKey($procId)) {
            $prev = $previous[$procId]
            $dt = ($now - $prev.time).TotalSeconds
            $delta = $cpuSeconds - $prev.cpu
            if ($dt -gt 0.001 -and $delta -ge 0) {
                $cpuPercent = [math]::Round(($delta / $dt / $logical) * 100.0, 3)
            }
        }
        $previous[$procId] = @{ time = $now; cpu = $cpuSeconds }
        $samples += [ordered]@{
            pid = $procId
            cpu_percent = $cpuPercent
            rss_mb = [math]::Round($workingSet / 1048576.0, 3)
            timestamp_utc = $now.ToString("o")
        }
    }
    [Console]::Out.WriteLine(([ordered]@{ samples = $samples } | ConvertTo-Json -Compress -Depth 5))
    [Console]::Out.Flush()
    $sampleIndex += 1
    if ($MaxSamples -gt 0 -and $sampleIndex -ge $MaxSamples) { break }
    if (-not $anyAlive -and $previous.Count -gt 0) { break }
    Start-Sleep -Milliseconds ([Math]::Max(50, $IntervalMs))
}
