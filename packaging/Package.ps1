#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$Destination,
    [string]$Executable,
    [string]$Compiler
)
$ErrorActionPreference = 'Stop'
$base = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Executable) { $Executable = Join-Path $base 'target/release/tuckpane-app.exe' }
$exe = Get-Item -LiteralPath $Executable
$product = $exe.VersionInfo.ProductVersion
if ($product -notmatch '^\d+\.\d+\.\d+([-\.a-zA-Z0-9]+)?$' -or $exe.VersionInfo.ProductName -ne 'TuckDesk') {
    throw 'Build the TuckDesk release binary first.'
}
if (-not $Compiler) {
    $Compiler = @("$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",(Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Inno Setup 6/ISCC.exe'),(Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source) | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
}
if (-not $Compiler) { throw 'Inno Setup 6 compiler not found. Supply -Compiler.' }
$out = (New-Item -ItemType Directory -Path $Destination -Force).FullName
$stage = (New-Item -ItemType Directory -Path (Join-Path $out 'TuckDesk') -Force).FullName
Copy-Item -LiteralPath $exe.FullName -Destination (Join-Path $stage 'TuckDesk.exe') -Force
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'TuckDesk.txt') -Destination $stage -Force
$notices = [IO.File]::ReadAllText((Join-Path $base 'THIRD_PARTY_NOTICES.md'))
$gpuiLicense = [IO.File]::ReadAllText((Join-Path $base 'vendor/gpui-fast-windows/LICENSE'))
[IO.File]::AppendAllText((Join-Path $stage 'TuckDesk.txt'), [Environment]::NewLine + $notices + [Environment]::NewLine + 'gpui-fast-windows 0.1.22 (modified for TuckDesk)' + [Environment]::NewLine + $gpuiLicense)
$preview = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'Preview.cmd')).ReplaceLineEndings([Environment]::NewLine)
[IO.File]::WriteAllText((Join-Path $stage 'Preview.cmd'),$preview,[Text.Encoding]::ASCII)
$zip = Join-Path $out "TuckDesk-Portable-$product-x64.zip"
$installer = Join-Path $out "TuckDesk-Setup-$product-x64.exe"
$files = 'TuckDesk.exe','TuckDesk.txt','Preview.cmd' | ForEach-Object { Join-Path $stage $_ }
Compress-Archive -LiteralPath $files -DestinationPath $zip -CompressionLevel Optimal -Force
& $Compiler '/Q' "/DStageDir=$stage" "/DPackageVersion=$product" "/O$out" (Join-Path $PSScriptRoot 'TuckDesk.iss')
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $installer)) {throw "Setup failed ($LASTEXITCODE)"}
$lines = foreach ($path in $installer,$zip) {
    $sha = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
    "$sha  $([IO.Path]::GetFileName($path))"
}
Set-Content -LiteralPath (Join-Path $out 'SHA256SUMS.txt') -Value $lines -Encoding ascii
$lines
