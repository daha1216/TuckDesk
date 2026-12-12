#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$Directory,
    [switch]$Smoke
)
$ErrorActionPreference = 'Stop'
$folder = (Resolve-Path -LiteralPath $Directory).Path
$stage = Join-Path $folder 'TuckDesk'
$exe = Get-Item -LiteralPath (Join-Path $stage 'TuckDesk.exe')
$version = $exe.VersionInfo.ProductVersion
if ($exe.VersionInfo.ProductName -cne 'TuckDesk' -or $version -notmatch '^\d+\.\d+\.\d+[-.a-zA-Z0-9]*$') {
    throw 'Unexpected executable or version'
}
$portable = "TuckDesk-Portable-$version-x64.zip"
$setup = "TuckDesk-Setup-$version-x64.exe"
$expected = @($setup, $portable)
$lines = @(Get-Content -LiteralPath (Join-Path $folder 'SHA256SUMS.txt'))
if ($lines.Count -ne 2) { throw 'Expected two checksums' }
foreach ($name in $expected) {
    $sha = (Get-FileHash -LiteralPath (Join-Path $folder $name) -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($lines -cnotcontains "$sha  $name") { throw "Missing or mismatched SHA256 for $name" }
}
$zip = [IO.Compression.ZipFile]::OpenRead((Join-Path $folder $portable))
try {
    $files = @('TuckDesk.exe', 'TuckDesk.txt', 'Preview.cmd')
    if ($zip.Entries.Count -ne $files.Count) { throw 'Unexpected ZIP content' }
    foreach ($name in $files) {
        $entry = $zip.GetEntry($name)
        if (!$entry) { throw "Missing $name" }
        $stream = $entry.Open()
        try { $actual = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash }
        finally { $stream.Dispose() }
        $wanted = (Get-FileHash -LiteralPath (Join-Path $stage $name) -Algorithm SHA256).Hash
        if ($actual -ne $wanted) { throw "ZIP payload differs from $name" }
    }
}
finally { $zip.Dispose() }
"Package files verified for $version"
if ($Smoke) {
    $old = $env:TUCKPANE_TEST_ROOT
    try {
        $env:TUCKPANE_TEST_ROOT = Join-Path ([IO.Path]::GetTempPath()) ("TuckDesk-smoke-" + [guid]::NewGuid())
        $process = Start-Process -FilePath $exe.FullName -ArgumentList '--smoke-check' -WindowStyle Hidden -PassThru -Wait
        if ($process.ExitCode -ne 0) { throw "Smoke check failed ($($process.ExitCode))" }
        'Smoke check passed'
    }
    finally { $env:TUCKPANE_TEST_ROOT = $old }
}
