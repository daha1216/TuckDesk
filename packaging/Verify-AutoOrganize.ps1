#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$Destination,
    [ValidateSet('light','dark')][string]$Theme = 'light'
)
$ErrorActionPreference = 'Stop'
$exe = Get-Item -LiteralPath $Executable
if ($exe.VersionInfo.ProductName -cne 'TuckDesk') { throw 'Expected a TuckDesk Windows binary' }
if (Test-Path -LiteralPath $Destination) { throw 'Use a new directory for the isolated run' }
$dir = (New-Item -ItemType Directory -Path $Destination).FullName
$shots = (New-Item -ItemType Directory -Path (Join-Path $dir 'shots')).FullName
$start = [Diagnostics.ProcessStartInfo]::new($exe.FullName)
$start.UseShellExecute = $false
$start.WindowStyle = 'Hidden'
$start.WorkingDirectory = $dir
foreach ($arg in '--sandbox-demo','--theme',$Theme,'--capture-screenshots',$shots) {
    $start.ArgumentList.Add($arg)
}
$start.Environment['TUCKPANE_TEST_ROOT'] = Join-Path $dir 'profile'
$start.Environment['TUCKDESK_PROBE_AUTO'] = '1'
$child = [Diagnostics.Process]::Start($start)
try {
    if (!$child.WaitForExit(120000)) { throw "Timed out in isolated test PID $($child.Id)" }
    if ($child.ExitCode -ne 0) { throw "Test app exited with code $($child.ExitCode)" }
} finally {
    if (!$child.HasExited) { $child.Kill(); $child.WaitForExit() }
    $child.Dispose()
}
$rows = @(Import-Csv -LiteralPath (Join-Path $shots 'auto.csv'))
$checks = @('external_defaults_to_links','preview','correct_shortcuts','undo_links','custom_defaults_to_links',
    'start','saved','wait_after_edit','automatic_move','stop','undo_move')
if (Compare-Object $checks $rows.check) { throw 'Missing or unexpected checks' }
foreach ($row in $rows) {
    if ($row.ok -cne 'true') { throw "Auto-organize failed at $($row.check)" }
}
foreach ($state in 'simple','preview','advanced','results','scheduled','restored') {
    if (!(Test-Path -LiteralPath (Join-Path $shots "auto-$state.png") -PathType Leaf)) {
        throw "Missing screenshot of $state"
    }
}
[pscustomobject]@{ Version=$exe.VersionInfo.ProductVersion; Checks=$rows.Count; Reports=$shots }
