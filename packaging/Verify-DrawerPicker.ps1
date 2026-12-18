#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$Destination
)
$ErrorActionPreference = 'Stop'
$exe = Get-Item -LiteralPath $Executable
if ($exe.VersionInfo.ProductName -cne 'TuckDesk') { throw 'Expected TuckDesk' }
if (Test-Path -LiteralPath $Destination) { throw 'A new test directory is required' }
$dir = (New-Item -ItemType Directory -Path $Destination).FullName
$root = Join-Path $dir 'profile'
$desktop = (New-Item -ItemType Directory -Path (Join-Path $root 'Desktop') -Force).FullName
$catalog = Join-Path $desktop 'TuckDesk 抽屉'
$pref = Join-Path $root 'LocalAppData/TuckPane/tuckdesk.extensions.json'
$profileState = Join-Path $root 'LocalAppData/TuckPane/state.json'

function Invoke-DrawerCapture([string]$Label) {
    $shots = (New-Item -ItemType Directory -Path (Join-Path $dir $Label)).FullName
    $start = [Diagnostics.ProcessStartInfo]::new($exe.FullName)
    $start.UseShellExecute = $false
    $start.WindowStyle = 'Hidden'
    $start.WorkingDirectory = $dir
    foreach ($key in @($start.Environment.Keys | Where-Object { $_ -like 'TUCKDESK_PROBE_*' })) {
        $null = $start.Environment.Remove($key)
    }
    $start.Environment['TUCKPANE_TEST_ROOT'] = $root
    if ($Label -eq 'initial') { $start.ArgumentList.Add('--sandbox-demo') }
    foreach ($arg in '--theme','light','--capture-console-tabs','--capture-screenshots',$shots) {
        $start.ArgumentList.Add($arg)
    }
    $child = [Diagnostics.Process]::Start($start)
    try {
        if (!$child.WaitForExit(120000)) { throw "Timed out in test PID $($child.Id)" }
        if ($child.ExitCode -ne 0) { throw "Test app exited with code $($child.ExitCode)" }
    } finally {
        if (!$child.HasExited) { $child.Kill(); $child.WaitForExit() }
        $child.Dispose()
    }
    if (!(Test-Path -LiteralPath "$shots/console-03-interaction-light.png")) { throw 'Missing settings capture' }
}

Invoke-DrawerCapture 'initial'
if (Test-Path -LiteralPath $catalog) { throw 'Unexpected opt-in on a fresh profile' }
$raw = [IO.File]::ReadAllText($pref)
$enabled = $raw.Replace('"Extensions": {','"Extensions": {"DesktopDrawerFolder": true,')
if ($raw -ceq $enabled -or !($enabled | ConvertFrom-Json).Extensions.DesktopDrawerFolder) { throw 'Invalid test preference' }
[IO.File]::WriteAllText($pref, $enabled)
Invoke-DrawerCapture 'enabled'
$state = Get-Content -LiteralPath $profileState -Raw | ConvertFrom-Json
$drawers = @($state.Organizers | Where-Object { $_.PlacementMode -ne 2 })
$links = @(Get-ChildItem -LiteralPath $catalog -Force)
if (!$drawers.Count -or $links.Count -ne $drawers.Count) { throw 'Drawer count mismatch' }
$shell = New-Object -ComObject WScript.Shell
foreach ($drawer in $drawers) {
    $expected = Join-Path "$root/UserProfile/TuckPane" $drawer.StorageRelativePath
    $shortcut = $shell.CreateShortcut((Join-Path $catalog "$($drawer.Name).lnk"))
    if ($shortcut.TargetPath -ne $expected -or !(Test-Path -LiteralPath $expected -PathType Container)) {
        throw 'Wrong shortcut destination'
    }
}
$sample = Join-Path $catalog 'user-content.txt'
[IO.File]::WriteAllText($sample, 'keep')
$raw = [IO.File]::ReadAllText($pref)
$disabled = $raw -replace '"DesktopDrawerFolder"\s*:\s*true','"DesktopDrawerFolder": false'
if ($raw -ceq $disabled) { throw 'Setting did not persist' }
[IO.File]::WriteAllText($pref, $disabled)
Invoke-DrawerCapture 'disabled'
if (@(Get-ChildItem -LiteralPath $catalog -Force).Count -ne 1 -or [IO.File]::ReadAllText($sample) -cne 'keep') {
    throw 'Unmanaged content changed or links were not cleaned up'
}
[pscustomobject]@{ Version=$exe.VersionInfo.ProductVersion; Links=$links.Count; UserContentPreserved=$true; Screenshots=$dir }
