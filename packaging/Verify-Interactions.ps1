#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$Destination,
    [ValidateRange(1,500)][int]$Cycles = 2,
    [ValidateSet('dark','light')][string]$Theme = 'dark'
)
$ErrorActionPreference = 'Stop'
$exe = Get-Item -LiteralPath $Executable
if ($exe.VersionInfo.ProductName -cne 'TuckDesk') { throw 'Expected a TuckDesk Windows binary' }
if (Test-Path -LiteralPath $Destination) { throw 'Use a new destination for each isolated run' }
$directory = (New-Item -ItemType Directory -Path $Destination).FullName
$shots = (New-Item -ItemType Directory -Path (Join-Path $directory 'shots')).FullName
$testRoot = Join-Path $directory 'profile'
$envOverrides = @{
    TUCKPANE_TEST_ROOT = $testRoot
    TUCKDESK_PROBE_TABS = $Cycles
    TUCKDESK_PROBE_REORDER = $Cycles
    TUCKDESK_PROBE_MOTION = $Cycles
    TUCKDESK_PROBE_FRAMES = 1
    TUCKDESK_PROBE_DRAG = 1
    TUCKDESK_PROBE_APPEARANCE = 1
    TUCKDESK_PROBE_CREATE = 1
    TUCKDESK_PROBE_SAVE = 1
    TUCKDESK_PROBE_QUIT = 1
    TUCKDESK_PROBE_AUTO = $null
    TUCKDESK_PROBE_DROP = 1
    TUCKDESK_PROBE_OPEN = 1
    TUCKDESK_PROBE_SEARCH = $null
    TUCKDESK_PROBE_DISPLAYS = $null
    TUCKDESK_PROBE_DOCUMENTS = $null
}
# ProcessStartInfo keeps the probe environment local to this child even on PowerShell 7.0.
$start = [Diagnostics.ProcessStartInfo]::new($exe.FullName)
$start.UseShellExecute = $false
$start.WindowStyle = 'Hidden'
$start.WorkingDirectory = $directory
foreach ($arg in '--sandbox-demo','--theme',$Theme,'--capture-console-tabs','--capture-screenshots',$shots) {
    $start.ArgumentList.Add($arg)
}
foreach ($entry in $envOverrides.GetEnumerator()) {
    if ($null -eq $entry.Value) { $null = $start.Environment.Remove($entry.Key) }
    else { $start.Environment[$entry.Key] = [string]$entry.Value }
}
$child = [Diagnostics.Process]::Start($start)
try {
    if (!$child.WaitForExit((120 + 7 * $Cycles) * 1000)) { throw "Timed out in test PID $($child.Id)" }
    if ($child.ExitCode -ne 0) { throw "Test app exited with code $($child.ExitCode)" }
} finally {
    if (!$child.HasExited) { $child.Kill(); $child.WaitForExit() }
    $child.Dispose()
}
function Read-TestReport([string]$Name, [int]$Count, [string[]]$Required = @()) {
    $rows = @(Import-Csv -LiteralPath (Join-Path $shots "$Name.csv"))
    if (!$rows.Count -or ($Count -and $rows.Count -ne $Count)) {
        throw "$Name has $($rows.Count) records, expected $Count"
    }
    foreach ($row in $rows) {
        foreach ($key in $Required) {
            if ($row.$key -cne 'true') { throw "$Name check $key failed in $($row | ConvertTo-Json -Compress)" }
        }
    }
    return $rows
}
$null = Read-TestReport 'creation' 6 @('ok')
$null = Read-TestReport 'save' 4 @('ok')
$null = Read-TestReport 'targets' 4 @('hwnd_valid','drop_target_registered')
$drops = Read-TestReport 'drop' 11 @('accepted','saved','original_correct')
if (($drops.target -join ',') -cne 'drawer,station,drawer-to-drawer,undo,external-copy.txt,shift-move.txt,external-move.txt,ctrl-copy.txt,alt-link.txt,program.msi,copy-again.txt') {
    throw 'Unexpected file drop cases'
}
$null = Read-TestReport 'tabs' (2 * $Cycles) @('same_hwnd','same_view','correct_content')
$null = Read-TestReport 'reorder' $Cycles @('projected','reordered','esc_projected','cancelled','late_release_ignored')
$launch = Read-TestReport 'launch' 5 @('selected','stayed_open')
if (($launch.case -join ',') -cne 'grid,list,failure,retry,reduced') { throw 'Unexpected activation cases' }
foreach ($row in $launch) {
    $fail = $row.case -ceq 'failure'
    if ($row.calls -ne '1' -or [double]$row.changed_ms -le 0 -or $row.accepted -ine [string](!$fail)) {
        throw "Activation failed in $($row.case)"
    }
    if ($fail -and ($row.pending -ne 'true' -or $row.other_selected -ne 'true')) {
        throw 'Slow shell call blocked selection or failed to show the pending state'
    }
}
foreach ($prefix in '','station-') {
    $reversals = Read-TestReport ($prefix + 'reversal') 2 @('settled','hwnd','viewport','hit_bounds','visible')
    if ($reversals.interrupted -contains '0') { throw "Did not reverse $prefix motion in flight" }
    $data = Read-TestReport ($prefix + 'motion') 0
    $last = @{}
    foreach ($frame in $data) { $last["$($frame.cycle)/$($frame.opening)"] = $frame }
    for ($i=0; $i -lt $Cycles; ++$i) {
        foreach ($open in 'true','false') {
            $row = $last["$i/$open"]
            $phase = if ($open -eq 'true') { '1.000000' } else { '0.000000' }
            if (!$row -or $row.moving -ne 'false' -or $row.cloaked -ne 'false' -or $row.phase -ne $phase) {
                throw "Incomplete $prefix transition at cycle $i opening $open"
            }
        }
    }
}
$state = Get-Content -Raw -LiteralPath (Join-Path $testRoot 'LocalAppData/TuckPane/state.json') | ConvertFrom-Json
if (@($state.Organizers | Where-Object Name -CEQ 'Exit test').Count -ne 1) { throw 'Last creation was lost during exit' }
foreach ($name in 'drawer-search-current','drawer-search-all','drawer-compact-list','appearance-glass','station-expanded','console-glass-drawer') {
    if (!(Test-Path -LiteralPath (Join-Path $shots "$name-$Theme.png") -PathType Leaf)) { throw "Missing $name" }
}
[pscustomobject]@{Version=$exe.VersionInfo.ProductVersion; Cycles=$Cycles; Switches=(2 * $Cycles); Reports=$shots}
