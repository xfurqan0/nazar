<#
.SYNOPSIS
  Q2 (iv): kill the probe by its own pid and look for any terminal process that outlived it.

.DESCRIPTION
  Starts `panes-probe job`, which opens a shell in a pseudo-terminal, puts it in a job object
  marked kill-on-close, starts three kinds of grandchild from that shell and writes
  `job-pids.json`: every process in the job or below the probe, with its creation time.

  This script then kills the probe with `taskkill /F /PID <pid>` — by that one pid, never by
  image name, because an installed nazar-desktop.exe and anything else may be running — and
  looks for every recorded process again at 250 ms, 1 s, 3 s and 10 s. A process counts as
  a survivor only when both its pid and its creation time match, so a pid the system has
  already handed to somebody else is not mistaken for one.

  Writes `job-result.json` next to `job-pids.json`.
#>
param(
  [string]$Exe = (Join-Path $PSScriptRoot '..\target\release\panes-probe.exe'),
  [string]$Out = (Join-Path $PSScriptRoot '..\results'),
  [string]$Cwd = $env:TEMP
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$pidsFile = Join-Path $Out 'job-pids.json'
Remove-Item $pidsFile -ErrorAction SilentlyContinue

$probe = Start-Process -FilePath $Exe -ArgumentList @('job', '--out', $Out, '--cwd', $Cwd) `
  -PassThru -NoNewWindow -RedirectStandardOutput (Join-Path $Out 'job-stdout.txt') `
  -RedirectStandardError (Join-Path $Out 'job-stderr.txt')

$deadline = (Get-Date).AddSeconds(120)
while (-not (Test-Path $pidsFile)) {
  if ($probe.HasExited) { throw "the probe exited ($($probe.ExitCode)) before writing $pidsFile" }
  if ((Get-Date) -gt $deadline) { throw "no $pidsFile after 120 s" }
  Start-Sleep -Milliseconds 250
}
Start-Sleep -Milliseconds 300
$record = Get-Content -Raw $pidsFile | ConvertFrom-Json
if ([int]$record.probePid -ne $probe.Id) {
  throw "job-pids.json names pid $($record.probePid) but the probe started here is $($probe.Id)"
}

function Test-Alive($entry) {
  $live = Get-Process -Id ([int]$entry.pid) -ErrorAction SilentlyContinue
  if (-not $live) { return $false }
  if ($null -eq $entry.created) { return $true }
  try {
    return [math]::Abs($live.StartTime.ToFileTimeUtc() - [int64]$entry.created) -lt 10000
  } catch {
    return $true
  }
}

$alive = @($record.processes | Where-Object { Test-Alive $_ })
$killedAt = Get-Date
& taskkill.exe /F /PID $probe.Id | Out-Null

$checks = @()
foreach ($afterMs in 250, 1000, 3000, 10000) {
  $wait = $afterMs - ((Get-Date) - $killedAt).TotalMilliseconds
  if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]$wait) }
  $probeLeft = $null -ne (Get-Process -Id $probe.Id -ErrorAction SilentlyContinue)
  $survivors = @($record.processes | Where-Object { Test-Alive $_ } | ForEach-Object { "$($_.exe) pid $($_.pid)" })
  $checks += [ordered]@{ afterMs = $afterMs; probeStillRunning = $probeLeft; survivors = $survivors }
}

$result = [ordered]@{
  probePid          = $probe.Id
  killedWith        = "taskkill /F /PID $($probe.Id)"
  recorded          = @($record.processes).Count
  aliveBeforeKill   = $alive.Count
  inJob             = @($record.processes | Where-Object { $_.inJob -eq $true }).Count
  notInJob          = @($record.processes | Where-Object { $_.inJob -ne $true } | ForEach-Object { "$($_.exe) pid $($_.pid)" })
  processes         = @($record.processes | ForEach-Object { "$($_.exe) pid $($_.pid) parent $($_.ppid) inJob=$($_.inJob)" })
  spawns            = $record.spawns
  checks            = $checks
}
$json = $result | ConvertTo-Json -Depth 8
Set-Content -Path (Join-Path $Out 'job-result.json') -Value $json
$json
