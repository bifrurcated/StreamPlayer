[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateRange(1,2147483647)][int]$ProcessId,
    [Parameter(Mandatory)][string]$Phase,
    [ValidateRange(5,3600)][int]$Seconds = 60,
    [ValidateRange(1,30)][int]$IntervalSeconds = 2,
    [string]$SamplesPath
)

$ErrorActionPreference = 'Stop'

function Get-ProcessTreeSample {
    $properties = 'IDProcess','CreatingProcessID','Name','ElapsedTime','Timestamp_Sys100NS','PercentProcessorTime','WorkingSetPrivate','PrivateBytes'
    $allProcesses = @(Get-CimInstance -ClassName Win32_PerfRawData_PerfProc_Process -Property $properties)
    $root = $allProcesses | Where-Object IDProcess -eq $ProcessId | Select-Object -First 1
    if (!$root) { throw "Process $ProcessId is no longer running." }

    $tree = @{ $ProcessId = $root }
    do {
        $previousCount = $tree.Count
        foreach ($item in $allProcesses) {
            $id = [int]$item.IDProcess
            $parent = [int]$item.CreatingProcessID
            if (!$tree.ContainsKey($id) -and $tree.ContainsKey($parent)) { $tree[$id] = $item }
        }
    } while ($tree.Count -gt $previousCount)

    [pscustomobject]@{ Clock = [int64]$root.Timestamp_Sys100NS; RootBirth = $root.ElapsedTime; Processes = $tree }
}

$logical = [Environment]::ProcessorCount
$previous = Get-ProcessTreeSample
$initial = $previous
$samples = [System.Collections.Generic.List[object]]::new()
$cpuTotal = [int64]0
do {
    Start-Sleep -Seconds $IntervalSeconds
    $current = Get-ProcessTreeSample
    if ($current.RootBirth -ne $initial.RootBirth) { throw 'The original process exited during the measurement.' }
    $step = $current.Clock - $previous.Clock
    if ($step -le 0) { continue }
    $cpu = [int64]0
    $privateWorkingSet = [int64]0
    $privateBytes = [int64]0
    $webViews = 0
    foreach ($id in $current.Processes.Keys) {
        $item = $current.Processes[$id]
        $before = $previous.Processes[$id]
        if ($before -and $before.ElapsedTime -eq $item.ElapsedTime) {
            $cpu += [int64]$item.PercentProcessorTime - [int64]$before.PercentProcessorTime
        } elseif ([int64]$item.ElapsedTime -ge $previous.Clock) {
            # A process first observed during this interval contributes the CPU it has used so far.
            $cpu += [int64]$item.PercentProcessorTime
        }
        $privateWorkingSet += [int64]$item.WorkingSetPrivate
        $privateBytes += [int64]$item.PrivateBytes
        if ($item.Name -like 'msedgewebview2*') { $webViews++ }
    }
    $cpuTotal += $cpu
    $samples.Add([pscustomobject]@{
        Phase = $Phase
        WallSeconds = [math]::Round(($current.Clock - $initial.Clock)/1e7, 3)
        CpuPct = [math]::Round(100.0 * $cpu / $step / $logical, 3)
        PrivateWorkingSetMiB = [math]::Round($privateWorkingSet / 1MB, 2)
        PrivateBytesMiB = [math]::Round($privateBytes / 1MB, 2)
        ProcessCount = $current.Processes.Count
        WebViewProcessCount = $webViews
        ProcessIds = ($current.Processes.Keys | Sort-Object) -join ','
    })
    $previous = $current
} while ($current.Clock - $initial.Clock -lt $Seconds * 1e7)

if ($SamplesPath) { $samples | Export-Csv -NoTypeInformation -Encoding UTF8 -LiteralPath $SamplesPath }
$elapsed = ($previous.Clock - $initial.Clock) / 1e7
$resident = $samples | Measure-Object PrivateWorkingSetMiB -Average -Maximum
$committed = $samples | Measure-Object PrivateBytesMiB -Average
[pscustomobject]@{
    Phase = $Phase
    Seconds = [math]::Round($elapsed, 2)
    Samples = $samples.Count
    LogicalProcessors = $logical
    MeanMachineCpuPct = [math]::Round(100.0 * $cpuTotal / ($elapsed * 1e7) / $logical, 2)
    MeanPrivateWorkingSetMiB = [math]::Round($resident.Average, 1)
    PeakPrivateWorkingSetMiB = [math]::Round($resident.Maximum, 1)
    MeanPrivateBytesMiB = [math]::Round($committed.Average, 1)
    MinWebViewProcesses = ($samples | Measure-Object WebViewProcessCount -Minimum).Minimum
    MaxWebViewProcesses = ($samples | Measure-Object WebViewProcessCount -Maximum).Maximum
}
